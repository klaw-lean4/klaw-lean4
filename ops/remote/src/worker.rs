//! 원격 빌드 워커 에이전트 (#276, #277, #279, #280).

use crate::cas::{PutResponse, ResultBuffer, pack_result_dir};
use crate::coordinator::{Coordinator, Job};
use crate::gpu_batch::{GpuBatchKind, GpuWorkerTelemetry, pack_gpu_batch_archive};
use crate::pinning::{InputPin, is_syncing};
use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct AdmissionPolicy {
    pub allowed_hours: Option<Vec<u8>>,
    pub max_cpu_pct: f64,
    pub min_disk_gb: f64,
    pub min_vram_mb: u64,
    pub yield_when_gpu_busy: bool,
}

impl Default for AdmissionPolicy {
    fn default() -> Self {
        Self {
            allowed_hours: None,
            max_cpu_pct: 80.0,
            min_disk_gb: 10.0,
            min_vram_mb: 0,
            yield_when_gpu_busy: true,
        }
    }
}

impl AdmissionPolicy {
    pub fn check(&self, hour: u8, cpu_pct: f64, free_disk_gb: f64, syncing: bool) -> (bool, String) {
        if syncing {
            return (false, "스냅샷 동기화 중".into());
        }
        if let Some(hours) = &self.allowed_hours {
            if !hours.contains(&hour) {
                return (false, format!("허용 시간대 아님({hour}시)"));
            }
        }
        if cpu_pct > self.max_cpu_pct {
            return (false, format!("CPU 사용률 높음({cpu_pct:.0}%)"));
        }
        if free_disk_gb < self.min_disk_gb {
            return (false, format!("남은 디스크 부족({free_disk_gb:.1}GB)"));
        }
        (true, String::new())
    }

    /// 공용 GPU 워커가 GPU 배치 임대를 요청하기 전에 바쁜 활성 슬롯과 최소 여유 VRAM 조건을 확인한다.
    pub fn check_gpu_slot(&self, tel: GpuWorkerTelemetry) -> (bool, String) {
        if !tel.gpu {
            return (false, "GPU 미탑재".into());
        }
        if self.yield_when_gpu_busy && tel.gpu_busy {
            return (false, "GPU 슬롯 사용 중".into());
        }
        if self.min_vram_mb > 0 && tel.vram_free_mb < self.min_vram_mb {
            return (
                false,
                format!("남은 VRAM 부족({}MB < {}MB)", tel.vram_free_mb, self.min_vram_mb),
            );
        }
        (true, String::new())
    }
}

pub fn disk_free_gb(path: &Path) -> f64 {
    let Ok(cpath) = CString::new(path.to_string_lossy().as_bytes()) else {
        return 0.0;
    };
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
    if rc != 0 {
        return 0.0;
    }
    let avail = (stat.f_bavail as f64) * (stat.f_frsize as f64);
    avail / (1024.0 * 1024.0 * 1024.0)
}

#[derive(Clone, Debug)]
pub struct StepOutcome {
    pub status: String,
    pub reason: Option<String>,
    pub job_id: Option<String>,
    pub buffered: usize,
    pub result: Option<PutResponse>,
}

pub struct RemoteWorker {
    pub alias: String,
    pub cpu: f64,
    pub mem_mb: u64,
    pub gpu: bool,
    pub snap_dir: PathBuf,
    pub buffer: ResultBuffer,
    pub pin: InputPin,
    pub policy: AdmissionPolicy,
}

impl RemoteWorker {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        alias: &str,
        cpu: f64,
        mem_mb: u64,
        gpu: bool,
        snap_dir: impl AsRef<Path>,
        buffer_dir: impl AsRef<Path>,
        pin: InputPin,
        policy: AdmissionPolicy,
    ) -> Result<Self, String> {
        Ok(Self {
            alias: alias.to_string(),
            cpu,
            mem_mb,
            gpu,
            snap_dir: snap_dir.as_ref().to_path_buf(),
            buffer: ResultBuffer::new(buffer_dir)?,
            pin,
            policy,
        })
    }

    pub fn can_request_work(&self, hour: u8, cpu_pct: f64, free_disk_gb: Option<f64>) -> (bool, String) {
        let free = free_disk_gb.unwrap_or_else(|| disk_free_gb(&self.buffer.root));
        self.policy.check(hour, cpu_pct, free, is_syncing(&self.snap_dir))
    }

    pub fn flush_buffer(&self, coordinator: &Coordinator, now: Option<f64>) -> (usize, usize) {
        self.buffer.flush(|rec, data| {
            coordinator.submit_result(&rec.job_id, &self.alias, &rec.token, &rec.pin, data, &rec.sha256, now)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step<F>(
        &self,
        coordinator: Option<&Coordinator>,
        mut run_shard_fn: F,
        work_dir: &Path,
        hour: u8,
        cpu_pct: f64,
        free_disk_gb: Option<f64>,
        now: Option<f64>,
        coordinator_online: bool,
    ) -> Result<StepOutcome, String>
    where
        F: FnMut(&Job, &Path) -> Result<(), String>,
    {
        let Some(coord) = coordinator.filter(|_| coordinator_online) else {
            return Ok(StepOutcome {
                status: "coordinator_offline".into(),
                reason: None,
                job_id: None,
                buffered: self.buffer.count(),
                result: None,
            });
        };

        if self.buffer.count() > 0 {
            let (_sent, rem) = self.flush_buffer(coord, now);
            if rem > 0 {
                return Ok(StepOutcome {
                    status: "buffer_pending".into(),
                    reason: None,
                    job_id: None,
                    buffered: rem,
                    result: None,
                });
            }
        }

        let (ok_admit, reason) = self.can_request_work(hour, cpu_pct, free_disk_gb);
        if !ok_admit {
            coord.report_worker(
                &self.alias,
                self.cpu,
                self.mem_mb,
                self.gpu,
                Some(self.pin.clone()),
                &reason,
                self.buffer.count(),
                now,
            )?;
            return Ok(StepOutcome {
                status: "idle".into(),
                reason: Some(reason),
                job_id: None,
                buffered: self.buffer.count(),
                result: None,
            });
        }

        let lease_resp = coord.request_lease(
            &self.alias,
            &self.pin,
            self.cpu,
            self.mem_mb,
            self.gpu,
            self.buffer.count(),
            now,
        )?;
        let (Some(job), Some(lease)) = (
            lease_resp.job.filter(|_| lease_resp.ok),
            lease_resp.lease.filter(|_| lease_resp.ok),
        ) else {
            return Ok(StepOutcome {
                status: "no_work".into(),
                reason: None,
                job_id: None,
                buffered: self.buffer.count(),
                result: None,
            });
        };

        let out_dir = work_dir.join(&job.shard_id);
        fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        run_shard_fn(&job, &out_dir)?;
        let (data, sha) = pack_result_dir(&out_dir)?;

        match coord.submit_result(&job.job_id, &self.alias, &lease.token, &self.pin, &data, &sha, now) {
            Ok(resp) => Ok(StepOutcome {
                status: "submitted".into(),
                reason: None,
                job_id: Some(job.job_id),
                buffered: self.buffer.count(),
                result: Some(resp),
            }),
            Err(_) => {
                self.buffer
                    .enqueue(&job.job_id, &job.shard_id, &lease.token, self.pin.clone(), &data, &sha)?;
                Ok(StepOutcome {
                    status: "buffered".into(),
                    reason: None,
                    job_id: Some(job.job_id),
                    buffered: self.buffer.count(),
                    result: None,
                })
            }
        }
    }

    /// 압축 이진 GPU 배치(`gpu_earley_batch`, `gpu_cyk_batch`, `gpu_norm_sat_batch`) 전용 실행 스텝.
    /// 공용 GPU 의 활성 슬롯이 바쁘거나(`gpu_busy == true`) 가용 VRAM 이 부족하면 선점 없이 즉시 양보한다.
    #[allow(clippy::too_many_arguments)]
    pub fn step_gpu_batch<F>(
        &self,
        coordinator: Option<&Coordinator>,
        gpu_telemetry: GpuWorkerTelemetry,
        mut run_batch_fn: F,
        hour: u8,
        cpu_pct: f64,
        free_disk_gb: Option<f64>,
        now: Option<f64>,
        coordinator_online: bool,
    ) -> Result<StepOutcome, String>
    where
        F: FnMut(&Job, GpuBatchKind) -> Result<(u32, Vec<u8>), String>,
    {
        let Some(coord) = coordinator.filter(|_| coordinator_online) else {
            return Ok(StepOutcome {
                status: "coordinator_offline".into(),
                reason: None,
                job_id: None,
                buffered: self.buffer.count(),
                result: None,
            });
        };

        if self.buffer.count() > 0 {
            let (_sent, rem) = self.flush_buffer(coord, now);
            if rem > 0 {
                return Ok(StepOutcome {
                    status: "buffer_pending".into(),
                    reason: None,
                    job_id: None,
                    buffered: rem,
                    result: None,
                });
            }
        }

        let (ok_admit, reason) = self.can_request_work(hour, cpu_pct, free_disk_gb);
        if !ok_admit {
            coord.report_worker_with_gpu(
                &self.alias,
                self.cpu,
                self.mem_mb,
                gpu_telemetry,
                Some(self.pin.clone()),
                &reason,
                self.buffer.count(),
                now,
            )?;
            return Ok(StepOutcome {
                status: "idle".into(),
                reason: Some(reason),
                job_id: None,
                buffered: self.buffer.count(),
                result: None,
            });
        }

        let (ok_gpu, gpu_reason) = self.policy.check_gpu_slot(gpu_telemetry);
        if !ok_gpu {
            coord.report_worker_with_gpu(
                &self.alias,
                self.cpu,
                self.mem_mb,
                gpu_telemetry,
                Some(self.pin.clone()),
                &gpu_reason,
                self.buffer.count(),
                now,
            )?;
            return Ok(StepOutcome {
                status: "gpu_yielded".into(),
                reason: Some(gpu_reason),
                job_id: None,
                buffered: self.buffer.count(),
                result: None,
            });
        }

        let lease_resp = coord.request_lease_with_gpu(
            &self.alias,
            &self.pin,
            self.cpu,
            self.mem_mb,
            gpu_telemetry,
            self.buffer.count(),
            now,
        )?;
        let (Some(job), Some(lease)) = (
            lease_resp.job.filter(|_| lease_resp.ok),
            lease_resp.lease.filter(|_| lease_resp.ok),
        ) else {
            let yield_reason = lease_resp
                .rejections
                .iter()
                .find(|r| r.reason == "gpu_busy" || r.reason == "insufficient_vram")
                .map(|r| r.reason.clone());
            let status = if yield_reason.is_some() {
                "gpu_yielded"
            } else {
                "no_work"
            };
            return Ok(StepOutcome {
                status: status.into(),
                reason: yield_reason,
                job_id: None,
                buffered: self.buffer.count(),
                result: None,
            });
        };

        let kind = job
            .batch_kind
            .as_deref()
            .and_then(GpuBatchKind::from_name)
            .unwrap_or(GpuBatchKind::GpuEarleyBatch);
        let (item_count, payload_bytes) = run_batch_fn(&job, kind)?;
        let (data, sha) = pack_gpu_batch_archive(kind, item_count, &payload_bytes)?;

        match coord.submit_result(
            &job.job_id,
            &self.alias,
            &lease.token,
            &self.pin,
            &data,
            &sha,
            now,
        ) {
            Ok(resp) => {
                let status = if resp.ok { "submitted" } else { "rejected" };
                let reason = resp.reason.clone();
                Ok(StepOutcome {
                    status: status.into(),
                    reason,
                    job_id: Some(job.job_id),
                    buffered: self.buffer.count(),
                    result: Some(resp),
                })
            }
            Err(_) => {
                self.buffer.enqueue(
                    &job.job_id,
                    &job.shard_id,
                    &lease.token,
                    self.pin.clone(),
                    &data,
                    &sha,
                )?;
                Ok(StepOutcome {
                    status: "buffered".into(),
                    reason: None,
                    job_id: Some(job.job_id),
                    buffered: self.buffer.count(),
                    result: None,
                })
            }
        }
    }
}

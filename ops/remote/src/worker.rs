//! 원격 빌드 워커 에이전트 (#276, #277, #279, #280).

use crate::cas::{PutResponse, ResultBuffer, is_transient_reject_reason, pack_result_dir};
use crate::coordinator::{Coordinator, Job};
use crate::gpu_batch::{GpuBatchKind, GpuWorkerTelemetry, pack_gpu_batch_archive};
use crate::pinning::{is_syncing, lock_snapshot_read, snapshot_manifest, InputPin};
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
        if hour > 23 {
            return (false, format!("유효하지 않은 시각({hour}시)"));
        }
        if !cpu_pct.is_finite()
            || cpu_pct < 0.0
            || !self.max_cpu_pct.is_finite()
            || self.max_cpu_pct < 0.0
        {
            return (false, "유효하지 않은 CPU 사용률".into());
        }
        if !free_disk_gb.is_finite()
            || free_disk_gb < 0.0
            || !self.min_disk_gb.is_finite()
            || self.min_disk_gb < 0.0
        {
            return (false, "유효하지 않은 디스크 여유량".into());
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
        if self.min_vram_mb > 0 && (!tel.vram_known || tel.vram_free_mb < self.min_vram_mb) {
            return (
                false,
                if tel.vram_known {
                    format!("남은 VRAM 부족({}MB < {}MB)", tel.vram_free_mb, self.min_vram_mb)
                } else {
                    format!("여유 VRAM 미상({}MB 필요)", self.min_vram_mb)
                },
            );
        }
        (true, String::new())
    }
}

pub fn disk_free_gb(path: &Path) -> f64 {
    crate::sys::disk_free_gb(path)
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

fn is_safe_shard_id(shard_id: &str) -> bool {
    if shard_id.is_empty() {
        return false;
    }
    let mut comps = Path::new(shard_id).components();
    matches!(
        (comps.next(), comps.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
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
        if alias.trim().is_empty() {
            return Err("worker alias must be non-empty".into());
        }
        if !cpu.is_finite() || cpu <= 0.0 {
            return Err(format!("invalid worker cpu: {cpu}"));
        }
        if !policy.max_cpu_pct.is_finite()
            || policy.max_cpu_pct < 0.0
            || !policy.min_disk_gb.is_finite()
            || policy.min_disk_gb < 0.0
        {
            return Err("invalid AdmissionPolicy bounds".into());
        }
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

    /// 실제 해시 핀(64 hex)이면 현재 스냅샷을 다시 해시해 대조한다 (#911).
    fn verify_snapshot_hash(&self) -> Result<(), String> {
        if self.pin.snapshot_hash.len() != 64
            || !self.pin.snapshot_hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(());
        }
        let (_, actual) = snapshot_manifest(&self.snap_dir)?;
        if !actual.eq_ignore_ascii_case(&self.pin.snapshot_hash) {
            return Err(format!(
                "snapshot hash mismatch: pin={} actual={actual}",
                self.pin.snapshot_hash
            ));
        }
        Ok(())
    }

    pub fn flush_buffer(&self, coordinator: &Coordinator, now: Option<f64>) -> (usize, usize) {
        self.buffer.flush(|rec, data| {
            let resp = coordinator.submit_result(
                &rec.job_id,
                &self.alias,
                &rec.token,
                &rec.pin,
                data,
                &rec.sha256,
                now,
            )?;
            if resp.status == "rejected" && is_transient_reject_reason(resp.reason.as_deref()) {
                return coordinator.resubmit_expired_result(
                    &rec.job_id,
                    &self.alias,
                    &rec.token,
                    &rec.pin,
                    data,
                    &rec.sha256,
                    now,
                );
            }
            Ok(resp)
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

        self.buffer.validate()?;

        let mut flushed_sent = 0usize;
        if self.buffer.count() > 0 {
            let (sent, rem) = self.flush_buffer(coord, now);
            flushed_sent = sent;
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

        // 이전 실행에서 쌓아 둔 결과 버퍼 전송을 마친 뒤, 새 작업 입장 검사부터
        // 리스·실행·제출까지 스냅샷 공유 잠금을 잡고 있으면 그 사이에 sync_snapshot(배타 잠금)이
        // 디렉터리를 바꿀 수 없고, 스냅샷이 갱신된 뒤에도 옛 버퍼 결과가 막히지 않는다 (#911).
        let _snap_guard = lock_snapshot_read(&self.snap_dir)?;
        self.verify_snapshot_hash()?;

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
                status: if flushed_sent > 0 {
                    "submitted".into()
                } else {
                    "no_work".into()
                },
                reason: None,
                job_id: None,
                buffered: self.buffer.count(),
                result: None,
            });
        };

        if !is_safe_shard_id(&job.shard_id) {
            let err = format!("unsafe shard_id: {}", job.shard_id);
            let _ = coord.release_lease(&job.job_id, &self.alias, &lease.token, &err, now);
            return Err(err);
        }
        // 해시 재대조는 리스 전과 실행 뒤 제출 전 두 번이면 된다. 리스 직후 재대조는
        // 공유 잠금 아래라 중복이라 뺐다(3회 → 2회).

        // 매 실행마다 격리된 빈 임시 디렉터리를 사용해 과거 잔류 파일 혼입을 막는다 (#622).
        static RUN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let run_seq = RUN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let out_dir = work_dir.join(format!("{}.run-{}-{}", job.shard_id, std::process::id(), run_seq));
        if out_dir.exists() {
            let _ = fs::remove_dir_all(&out_dir);
        }
        let exec_res: Result<(Vec<u8>, String), String> = (|| {
            fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
            run_shard_fn(&job, &out_dir)?;
            pack_result_dir(&out_dir)
        })();
        let _ = fs::remove_dir_all(&out_dir);
        let (data, sha) = match exec_res {
            Ok(pair) => pair,
            Err(e) => {
                // 실행·패킹 실패 시 유령 점유가 남지 않도록 즉시 리스를 반납한다 (#539).
                let _ = coord.release_lease(&job.job_id, &self.alias, &lease.token, &e, now);
                return Err(e);
            }
        };
        if let Err(e) = self.verify_snapshot_hash() {
            let _ = coord.release_lease(&job.job_id, &self.alias, &lease.token, &e, now);
            return Err(e);
        }

        match coord.submit_result(&job.job_id, &self.alias, &lease.token, &self.pin, &data, &sha, now) {
            Ok(resp)
                if resp.status == "io_error"
                    || (resp.status == "rejected"
                        && is_transient_reject_reason(resp.reason.as_deref())) =>
            {
                if resp.status == "rejected" {
                    if let Ok(re_resp) = coord.resubmit_expired_result(
                        &job.job_id,
                        &self.alias,
                        &lease.token,
                        &self.pin,
                        &data,
                        &sha,
                        now,
                    ) {
                        if matches!(
                            re_resp.status.as_str(),
                            "stored" | "deduplicated" | "determinism_failed"
                        ) {
                            return Ok(StepOutcome {
                                status: "submitted".into(),
                                reason: None,
                                job_id: Some(job.job_id),
                                buffered: self.buffer.count(),
                                result: Some(re_resp),
                            });
                        }
                    }
                }
                let reason = resp.reason.clone();
                self.buffer
                    .enqueue(&job.job_id, &job.shard_id, &lease.token, self.pin.clone(), &data, &sha)?;
                Ok(StepOutcome {
                    status: "buffered".into(),
                    reason,
                    job_id: Some(job.job_id),
                    buffered: self.buffer.count(),
                    result: Some(resp),
                })
            }
            Ok(resp) if resp.status == "rejected" => Ok(StepOutcome {
                status: "rejected".into(),
                reason: resp.reason.clone(),
                job_id: Some(job.job_id),
                buffered: self.buffer.count(),
                result: Some(resp),
            }),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinator::JobSpec;

    #[test]
    fn run_shard_failure_releases_lease_immediately() {
        let base = std::env::temp_dir().join(format!("klaw_worker_rel_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let coord = Coordinator::new(base.join("coord"), 600.0, 60.0).unwrap();
        let pin = InputPin::new("S001", "c1", "s1", "t1");
        coord
            .enqueue_job("j1", "S001", pin.clone(), JobSpec::default(), Some(100.0))
            .unwrap();
        let worker = RemoteWorker::new(
            "w1",
            4.0,
            8192,
            false,
            base.join("snap"),
            base.join("buf"),
            pin,
            AdmissionPolicy { allowed_hours: None, max_cpu_pct: 99.0, min_disk_gb: 0.0, ..Default::default() },
        )
        .unwrap();
        let res = worker.step(
            Some(&coord),
            |_job, _out| Err("boom".to_string()),
            &base.join("work"),
            12,
            10.0,
            Some(100.0),
            Some(101.0),
            true,
        );
        assert!(res.is_err());
        let job = coord.get_job("j1").unwrap().unwrap();
        assert_eq!(job.state, "queued", "실패 시 유령 리스 없이 즉시 queued 로 복귀해야 함 (#539)");
        assert!(job.lease.is_none());
        let _ = fs::remove_dir_all(&base);
    }
}

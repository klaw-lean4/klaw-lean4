//! 원격 빌드 워커 코디네이터: 임대·하트비트·재큐(#276), 자원 매칭·현황판 요약(#280).

use crate::cas::{ContentStore, PutResponse, now_secs};
use crate::gpu_batch::{GpuBatchKind, GpuWorkerTelemetry};
use crate::pinning::{InputPin, verify_pin};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const DEFAULT_LEASE_TTL: f64 = 300.0;
pub const DEFAULT_HEARTBEAT_SEC: f64 = 60.0;
pub const DEFAULT_OFFLINE_SEC: f64 = 300.0;

fn gen_token() -> Result<String, String> {
    static URANDOM: OnceLock<Mutex<fs::File>> = OnceLock::new();
    let mut buf = [0u8; 24];
    if let Some(lock) = URANDOM.get() {
        let mut f = lock.lock().map_err(|_| "urandom mutex poisoned".to_string())?;
        f.read_exact(&mut buf).map_err(|e| format!("read /dev/urandom failed: {e}"))?;
    } else {
        let mut f = fs::File::open("/dev/urandom").map_err(|e| format!("open /dev/urandom failed: {e}"))?;
        f.read_exact(&mut buf).map_err(|e| format!("read /dev/urandom failed: {e}"))?;
        let _ = URANDOM.set(Mutex::new(f));
    }
    let mut out = String::with_capacity(48);
    for b in buf {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn ct_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Lease {
    pub worker: String,
    pub token: String,
    pub leased_at: f64,
    pub last_heartbeat: f64,
    pub expires_at: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub job_id: String,
    pub shard_id: String,
    pub pin: InputPin,
    pub req_cpu: f64,
    pub req_mem_mb: u64,
    pub req_gpu: bool,
    #[serde(default)]
    pub req_vram_mb: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_kind: Option<String>,
    pub coordinator_only: bool,
    #[serde(default)]
    pub payload: serde_json::Value,
    pub state: String,
    pub lease: Option<Lease>,
    pub result_sha: Option<String>,
    #[serde(default)]
    pub alt_shas: Vec<String>,
    pub attempts: u64,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkerInfo {
    pub alias: String,
    pub cpu: f64,
    pub mem_mb: u64,
    pub gpu: bool,
    #[serde(default)]
    pub gpu_busy: bool,
    #[serde(default)]
    pub vram_free_mb: u64,
    pub pin: Option<InputPin>,
    pub idle_reason: String,
    pub buffered: usize,
    pub last_seen: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CoordState {
    jobs: BTreeMap<String, Job>,
    workers: BTreeMap<String, WorkerInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkerSummaryRow {
    pub alias: String,
    pub online: bool,
    pub last_seen: f64,
    pub leases: usize,
    pub buffered: usize,
    pub idle_reason: String,
    #[serde(default)]
    pub gpu: bool,
    #[serde(default)]
    pub gpu_busy: bool,
    #[serde(default)]
    pub vram_free_mb: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rejection {
    pub job_id: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LeaseResponse {
    pub ok: bool,
    pub job: Option<Job>,
    pub lease: Option<Lease>,
    #[serde(default)]
    pub rejections: Vec<Rejection>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct JobSpec {
    pub req_cpu: f64,
    pub req_mem_mb: u64,
    pub req_gpu: bool,
    pub req_vram_mb: u64,
    pub batch_kind: Option<String>,
    pub coordinator_only: bool,
    pub payload: serde_json::Value,
}

impl Default for JobSpec {
    fn default() -> Self {
        Self {
            req_cpu: 1.0,
            req_mem_mb: 1024,
            req_gpu: false,
            req_vram_mb: 0,
            batch_kind: None,
            coordinator_only: false,
            payload: serde_json::json!({}),
        }
    }
}

pub struct Coordinator {
    pub root: PathBuf,
    pub state_path: PathBuf,
    pub workers_summary_path: PathBuf,
    pub lock_path: PathBuf,
    pub store: ContentStore,
    pub lease_ttl: f64,
    pub offline_sec: f64,
}

impl Coordinator {
    pub fn new(root: impl AsRef<Path>, lease_ttl: f64, offline_sec: f64) -> Result<Self, String> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let state_path = root.join("state.json");
        let workers_summary_path = root.join("workers.json");
        let lock_path = root.join(".lock");
        let store = ContentStore::new(root.join("cas"))?;
        Ok(Self { root, state_path, workers_summary_path, lock_path, store, lease_ttl, offline_sec })
    }

    fn with_locked_state<T, F>(&self, f: F) -> Result<T, String>
    where
        F: FnOnce(&mut CoordState) -> T,
    {
        let lf = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&self.lock_path)
            .map_err(|e| e.to_string())?;
        let rc = unsafe { libc::flock(lf.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err("flock LOCK_EX failed".into());
        }
        let result = (|| -> Result<T, String> {
            let mut st: CoordState = if self.state_path.is_file() {
                let txt = fs::read_to_string(&self.state_path).map_err(|e| e.to_string())?;
                serde_json::from_str(&txt).map_err(|e| e.to_string())?
            } else {
                CoordState::default()
            };
            let out = f(&mut st);
            let tmp = self.state_path.with_extension("tmp");
            let txt = serde_json::to_string(&st).map_err(|e| e.to_string())?;
            fs::write(&tmp, txt).map_err(|e| e.to_string())?;
            fs::rename(&tmp, &self.state_path).map_err(|e| e.to_string())?;
            Ok(out)
        })();
        unsafe {
            libc::flock(lf.as_raw_fd(), libc::LOCK_UN);
        }
        result
    }

    fn write_worker_summary_unlocked(&self, st: &CoordState, now: f64) -> Vec<WorkerSummaryRow> {
        let mut leased_by: BTreeMap<&str, usize> = BTreeMap::new();
        for j in st.jobs.values() {
            if j.state == "leased" {
                if let Some(l) = &j.lease {
                    *leased_by.entry(l.worker.as_str()).or_insert(0) += 1;
                }
            }
        }
        let rows: Vec<WorkerSummaryRow> = st
            .workers
            .values()
            .map(|w| WorkerSummaryRow {
                alias: w.alias.clone(),
                online: (now - w.last_seen) < self.offline_sec,
                last_seen: w.last_seen,
                leases: leased_by.get(w.alias.as_str()).copied().unwrap_or(0),
                buffered: w.buffered,
                idle_reason: w.idle_reason.clone(),
                gpu: w.gpu,
                gpu_busy: w.gpu_busy,
                vram_free_mb: w.vram_free_mb,
            })
            .collect();
        let payload = serde_json::json!({
            "updated_at": now,
            "workers": rows,
        });
        let tmp = self.workers_summary_path.with_extension("tmp");
        if let Ok(txt) = serde_json::to_string(&payload) {
            let _ = fs::write(&tmp, txt).and_then(|_| fs::rename(&tmp, &self.workers_summary_path));
        }
        rows
    }

    fn reap_expired_unlocked(st: &mut CoordState, now: f64) -> Vec<String> {
        let mut requeued = Vec::new();
        for (jid, job) in st.jobs.iter_mut() {
            if job.state == "leased" {
                if let Some(l) = &job.lease {
                    if l.expires_at <= now {
                        job.state = "queued".into();
                        job.lease = None;
                        job.updated_at = now;
                        requeued.push(jid.clone());
                    }
                }
            }
        }
        requeued
    }

    pub fn enqueue_job(
        &self,
        job_id: &str,
        shard_id: &str,
        pin: InputPin,
        spec: JobSpec,
        now: Option<f64>,
    ) -> Result<Job, String> {
        if let Some(ref bk) = spec.batch_kind {
            if GpuBatchKind::from_name(bk).is_none() {
                return Err(format!("unsupported gpu batch_kind: {bk}"));
            }
        }
        let t = now.unwrap_or_else(now_secs);
        self.with_locked_state(|st| {
            let job = Job {
                job_id: job_id.to_string(),
                shard_id: shard_id.to_string(),
                pin,
                req_cpu: spec.req_cpu,
                req_mem_mb: spec.req_mem_mb,
                req_gpu: spec.req_gpu,
                req_vram_mb: spec.req_vram_mb,
                batch_kind: spec.batch_kind,
                coordinator_only: spec.coordinator_only,
                payload: spec.payload,
                state: "queued".into(),
                lease: None,
                result_sha: None,
                alt_shas: vec![],
                attempts: 0,
                created_at: t,
                updated_at: t,
            };
            st.jobs.insert(job_id.to_string(), job.clone());
            job
        })
    }

    pub fn reap_expired(&self, now: Option<f64>) -> Result<Vec<String>, String> {
        let t = now.unwrap_or_else(now_secs);
        self.with_locked_state(|st| {
            let r = Self::reap_expired_unlocked(st, t);
            self.write_worker_summary_unlocked(st, t);
            r
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn report_worker(
        &self,
        alias: &str,
        cpu: f64,
        mem_mb: u64,
        gpu: bool,
        pin: Option<InputPin>,
        idle_reason: &str,
        buffered: usize,
        now: Option<f64>,
    ) -> Result<(), String> {
        let tel = if gpu {
            GpuWorkerTelemetry::idle_gpu(u64::MAX)
        } else {
            GpuWorkerTelemetry::cpu_only()
        };
        self.report_worker_with_gpu(alias, cpu, mem_mb, tel, pin, idle_reason, buffered, now)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn report_worker_with_gpu(
        &self,
        alias: &str,
        cpu: f64,
        mem_mb: u64,
        gpu_telemetry: GpuWorkerTelemetry,
        pin: Option<InputPin>,
        idle_reason: &str,
        buffered: usize,
        now: Option<f64>,
    ) -> Result<(), String> {
        let t = now.unwrap_or_else(now_secs);
        self.with_locked_state(|st| {
            st.workers.insert(
                alias.to_string(),
                WorkerInfo {
                    alias: alias.to_string(),
                    cpu,
                    mem_mb,
                    gpu: gpu_telemetry.gpu,
                    gpu_busy: gpu_telemetry.gpu_busy,
                    vram_free_mb: gpu_telemetry.vram_free_mb,
                    pin,
                    idle_reason: idle_reason.to_string(),
                    buffered,
                    last_seen: t,
                },
            );
            self.write_worker_summary_unlocked(st, t);
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn request_lease(
        &self,
        alias: &str,
        worker_pin: &InputPin,
        cpu: f64,
        mem_mb: u64,
        gpu: bool,
        buffered: usize,
        now: Option<f64>,
    ) -> Result<LeaseResponse, String> {
        let tel = if gpu {
            GpuWorkerTelemetry::idle_gpu(u64::MAX)
        } else {
            GpuWorkerTelemetry::cpu_only()
        };
        self.request_lease_with_gpu(alias, worker_pin, cpu, mem_mb, tel, buffered, now)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn request_lease_with_gpu(
        &self,
        alias: &str,
        worker_pin: &InputPin,
        cpu: f64,
        mem_mb: u64,
        gpu_telemetry: GpuWorkerTelemetry,
        buffered: usize,
        now: Option<f64>,
    ) -> Result<LeaseResponse, String> {
        let t = now.unwrap_or_else(now_secs);
        let fresh_token = gen_token()?;
        self.with_locked_state(|st| {
            Self::reap_expired_unlocked(st, t);
            let idle_note = if gpu_telemetry.gpu && gpu_telemetry.gpu_busy {
                "GPU 슬롯 사용 중".to_string()
            } else {
                String::new()
            };
            st.workers.insert(
                alias.to_string(),
                WorkerInfo {
                    alias: alias.to_string(),
                    cpu,
                    mem_mb,
                    gpu: gpu_telemetry.gpu,
                    gpu_busy: gpu_telemetry.gpu_busy,
                    vram_free_mb: gpu_telemetry.vram_free_mb,
                    pin: Some(worker_pin.clone()),
                    idle_reason: idle_note,
                    buffered,
                    last_seen: t,
                },
            );

            let mut rejections = Vec::new();
            let job_ids: Vec<String> = st.jobs.keys().cloned().collect();
            for jid in job_ids {
                let job = st.jobs.get_mut(&jid).unwrap();
                if job.state != "queued" {
                    continue;
                }
                if job.coordinator_only {
                    rejections.push(Rejection { job_id: jid, reason: "coordinator_only".into(), diffs: vec![] });
                    continue;
                }
                let (ok_pin, diffs) = verify_pin(worker_pin, &job.pin);
                if !ok_pin {
                    rejections.push(Rejection {
                        job_id: jid,
                        reason: "pin_mismatch".into(),
                        diffs: diffs.into_iter().map(String::from).collect(),
                    });
                    continue;
                }
                if cpu < job.req_cpu || mem_mb < job.req_mem_mb || (job.req_gpu && !gpu_telemetry.gpu) {
                    rejections.push(Rejection { job_id: jid, reason: "insufficient_resources".into(), diffs: vec![] });
                    continue;
                }
                if job.req_gpu && gpu_telemetry.gpu_busy {
                    rejections.push(Rejection { job_id: jid, reason: "gpu_busy".into(), diffs: vec![] });
                    continue;
                }
                if job.req_gpu && job.req_vram_mb > 0 && gpu_telemetry.vram_free_mb < job.req_vram_mb {
                    rejections.push(Rejection { job_id: jid, reason: "insufficient_vram".into(), diffs: vec![] });
                    continue;
                }

                let lease = Lease {
                    worker: alias.to_string(),
                    token: fresh_token,
                    leased_at: t,
                    last_heartbeat: t,
                    expires_at: t + self.lease_ttl,
                };
                job.state = "leased".into();
                job.lease = Some(lease.clone());
                job.attempts += 1;
                job.updated_at = t;
                let job_cloned = job.clone();
                self.write_worker_summary_unlocked(st, t);
                return LeaseResponse { ok: true, job: Some(job_cloned), lease: Some(lease), rejections: vec![] };
            }

            self.write_worker_summary_unlocked(st, t);
            LeaseResponse { ok: false, job: None, lease: None, rejections }
        })
    }

    pub fn heartbeat(
        &self,
        job_id: &str,
        token: &str,
        buffered: usize,
        now: Option<f64>,
    ) -> Result<HeartbeatResponse, String> {
        let t = now.unwrap_or_else(now_secs);
        self.with_locked_state(|st| {
            let Some(job) = st.jobs.get_mut(job_id) else {
                return HeartbeatResponse { ok: false, expires_at: None, reason: Some("not_leased".into()) };
            };
            if job.state != "leased" {
                return HeartbeatResponse { ok: false, expires_at: None, reason: Some("not_leased".into()) };
            }
            let Some(lease) = job.lease.as_mut() else {
                return HeartbeatResponse { ok: false, expires_at: None, reason: Some("not_leased".into()) };
            };
            if token.is_empty() || !ct_eq(&lease.token, token) {
                return HeartbeatResponse { ok: false, expires_at: None, reason: Some("invalid_token".into()) };
            }
            if lease.expires_at <= t {
                job.state = "queued".into();
                job.lease = None;
                job.updated_at = t;
                self.write_worker_summary_unlocked(st, t);
                return HeartbeatResponse { ok: false, expires_at: None, reason: Some("expired".into()) };
            }
            lease.last_heartbeat = t;
            lease.expires_at = t + self.lease_ttl;
            let exp = lease.expires_at;
            let alias = lease.worker.clone();
            job.updated_at = t;
            if let Some(w) = st.workers.get_mut(&alias) {
                w.last_seen = t;
                w.buffered = buffered;
            }
            self.write_worker_summary_unlocked(st, t);
            HeartbeatResponse { ok: true, expires_at: Some(exp), reason: None }
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn submit_result(
        &self,
        job_id: &str,
        worker_alias: &str,
        token: &str,
        worker_pin: &InputPin,
        data: &[u8],
        expected_sha256: &str,
        now: Option<f64>,
    ) -> Result<PutResponse, String> {
        let t = now.unwrap_or_else(now_secs);
        self.with_locked_state(|st| {
            let reject = |reason: &str| PutResponse {
                ok: false,
                status: "rejected".into(),
                sha256: None,
                shas: vec![],
                reason: Some(reason.into()),
            };
            let Some(job) = st.jobs.get_mut(job_id) else {
                return reject("unknown_job");
            };
            if job.state == "done" || job.state == "determinism_failed" {
                return reject("already_finished");
            }
            if token.is_empty() {
                return reject("missing_token");
            }
            if job.state != "leased" {
                return reject("not_leased");
            }
            let Some(lease) = job.lease.as_ref() else {
                return reject("not_leased");
            };
            if lease.worker != worker_alias || !ct_eq(&lease.token, token) {
                return reject("invalid_token");
            }
            if lease.expires_at <= t {
                job.state = "queued".into();
                job.lease = None;
                job.updated_at = t;
                self.write_worker_summary_unlocked(st, t);
                return reject("lease_expired");
            }
            let (ok_pin, diffs) = verify_pin(worker_pin, &job.pin);
            if !ok_pin {
                return reject(&format!("pin_mismatch: {}", diffs.join(",")));
            }
            let res = self.store.put_result(&job.shard_id, data, expected_sha256, worker_alias);
            if res.status == "rejected" {
                return res;
            }
            if res.status == "determinism_failed" {
                job.state = "determinism_failed".into();
                job.alt_shas = res.shas.clone();
            } else {
                job.state = "done".into();
                job.result_sha = Some(expected_sha256.to_string());
                job.alt_shas = res.shas.clone();
            }
            job.lease = None;
            job.updated_at = t;
            if let Some(w) = st.workers.get_mut(worker_alias) {
                w.last_seen = t;
            }
            self.write_worker_summary_unlocked(st, t);
            res
        })
    }

    pub fn get_job(&self, job_id: &str) -> Result<Option<Job>, String> {
        self.with_locked_state(|st| st.jobs.get(job_id).cloned())
    }

    /// 반환된 원격 GPU 배치가 호스트 1% 무작위 CPU 표본 결정성 감사에서 불일치할 때 작업을
    /// `determinism_failed` 로 격리한다 (`#456` Track `GPU-E`).
    pub fn mark_determinism_failed(
        &self,
        job_id: &str,
        now: Option<f64>,
    ) -> Result<bool, String> {
        let t = now.unwrap_or_else(now_secs);
        self.with_locked_state(|st| {
            let Some(job) = st.jobs.get_mut(job_id) else {
                return false;
            };
            job.state = "determinism_failed".into();
            job.lease = None;
            job.updated_at = t;
            self.write_worker_summary_unlocked(st, t);
            true
        })
    }

    pub fn worker_summary(&self, now: Option<f64>) -> Result<Vec<WorkerSummaryRow>, String> {
        let t = now.unwrap_or_else(now_secs);
        self.with_locked_state(|st| {
            Self::reap_expired_unlocked(st, t);
            self.write_worker_summary_unlocked(st, t)
        })
    }
}

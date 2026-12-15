//! 원격 GPU 워커 압축 이진 배치 프레임(`gpu_earley_batch`, `gpu_cyk_batch`, `gpu_norm_sat_batch`),
//! 유휴 GPU 텔레메트리 및 반환 배치 1% 무작위 CPU 결정성 표본 감사기 (`#456` Track `GPU-E`).

use crate::cas::{sha256_hex, verify_archive_bytes};
use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Cursor, Read};

/// 무작위 표본 감사 기본 비율: 100 bps = 1.0% (`item_count >= 1` 이면 최소 1건 항상 감사).
pub const DEFAULT_AUDIT_SAMPLE_BPS: u32 = 100;
/// 단일 GPU 배치 페이로드 최대 풀린 바이트 상한 (64 MiB).
pub const MAX_GPU_BATCH_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GpuBatchKind {
    #[serde(rename = "gpu_earley_batch")]
    GpuEarleyBatch,
    #[serde(rename = "gpu_cyk_batch")]
    GpuCykBatch,
    #[serde(rename = "gpu_norm_sat_batch")]
    GpuNormSatBatch,
}

impl GpuBatchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GpuEarleyBatch => "gpu_earley_batch",
            Self::GpuCykBatch => "gpu_cyk_batch",
            Self::GpuNormSatBatch => "gpu_norm_sat_batch",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "gpu_earley_batch" => Some(Self::GpuEarleyBatch),
            "gpu_cyk_batch" => Some(Self::GpuCykBatch),
            "gpu_norm_sat_batch" => Some(Self::GpuNormSatBatch),
            _ => None,
        }
    }
}

/// 공유 GPU 워커의 현재 슬롯 점유 및 가용 VRAM 상태.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuWorkerTelemetry {
    pub gpu: bool,
    pub gpu_busy: bool,
    pub vram_free_mb: u64,
}

impl GpuWorkerTelemetry {
    pub fn cpu_only() -> Self {
        Self {
            gpu: false,
            gpu_busy: false,
            vram_free_mb: 0,
        }
    }

    pub fn idle_gpu(vram_free_mb: u64) -> Self {
        Self {
            gpu: true,
            gpu_busy: false,
            vram_free_mb,
        }
    }

    pub fn busy_gpu(vram_free_mb: u64) -> Self {
        Self {
            gpu: true,
            gpu_busy: true,
            vram_free_mb,
        }
    }

    /// `nvidia-smi --query-gpu=utilization.gpu,memory.free --format=csv,noheader,nounits` 출력을 파싱한다.
    /// 유휴 판정 기준: `utilization.gpu < busy_threshold_pct` (기본 권장 15%).
    pub fn parse_nvidia_smi_csv(text: &str, busy_threshold_pct: u64) -> Option<Self> {
        let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
        let (u_raw, m_raw) = line.split_once(',')?;
        let util_pct: u64 = u_raw.trim().parse().ok()?;
        let vram_free_mb: u64 = m_raw.trim().parse().ok()?;
        Some(Self {
            gpu: true,
            gpu_busy: util_pct >= busy_threshold_pct,
            vram_free_mb,
        })
    }

    /// AMD ROCm Linux sysfs(`mem_info_vram_total`, `mem_info_vram_used`, `gpu_busy_percent`) 값을 파싱한다.
    pub fn from_rocm_sysfs_values(
        vram_total_bytes: u64,
        vram_used_bytes: u64,
        gpu_busy_pct: u64,
        busy_threshold_pct: u64,
    ) -> Option<Self> {
        if vram_total_bytes == 0 {
            return None;
        }
        let free_bytes = vram_total_bytes.saturating_sub(vram_used_bytes);
        Some(Self {
            gpu: true,
            gpu_busy: gpu_busy_pct >= busy_threshold_pct,
            vram_free_mb: free_bytes / (1024 * 1024),
        })
    }

    /// 로컬 호스트의 NVIDIA CUDA(`nvidia-smi`) 또는 AMD ROCm(Linux `/sys/class/drm` sysfs) 상태를 자동 탐지한다.
    pub fn probe_local(busy_threshold_pct: u64) -> Self {
        if let Ok(out) = std::process::Command::new("nvidia-smi")
            .args([
                "--query-gpu=utilization.gpu,memory.free",
                "--format=csv,noheader,nounits",
            ])
            .output()
        {
            if out.status.success() {
                if let Some(t) = Self::parse_nvidia_smi_csv(
                    &String::from_utf8_lossy(&out.stdout),
                    busy_threshold_pct,
                ) {
                    return t;
                }
            }
        }

        if let Ok(rd) = fs::read_dir("/sys/class/drm") {
            let mut cards: Vec<_> = rd.flatten().map(|e| e.path()).collect();
            cards.sort();
            for card in cards {
                let name = card.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if !name.starts_with("card") || name.contains('-') {
                    continue;
                }
                let dev = card.join("device");
                let Ok(tot_s) = fs::read_to_string(dev.join("mem_info_vram_total")) else {
                    continue;
                };
                let Ok(used_s) = fs::read_to_string(dev.join("mem_info_vram_used")) else {
                    continue;
                };
                let busy_pct: u64 = fs::read_to_string(dev.join("gpu_busy_percent"))
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                if let (Ok(tot), Ok(used)) = (tot_s.trim().parse(), used_s.trim().parse()) {
                    if let Some(t) =
                        Self::from_rocm_sysfs_values(tot, used, busy_pct, busy_threshold_pct)
                    {
                        return t;
                    }
                }
            }
        }

        Self::cpu_only()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuBatchMeta {
    pub kind: GpuBatchKind,
    pub item_count: u32,
    pub payload_bytes: usize,
    pub payload_sha256: String,
}

fn append_tar_regular(
    tar: &mut tar::Builder<flate2::write::GzEncoder<&mut Vec<u8>>>,
    path: &str,
    data: &[u8],
) -> Result<(), String> {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mtime(0);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Regular);
    header.set_cksum();
    tar.append_data(&mut header, path, Cursor::new(data))
        .map_err(|e| e.to_string())
}

/// 이진 배치 페이로드(`KEB1`/`KER1`/`KNS1`/`KNR1` 등)를 CAS 및 `#433` 아카이브 상한 검증과 호환되는
/// 결정적 `tar.gz` 바이트와 SHA-256 해시로 패키징한다.
pub fn pack_gpu_batch_archive(
    kind: GpuBatchKind,
    item_count: u32,
    payload: &[u8],
) -> Result<(Vec<u8>, String), String> {
    if payload.len() > MAX_GPU_BATCH_PAYLOAD_BYTES {
        return Err(format!(
            "gpu batch payload exceeds limit: {} > {MAX_GPU_BATCH_PAYLOAD_BYTES}",
            payload.len()
        ));
    }
    let meta = GpuBatchMeta {
        kind,
        item_count,
        payload_bytes: payload.len(),
        payload_sha256: sha256_hex(payload),
    };
    let meta_bytes = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;

    let mut raw = Vec::new();
    {
        let gz = GzBuilder::new()
            .mtime(0)
            .write(&mut raw, Compression::default());
        let mut tar = tar::Builder::new(gz);
        // 정렬된 멤버 순서: batch_meta.json -> payload.bin
        append_tar_regular(&mut tar, "batch_meta.json", &meta_bytes)?;
        append_tar_regular(&mut tar, "payload.bin", payload)?;
        let gz = tar.into_inner().map_err(|e| e.to_string())?;
        gz.finish().map_err(|e| e.to_string())?;
    }
    let sha = sha256_hex(&raw);
    Ok((raw, sha))
}

/// 원격 워커가 반환한 압축 배치 아카이브의 `#433` 무결성·크기 상한·내부 페이로드 SHA-256 을 모두 검증하고 복원한다.
pub fn unpack_gpu_batch_archive(
    archive_bytes: &[u8],
    expected_archive_sha256: &str,
) -> Result<(GpuBatchMeta, Vec<u8>), String> {
    let (ok, reason) = verify_archive_bytes(archive_bytes, expected_archive_sha256);
    if !ok {
        return Err(reason);
    }
    let gz = GzDecoder::new(Cursor::new(archive_bytes));
    let mut ar = tar::Archive::new(gz);
    let mut meta_opt: Option<GpuBatchMeta> = None;
    let mut payload_opt: Option<Vec<u8>> = None;

    let entries = ar.entries().map_err(|e| format!("corrupt archive: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("corrupt archive: {e}"))?;
        let et = entry.header().entry_type();
        if matches!(
            et,
            tar::EntryType::GNULongName
                | tar::EntryType::GNULongLink
                | tar::EntryType::XHeader
                | tar::EntryType::XGlobalHeader
        ) {
            continue;
        }
        if et != tar::EntryType::Regular {
            return Err(format!("unexpected non-regular entry in gpu batch: {et:?}"));
        }
        let path = entry
            .path()
            .map_err(|e| format!("corrupt path: {e}"))?
            .to_string_lossy()
            .into_owned();
        match path.as_str() {
            "batch_meta.json" => {
                if meta_opt.is_some() {
                    return Err("duplicate batch_meta.json in gpu batch archive".into());
                }
                let mut buf = Vec::new();
                entry
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("read batch_meta.json: {e}"))?;
                let parsed: GpuBatchMeta = serde_json::from_slice(&buf)
                    .map_err(|e| format!("invalid batch_meta.json: {e}"))?;
                meta_opt = Some(parsed);
            }
            "payload.bin" => {
                if payload_opt.is_some() {
                    return Err("duplicate payload.bin in gpu batch archive".into());
                }
                let sz = entry.header().size().unwrap_or(0) as usize;
                if sz > MAX_GPU_BATCH_PAYLOAD_BYTES {
                    return Err(format!(
                        "payload.bin exceeds max gpu batch bytes: {sz} > {MAX_GPU_BATCH_PAYLOAD_BYTES}"
                    ));
                }
                let mut buf = Vec::with_capacity(sz);
                entry
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("read payload.bin: {e}"))?;
                payload_opt = Some(buf);
            }
            other => {
                return Err(format!("unexpected archive member in gpu batch: {other}"));
            }
        }
    }

    let meta = meta_opt.ok_or_else(|| "missing batch_meta.json".to_string())?;
    let payload = payload_opt.ok_or_else(|| "missing payload.bin".to_string())?;
    if payload.len() != meta.payload_bytes {
        return Err(format!(
            "payload size mismatch: expected={} actual={}",
            meta.payload_bytes,
            payload.len()
        ));
    }
    let actual_payload_sha = sha256_hex(&payload);
    if actual_payload_sha != meta.payload_sha256 {
        return Err(format!(
            "payload sha256 mismatch: expected={} actual={actual_payload_sha}",
            meta.payload_sha256
        ));
    }
    Ok((meta, payload))
}

fn random_audit_seed() -> Result<u64, String> {
    use std::sync::{Mutex, OnceLock};
    static URANDOM: OnceLock<Mutex<fs::File>> = OnceLock::new();
    let mut buf = [0u8; 8];
    if let Some(lock) = URANDOM.get() {
        let mut f = lock
            .lock()
            .map_err(|_| "urandom mutex poisoned".to_string())?;
        f.read_exact(&mut buf)
            .map_err(|e| format!("read /dev/urandom for audit seed failed: {e}"))?;
    } else {
        let mut f = fs::File::open("/dev/urandom")
            .map_err(|e| format!("open /dev/urandom for audit seed failed: {e}"))?;
        f.read_exact(&mut buf)
            .map_err(|e| format!("read /dev/urandom for audit seed failed: {e}"))?;
        let _ = URANDOM.set(Mutex::new(f));
    }
    Ok(u64::from_le_bytes(buf))
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn uniform_below(state: &mut u64, bound: usize) -> usize {
    let b = bound as u64;
    let threshold = b.wrapping_neg() % b;
    loop {
        let r = splitmix64(state);
        if r >= threshold {
            return (r % b) as usize;
        }
    }
}

/// 모듈로 편향 없는 희소(sparse) 부분 Fisher-Yates 추출(`O(k)` 메모리)로
/// `0..item_count` 중 `ceil(item_count * sample_bps / 10000).max(1)` 개의 고유 감사 인덱스를 오름차순으로 선택한다.
pub fn select_audit_indices(item_count: usize, sample_bps: u32, seed: u64) -> Vec<usize> {
    if item_count == 0 || sample_bps == 0 {
        return Vec::new();
    }
    let bps = sample_bps.min(10_000) as u128;
    let target = (((item_count as u128) * bps + 9_999) / 10_000) as usize;
    let k = target.clamp(1, item_count);

    let mut swapped: std::collections::HashMap<usize, usize> =
        std::collections::HashMap::with_capacity(k * 2);
    let mut chosen = Vec::with_capacity(k);
    let mut rng = seed;
    for i in 0..k {
        let j = i + uniform_below(&mut rng, item_count - i);
        let val_j = swapped.get(&j).copied().unwrap_or(j);
        let val_i = swapped.get(&i).copied().unwrap_or(i);
        swapped.insert(j, val_i);
        chosen.push(val_j);
    }
    chosen.sort_unstable();
    chosen
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditVerdict {
    Passed {
        checked_indices: Vec<usize>,
    },
    Failed {
        checked_indices: Vec<usize>,
        mismatched_indices: Vec<usize>,
    },
}

impl AuditVerdict {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Passed { .. })
    }

    pub fn checked_count(&self) -> usize {
        match self {
            Self::Passed { checked_indices } | Self::Failed { checked_indices, .. } => {
                checked_indices.len()
            }
        }
    }
}

/// 반환된 원격 GPU 배치에서 무작위 표본(기본 1%)을 뽑아 호스트 CPU 재실행 클로저(`verify_item_cpu`)와 대조한다.
pub fn audit_gpu_batch_items(
    item_count: usize,
    sample_bps: u32,
    seed_override: Option<u64>,
    mut verify_item_cpu: impl FnMut(usize) -> bool,
) -> Result<AuditVerdict, String> {
    let seed = match seed_override {
        Some(s) => s,
        None => random_audit_seed()?,
    };
    let checked_indices = select_audit_indices(item_count, sample_bps, seed);
    let mut mismatched_indices = Vec::new();
    for &idx in &checked_indices {
        if !verify_item_cpu(idx) {
            mismatched_indices.push(idx);
        }
    }
    if mismatched_indices.is_empty() {
        Ok(AuditVerdict::Passed { checked_indices })
    } else {
        Ok(AuditVerdict::Failed {
            checked_indices,
            mismatched_indices,
        })
    }
}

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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct GpuWorkerTelemetry {
    pub gpu: bool,
    pub gpu_busy: bool,
    pub vram_free_mb: u64,
    /// `vram_free_mb`가 실제로 측정된 값인지 여부. 어댑터 이름·사용률만 알고
    /// 여유 VRAM을 읽지 못한 프로브는 `false`이며, 이때 `vram_free_mb`는
    /// 측정값이 아니라 보수적인 하한 `0`이다(#741). 역직렬화 정규화는
    /// 아래 `Deserialize` 구현을 본다.
    pub vram_known: bool,
}

impl<'de> Deserialize<'de> for GpuWorkerTelemetry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Raw {
            gpu: bool,
            gpu_busy: bool,
            vram_free_mb: u64,
            // 옛 JSON에는 이 키가 없다. 명시된 `false`와 키 부재를 가른다.
            #[serde(default)]
            vram_known: Option<bool>,
        }
        let raw = Raw::deserialize(deserializer)?;
        let (vram_free_mb, vram_known) = normalize_vram(raw.vram_free_mb, raw.vram_known);
        Ok(Self {
            gpu: raw.gpu,
            gpu_busy: raw.gpu_busy,
            vram_free_mb,
            vram_known,
        })
    }
}

/// "미상이면 하한 0" 불변식을 역직렬화에서 강제한다.
/// - 명시된 `true`: 측정값 그대로.
/// - 명시된 `false`: 양수가 실려 있어도 미상이므로 하한 0으로 내린다.
/// - 키 부재(옛 워커·옛 상태 파일): 양수는 옛 프로브가 실제로 측정한
///   값이라 측정값으로 인정해 롤링 업그레이드 중에도 거부되지 않게 하고,
///   0은 측정된 0과 미상을 가를 수 없어 보수적으로 미상으로 본다.
pub(crate) fn normalize_vram(vram_free_mb: u64, vram_known: Option<bool>) -> (u64, bool) {
    match vram_known {
        Some(true) => (vram_free_mb, true),
        Some(false) => (0, false),
        None if vram_free_mb > 0 => (vram_free_mb, true),
        None => (0, false),
    }
}

/// 백엔드(`cuda` / `rocm` / `vulkan` / `wgpu` / `cpu`) 및 GPU 모델명을 포함한 상세 로컬 프로브 결과.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalGpuProbe {
    pub telemetry: GpuWorkerTelemetry,
    pub gpu_name: Option<String>,
    pub gpu_backend: String,
}

impl Default for LocalGpuProbe {
    fn default() -> Self {
        Self::cpu_only()
    }
}

impl LocalGpuProbe {
    pub fn cpu_only() -> Self {
        Self {
            telemetry: GpuWorkerTelemetry::cpu_only(),
            gpu_name: None,
            gpu_backend: "cpu".to_string(),
        }
    }
}

fn json_val_as_u64(v: &serde_json::Value) -> Option<u64> {
    if let Some(n) = v.as_u64() {
        return Some(n);
    }
    if let Some(f) = v.as_f64() {
        if f >= 0.0 {
            return Some(f.round() as u64);
        }
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim().trim_end_matches('%').trim();
        if let Ok(n) = trimmed.parse::<u64>() {
            return Some(n);
        }
        if let Ok(f) = trimmed.parse::<f64>() {
            if f >= 0.0 {
                return Some(f.round() as u64);
            }
        }
    }
    None
}

impl GpuWorkerTelemetry {
    pub fn cpu_only() -> Self {
        Self {
            gpu: false,
            gpu_busy: false,
            vram_free_mb: 0,
            vram_known: false,
        }
    }

    pub fn idle_gpu(vram_free_mb: u64) -> Self {
        Self {
            gpu: true,
            gpu_busy: false,
            vram_free_mb,
            vram_known: true,
        }
    }

    pub fn busy_gpu(vram_free_mb: u64) -> Self {
        Self {
            gpu: true,
            gpu_busy: true,
            vram_free_mb,
            vram_known: true,
        }
    }

    /// GPU 존재는 확인됐지만 여유 VRAM을 읽지 못한 상태. `vram_free_mb`는
    /// 측정값 `0`이 아니라 미상을 나타내는 하한 `0`이다.
    pub fn unknown_vram_gpu(gpu_busy: bool) -> Self {
        Self {
            gpu: true,
            gpu_busy,
            vram_free_mb: 0,
            vram_known: false,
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
            vram_known: true,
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
            vram_known: true,
        })
    }

    /// `nvidia-smi --query-gpu=name,memory.free,utilization.gpu --format=csv,noheader,nounits` 출력을 파싱한다.
    pub fn parse_nvidia_smi_detailed_csv(text: &str, busy_threshold_pct: u64) -> Option<LocalGpuProbe> {
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.rsplitn(3, ',').collect();
            if parts.len() != 3 {
                continue;
            }
            let util_pct: u64 = match parts[0].trim().parse() {
                Ok(v) => v,
                Err(_) => continue,
            };
            let vram_free_mb: u64 = match parts[1].trim().parse() {
                Ok(v) => v,
                Err(_) => continue,
            };
            let name = parts[2].trim();
            let gpu_name = if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            };
            return Some(LocalGpuProbe {
                telemetry: Self {
                    gpu: true,
                    gpu_busy: util_pct >= busy_threshold_pct,
                    vram_free_mb,
                    vram_known: true,
                },
                gpu_name,
                gpu_backend: "cuda".to_string(),
            });
        }
        None
    }

    /// `rocm-smi --showproductname --showmeminfo vram --showuse --json` JSON 출력을 파싱한다.
    pub fn parse_rocm_smi_json(text: &str, busy_threshold_pct: u64) -> Option<LocalGpuProbe> {
        let val: serde_json::Value = serde_json::from_str(text).ok()?;
        let obj = val.as_object()?;
        for (card_key, card_val) in obj {
            if !card_key.to_ascii_lowercase().starts_with("card") {
                continue;
            }
            let Some(map) = card_val.as_object() else {
                continue;
            };
            let total_bytes = map
                .get("VRAM Total Memory (B)")
                .and_then(json_val_as_u64)
                .unwrap_or(0);
            let used_bytes = map
                .get("VRAM Total Used Memory (B)")
                .and_then(json_val_as_u64);
            // 총량만 있고 사용량이 없으면 여유는 측정된 값이 아니다.
            // 사용량을 0으로 간주해 총량 전체를 여유로 보고하지 않는다.
            let (vram_free_mb, vram_known) = if total_bytes > 0 {
                match used_bytes {
                    Some(used) => (total_bytes.saturating_sub(used) / (1024 * 1024), true),
                    None => (0, false),
                }
            } else if let Some(tot) = map.get("VRAM Total Memory (MB)").and_then(json_val_as_u64) {
                match map
                    .get("VRAM Total Used Memory (MB)")
                    .and_then(json_val_as_u64)
                {
                    Some(used) => (tot.saturating_sub(used), true),
                    None => (0, false),
                }
            } else {
                // 이름·사용률만 있고 메모리 항목이 없으면 미상이다. 측정된 0과 섞지 않는다.
                (0, false)
            };
            if total_bytes == 0 && vram_free_mb == 0 && !map.contains_key("GPU use (%)") {
                continue;
            }
            let util_pct = map
                .get("GPU use (%)")
                .and_then(json_val_as_u64)
                .unwrap_or(0);
            let gpu_name = ["Card Series", "Card Model", "Product Name", "Market Name"]
                .iter()
                .find_map(|k| {
                    map.get(*k)
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("N/A"))
                        .map(str::to_string)
                });
            return Some(LocalGpuProbe {
                telemetry: Self {
                    gpu: true,
                    gpu_busy: util_pct >= busy_threshold_pct,
                    vram_free_mb,
                    vram_known,
                },
                gpu_name,
                gpu_backend: "rocm".to_string(),
            });
        }
        None
    }

    /// `amd-smi` JSON 출력(`amd-smi metric --mem-usage --usage --json` 또는 `amd-smi list --json`)을 파싱한다.
    pub fn parse_amd_smi_json(text: &str, busy_threshold_pct: u64) -> Option<LocalGpuProbe> {
        let val: serde_json::Value = serde_json::from_str(text).ok()?;
        let items: Vec<&serde_json::Value> = if let Some(arr) = val.as_array() {
            arr.iter().collect()
        } else if let Some(arr) = val.get("gpu_data").and_then(|v| v.as_array()) {
            arr.iter().collect()
        } else {
            vec![&val]
        };
        for item in items {
            let Some(map) = item.as_object() else {
                continue;
            };
            let gpu_name = map
                .get("asic")
                .and_then(|a| a.get("market_name").or_else(|| a.get("asic_name")))
                .or_else(|| map.get("market_name"))
                .or_else(|| map.get("product_name"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let util_pct = map
                .get("usage")
                .and_then(|u| {
                    u.get("gfx_activity")
                        .and_then(|g| g.get("value").or(Some(g)))
                        .or_else(|| u.get("gfx_activity_pct"))
                })
                .and_then(json_val_as_u64)
                .unwrap_or(0);
            let (vram_free_mb, vram_known) = if let Some(mem) = map.get("mem_usage") {
                if let Some(free) = mem
                    .get("free_vram")
                    .and_then(|f| f.get("value").or(Some(f)))
                    .and_then(json_val_as_u64)
                {
                    (free, true)
                } else if let Some(tot) = mem
                    .get("total_vram")
                    .and_then(|f| f.get("value").or(Some(f)))
                    .and_then(json_val_as_u64)
                {
                    // 총량만 있고 사용량이 없으면 여유 미상이다(총량 전체를
                    // 여유로 보고하지 않는다).
                    match mem
                        .get("used_vram")
                        .and_then(|f| f.get("value").or(Some(f)))
                        .and_then(json_val_as_u64)
                    {
                        Some(used) => (tot.saturating_sub(used), true),
                        None => (0, false),
                    }
                } else {
                    (0, false)
                }
            } else {
                // 이름만 있고 mem_usage가 없으면 미상이다.
                (0, false)
            };
            if gpu_name.is_none() && vram_free_mb == 0 {
                continue;
            }
            return Some(LocalGpuProbe {
                telemetry: Self {
                    gpu: true,
                    gpu_busy: util_pct >= busy_threshold_pct,
                    vram_free_mb,
                    vram_known,
                },
                gpu_name,
                gpu_backend: "rocm".to_string(),
            });
        }
        None
    }

    /// `vulkaninfo --summary` (또는 `vulkaninfo` 텍스트/JSON) 출력을 파싱한다.
    pub fn parse_vulkaninfo_summary(text: &str) -> Option<LocalGpuProbe> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('{') {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                let props = val
                    .get("VkPhysicalDeviceProperties")
                    .or_else(|| val.get("properties"))
                    .unwrap_or(&val);
                let dev_type = props.get("deviceType");
                let is_cpu = match dev_type {
                    Some(v) if v.as_u64() == Some(4) => true,
                    Some(v) => v
                        .as_str()
                        .map(|s| s.to_ascii_uppercase().contains("CPU"))
                        .unwrap_or(false),
                    None => false,
                };
                if !is_cpu {
                    if let Some(name) = props
                        .get("deviceName")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        // 힙 `size`는 장치 로컬 메모리 용량이지 여유 VRAM이
                        // 아니다. 용량을 여유로 보고하면 측정값으로 오인되므로
                        // 미상(하한 0)으로 두고, 실제 여유는 폴백 백엔드가
                        // 채우게 한다(#741).
                        return Some(LocalGpuProbe {
                            telemetry: Self {
                                gpu: true,
                                gpu_busy: false,
                                vram_free_mb: 0,
                                vram_known: false,
                            },
                            gpu_name: Some(name.to_string()),
                            gpu_backend: "vulkan".to_string(),
                        });
                    }
                }
            }
        }

        #[derive(Default)]
        struct VkDev {
            name: Option<String>,
            score: i32,
            is_cpu: bool,
            vram_mb: u64,
            vram_known: bool,
        }

        let mut devices: Vec<VkDev> = Vec::new();
        let mut cur = VkDev::default();
        let mut saw_field = false;

        let flush = |devices: &mut Vec<VkDev>, cur: &mut VkDev, saw_field: &mut bool| {
            if *saw_field {
                devices.push(std::mem::take(cur));
                *saw_field = false;
            }
        };

        for raw in trimmed.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with("GPU") && line.ends_with(':') {
                flush(&mut devices, &mut cur, &mut saw_field);
                continue;
            }
            if let Some((k_raw, v_raw)) = line.split_once('=') {
                let key = k_raw.trim();
                let val = v_raw.trim();
                if key == "deviceType" {
                    saw_field = true;
                    let upper = val.to_ascii_uppercase();
                    if upper.contains("DISCRETE_GPU") || val == "2" {
                        cur.score = 100;
                    } else if upper.contains("INTEGRATED_GPU") || val == "1" {
                        cur.score = 40;
                    } else if upper.contains("VIRTUAL_GPU") || val == "3" {
                        cur.score = 20;
                    } else if upper.contains("CPU") || val == "4" {
                        cur.is_cpu = true;
                        cur.score = -100;
                    } else {
                        cur.score = 10;
                    }
                } else if key == "deviceName" && !val.is_empty() {
                    saw_field = true;
                    let lower = val.to_ascii_lowercase();
                    if lower.contains("llvmpipe") || lower.contains("swiftshader") {
                        cur.is_cpu = true;
                        cur.score = -100;
                    }
                    cur.name = Some(val.to_string());
                } else if key == "size" && cur.vram_mb == 0 {
                    if let Some(bytes_str) = val.split_whitespace().next() {
                        if let Ok(bytes) = bytes_str.parse::<u64>() {
                            if bytes >= 64 * 1024 * 1024 {
                                // 힙 크기는 용량이라 장치 선택 순위에만 쓴다.
                                // 여유 VRAM 측정값이 아니므로 vram_known은
                                // 세우지 않는다.
                                cur.vram_mb = bytes / (1024 * 1024);
                            }
                        }
                    }
                }
            }
        }
        flush(&mut devices, &mut cur, &mut saw_field);

        devices
            .into_iter()
            .filter(|d| !d.is_cpu && d.name.is_some())
            .max_by_key(|d| (d.score, d.vram_mb))
            .map(|d| LocalGpuProbe {
                telemetry: Self {
                    gpu: true,
                    gpu_busy: false,
                    // 힙 용량(d.vram_mb)은 여유가 아니므로 미상 하한 0이다.
                    vram_free_mb: 0,
                    vram_known: d.vram_known,
                },
                gpu_name: d.name,
                gpu_backend: "vulkan".to_string(),
            })
    }

    fn probe_drm_sysfs(busy_threshold_pct: u64, vendor_filter: Option<&str>) -> Option<LocalGpuProbe> {
        let rd = fs::read_dir("/sys/class/drm").ok()?;
        let mut cards: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        cards.sort();
        for card in cards {
            let name = card.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }
            let dev = card.join("device");
            let vendor = fs::read_to_string(dev.join("vendor"))
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if let Some(vf) = vendor_filter {
                if vendor != vf {
                    continue;
                }
            }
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
                    let backend = if vendor == "0x1002" {
                        "rocm"
                    } else if vendor == "0x10de" {
                        "cuda"
                    } else {
                        "wgpu"
                    };
                    let gpu_name = fs::read_to_string(dev.join("product_name"))
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .or_else(|| crate::sys::probe_os_gpu_adapter().map(|(n, _)| n));
                    return Some(LocalGpuProbe {
                        telemetry: t,
                        gpu_name,
                        gpu_backend: backend.to_string(),
                    });
                }
            }
        }
        None
    }

    fn probe_cuda_gpu(busy_threshold_pct: u64) -> Option<LocalGpuProbe> {
        if let Ok(out) = std::process::Command::new("nvidia-smi")
            .args([
                "--query-gpu=name,memory.free,utilization.gpu",
                "--format=csv,noheader,nounits",
            ])
            .output()
        {
            if out.status.success() {
                if let Some(probe) = Self::parse_nvidia_smi_detailed_csv(
                    &String::from_utf8_lossy(&out.stdout),
                    busy_threshold_pct,
                ) {
                    return Some(probe);
                }
            }
        }
        if let Some(probe) = Self::probe_drm_sysfs(busy_threshold_pct, Some("0x10de")) {
            return Some(probe);
        }
        #[cfg(windows)]
        if let Some(native) = crate::sys::probe_windows_hip_or_cuda_detailed() {
            if native.backend == "cuda" {
                let gpu_name = native
                    .name
                    .filter(|s| !s.is_empty())
                    .or_else(|| crate::sys::probe_os_gpu_adapter().map(|(n, _)| n));
                return Some(LocalGpuProbe {
                    telemetry: Self {
                        gpu: true,
                        gpu_busy: false,
                        vram_free_mb: native.free_bytes / (1024 * 1024),
                        vram_known: true,
                    },
                    gpu_name,
                    gpu_backend: "cuda".to_string(),
                });
            }
        }
        None
    }

    fn probe_rocm_gpu(busy_threshold_pct: u64) -> Option<LocalGpuProbe> {
        if let Ok(out) = std::process::Command::new("rocm-smi")
            .args(["--showproductname", "--showmeminfo", "vram", "--showuse", "--json"])
            .output()
        {
            if out.status.success() {
                if let Some(mut probe) = Self::parse_rocm_smi_json(
                    &String::from_utf8_lossy(&out.stdout),
                    busy_threshold_pct,
                ) {
                    if probe.gpu_name.is_none() {
                        probe.gpu_name = crate::sys::probe_os_gpu_adapter().map(|(n, _)| n);
                    }
                    return Some(probe);
                }
            }
        }
        if let Ok(out) = std::process::Command::new("amd-smi")
            .args(["metric", "--mem-usage", "--usage", "--json"])
            .output()
        {
            if out.status.success() {
                if let Some(mut probe) = Self::parse_amd_smi_json(
                    &String::from_utf8_lossy(&out.stdout),
                    busy_threshold_pct,
                ) {
                    if probe.gpu_name.is_none() {
                        probe.gpu_name = crate::sys::probe_os_gpu_adapter().map(|(n, _)| n);
                    }
                    return Some(probe);
                }
            }
        }
        if let Some(probe) = Self::probe_drm_sysfs(busy_threshold_pct, Some("0x1002")) {
            return Some(probe);
        }
        #[cfg(windows)]
        if let Some(native) = crate::sys::probe_windows_hip_or_cuda_detailed() {
            if native.backend == "rocm" {
                let mut gpu_name = native.name.filter(|s| !s.is_empty() && !s.starts_with("gfx"));
                if gpu_name.is_none() {
                    gpu_name = crate::sys::probe_os_gpu_adapter().map(|(n, _)| n);
                }
                return Some(LocalGpuProbe {
                    telemetry: Self {
                        gpu: true,
                        gpu_busy: false,
                        vram_free_mb: native.free_bytes / (1024 * 1024),
                        vram_known: true,
                    },
                    gpu_name,
                    gpu_backend: "rocm".to_string(),
                });
            }
        }
        None
    }

    /// 호스트의 Vulkan GPU(`vulkaninfo --summary` 또는 Vulkan 로더 + OS 어댑터)를 탐지한다.
    pub fn probe_vulkan_gpu(busy_threshold_pct: u64) -> Option<LocalGpuProbe> {
        let mut probed: Option<LocalGpuProbe> = None;
        if let Ok(out) = std::process::Command::new("vulkaninfo")
            .arg("--summary")
            .output()
        {
            if out.status.success() {
                probed = Self::parse_vulkaninfo_summary(&String::from_utf8_lossy(&out.stdout));
            }
        }
        if probed.is_none() && crate::sys::has_vulkan_loader() {
            if let Some((name, vram_mb)) = crate::sys::probe_os_gpu_adapter() {
                probed = Some(LocalGpuProbe {
                    telemetry: Self {
                        gpu: true,
                        gpu_busy: false,
                        vram_free_mb: vram_mb.unwrap_or(0),
                        vram_known: vram_mb.is_some(),
                    },
                    gpu_name: Some(name),
                    gpu_backend: "vulkan".to_string(),
                });
            }
        }
        let mut probe = probed?;
        if !probe.telemetry.vram_known {
            // 측정된 여유 0(가득 참)은 다른 백엔드 값으로 덮지 않는다. 미상일 때만 채운다.
            if let Some(extra) = Self::probe_cuda_gpu(busy_threshold_pct)
                .filter(|extra| extra.telemetry.vram_known)
                .or_else(|| {
                    Self::probe_rocm_gpu(busy_threshold_pct)
                        .filter(|extra| extra.telemetry.vram_known)
                })
                .or_else(|| {
                    Self::probe_drm_sysfs(busy_threshold_pct, None)
                        .filter(|extra| extra.telemetry.vram_known)
                })
            {
                probe.telemetry.vram_free_mb = extra.telemetry.vram_free_mb;
                probe.telemetry.vram_known = true;
                probe.telemetry.gpu_busy = extra.telemetry.gpu_busy;
            } else if let Some((_, Some(vram_mb))) = crate::sys::probe_os_gpu_adapter() {
                probe.telemetry.vram_free_mb = vram_mb;
                probe.telemetry.vram_known = true;
            }
        }
        probe.gpu_backend = "vulkan".to_string();
        Some(probe)
    }

    fn probe_wgpu_gpu(busy_threshold_pct: u64) -> Option<LocalGpuProbe> {
        if let Some((name, vram_mb)) = crate::sys::probe_os_gpu_adapter() {
            // OS 어댑터가 이름만 준 경우(Linux lspci) VRAM은 미상이다.
            let mut free_mb = vram_mb.unwrap_or(0);
            let mut vram_known = vram_mb.is_some();
            let mut busy = false;
            if !vram_known {
                if let Some(extra) = Self::probe_drm_sysfs(busy_threshold_pct, None)
                    .filter(|extra| extra.telemetry.vram_known)
                    .or_else(|| {
                        Self::probe_cuda_gpu(busy_threshold_pct)
                            .filter(|extra| extra.telemetry.vram_known)
                    })
                    .or_else(|| {
                        Self::probe_rocm_gpu(busy_threshold_pct)
                            .filter(|extra| extra.telemetry.vram_known)
                    })
                {
                    free_mb = extra.telemetry.vram_free_mb;
                    vram_known = true;
                    busy = extra.telemetry.gpu_busy;
                }
            }
            return Some(LocalGpuProbe {
                telemetry: Self {
                    gpu: true,
                    gpu_busy: busy,
                    vram_free_mb: free_mb,
                    vram_known,
                },
                gpu_name: Some(name),
                gpu_backend: "wgpu".to_string(),
            });
        }
        if let Some(mut probe) = Self::probe_drm_sysfs(busy_threshold_pct, None) {
            probe.gpu_backend = "wgpu".to_string();
            return Some(probe);
        }
        None
    }

    /// 지정된 백엔드(`auto`, `cuda`, `rocm`, `vulkan`, `wgpu`, `cpu`)로 로컬 GPU를 탐지한다.
    pub fn probe_local_with_backend(
        busy_threshold_pct: u64,
        preferred_backend: Option<&str>,
    ) -> LocalGpuProbe {
        let norm = preferred_backend
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        match norm.as_deref() {
            None | Some("auto") => Self::probe_cuda_gpu(busy_threshold_pct)
                .or_else(|| Self::probe_rocm_gpu(busy_threshold_pct))
                .or_else(|| Self::probe_vulkan_gpu(busy_threshold_pct))
                .or_else(|| Self::probe_wgpu_gpu(busy_threshold_pct))
                .unwrap_or_else(LocalGpuProbe::cpu_only),
            Some("cpu") => LocalGpuProbe::cpu_only(),
            Some("cuda") => {
                Self::probe_cuda_gpu(busy_threshold_pct).unwrap_or_else(LocalGpuProbe::cpu_only)
            }
            Some("rocm") => {
                Self::probe_rocm_gpu(busy_threshold_pct).unwrap_or_else(LocalGpuProbe::cpu_only)
            }
            Some("vulkan") => {
                Self::probe_vulkan_gpu(busy_threshold_pct).unwrap_or_else(LocalGpuProbe::cpu_only)
            }
            Some("wgpu") => {
                Self::probe_wgpu_gpu(busy_threshold_pct).unwrap_or_else(LocalGpuProbe::cpu_only)
            }
            Some(_) => Self::probe_cuda_gpu(busy_threshold_pct)
                .or_else(|| Self::probe_rocm_gpu(busy_threshold_pct))
                .or_else(|| Self::probe_vulkan_gpu(busy_threshold_pct))
                .or_else(|| Self::probe_wgpu_gpu(busy_threshold_pct))
                .unwrap_or_else(LocalGpuProbe::cpu_only),
        }
    }

    /// 로컬 호스트의 CUDA · ROCm · Vulkan · wgpu/OS GPU 어댑터를 순차 탐지해 백엔드·모델명·여유 VRAM·점유 여부를 반환한다.
    pub fn probe_local_detailed(busy_threshold_pct: u64) -> LocalGpuProbe {
        Self::probe_local_with_backend(busy_threshold_pct, None)
    }

    /// 로컬 호스트의 GPU 상태(`GpuWorkerTelemetry`)를 자동 탐지한다.
    pub fn probe_local(busy_threshold_pct: u64) -> Self {
        Self::probe_local_detailed(busy_threshold_pct).telemetry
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
            .write(&mut raw, Compression::fast());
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
    let mut buf = [0u8; 8];
    crate::sys::fill_os_random(&mut buf)?;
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

/// 64-원자 규범 SAT 배치 상한.
pub const MAX_SAT_ATOMS: usize = 64;
/// GPU 워프/웨이브프론트 정렬 단위 (AMD RDNA/CDNA 64, NVIDIA 32의 최소공배수).
pub const GPU_WARP_ALIGN: usize = 64;

/// Earley/CYK 길이 버킷 (`6..=16`, `17..=32`, `33..=63`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LengthBucket {
    B16 = 16,
    B32 = 32,
    B63 = 63,
}

impl LengthBucket {
    pub fn for_len(n: usize) -> Option<Self> {
        match n {
            6..=16 => Some(Self::B16),
            17..=32 => Some(Self::B32),
            33..=63 => Some(Self::B63),
            _ => None,
        }
    }

    pub fn max_len(self) -> usize {
        self as usize
    }

    pub fn cells_per_item(self) -> usize {
        let m = self.max_len();
        ((m + 1) * (m + 2)) / 2
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedBucketBatch {
    pub bucket: LengthBucket,
    pub indices: Vec<usize>,
    pub warp_aligned_slots: usize,
    pub padding_waste_cells: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BucketPackPlan {
    pub batches: Vec<PackedBucketBatch>,
    pub cpu_fast_path_indices: Vec<usize>,
}

fn align_up(n: usize, align: usize) -> usize {
    if n == 0 || align <= 1 {
        return n;
    }
    ((n + align - 1) / align) * align
}

/// Earley/CYK 항목을 길이 버킷(`6..=16`, `17..=32`, `33..=63`)별로 묶고
/// 버킷 내 길이 순으로 정렬해 패딩 낭비와 워프 분기·디스패치 왕복을 최소화한다.
pub fn pack_length_buckets(lengths: &[usize], max_batch_items: usize) -> BucketPackPlan {
    let cap = max_batch_items.max(1);
    let mut b16: Vec<(usize, usize)> = Vec::new();
    let mut b32: Vec<(usize, usize)> = Vec::new();
    let mut b63: Vec<(usize, usize)> = Vec::new();
    let mut cpu_fast_path_indices = Vec::new();

    for (idx, &len) in lengths.iter().enumerate() {
        match LengthBucket::for_len(len) {
            Some(LengthBucket::B16) => b16.push((len, idx)),
            Some(LengthBucket::B32) => b32.push((len, idx)),
            Some(LengthBucket::B63) => b63.push((len, idx)),
            None => cpu_fast_path_indices.push(idx),
        }
    }

    let mut batches = Vec::new();
    for (bucket, mut items) in [
        (LengthBucket::B16, b16),
        (LengthBucket::B32, b32),
        (LengthBucket::B63, b63),
    ] {
        if items.is_empty() {
            continue;
        }
        items.sort_unstable();
        let bmax_cells = bucket.cells_per_item();
        for chunk in items.chunks(cap) {
            let mut indices = Vec::with_capacity(chunk.len());
            let mut waste = 0usize;
            for &(len, idx) in chunk {
                indices.push(idx);
                let actual_cells = ((len + 1) * (len + 2)) / 2;
                waste += bmax_cells.saturating_sub(actual_cells);
            }
            batches.push(PackedBucketBatch {
                bucket,
                warp_aligned_slots: align_up(indices.len(), GPU_WARP_ALIGN),
                indices,
                padding_waste_cells: waste,
            });
        }
    }

    BucketPackPlan {
        batches,
        cpu_fast_path_indices,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedSatBatch {
    pub indices: Vec<usize>,
    pub total_clauses: usize,
    pub warp_aligned_slots: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SatBatchPlan {
    pub batches: Vec<PackedSatBatch>,
    pub cpu_fallback_indices: Vec<usize>,
}

/// 64-원자 이하 규범 SAT 문제를 절 수 순으로 묶어 `max_problems_per_batch` 및
/// `max_clauses_per_batch` 상한 내에서 디스패치 왕복을 최소화하도록 패킹한다.
pub fn pack_norm_sat_batches(
    atom_counts: &[usize],
    clause_counts: &[usize],
    max_problems_per_batch: usize,
    max_clauses_per_batch: usize,
) -> SatBatchPlan {
    let max_probs = max_problems_per_batch.max(1);
    let max_clauses = max_clauses_per_batch.max(1);
    assert_eq!(
        atom_counts.len(),
        clause_counts.len(),
        "atom_counts와 clause_counts의 길이가 일치해야 합니다"
    );
    let n = atom_counts.len();
    let mut eligible: Vec<(usize, usize)> = Vec::new();
    let mut cpu_fallback_indices = Vec::new();

    for i in 0..n {
        if atom_counts[i] <= MAX_SAT_ATOMS {
            eligible.push((clause_counts[i], i));
        } else {
            cpu_fallback_indices.push(i);
        }
    }
    eligible.sort_unstable();

    let mut batches = Vec::new();
    let mut cur_indices = Vec::new();
    let mut cur_clauses = 0usize;

    for (clauses, idx) in eligible {
        let would_exceed_probs = cur_indices.len() >= max_probs;
        let would_exceed_clauses = !cur_indices.is_empty() && cur_clauses + clauses > max_clauses;
        if would_exceed_probs || would_exceed_clauses {
            batches.push(PackedSatBatch {
                warp_aligned_slots: align_up(cur_indices.len(), GPU_WARP_ALIGN),
                indices: std::mem::take(&mut cur_indices),
                total_clauses: cur_clauses,
            });
            cur_clauses = 0;
        }
        cur_indices.push(idx);
        cur_clauses += clauses;
    }

    if !cur_indices.is_empty() {
        batches.push(PackedSatBatch {
            warp_aligned_slots: align_up(cur_indices.len(), GPU_WARP_ALIGN),
            indices: cur_indices,
            total_clauses: cur_clauses,
        });
    }

    SatBatchPlan {
        batches,
        cpu_fallback_indices,
    }
}

/// 유휴 VRAM 및 GPU 점유율 게이트 히스테리시스·쿨다운 설정.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct VramGateConfig {
    pub min_idle_vram_mb: u64,
    pub vram_hysteresis_mb: u64,
    pub busy_threshold_pct: u64,
    pub busy_hysteresis_pct: u64,
    pub cooldown_sec: f64,
    pub trip_confirm_samples: u32,
}

impl Default for VramGateConfig {
    fn default() -> Self {
        Self {
            min_idle_vram_mb: 1024,
            vram_hysteresis_mb: 256,
            busy_threshold_pct: 15,
            busy_hysteresis_pct: 5,
            cooldown_sec: 10.0,
            trip_confirm_samples: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateDecision {
    pub allowed: bool,
    pub reason: &'static str,
    pub cooldown_remaining_sec: f64,
    pub telemetry: GpuWorkerTelemetry,
}

/// 일시적인 GPU 스파이크로 인한 빈번한 플립플롭을 방지하는 히스테리시스·쿨다운 게이트.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IdleVramGate {
    pub config: VramGateConfig,
    gated: bool,
    cooldown_until_sec: f64,
    consecutive_bad_samples: u32,
    last_reason: String,
}

impl IdleVramGate {
    pub fn new(config: VramGateConfig) -> Self {
        Self {
            config,
            gated: false,
            cooldown_until_sec: 0.0,
            consecutive_bad_samples: 0,
            last_reason: String::new(),
        }
    }

    pub fn is_gated(&self) -> bool {
        self.gated
    }

    pub fn evaluate(
        &mut self,
        gpu: bool,
        util_pct: u64,
        vram_free_mb: u64,
        now_sec: f64,
    ) -> GateDecision {
        // 값을 직접 받는 호출자는 측정값을 넘긴 것으로 본다.
        self.evaluate_inner(gpu, util_pct, vram_free_mb, true, now_sec)
    }

    fn evaluate_inner(
        &mut self,
        gpu: bool,
        util_pct: u64,
        vram_free_mb: u64,
        vram_known: bool,
        now_sec: f64,
    ) -> GateDecision {
        if !gpu {
            self.gated = true;
            self.consecutive_bad_samples = 0;
            self.last_reason = "no_gpu".into();
            return GateDecision {
                allowed: false,
                reason: "no_gpu",
                cooldown_remaining_sec: 0.0,
                telemetry: GpuWorkerTelemetry::cpu_only(),
            };
        }

        let is_busy = util_pct >= self.config.busy_threshold_pct;
        // 미상은 하한 0으로 취급해 최소 VRAM 요구를 통과시키지 않는다.
        let is_low_vram = self.config.min_idle_vram_mb > 0
            && (!vram_known || vram_free_mb < self.config.min_idle_vram_mb);

        let exit_busy_pct = self
            .config
            .busy_threshold_pct
            .saturating_sub(self.config.busy_hysteresis_pct);
        let exit_vram_mb = self
            .config
            .min_idle_vram_mb
            .saturating_add(self.config.vram_hysteresis_mb);

        let recovered_busy = util_pct < exit_busy_pct;
        let recovered_vram = self.config.min_idle_vram_mb == 0
            || (vram_known && vram_free_mb >= exit_vram_mb);

        if !self.gated {
            if is_busy || is_low_vram {
                self.consecutive_bad_samples = self.consecutive_bad_samples.saturating_add(1);
                let confirm = self.config.trip_confirm_samples.max(1);
                if self.consecutive_bad_samples >= confirm {
                    self.gated = true;
                    self.cooldown_until_sec = now_sec + self.config.cooldown_sec.max(0.0);
                    self.last_reason = if is_busy {
                        "gpu_busy".into()
                    } else {
                        "insufficient_vram".into()
                    };
                    let rem = (self.cooldown_until_sec - now_sec).max(0.0);
                    return GateDecision {
                        allowed: false,
                        reason: if is_busy { "gpu_busy" } else { "insufficient_vram" },
                        cooldown_remaining_sec: rem,
                        telemetry: GpuWorkerTelemetry {
                            gpu: true,
                            gpu_busy: is_busy,
                            vram_free_mb,
                            vram_known,
                        },
                    };
                }
            } else {
                self.consecutive_bad_samples = 0;
            }
            return GateDecision {
                allowed: true,
                reason: "ok",
                cooldown_remaining_sec: 0.0,
                telemetry: GpuWorkerTelemetry {
                    gpu: true,
                    gpu_busy: is_busy,
                    vram_free_mb,
                    vram_known,
                },
            };
        }

        // 이미 게이트된 상태: 쿨다운이 끝나고 히스테리시스 해제 임계값을 만족해야만 복구된다.
        if is_busy || is_low_vram {
            self.cooldown_until_sec = self
                .cooldown_until_sec
                .max(now_sec + self.config.cooldown_sec.max(0.0));
            self.last_reason = if is_busy {
                "gpu_busy".into()
            } else {
                "insufficient_vram".into()
            };
        }

        let cooldown_rem = (self.cooldown_until_sec - now_sec).max(0.0);
        if cooldown_rem > 0.0 {
            return GateDecision {
                allowed: false,
                reason: "cooldown_active",
                cooldown_remaining_sec: cooldown_rem,
                telemetry: GpuWorkerTelemetry {
                    gpu: true,
                    gpu_busy: true,
                    vram_free_mb,
                    vram_known,
                },
            };
        }

        if recovered_busy && recovered_vram {
            self.gated = false;
            self.consecutive_bad_samples = 0;
            self.last_reason.clear();
            GateDecision {
                allowed: true,
                reason: "ok",
                cooldown_remaining_sec: 0.0,
                telemetry: GpuWorkerTelemetry {
                    gpu: true,
                    gpu_busy: false,
                    vram_free_mb,
                    vram_known,
                },
            }
        } else {
            GateDecision {
                allowed: false,
                reason: if !recovered_busy {
                    "hysteresis_busy"
                } else {
                    "hysteresis_vram"
                },
                cooldown_remaining_sec: 0.0,
                telemetry: GpuWorkerTelemetry {
                    gpu: true,
                    gpu_busy: !recovered_busy,
                    vram_free_mb,
                    vram_known,
                },
            }
        }
    }

    pub fn evaluate_telemetry(
        &mut self,
        tel: GpuWorkerTelemetry,
        now_sec: f64,
    ) -> GateDecision {
        let util = if tel.gpu_busy {
            self.config.busy_threshold_pct
        } else {
            0
        };
        self.evaluate_inner(tel.gpu, util, tel.vram_free_mb, tel.vram_known, now_sec)
    }
}

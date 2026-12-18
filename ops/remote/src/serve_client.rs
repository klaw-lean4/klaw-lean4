//! `klaw-serve` HTTP 하트비트 및 워커 연결 클라이언트 (`ops/remote`).

use crate::gpu_batch::{GpuWorkerTelemetry, IdleVramGate, VramGateConfig};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkerConnectConfig {
    pub server_url: String,
    pub worker_id: String,
    pub heartbeat_interval_sec: u64,
    pub min_idle_vram_mb: u64,
    pub audit_sample_bps: u32,
    pub gpu_enabled: bool,
    pub gpu_name: Option<String>,
    pub gpu_backend: Option<String>,
    pub gpu_busy: Option<bool>,
    pub vram_free_mb: Option<u64>,
    pub cpu_pct: Option<f64>,
    pub free_disk_gb: Option<f64>,
    pub allowed_job_kinds: Vec<String>,
    /// heartbeat 에 실을 lease 수. 설정 파일에 적었을 때만 싣는다. 기본(None)은 생략해서
    /// 서버가 클레임·결과로 센 값을 이어받게 한다 (#939).
    #[serde(default)]
    pub active_leases: Option<u64>,
    /// heartbeat 에 실을 완료 수. 설정 파일에 명시했을 때만 싣는다. `active_leases` 와는 독립적이다 (#939).
    #[serde(default)]
    pub completed_jobs: Option<u64>,
    pub audit_pass_rate: f64,
    #[serde(default)]
    pub claim_jobs: bool,
    #[serde(default = "default_vram_hysteresis_mb")]
    pub vram_hysteresis_mb: u64,
    #[serde(default = "default_busy_hysteresis_pct")]
    pub busy_hysteresis_pct: u64,
}

fn default_vram_hysteresis_mb() -> u64 {
    256
}

fn default_busy_hysteresis_pct() -> u64 {
    5
}

impl Default for WorkerConnectConfig {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:18088".to_string(),
            worker_id: "worker-node-01".to_string(),
            heartbeat_interval_sec: 30,
            min_idle_vram_mb: 0,
            audit_sample_bps: 100,
            gpu_enabled: true,
            gpu_name: None,
            gpu_backend: None,
            gpu_busy: None,
            vram_free_mb: None,
            cpu_pct: None,
            free_disk_gb: None,
            allowed_job_kinds: vec![
                "gpu_norm_sat_batch".to_string(),
                "gpu_cyk_batch".to_string(),
                "gpu_earley_batch".to_string(),
            ],
            active_leases: None,
            completed_jobs: None,
            audit_pass_rate: 100.0,
            claim_jobs: false,
            vram_hysteresis_mb: default_vram_hysteresis_mb(),
            busy_hysteresis_pct: default_busy_hysteresis_pct(),
        }
    }
}

fn unquote_toml_str(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        Ok(inner.replace("\\\"", "\"").replace("\\\\", "\\"))
    } else if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        Ok(s[1..s.len() - 1].to_string())
    } else {
        Err(format!("문자열 TOML 값이 따옴표로 묶여 있지 않음: {s}"))
    }
}

fn parse_toml_string_array(raw: &str) -> Result<Vec<String>, String> {
    let s = raw.trim();
    if !s.starts_with('[') || !s.ends_with(']') {
        return Err(format!("배열 TOML 형식이 아님: {s}"));
    }
    let inner = s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for part in inner.split(',') {
        let item = part.trim();
        if item.is_empty() {
            continue;
        }
        out.push(unquote_toml_str(item)?);
    }
    Ok(out)
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '#' && !in_double && !in_single {
            return &line[..idx];
        }
    }
    line
}

fn normalize_gpu_backend(raw: &str) -> Result<Option<String>, String> {
    let norm = raw.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "auto" {
        Ok(None)
    } else if matches!(norm.as_str(), "cuda" | "rocm" | "vulkan" | "wgpu" | "cpu") {
        Ok(Some(norm))
    } else {
        Err(format!(
            "지원하지 않는 gpu_backend 값입니다: {raw} (auto|cuda|rocm|vulkan|wgpu|cpu)"
        ))
    }
}

/// `WorkersView.tsx`가 생성하는 `worker.toml` 포맷을 파싱한다.
pub fn parse_worker_toml(text: &str) -> Result<WorkerConnectConfig, String> {
    let mut cfg = WorkerConnectConfig::default();
    for (line_no, raw_line) in text.lines().enumerate() {
        let clean = strip_toml_comment(raw_line).trim();
        if clean.is_empty() || clean.starts_with('[') {
            continue;
        }
        let Some((k_raw, v_raw)) = clean.split_once('=') else {
            return Err(format!("worker.toml {}행 구문 오류: {clean}", line_no + 1));
        };
        let key = k_raw.trim();
        let val = v_raw.trim();
        match key {
            "server_url" => cfg.server_url = unquote_toml_str(val)?,
            "worker_id" => cfg.worker_id = unquote_toml_str(val)?,
            "heartbeat_interval_sec" => {
                cfg.heartbeat_interval_sec = val
                    .parse::<u64>()
                    .map_err(|e| format!("heartbeat_interval_sec 파싱 실패: {e}"))?;
            }
            "min_idle_vram_mb" => {
                cfg.min_idle_vram_mb = val
                    .parse::<u64>()
                    .map_err(|e| format!("min_idle_vram_mb 파싱 실패: {e}"))?;
            }
            "audit_sample_bps" => {
                cfg.audit_sample_bps = val
                    .parse::<u32>()
                    .map_err(|e| format!("audit_sample_bps 파싱 실패: {e}"))?;
            }
            "gpu_enabled" => {
                cfg.gpu_enabled = val
                    .parse::<bool>()
                    .map_err(|e| format!("gpu_enabled 파싱 실패: {e}"))?;
            }
            "gpu_name" => {
                let s = unquote_toml_str(val)?;
                cfg.gpu_name = if s.trim().is_empty() { None } else { Some(s) };
            }
            "gpu_backend" => {
                let s = unquote_toml_str(val)?;
                cfg.gpu_backend = normalize_gpu_backend(&s)?;
            }
            "gpu_busy" => {
                cfg.gpu_busy = Some(
                    val.parse::<bool>()
                        .map_err(|e| format!("gpu_busy 파싱 실패: {e}"))?,
                );
            }
            "vram_free_mb" => {
                cfg.vram_free_mb = Some(
                    val.parse::<u64>()
                        .map_err(|e| format!("vram_free_mb 파싱 실패: {e}"))?,
                );
            }
            "cpu_pct" => {
                cfg.cpu_pct = Some(
                    val.parse::<f64>()
                        .map_err(|e| format!("cpu_pct 파싱 실패: {e}"))?,
                );
            }
            "free_disk_gb" => {
                cfg.free_disk_gb = Some(
                    val.parse::<f64>()
                        .map_err(|e| format!("free_disk_gb 파싱 실패: {e}"))?,
                );
            }
            "allowed_job_kinds" => {
                cfg.allowed_job_kinds = parse_toml_string_array(val)?;
            }
            "active_leases" => {
                cfg.active_leases = Some(
                    val.parse::<u64>()
                        .map_err(|e| format!("active_leases 파싱 실패: {e}"))?,
                );
            }
            "completed_jobs" => {
                cfg.completed_jobs = Some(
                    val.parse::<u64>()
                        .map_err(|e| format!("completed_jobs 파싱 실패: {e}"))?,
                );
            }
            "audit_pass_rate" => {
                cfg.audit_pass_rate = val
                    .parse::<f64>()
                    .map_err(|e| format!("audit_pass_rate 파싱 실패: {e}"))?;
            }
            "claim_jobs" => {
                cfg.claim_jobs = val
                    .parse::<bool>()
                    .map_err(|e| format!("claim_jobs 파싱 실패: {e}"))?;
            }
            "vram_hysteresis_mb" => {
                cfg.vram_hysteresis_mb = val
                    .parse::<u64>()
                    .map_err(|e| format!("vram_hysteresis_mb 파싱 실패: {e}"))?;
            }
            "busy_hysteresis_pct" => {
                cfg.busy_hysteresis_pct = val
                    .parse::<u64>()
                    .map_err(|e| format!("busy_hysteresis_pct 파싱 실패: {e}"))?;
            }
            _ => {}
        }
    }
    Ok(cfg)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedHttpUrl {
    pub host: String,
    pub port: u16,
    pub base_path: String,
}

pub fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, String> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .ok_or_else(|| format!("http:// 스킴만 지원합니다: {trimmed}"))?;
    let (authority, path_raw) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(format!("호스트가 비어 있음: {trimmed}"));
    }
    let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((h, tail)) = after_bracket.split_once(']') else {
            return Err(format!("잘못된 IPv6 주소: {authority}"));
        };
        if let Some(p_str) = tail.strip_prefix(':') {
            let p = p_str
                .parse::<u16>()
                .map_err(|e| format!("잘못된 포트: {e}"))?;
            (h.to_string(), p)
        } else if tail.is_empty() {
            (h.to_string(), 80)
        } else {
            return Err(format!("잘못된 호스트/포트: {authority}"));
        }
    } else if let Some((h, p_str)) = authority.rsplit_once(':') {
        let p = p_str
            .parse::<u16>()
            .map_err(|e| format!("잘못된 포트: {e}"))?;
        (h.to_string(), p)
    } else {
        (authority.to_string(), 80)
    };
    let base_path = path_raw.trim_end_matches('/').to_string();
    Ok(ParsedHttpUrl {
        host,
        port,
        base_path,
    })
}

fn decode_chunked_body(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let Some(rel_crlf) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Err("chunked 응답 크기 행이 불완전함".to_string());
        };
        let size_line = std::str::from_utf8(&raw[pos..pos + rel_crlf])
            .map_err(|e| e.to_string())?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = usize::from_str_radix(size_line, 16)
            .map_err(|e| format!("chunk 크기 파싱 실패({size_line}): {e}"))?;
        pos += rel_crlf + 2;
        if chunk_len == 0 {
            break;
        }
        if pos + chunk_len > raw.len() {
            return Err("chunked 응답 본문이 잘림".to_string());
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len;
        if raw.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
    }
    Ok(out)
}

pub fn post_json(url: &str, endpoint: &str, payload: &serde_json::Value) -> Result<(u16, serde_json::Value), String> {
    let parsed = parse_http_url(url)?;
    let full_path = if parsed.base_path.is_empty() {
        endpoint.to_string()
    } else {
        format!("{}{}", parsed.base_path, endpoint)
    };
    let body = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let host_header = if parsed.host.contains(':') {
        format!("[{}]:{}", parsed.host, parsed.port)
    } else {
        format!("{}:{}", parsed.host, parsed.port)
    };

    let addr = (parsed.host.as_str(), parsed.port)
        .to_socket_addrs()
        .map_err(|e| format!("주소 해석 실패({host_header}): {e}"))?
        .next()
        .ok_or_else(|| format!("해석된 소켓 주소 없음({host_header})"))?;

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e| format!("서버 연결 실패({host_header}): {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let hdr = format!(
        "POST {full_path} HTTP/1.1\r\nHost: {host_header}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut wire = Vec::with_capacity(hdr.len() + body.len());
    wire.extend_from_slice(hdr.as_bytes());
    wire.extend_from_slice(&body);
    stream
        .write_all(&wire)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("HTTP 요청 전송 실패: {e}"))?;

    let mut resp_bytes = Vec::new();
    (&mut stream)
        .take(4 * 1024 * 1024)
        .read_to_end(&mut resp_bytes)
        .map_err(|e| format!("HTTP 응답 수신 실패: {e}"))?;

    let Some(hdr_end) = resp_bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("HTTP 응답 헤더 구분자를 찾을 수 없음".to_string());
    };
    let hdr_str = std::str::from_utf8(&resp_bytes[..hdr_end]).map_err(|e| e.to_string())?;
    let mut lines = hdr_str.lines();
    let status_line = lines.next().ok_or_else(|| "빈 HTTP 상태 행".to_string())?;
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("HTTP 상태 코드 파싱 실패: {status_line}"))?;

    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }

    let raw_body = &resp_bytes[hdr_end + 4..];
    let decoded_body = if is_chunked {
        decode_chunked_body(raw_body)?
    } else {
        raw_body.to_vec()
    };
    let json_val: serde_json::Value = if decoded_body.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_slice(&decoded_body)
            .map_err(|e| format!("응답 JSON 파싱 실패: {e}"))?
    };
    Ok((status_code, json_val))
}

fn now_unix_secs_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn is_gpu_job_kind(kind: &str) -> bool {
    let lower = kind.trim().to_ascii_lowercase();
    lower.starts_with("gpu_") || lower.contains("_gpu")
}

/// `(gpu, gpu_busy, vram_free_mb, vram_known, gpu_name, gpu_backend)`.
/// `vram_known`이 `false`면 `vram_free_mb`는 측정값이 아니라 하한 `0`이다(#741).
pub fn probe_worker_telemetry(
    cfg: &WorkerConnectConfig,
) -> (bool, bool, u64, bool, Option<String>, String) {
    let explicit_cpu = cfg
        .gpu_backend
        .as_deref()
        .map(|s| s.trim().eq_ignore_ascii_case("cpu"))
        .unwrap_or(false);
    if !cfg.gpu_enabled || explicit_cpu {
        (false, false, 0, false, None, "cpu".to_string())
    } else if cfg.gpu_busy.is_some() && cfg.vram_free_mb.is_some() {
        let gname = cfg
            .gpu_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let gbackend = cfg
            .gpu_backend
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "wgpu".to_string());
        (
            true,
            cfg.gpu_busy.unwrap_or(false),
            cfg.vram_free_mb.unwrap_or(0),
            true,
            gname,
            gbackend,
        )
    } else {
        let probed = GpuWorkerTelemetry::probe_local_with_backend(15, cfg.gpu_backend.as_deref());
        let gpu_busy = cfg.gpu_busy.unwrap_or(probed.telemetry.gpu_busy);
        let vram_free_mb = cfg.vram_free_mb.unwrap_or(probed.telemetry.vram_free_mb);
        let vram_known = cfg.vram_free_mb.is_some() || probed.telemetry.vram_known;
        let gname = cfg
            .gpu_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or(probed.gpu_name);
        let gpu = probed.telemetry.gpu || gname.is_some() || vram_free_mb > 0;
        let gbackend = cfg
            .gpu_backend
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            .map(|s| s.to_ascii_lowercase())
            .filter(|_| gpu)
            .unwrap_or_else(|| {
                if gpu {
                    if probed.gpu_backend == "cpu" {
                        "wgpu".to_string()
                    } else {
                        probed.gpu_backend
                    }
                } else {
                    "cpu".to_string()
                }
            });
        (gpu, gpu_busy, vram_free_mb, vram_known, gname, gbackend)
    }
}

pub fn build_heartbeat_payload(cfg: &WorkerConnectConfig) -> serde_json::Value {
    let (gpu, gpu_busy, vram_free_mb, vram_known, gpu_name, gpu_backend) =
        probe_worker_telemetry(cfg);

    let free_disk_gb = cfg
        .free_disk_gb
        .unwrap_or_else(|| crate::sys::disk_free_gb(Path::new(".")));
    let cpu_pct = cfg.cpu_pct.unwrap_or_else(crate::sys::cpu_usage_pct);

    let mut obj = serde_json::json!({
        "worker_id": cfg.worker_id,
        "gpu": gpu,
        "gpu_backend": gpu_backend,
        "gpu_busy": gpu_busy,
        "vram_free_mb": vram_free_mb,
        "vram_known": vram_known,
        "cpu_pct": (cpu_pct * 10.0).round() / 10.0,
        "free_disk_gb": (free_disk_gb * 10.0).round() / 10.0,
        "audit_pass_rate": cfg.audit_pass_rate,
        "audit_sample_bps": cfg.audit_sample_bps,
        "min_idle_vram_mb": cfg.min_idle_vram_mb,
        "allowed_job_kinds": cfg.allowed_job_kinds,
        "online": true,
    });
    if gpu {
        if let Some(name) = gpu_name {
            obj["gpu_name"] = serde_json::Value::String(name);
        }
    }
    // 서버는 필드가 있으면 그 값으로 덮는다. 워커가 따로 세지 않는 값을 0 이나 재시작 뒤
    // 지역 수로 실으면 서버가 센 lease·완료 수가 heartbeat 마다 되돌아간다 (#939).
    if let Some(n) = cfg.active_leases {
        obj["active_leases"] = serde_json::json!(n);
    }
    if let Some(n) = cfg.completed_jobs {
        obj["completed_jobs"] = serde_json::json!(n);
    }
    obj
}

pub fn send_heartbeat_once(cfg: &WorkerConnectConfig) -> Result<serde_json::Value, String> {
    let payload = build_heartbeat_payload(cfg);
    let (status, resp) = post_json(&cfg.server_url, "/v1/workers/heartbeat", &payload)?;
    if status >= 400 {
        return Err(format!("하트비트 HTTP {status}: {resp}"));
    }
    if resp.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        return Err(format!("하트비트 거부됨: {resp}"));
    }
    Ok(resp)
}

/// 작업 클레임 페이로드. 하트비트와 마찬가지로 `vram_known`을 함께 실어
/// 받는 쪽이 측정된 여유 `0`과 미상(하한 `0`)을 가를 수 있게 한다(#741).
pub fn build_claim_payload(
    cfg: &WorkerConnectConfig,
    allowed_job_kinds: &[String],
    vram_free_mb: u64,
    vram_known: bool,
) -> serde_json::Value {
    serde_json::json!({
        "worker_id": cfg.worker_id,
        "allowed_job_kinds": allowed_job_kinds,
        "vram_free_mb": vram_free_mb,
        "vram_known": vram_known,
    })
}

pub fn claim_job_once(
    cfg: &WorkerConnectConfig,
    allowed_job_kinds: &[String],
    vram_free_mb: u64,
    vram_known: bool,
) -> Result<Option<serde_json::Value>, String> {
    let payload = build_claim_payload(cfg, allowed_job_kinds, vram_free_mb, vram_known);
    let (status, resp) = post_json(&cfg.server_url, "/v1/workers/jobs/claim", &payload)?;
    if status >= 400 {
        return Err(format!("작업 클레임 HTTP {status}: {resp}"));
    }
    if resp.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        return Err(format!("작업 클레임 거부됨: {resp}"));
    }
    match resp.get("job") {
        Some(v) if !v.is_null() => Ok(Some(v.clone())),
        _ => Ok(None),
    }
}


const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn b64_decode(text: &str) -> Result<Vec<u8>, String> {
    let mut vals = Vec::with_capacity(text.len());
    for ch in text.bytes() {
        if ch == b'=' { break; }
        let v = B64.iter().position(|&c| c == ch)
            .ok_or_else(|| format!("잘못된 base64 문자: {}", ch as char))? as u32;
        vals.push(v);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        if chunk.len() < 2 { return Err("잘못된 base64 길이".into()); }
        let n = (chunk[0] << 18) | (chunk[1] << 12)
            | (*chunk.get(2).unwrap_or(&0) << 6) | *chunk.get(3).unwrap_or(&0);
        out.push((n >> 16) as u8);
        if chunk.len() > 2 { out.push((n >> 8) as u8); }
        if chunk.len() > 3 { out.push(n as u8); }
    }
    Ok(out)
}

#[derive(Debug)]
pub struct JobExecution {
    pub summary: String,
    pub result_b64: String,
    pub backend: String,
}

/// 클레임한 작업을 `klaw-gpu`로 실제 실행한다 (#894).
/// 페이로드 없음·미지원 종류·연산 실패는 오류로 반환해 `failed`로 보고하게 한다.
pub fn execute_job(job: &serde_json::Value) -> Result<JobExecution, String> {
    let kind = job.get("kind").or_else(|| job.get("batch_kind"))
        .and_then(|v| v.as_str()).unwrap_or("");
    let payload_b64 = job.get("payload_b64").and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("작업 페이로드(payload_b64)가 없음: {kind}"))?;
    let payload = b64_decode(payload_b64)?;
    match kind {
        "gpu_norm_sat_batch" => {
            let req = klaw_gpu::BatchNormSatReq::decode(&payload)
                .map_err(|e| format!("norm_sat 와이어 요청 디코딩 실패: {e:?}"))?;
            let mut probs = Vec::with_capacity(req.problems.len());
            for clauses in &req.problems {
                probs.push(klaw_gpu::NormSatProblem::from_cnf(clauses.clone())
                    .map_err(|e| format!("norm_sat 문제 변환 실패: {e:?}"))?);
            }
            let outs = klaw_gpu::norm_sat_solve_batch(&probs);
            let gpu_count = outs.iter()
                .filter(|(_, b)| *b == klaw_gpu::NormSatBackend::Gpu).count();
            let backend = if gpu_count == outs.len() && !outs.is_empty() {
                "gpu".to_string()
            } else if gpu_count == 0 {
                "cpu-fallback".to_string()
            } else {
                format!("gpu({gpu_count}/{})", outs.len())
            };
            let resp = klaw_gpu::BatchNormSatResp {
                certs: outs.into_iter().map(|(c, _)| c).collect(),
            };
            Ok(JobExecution {
                summary: format!("norm_sat {} problems via {backend}", resp.certs.len()),
                result_b64: b64_encode(&resp.encode()),
                backend,
            })
        }
        "gpu_cyk_batch" => {
            let doc: serde_json::Value = serde_json::from_slice(&payload)
                .map_err(|e| format!("cyk 페이로드 JSON 파싱 실패: {e}"))?;
            let items_json = doc.get("items").and_then(|v| v.as_array())
                .ok_or_else(|| "cyk 페이로드에 items 배열이 없음".to_string())?;
            let mut items: Vec<Vec<(klaw_knp::np::K, String)>> = Vec::with_capacity(items_json.len());
            for item in items_json {
                let units = item.as_array()
                    .ok_or_else(|| "cyk item이 배열이 아님".to_string())?;
                let mut us = Vec::with_capacity(units.len());
                for u in units {
                    let pair = u.as_array()
                        .ok_or_else(|| "cyk unit이 [code, text] 쌍이 아님".to_string())?;
                    let code = pair.first().and_then(|v| v.as_u64())
                        .ok_or_else(|| "cyk unit code가 없음".to_string())?;
                    let text = pair.get(1).and_then(|v| v.as_str())
                        .ok_or_else(|| "cyk unit text가 문자열이 아님".to_string())?
                        .to_string();
                    let k = match code {
                        0 => klaw_knp::np::K::N, 1 => klaw_knp::np::K::Gen,
                        2 => klaw_knp::np::K::Cj, 3 => klaw_knp::np::K::V,
                        4 => klaw_knp::np::K::Vetm, 5 => klaw_knp::np::K::Cv,
                        6 => klaw_knp::np::K::Case, 7 => klaw_knp::np::K::Adv,
                        8 => klaw_knp::np::K::Det,
                        other => return Err(format!("알 수 없는 cyk unit code: {other}")),
                    };
                    us.push((k, text));
                }
                items.push(us);
            }
            let outs = klaw_gpu::cyk_parse_batch(&items);
            let gpu_count = outs.iter()
                .filter(|(_, b)| *b == klaw_gpu::CykBackend::Gpu).count();
            let fast_count = outs.iter()
                .filter(|(_, b)| *b == klaw_gpu::CykBackend::CpuFastPath).count();
            let backend = if gpu_count == outs.len() && !outs.is_empty() {
                "gpu".to_string()
            } else if gpu_count == 0 && fast_count == outs.len() && !outs.is_empty() {
                "cpu-fastpath".to_string()
            } else if gpu_count == 0 {
                "cpu-fallback".to_string()
            } else {
                format!("gpu({gpu_count}/{})", outs.len())
            };
            // Res::to_json 은 klaw-knp 대외 JSON 형식(readings 포함)과 같고 from_json 왕복이 된다.
            let results: Vec<serde_json::Value> = outs.iter().map(|(r, _)| r.to_json()).collect();
            let body = serde_json::to_vec(&serde_json::json!({"results": results}))
                .map_err(|e| e.to_string())?;
            Ok(JobExecution {
                summary: format!("cyk {} items via {backend}", outs.len()),
                result_b64: b64_encode(&body),
                backend,
            })
        }
        "gpu_earley_batch" => {
            let decoded = klaw_gpu::decode_earley_job_payload(&payload)
                .map_err(|e| format!("gpu_earley_batch 페이로드 디코딩 실패: {e}"))?;
            let (resp, backends) = klaw_gpu::earley_parse_wire_req_with_backends(
                &decoded.grammar,
                &decoded.request,
            )
            .map_err(|e| format!("gpu_earley_batch 실행 실패: {e}"))?;
            let total = backends.len();
            let gpu_count = backends
                .iter()
                .filter(|b| **b == klaw_gpu::EarleyBackend::Gpu)
                .count();
            let fast_count = backends
                .iter()
                .filter(|b| **b == klaw_gpu::EarleyBackend::CpuFastPath)
                .count();
            let backend = if gpu_count == total && total > 0 {
                "gpu".to_string()
            } else if gpu_count == 0 && fast_count == total && total > 0 {
                "cpu-fastpath".to_string()
            } else if gpu_count == 0 {
                "cpu-fallback".to_string()
            } else {
                format!("gpu({gpu_count}/{total})")
            };
            let body = resp.encode();
            Ok(JobExecution {
                summary: format!("earley {} sentences via {backend}", resp.items.len()),
                result_b64: b64_encode(&body),
                backend,
            })
        }
        other => Err(format!("지원하지 않는 작업 종류: {other}")),
    }
}

pub fn report_job_result(
    cfg: &WorkerConnectConfig,
    job_id: &str,
    status_str: &str,
    summary: &str,
    duration_ms: u64,
) -> Result<serde_json::Value, String> {
    report_job_execution(cfg, job_id, status_str, summary, duration_ms, None, None)
}

#[allow(clippy::too_many_arguments)]
pub fn report_job_execution(
    cfg: &WorkerConnectConfig,
    job_id: &str,
    status_str: &str,
    summary: &str,
    duration_ms: u64,
    result_b64: Option<&str>,
    backend: Option<&str>,
) -> Result<serde_json::Value, String> {
    let mut payload = serde_json::json!({
        "worker_id": cfg.worker_id,
        "status": status_str,
        "summary": summary,
        "duration_ms": duration_ms,
    });
    if let Some(r) = result_b64 {
        payload["result_b64"] = serde_json::Value::String(r.to_string());
    }
    if let Some(b) = backend {
        payload["backend"] = serde_json::Value::String(b.to_string());
    }
    let endpoint = format!("/v1/workers/jobs/{job_id}/result");
    let (status, resp) = post_json(&cfg.server_url, &endpoint, &payload)?;
    if status >= 400 {
        return Err(format!("작업 결과 보고 HTTP {status}: {resp}"));
    }
    if resp.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        return Err(format!("작업 결과 보고 거부됨: {resp}"));
    }
    Ok(resp)
}

pub fn build_idle_vram_gate(cfg: &WorkerConnectConfig) -> IdleVramGate {
    IdleVramGate::new(VramGateConfig {
        min_idle_vram_mb: cfg.min_idle_vram_mb,
        vram_hysteresis_mb: cfg.vram_hysteresis_mb,
        busy_hysteresis_pct: cfg.busy_hysteresis_pct,
        ..VramGateConfig::default()
    })
}

pub fn run_worker_cycle(
    cfg: &mut WorkerConnectConfig,
    gate: &mut IdleVramGate,
    now_sec: f64,
) -> Result<serde_json::Value, String> {
    let hb_resp = send_heartbeat_once(cfg)?;
    if !cfg.claim_jobs {
        return Ok(hb_resp);
    }

    let (gpu, gpu_busy, vram_free_mb, vram_known, _, _) = probe_worker_telemetry(cfg);
    let decision = gate.evaluate_telemetry(
        GpuWorkerTelemetry {
            gpu,
            gpu_busy,
            vram_free_mb,
            vram_known,
        },
        now_sec,
    );

    // 게이트가 막으면 클레임 여유는 의도적으로 0으로 내린 값이라 측정값이
    // 아니다. 그때는 vram_known도 false로 실어 측정된 0과 섞지 않는다.
    let (claim_kinds, effective_vram, effective_known) = if decision.allowed {
        (cfg.allowed_job_kinds.clone(), vram_free_mb, vram_known)
    } else {
        let non_gpu: Vec<String> = cfg
            .allowed_job_kinds
            .iter()
            .filter(|k| !is_gpu_job_kind(k))
            .cloned()
            .collect();
        (non_gpu, 0, false)
    };

    if claim_kinds.is_empty() {
        return Ok(serde_json::json!({
            "heartbeat": hb_resp,
            "gate_allowed": decision.allowed,
            "gate_reason": decision.reason,
            "claimed_job": null,
        }));
    }

    let claimed = claim_job_once(cfg, &claim_kinds, effective_vram, effective_known)?;
    if let Some(job) = claimed {
        let started = Instant::now();
        let job_id = job
            .get("job_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "클레임된 작업에 job_id가 없습니다".to_string())?
            .to_string();
        let (status_str, summary, result_b64, backend) = match execute_job(&job) {
            Ok(exec) => ("completed", exec.summary, Some(exec.result_b64), Some(exec.backend)),
            Err(e) => ("failed", e, None, None),
        };
        let duration_ms = started.elapsed().as_millis() as u64;
        let result_resp = report_job_execution(
            cfg, &job_id, status_str, &summary, duration_ms,
            result_b64.as_deref(), backend.as_deref(),
        )?;
        return Ok(serde_json::json!({
            "heartbeat": hb_resp,
            "gate_allowed": decision.allowed,
            "gate_reason": decision.reason,
            "claimed_job": job,
            "result": result_resp,
        }));
    }

    Ok(serde_json::json!({
        "heartbeat": hb_resp,
        "gate_allowed": decision.allowed,
        "gate_reason": decision.reason,
        "claimed_job": null,
    }))
}

pub fn run_worker_connect(cfg: &WorkerConnectConfig, once: bool) -> Result<(), String> {
    if let Some(backend) = cfg.gpu_backend.as_deref() {
        // klaw-gpu 백엔드 선택은 환경 변수로 이뤄진다. 프로브 백엔드와 연산 백엔드를 일치시킨다.
        std::env::set_var("KLAW_GPU_BACKEND", backend);
    }
    let mut local_cfg = cfg.clone();
    let mut gate = build_idle_vram_gate(&local_cfg);
    if once {
        let resp = run_worker_cycle(&mut local_cfg, &mut gate, now_unix_secs_f64())?;
        println!(
            "{}",
            serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string())
        );
        return Ok(());
    }

    let interval = Duration::from_secs(local_cfg.heartbeat_interval_sec.max(1));
    loop {
        match run_worker_cycle(&mut local_cfg, &mut gate, now_unix_secs_f64()) {
            Ok(resp) => {
                println!(
                    "{}",
                    serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string())
                );
            }
            Err(e) => {
                eprintln!("heartbeat error: {e}");
            }
        }
        std::thread::sleep(interval);
    }
}

pub fn parse_worker_connect_args(args: &[String]) -> Result<(WorkerConnectConfig, bool), String> {
    let mut config_path: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--config" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "--config 인자에 경로가 필요합니다".to_string())?;
            config_path = Some(val.clone());
            i += 2;
        } else {
            i += 1;
        }
    }

    let mut cfg = if let Some(path) = config_path {
        let txt = std::fs::read_to_string(&path)
            .map_err(|e| format!("설정 파일 읽기 실패({path}): {e}"))?;
        parse_worker_toml(&txt)?
    } else {
        WorkerConnectConfig::default()
    };

    let mut once = false;
    let mut j = 0usize;
    while j < args.len() {
        match args[j].as_str() {
            "--config" => {
                j += 2;
            }
            "--once" => {
                once = true;
                j += 1;
            }
            "--claim-jobs" => {
                cfg.claim_jobs = true;
                j += 1;
            }
            "--no-claim-jobs" => {
                cfg.claim_jobs = false;
                j += 1;
            }
            "--vram-hysteresis-mb" => {
                let val = args
                    .get(j + 1)
                    .ok_or_else(|| "--vram-hysteresis-mb 값이 필요합니다".to_string())?;
                cfg.vram_hysteresis_mb = val
                    .parse::<u64>()
                    .map_err(|e| format!("--vram-hysteresis-mb 파싱 실패: {e}"))?;
                j += 2;
            }
            "--busy-hysteresis-pct" => {
                let val = args
                    .get(j + 1)
                    .ok_or_else(|| "--busy-hysteresis-pct 값이 필요합니다".to_string())?;
                cfg.busy_hysteresis_pct = val
                    .parse::<u64>()
                    .map_err(|e| format!("--busy-hysteresis-pct 파싱 실패: {e}"))?;
                j += 2;
            }
            flag @ ("--server" | "--serve-url") => {
                let val = args.get(j + 1).ok_or_else(|| format!("{flag} 값이 필요합니다"))?;
                cfg.server_url = val.clone();
                j += 2;
            }
            "--worker-id" => {
                let val = args.get(j + 1).ok_or_else(|| "--worker-id 값이 필요합니다".to_string())?;
                cfg.worker_id = val.clone();
                j += 2;
            }
            flag @ ("--heartbeat-sec" | "--heartbeat-interval-sec") => {
                let val = args.get(j + 1).ok_or_else(|| format!("{flag} 값이 필요합니다"))?;
                cfg.heartbeat_interval_sec = val
                    .parse::<u64>()
                    .map_err(|e| format!("{flag} 파싱 실패: {e}"))?;
                j += 2;
            }
            "--min-idle-vram-mb" => {
                let val = args
                    .get(j + 1)
                    .ok_or_else(|| "--min-idle-vram-mb 값이 필요합니다".to_string())?;
                cfg.min_idle_vram_mb = val
                    .parse::<u64>()
                    .map_err(|e| format!("--min-idle-vram-mb 파싱 실패: {e}"))?;
                j += 2;
            }
            flag @ ("--audit-bps" | "--audit-sample-bps") => {
                let val = args.get(j + 1).ok_or_else(|| format!("{flag} 값이 필요합니다"))?;
                cfg.audit_sample_bps = val
                    .parse::<u32>()
                    .map_err(|e| format!("{flag} 파싱 실패: {e}"))?;
                j += 2;
            }
            "--kinds" => {
                let val = args.get(j + 1).ok_or_else(|| "--kinds 값이 필요합니다".to_string())?;
                cfg.allowed_job_kinds = val
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                j += 2;
            }
            "--gpu" => {
                let val = args.get(j + 1).ok_or_else(|| "--gpu 값이 필요합니다".to_string())?;
                cfg.gpu_enabled = val
                    .parse::<bool>()
                    .map_err(|e| format!("--gpu 파싱 실패: {e}"))?;
                j += 2;
            }
            "--gpu-name" => {
                let val = args.get(j + 1).ok_or_else(|| "--gpu-name 값이 필요합니다".to_string())?;
                cfg.gpu_name = if val.trim().is_empty() {
                    None
                } else {
                    Some(val.clone())
                };
                j += 2;
            }
            "--gpu-backend" => {
                let val = args.get(j + 1).ok_or_else(|| "--gpu-backend 값이 필요합니다".to_string())?;
                cfg.gpu_backend = normalize_gpu_backend(val)?;
                j += 2;
            }
            "--gpu-busy" => {
                let val = args.get(j + 1).ok_or_else(|| "--gpu-busy 값이 필요합니다".to_string())?;
                cfg.gpu_busy = Some(
                    val.parse::<bool>()
                        .map_err(|e| format!("--gpu-busy 파싱 실패: {e}"))?,
                );
                j += 2;
            }
            "--vram-free-mb" => {
                let val = args
                    .get(j + 1)
                    .ok_or_else(|| "--vram-free-mb 값이 필요합니다".to_string())?;
                cfg.vram_free_mb = Some(
                    val.parse::<u64>()
                        .map_err(|e| format!("--vram-free-mb 파싱 실패: {e}"))?,
                );
                j += 2;
            }
            "--cpu-pct" => {
                let val = args.get(j + 1).ok_or_else(|| "--cpu-pct 값이 필요합니다".to_string())?;
                cfg.cpu_pct = Some(
                    val.parse::<f64>()
                        .map_err(|e| format!("--cpu-pct 파싱 실패: {e}"))?,
                );
                j += 2;
            }
            "--free-disk-gb" => {
                let val = args
                    .get(j + 1)
                    .ok_or_else(|| "--free-disk-gb 값이 필요합니다".to_string())?;
                cfg.free_disk_gb = Some(
                    val.parse::<f64>()
                        .map_err(|e| format!("--free-disk-gb 파싱 실패: {e}"))?,
                );
                j += 2;
            }
            other => {
                return Err(format!("알 수 없는 worker connect 옵션: {other}"));
            }
        }
    }

    if cfg.worker_id.trim().is_empty() {
        return Err("worker_id가 비어 있습니다".to_string());
    }
    Ok((cfg, once))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn parse_worker_toml_matches_workers_view_format() {
        let sample = r#"
# Klaw Remote Worker Configuration (ops/remote)
server_url = "http://127.0.0.1:18088"
worker_id = "laptop-gpu-node-01"
heartbeat_interval_sec = 30
min_idle_vram_mb = 2048
audit_sample_bps = 100
gpu_enabled = true
gpu_name = "NVIDIA RTX 4060 Laptop"
allowed_job_kinds = ["gpu_earley_batch", "gpu_cyk_batch"]
"#;
        let cfg = parse_worker_toml(sample).expect("parse toml");
        assert_eq!(cfg.server_url, "http://127.0.0.1:18088");
        assert_eq!(cfg.worker_id, "laptop-gpu-node-01");
        assert_eq!(cfg.heartbeat_interval_sec, 30);
        assert_eq!(cfg.min_idle_vram_mb, 2048);
        assert_eq!(cfg.audit_sample_bps, 100);
        assert!(cfg.gpu_enabled);
        assert_eq!(cfg.gpu_name.as_deref(), Some("NVIDIA RTX 4060 Laptop"));
        assert_eq!(
            cfg.allowed_job_kinds,
            vec!["gpu_earley_batch", "gpu_cyk_batch"]
        );
    }

    #[test]
    fn parse_worker_connect_args_overrides_toml() {
        let dir = std::env::temp_dir().join(format!("klaw_remote_toml_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let toml_path = dir.join("worker.toml");
        std::fs::write(
            &toml_path,
            "server_url = \"http://127.0.0.1:8080\"\nworker_id = \"from-toml\"\nheartbeat_interval_sec = 45\n",
        )
        .unwrap();

        let args: Vec<String> = vec![
            "--config",
            toml_path.to_str().unwrap(),
            "--serve-url",
            "http://127.0.0.1:18088",
            "--min-idle-vram-mb",
            "4096",
            "--audit-bps",
            "200",
            "--kinds",
            "gpu_earley_batch,shard_verify",
            "--gpu",
            "true",
            "--gpu-name",
            "RTX 4090",
            "--vram-free-mb",
            "16384",
            "--gpu-busy",
            "false",
            "--cpu-pct",
            "12.5",
            "--free-disk-gb",
            "250.0",
            "--once",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let (cfg, once) = parse_worker_connect_args(&args).expect("parse args");
        assert!(once);
        assert_eq!(cfg.server_url, "http://127.0.0.1:18088");
        assert_eq!(cfg.worker_id, "from-toml");
        assert_eq!(cfg.heartbeat_interval_sec, 45);
        assert_eq!(cfg.min_idle_vram_mb, 4096);
        assert_eq!(cfg.audit_sample_bps, 200);
        assert_eq!(
            cfg.allowed_job_kinds,
            vec!["gpu_earley_batch", "shard_verify"]
        );
        assert_eq!(cfg.gpu_name.as_deref(), Some("RTX 4090"));
        assert_eq!(cfg.vram_free_mb, Some(16384));
        assert_eq!(cfg.gpu_busy, Some(false));
        assert_eq!(cfg.cpu_pct, Some(12.5));
        assert_eq!(cfg.free_disk_gb, Some(250.0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn send_heartbeat_once_posts_json_to_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let port = listener.local_addr().unwrap().port();

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let (hdr_end, content_len) = loop {
                let n = stream.read(&mut tmp).expect("read");
                assert!(n > 0, "unexpected EOF before headers");
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                    let len = hdr_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    break (pos, len);
                }
            };
            while buf.len() < hdr_end + 4 + content_len {
                let n = stream.read(&mut tmp).expect("read body");
                assert!(n > 0, "unexpected EOF in body");
                buf.extend_from_slice(&tmp[..n]);
            }
            let req_str = String::from_utf8_lossy(&buf[..hdr_end]);
            assert!(req_str.starts_with("POST /v1/workers/heartbeat HTTP/1.1"));
            let body_bytes = &buf[hdr_end + 4..hdr_end + 4 + content_len];
            let parsed: serde_json::Value = serde_json::from_slice(body_bytes).unwrap();
            assert_eq!(parsed["worker_id"], "unit-test-worker");
            assert_eq!(parsed["gpu"], true);
            assert_eq!(parsed["gpu_name"], "Test GPU");
            assert_eq!(parsed["gpu_backend"], "cuda");
            assert_eq!(parsed["vram_free_mb"], 8192);

            let resp_body = r#"{"ok":true,"node":{"worker":"unit-test-worker","online":true}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let cfg = WorkerConnectConfig {
            server_url: format!("http://127.0.0.1:{port}"),
            worker_id: "unit-test-worker".to_string(),
            gpu_enabled: true,
            gpu_name: Some("Test GPU".to_string()),
            gpu_backend: Some("cuda".to_string()),
            gpu_busy: Some(false),
            vram_free_mb: Some(8192),
            cpu_pct: Some(10.0),
            free_disk_gb: Some(100.0),
            ..Default::default()
        };

        let resp = send_heartbeat_once(&cfg).expect("send heartbeat");
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["node"]["worker"], "unit-test-worker");
        handle.join().unwrap();
    }

    #[test]
    fn execute_job_rejects_missing_payload_and_unknown_kind() {
        let no_payload = serde_json::json!({"kind": "gpu_norm_sat_batch"});
        assert!(execute_job(&no_payload).is_err());
        let unknown = serde_json::json!({"kind": "nope", "payload_b64": b64_encode(b"x")});
        assert!(execute_job(&unknown).is_err());
        let earley = serde_json::json!({"kind": "gpu_earley_batch", "payload_b64": b64_encode(b"x")});
        assert!(execute_job(&earley).is_err());
    }

    #[test]
    fn b64_roundtrip() {
        for data in [&b""[..], b"a", b"ab", b"abc", b"hello world"] {
            assert_eq!(b64_decode(&b64_encode(data)).unwrap(), data);
        }
    }

    #[test]
    fn execute_job_cyk_returns_canonical_res_json_with_readings() {
        let payload = serde_json::json!({"items": [[[0, "시장"]]]});
        let job = serde_json::json!({
            "kind": "gpu_cyk_batch",
            "payload_b64": b64_encode(&serde_json::to_vec(&payload).unwrap())
        });
        let exec = execute_job(&job).expect("cyk 실행");
        let body = b64_decode(&exec.result_b64).unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let first = &doc["results"][0];
        assert_eq!(first["ok"], true);
        assert!(first["readings"].as_array().is_some_and(|a| !a.is_empty()));
        assert!(
            klaw_knp::np::Res::from_json(first).is_some(),
            "결과가 klaw-knp Res JSON 왕복 형식이어야 함: {first}"
        );
    }

    #[test]
    fn execute_job_norm_sat_returns_knr1_response() {
        let req = klaw_gpu::BatchNormSatReq {
            problems: vec![vec![vec![(0, false)], vec![(0, true)]]],
        };
        let job = serde_json::json!({
            "kind": "gpu_norm_sat_batch",
            "payload_b64": b64_encode(&req.encode())
        });
        let exec = execute_job(&job).expect("norm_sat 실행");
        let body = b64_decode(&exec.result_b64).unwrap();
        let resp = klaw_gpu::BatchNormSatResp::decode(&body).expect("KNR1 디코딩");
        assert_eq!(resp.certs.len(), 1);
        assert!(exec.summary.contains("norm_sat 1 problems"));
    }

    #[test]
    fn execute_job_rejects_malformed_cyk_unit_text() {
        let payload = serde_json::json!({"items": [[[0, 123]]]});
        let job = serde_json::json!({
            "kind": "gpu_cyk_batch",
            "payload_b64": b64_encode(&serde_json::to_vec(&payload).unwrap())
        });
        assert!(execute_job(&job).is_err());
    }

    /// S -> A, A -> T A | T 인 작은 문법. 기호 0=S, 1=A(비단말), 2=T(단말).
    fn test_earley_grammar() -> klaw_gpu::Grammar {
        let rules = vec![
            klaw_gpu::Rule { lhs: 0, rhs: vec![1], req: 0 },
            klaw_gpu::Rule { lhs: 1, rhs: vec![2, 1], req: 1 << 2 },
            klaw_gpu::Rule { lhs: 1, rhs: vec![2], req: 1 << 2 },
        ];
        klaw_gpu::Grammar::new(3, 0b011, 0, rules, None, None, klaw_gpu::Limits::default())
            .expect("테스트 문법")
    }

    fn test_earley_req(g: &klaw_gpu::Grammar) -> klaw_gpu::BatchEarleyReq {
        klaw_gpu::BatchEarleyReq {
            bucket_max_len: 16,
            start_sym: 0,
            grammar_sha256: klaw_gpu::grammar_sha256(g),
            // 6어절(길이 버킷 B16, 성공) + 3어절(CPU 패스트패스, 마지막 기호가 비단말이라 실패)
            sentences: vec![vec![1 << 2; 6], vec![1 << 2, 1 << 2, 1 << 0]],
        }
    }

    fn earley_keb2_job(
        g: &klaw_gpu::Grammar,
        req: &klaw_gpu::BatchEarleyReq,
    ) -> serde_json::Value {
        let payload = klaw_gpu::EarleyJobPayload {
            grammar: g.clone(),
            request: req.clone(),
        }
        .encode()
        .expect("KEB2 encode");
        serde_json::json!({
            "kind": "gpu_earley_batch",
            "payload_b64": b64_encode(&payload),
        })
    }

    #[test]
    fn default_allowed_job_kinds_include_gpu_earley_batch() {
        let cfg = WorkerConnectConfig::default();
        for kind in ["gpu_norm_sat_batch", "gpu_cyk_batch", "gpu_earley_batch"] {
            assert!(
                cfg.allowed_job_kinds.iter().any(|k| k == kind),
                "기본 허용 종류에 {kind}가 없음: {:?}",
                cfg.allowed_job_kinds
            );
        }
    }

    #[test]
    fn execute_job_earley_runs_keb2_payload_and_matches_cpu() {
        let g = test_earley_grammar();
        let req = test_earley_req(&g);
        let exec = execute_job(&earley_keb2_job(&g, &req)).expect("earley 실행");
        assert!(exec.summary.contains("earley 2 sentences"), "{}", exec.summary);
        assert!(matches!(
            exec.backend.as_str(),
            "gpu" | "cpu-fastpath" | "cpu-fallback"
        ) || exec.backend.starts_with("gpu("));

        let body = b64_decode(&exec.result_b64).expect("result b64");
        assert_eq!(&body[0..4], b"KER1");
        let resp = klaw_gpu::BatchEarleyResp::decode(&body).expect("KER1 decode");
        assert_eq!(resp.items.len(), 2);
        assert!(resp.items[0].parsed);
        assert!(!resp.items[1].parsed);

        // 같은 격자를 직접 실행한 결과와 parsed/best_prefix/DAG가 일치해야 한다.
        // 실제 문법(TABLES)에 대한 ksem-earley CPU 참조 대조는 klaw-gpu tests/parity.rs에서 한다.
        let lattices: Vec<Vec<Vec<usize>>> = req
            .sentences
            .iter()
            .map(|masks| {
                masks
                    .iter()
                    .map(|m| {
                        let mut v = Vec::new();
                        let mut cur = *m;
                        while cur != 0 {
                            v.push(cur.trailing_zeros() as usize);
                            cur &= cur - 1;
                        }
                        v
                    })
                    .collect()
            })
            .collect();
        let cpu = klaw_gpu::earley_parse_batch(&g, &lattices, req.start_sym as usize, true)
            .expect("CPU 패리티");
        for (got, want) in resp.items.iter().zip(cpu.iter()) {
            assert_eq!(got.parsed, want.parsed);
            assert_eq!(got.best_prefix as usize, want.best_prefix);
            assert_eq!(got.dag, want.dag);
        }
    }

    #[test]
    fn execute_job_earley_rejects_legacy_keb1_without_grammar() {
        let g = test_earley_grammar();
        let req = test_earley_req(&g);
        let legacy = req.encode().expect("KEB1 encode");
        let job = serde_json::json!({
            "kind": "gpu_earley_batch",
            "payload_b64": b64_encode(&legacy),
        });
        let err = execute_job(&job).expect_err("문법 없는 KEB1은 실패해야 함");
        assert!(err.contains("KEB1"), "err={err}");
        assert!(err.contains("문법 본문이 없음"), "err={err}");
    }

    #[test]
    fn execute_job_earley_rejects_grammar_hash_mismatch() {
        let g = test_earley_grammar();
        let mut req = test_earley_req(&g);
        req.grammar_sha256[0] ^= 0xff;
        let err = execute_job(&earley_keb2_job(&g, &req)).expect_err("해시 불일치는 실패해야 함");
        assert!(err.contains("해시 불일치"), "err={err}");
    }

    #[test]
    fn execute_job_earley_rejects_tampered_keb2() {
        let g = test_earley_grammar();
        let req = test_earley_req(&g);
        let mut payload = klaw_gpu::EarleyJobPayload {
            grammar: g.clone(),
            request: req,
        }
        .encode()
        .unwrap();
        let last = payload.len() - 1;
        payload[last] ^= 0x01;
        let job = serde_json::json!({
            "kind": "gpu_earley_batch",
            "payload_b64": b64_encode(&payload),
        });
        let err = execute_job(&job).expect_err("변조된 KEB2는 실패해야 함");
        assert!(err.contains("체크섬") || err.contains("ChecksumMismatch"), "err={err}");
    }

    #[test]
    fn claim_payload_carries_vram_known() {
        let cfg = WorkerConnectConfig {
            worker_id: "claim-worker".to_string(),
            ..Default::default()
        };
        let kinds = vec!["gpu_earley_batch".to_string()];
        let measured = build_claim_payload(&cfg, &kinds, 0, true);
        assert_eq!(measured["vram_free_mb"], 0);
        assert_eq!(measured["vram_known"], true);
        let unknown = build_claim_payload(&cfg, &kinds, 0, false);
        assert_eq!(unknown["vram_free_mb"], 0);
        assert_eq!(unknown["vram_known"], false);
    }

    #[test]
    fn gpu_backend_cli_and_toml_selection() {
        let args_vk: Vec<String> = vec!["--gpu-backend", "vulkan", "--gpu-busy", "false", "--vram-free-mb", "8192"]
            .into_iter()
            .map(String::from)
            .collect();
        let (cfg_vk, _) = parse_worker_connect_args(&args_vk).expect("vulkan args");
        assert_eq!(cfg_vk.gpu_backend.as_deref(), Some("vulkan"));
        let p_vk = build_heartbeat_payload(&cfg_vk);
        assert_eq!(p_vk["gpu"], true);
        assert_eq!(p_vk["gpu_backend"], "vulkan");

        let args_auto: Vec<String> = vec!["--gpu-backend", "auto"]
            .into_iter()
            .map(String::from)
            .collect();
        let (cfg_auto, _) = parse_worker_connect_args(&args_auto).expect("auto args");
        assert_eq!(cfg_auto.gpu_backend, None);

        let args_cpu: Vec<String> = vec!["--gpu-backend", "cpu", "--vram-free-mb", "8192", "--gpu-busy", "false"]
            .into_iter()
            .map(String::from)
            .collect();
        let (cfg_cpu, _) = parse_worker_connect_args(&args_cpu).expect("cpu args");
        let p_cpu = build_heartbeat_payload(&cfg_cpu);
        assert_eq!(p_cpu["gpu"], false);
        assert_eq!(p_cpu["gpu_backend"], "cpu");
        assert_eq!(p_cpu["vram_free_mb"], 0);
        assert_eq!(p_cpu["vram_known"], false);

        let args_bad: Vec<String> = vec!["--gpu-backend", "invalid-backend"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_worker_connect_args(&args_bad).is_err());

        let toml_vk = "worker_id = \"vk-node\"\ngpu_backend = \"vulkan\"\n";
        let cfg_toml = parse_worker_toml(toml_vk).expect("toml vulkan");
        assert_eq!(cfg_toml.gpu_backend.as_deref(), Some("vulkan"));
    }

    #[test]
    fn heartbeat_counters_are_sent_only_when_configured() {
        // 기본 설정은 서버 회계를 덮지 않게 카운터 필드를 싣지 않는다 (#939).
        let base = WorkerConnectConfig {
            worker_id: "hb-node".to_string(),
            gpu_enabled: false,
            cpu_pct: Some(1.0),
            free_disk_gb: Some(1.0),
            ..Default::default()
        };
        let p = build_heartbeat_payload(&base);
        assert!(p.get("active_leases").is_none());
        assert!(p.get("completed_jobs").is_none());

        // 설정 파일에 명시한 값은 그대로 싣는다.
        let mut cfg = parse_worker_toml("worker_id = \"hb-node\"\nactive_leases = 2\ncompleted_jobs = 7\n")
            .expect("toml counters");
        cfg.gpu_enabled = false;
        cfg.cpu_pct = Some(1.0);
        cfg.free_disk_gb = Some(1.0);
        assert_eq!(cfg.active_leases, Some(2));
        let p = build_heartbeat_payload(&cfg);
        assert_eq!(p["active_leases"], 2);
        assert_eq!(p["completed_jobs"], 7);
    }

    #[test]
    fn worker_cycle_gates_gpu_claim_and_completes_closed_loop_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let port = listener.local_addr().unwrap().port();

        let handle = std::thread::spawn(move || {
            // Cycle 1: gated (vram 512 < min_idle 2048) -> only heartbeat arrives
            // Cycle 2: allowed (vram 4096 >= min_idle 2048 + hysteresis 256) -> heartbeat + claim + result
            for expected_path in [
                "/v1/workers/heartbeat",
                "/v1/workers/heartbeat",
                "/v1/workers/jobs/claim",
                "/v1/workers/jobs/job-0001/result",
            ] {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                let (hdr_end, content_len) = loop {
                    let n = stream.read(&mut tmp).expect("read");
                    assert!(n > 0, "unexpected EOF before headers");
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                        let len = hdr_str
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        break (pos, len);
                    }
                };
                while buf.len() < hdr_end + 4 + content_len {
                    let n = stream.read(&mut tmp).expect("read body");
                    assert!(n > 0, "unexpected EOF in body");
                    buf.extend_from_slice(&tmp[..n]);
                }
                let req_str = String::from_utf8_lossy(&buf[..hdr_end]);
                assert!(
                    req_str.starts_with(&format!("POST {expected_path} HTTP/1.1")),
                    "expected {expected_path}, got: {req_str}"
                );
                let body_bytes = &buf[hdr_end + 4..hdr_end + 4 + content_len];
                let parsed: serde_json::Value = serde_json::from_slice(body_bytes).unwrap();

                let resp_body = match expected_path {
                    "/v1/workers/heartbeat" => {
                        assert!(parsed.get("active_leases").is_none(), "기본 heartbeat 가 lease 수를 덮음");
                        assert!(parsed.get("completed_jobs").is_none(), "기본 heartbeat 가 완료 수를 덮음");
                        r#"{"ok":true,"node":{"worker":"loop-worker","online":true}}"#.to_string()
                    }
                    "/v1/workers/jobs/claim" => {
                        assert_eq!(parsed["worker_id"], "loop-worker");
                        assert_eq!(parsed["vram_free_mb"], 4096);
                        {
                            let req = klaw_gpu::BatchNormSatReq {
                                problems: vec![vec![vec![(0, false)], vec![(0, true)]]],
                            };
                            format!(
                                "{{\"ok\":true,\"job\":{{\"job_id\":\"job-0001\",\"kind\":\"gpu_norm_sat_batch\",\"shard_id\":\"law_p01\",\"status\":\"running\",\"payload_b64\":\"{}\"}}}}",
                                b64_encode(&req.encode())
                            )
                        }
                    }
                    "/v1/workers/jobs/job-0001/result" => {
                        assert_eq!(parsed["worker_id"], "loop-worker");
                        assert_eq!(parsed["status"], "completed");
                        assert!(parsed["result_b64"].as_str().is_some_and(|s| !s.is_empty()));
                        assert!(parsed["backend"].as_str().is_some_and(|s| !s.is_empty()));
                        r#"{"ok":true,"job":{"job_id":"job-0001","status":"completed"}}"#.to_string()
                    }
                    _ => unreachable!(),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let mut cfg = WorkerConnectConfig {
            server_url: format!("http://127.0.0.1:{port}"),
            worker_id: "loop-worker".to_string(),
            min_idle_vram_mb: 2048,
            vram_hysteresis_mb: 256,
            busy_hysteresis_pct: 5,
            gpu_enabled: true,
            gpu_backend: Some("vulkan".to_string()),
            gpu_busy: Some(false),
            vram_free_mb: Some(512),
            cpu_pct: Some(5.0),
            free_disk_gb: Some(100.0),
            allowed_job_kinds: vec!["gpu_norm_sat_batch".to_string()],
            claim_jobs: true,
            ..Default::default()
        };
        let mut gate = build_idle_vram_gate(&cfg);

        // Cycle 1: 512 MB < 2048 MB -> gated, no GPU claim issued
        let c1 = run_worker_cycle(&mut cfg, &mut gate, 100.0).expect("cycle 1");
        assert_eq!(c1["gate_allowed"], false);
        assert_eq!(c1["gate_reason"], "insufficient_vram");
        assert!(c1["claimed_job"].is_null());

        // Cycle 2: after cooldown (>10s) and above hysteresis (2048 + 256 = 2304 MB) -> claims & reports result
        cfg.vram_free_mb = Some(4096);
        let c2 = run_worker_cycle(&mut cfg, &mut gate, 120.0).expect("cycle 2");
        assert_eq!(c2["gate_allowed"], true);
        assert_eq!(c2["claimed_job"]["job_id"], "job-0001");
        assert_eq!(c2["result"]["ok"], true);
        assert_eq!(cfg.completed_jobs, None, "완료 수는 서버가 센다");

        handle.join().unwrap();
    }

    #[test]
    fn worker_cycle_executes_gpu_earley_batch_keb2_job_end_to_end() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let port = listener.local_addr().unwrap().port();
        let g = test_earley_grammar();
        let req = test_earley_req(&g);
        let payload = klaw_gpu::EarleyJobPayload {
            grammar: g.clone(),
            request: req,
        }
        .encode()
        .expect("KEB2 encode");
        let payload_b64 = b64_encode(&payload);

        let handle = std::thread::spawn(move || {
            for expected_path in [
                "/v1/workers/heartbeat",
                "/v1/workers/jobs/claim",
                "/v1/workers/jobs/job-899/result",
            ] {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                let (hdr_end, content_len) = loop {
                    let n = stream.read(&mut tmp).expect("read");
                    assert!(n > 0, "unexpected EOF before headers");
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                        let len = hdr_str
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        break (pos, len);
                    }
                };
                while buf.len() < hdr_end + 4 + content_len {
                    let n = stream.read(&mut tmp).expect("read body");
                    assert!(n > 0, "unexpected EOF in body");
                    buf.extend_from_slice(&tmp[..n]);
                }
                let req_str = String::from_utf8_lossy(&buf[..hdr_end]);
                assert!(
                    req_str.starts_with(&format!("POST {expected_path} HTTP/1.1")),
                    "expected {expected_path}, got: {req_str}"
                );
                let body_bytes = &buf[hdr_end + 4..hdr_end + 4 + content_len];
                let parsed: serde_json::Value = serde_json::from_slice(body_bytes).unwrap();

                let resp_body = match expected_path {
                    "/v1/workers/heartbeat" => {
                        r#"{"ok":true,"node":{"worker":"earley-worker","online":true}}"#.to_string()
                    }
                    "/v1/workers/jobs/claim" => {
                        assert_eq!(parsed["worker_id"], "earley-worker");
                        assert!(
                            parsed["allowed_job_kinds"]
                                .as_array()
                                .is_some_and(|ks| ks.iter().any(|k| k == "gpu_earley_batch")),
                            "기본 허용 종류로 gpu_earley_batch를 요청해야 함: {parsed}"
                        );
                        format!(
                            "{{\"ok\":true,\"job\":{{\"job_id\":\"job-899\",\"kind\":\"gpu_earley_batch\",\"batch_kind\":\"gpu_earley_batch\",\"shard_id\":\"law_p01\",\"status\":\"running\",\"payload_b64\":\"{payload_b64}\"}}}}"
                        )
                    }
                    "/v1/workers/jobs/job-899/result" => {
                        assert_eq!(parsed["worker_id"], "earley-worker");
                        assert_eq!(parsed["status"], "completed");
                        assert!(parsed["summary"]
                            .as_str()
                            .is_some_and(|s| s.contains("earley 2 sentences")));
                        assert!(parsed["backend"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty()));
                        let body = b64_decode(parsed["result_b64"].as_str().expect("result_b64"))
                            .expect("result b64");
                        assert_eq!(&body[0..4], b"KER1");
                        let resp = klaw_gpu::BatchEarleyResp::decode(&body).expect("KER1 decode");
                        assert_eq!(resp.items.len(), 2);
                        assert!(resp.items[0].parsed);
                        r#"{"ok":true,"job":{"job_id":"job-899","status":"completed"}}"#.to_string()
                    }
                    _ => unreachable!(),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let mut cfg = WorkerConnectConfig {
            server_url: format!("http://127.0.0.1:{port}"),
            worker_id: "earley-worker".to_string(),
            gpu_enabled: true,
            gpu_backend: Some("vulkan".to_string()),
            gpu_busy: Some(false),
            vram_free_mb: Some(4096),
            cpu_pct: Some(5.0),
            free_disk_gb: Some(100.0),
            claim_jobs: true,
            ..Default::default()
        };
        let mut gate = build_idle_vram_gate(&cfg);
        let out = run_worker_cycle(&mut cfg, &mut gate, 100.0).expect("earley worker cycle");
        assert_eq!(out["claimed_job"]["job_id"], "job-899");
        assert_eq!(out["result"]["ok"], true);
        assert_eq!(cfg.completed_jobs, None, "완료 수는 서버가 센다");
        handle.join().unwrap();
    }
}

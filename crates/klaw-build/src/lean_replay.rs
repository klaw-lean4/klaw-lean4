//! `#1018` Chunk 2: 모듈 `M` 별 전이적 `import` 클로저 `.olean` 머클 해시 캐시
//! (`.lake/klaw_replay_cache.json`) 및 릴리스 게이트용 `KLAW_STRICT_FRESH_REPLAY=1`
//! 전체 `--fresh` 커널 리플레이 모드.

use klaw_pack::pyjson::indent1;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const REPLAY_CACHE_SCHEMA: u32 = 2;
pub const REPLAY_CACHE_REL: &str = ".lake/klaw_replay_cache.json";

#[derive(Clone, Debug)]
pub struct ReplayOpts {
    pub cache_enabled: bool,
    pub strict_fresh: bool,
    pub leanchecker_bin_override: Option<PathBuf>,
    pub ext_olean_roots_override: Option<Vec<PathBuf>>,
}

impl ReplayOpts {
    pub fn from_env(cache_enabled: bool) -> Self {
        let strict_fresh = crate::env_flag("KLAW_STRICT_FRESH_REPLAY", false);
        let leanchecker_bin_override = std::env::var("KLAW_LEANCHECKER_BIN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Self {
            cache_enabled,
            strict_fresh,
            leanchecker_bin_override,
            ext_olean_roots_override: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeancheckerIdentity {
    pub sha256_tag: String,
    pub bin_path: PathBuf,
    /// `lake env <exec_prog> ...` 에 전달할 실행 바이너리 경로.
    /// 해시된 `bin_path` 를 직접 실행해 캐시 키 정체성과 실제 실행 바이너리의 불일치를 원천 차단한다 (`INV-03`).
    pub exec_prog: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReplayCacheFile {
    pub schema: u32,
    pub lean_toolchain: String,
    pub leanchecker_sha256: String,
    #[serde(default)]
    pub lake_config_sha256: String,
    #[serde(default)]
    pub verified_modules: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct ClosureComputation {
    pub ordered_targets: Vec<String>,
    pub closures: BTreeMap<String, String>,
    pub lake_config_sha256: String,
    pub ext_complete: bool,
    pub unresolved_ext: Vec<String>,
}

#[derive(Clone, Debug)]
struct ModuleNode {
    olean_rel: String,
    olean_sha256: String,
    proj_imports: Vec<String>,
    ext_imports: Vec<String>,
}

#[derive(Clone, Debug)]
struct ExtOleanNode {
    olean_key: String,
    olean_sha256: String,
    imports: Vec<String>,
}

fn is_kernel_replay_module(m: &str) -> bool {
    m == "KLawC.Core"
        || m.starts_with("KLawC.Core.")
        || m == "KLawC.Theories"
        || m.starts_with("KLawC.Theories.")
        || m == "KLawC.AuditCmd"
        || m == "KLawC.Audit"
}

fn update_len_prefixed(h: &mut Sha256, s: &str) {
    h.update((s.len() as u64).to_le_bytes());
    h.update(s.as_bytes());
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn sanitize_elan_toolchain_dir(toolchain: &str) -> String {
    // elan 규칙: `leanprover/lean4:v4.35.0` -> `leanprover--lean4---v4.35.0`
    let mut out = String::with_capacity(toolchain.len() + 8);
    for ch in toolchain.chars() {
        match ch {
            '/' => out.push_str("--"),
            ':' => out.push_str("---"),
            _ => out.push(ch),
        }
    }
    out
}

fn elan_leanchecker_candidate(toolchain: &str) -> Option<PathBuf> {
    if toolchain.is_empty() {
        return None;
    }
    let elan_home = std::env::var_os("ELAN_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".elan"))
        })?;
    let exe_name = format!("leanchecker{}", std::env::consts::EXE_SUFFIX);
    let cand = elan_home
        .join("toolchains")
        .join(sanitize_elan_toolchain_dir(toolchain))
        .join("bin")
        .join(exe_name);
    if cand.is_file() {
        Some(cand)
    } else {
        None
    }
}

fn probe_leanchecker_via_lake(lean_dir: &Path, lake_exe: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    let out = Command::new(lake_exe)
        .args(["env", "sh", "-c", "command -v leanchecker"])
        .current_dir(lean_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    #[cfg(windows)]
    let out = Command::new(lake_exe)
        .args(["env", "cmd", "/C", "where leanchecker"])
        .current_dir(lean_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    #[cfg(not(any(unix, windows)))]
    return None;

    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let p = PathBuf::from(first);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

fn probe_lean_libdir_via_lake(lean_dir: &Path, lake_exe: &str) -> Option<PathBuf> {
    let out = Command::new(lake_exe)
        .args(["env", "lean", "--print-libdir"])
        .current_dir(lean_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let raw = PathBuf::from(first);
    let p = if raw.is_relative() {
        lean_dir.join(raw)
    } else {
        raw
    };
    if p.is_dir() {
        Some(p)
    } else {
        None
    }
}

fn probe_lake_env_lean_path(lean_dir: &Path, lake_exe: &str) -> Option<std::ffi::OsString> {
    #[cfg(unix)]
    let out = Command::new(lake_exe)
        .args(["env", "printenv", "LEAN_PATH"])
        .current_dir(lean_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    #[cfg(windows)]
    let out = Command::new(lake_exe)
        .args(["env", "cmd", "/C", "if defined LEAN_PATH echo %LEAN_PATH%"])
        .current_dir(lean_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    #[cfg(not(any(unix, windows)))]
    return None;

    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(std::ffi::OsString::from(trimmed))
    }
}

/// `leanchecker` 실제 실행 바이너리의 정규화 절대경로와 SHA-256 정체성을 함께 확정한다 (`INV-03`).
/// - 상대 경로 `KLAW_LEANCHECKER_BIN` 이 `cwd` 와 `current_dir(lean_dir)` 차이로 다른 파일을 실행하지 않도록
///   `fs::canonicalize` 된 절대 경로로 해시·실행·sysroot 도출을 일원화한다.
/// - `lake` 래퍼 해시로 대체하지 않는다: 실제 `leanchecker` 바이너리를 찾지 못하면 `Ok(None)` 을 반환해
///   캐시 적중을 비활성화하고 전수 리플레이로 폴백한다 (과소 무효화 금지).
pub fn resolve_leanchecker_identity(
    lean_dir: &Path,
    toolchain: &str,
    lake_exe: &str,
    override_bin: Option<&Path>,
) -> Result<Option<LeancheckerIdentity>, String> {
    if let Some(ov) = override_bin {
        if !ov.is_file() {
            return Err(format!(
                "KLAW_LEANCHECKER_BIN 경로가 일반 파일이 아님: {}",
                ov.display()
            ));
        }
        let canon = fs::canonicalize(ov).map_err(|e| {
            format!(
                "KLAW_LEANCHECKER_BIN 절대경로 정규화 실패 ({}): {e}",
                ov.display()
            )
        })?;
        let sha = crate::sha256_file(&canon.to_string_lossy())
            .map_err(|e| format!("leanchecker 해시 실패 ({}): {e}", canon.display()))?;
        return Ok(Some(LeancheckerIdentity {
            sha256_tag: format!("override:{sha}"),
            exec_prog: canon.to_string_lossy().into_owned(),
            bin_path: canon,
        }));
    }
    if let Some(probed) = probe_leanchecker_via_lake(lean_dir, lake_exe) {
        if let Ok(canon) = fs::canonicalize(&probed) {
            if let Ok(sha) = crate::sha256_file(&canon.to_string_lossy()) {
                return Ok(Some(LeancheckerIdentity {
                    sha256_tag: format!("probed:{sha}"),
                    exec_prog: canon.to_string_lossy().into_owned(),
                    bin_path: canon,
                }));
            }
        }
    }
    if let Some(elan_bin) = elan_leanchecker_candidate(toolchain) {
        if let Ok(canon) = fs::canonicalize(&elan_bin) {
            if let Ok(sha) = crate::sha256_file(&canon.to_string_lossy()) {
                return Ok(Some(LeancheckerIdentity {
                    sha256_tag: format!("elan:{sha}"),
                    exec_prog: canon.to_string_lossy().into_owned(),
                    bin_path: canon,
                }));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
pub fn resolve_leanchecker_sha256(
    lean_dir: &Path,
    toolchain: &str,
    lake_exe: &str,
    override_bin: Option<&Path>,
) -> Result<Option<String>, String> {
    Ok(
        resolve_leanchecker_identity(lean_dir, toolchain, lake_exe, override_bin)?
            .map(|id| id.sha256_tag),
    )
}

/// 리플레이 대상 모듈 수집: 디렉터리 읽기·메타데이터 실패를 침묵 스킵하지 않고 `Err` 로 승격한다 (`INV-03`).
pub fn collect_replay_modules_checked(
    lean_dir: &Path,
    root_mod: &str,
) -> Result<Vec<String>, String> {
    let root_dir = lean_dir.join(root_mod.replace('.', "/"));
    if !root_dir.is_dir() {
        return Err(format!(
            "replay 루트 디렉터리 누락 또는 일반 디렉터리가 아님: {}",
            root_dir.display()
        ));
    }
    let mut mods = Vec::new();
    let mut stack = vec![root_dir];
    while let Some(d) = stack.pop() {
        let rd = fs::read_dir(&d)
            .map_err(|e| format!("replay 모듈 디렉터리 읽기 실패 ({}): {e}", d.display()))?;
        for ent_res in rd {
            let ent = ent_res
                .map_err(|e| format!("replay 디렉터리 엔트리 읽기 실패 ({}): {e}", d.display()))?;
            let p = ent.path();
            let md = fs::metadata(&p)
                .map_err(|e| format!("replay 경로 메타데이터 확인 실패 ({}): {e}", p.display()))?;
            if md.is_dir() {
                stack.push(p);
            } else if md.is_file() && p.extension().and_then(|s| s.to_str()) == Some("lean") {
                let rel = p
                    .strip_prefix(lean_dir)
                    .map_err(|e| format!("상대경로 변환 실패 ({}): {e}", p.display()))?;
                let s = rel.to_string_lossy().replace('\\', "/");
                if let Some(stem) = s.strip_suffix(".lean") {
                    mods.push(stem.replace('/', "."));
                }
            }
        }
    }
    mods.sort();
    mods.dedup();
    Ok(mods)
}

/// `.lean` 소스를 엄격 UTF-8 로 읽어 `(has_prelude, imports)` 를 추출한다.
/// 파일 읽기 또는 UTF-8 디코딩 실패 시 빈 목록으로 축소하지 않고 즉시 `Err` 를 반환한다 (`INV-03`).
pub fn parse_lean_imports_checked(src_path: &Path) -> Result<(bool, Vec<String>), String> {
    let text = fs::read_to_string(src_path).map_err(|e| {
        format!(
            "Lean 소스 파일 읽기 또는 UTF-8 검증 실패 ({}): {e}",
            src_path.display()
        )
    })?;
    let mut imports = Vec::new();
    let mut has_prelude = false;
    let mut block_depth: usize = 0;

    for raw_line in text.lines() {
        let mut clean = String::with_capacity(raw_line.len());
        let mut chars = raw_line.chars().peekable();
        while let Some(c) = chars.next() {
            if block_depth == 0 && c == '-' && chars.peek() == Some(&'-') {
                break;
            }
            if c == '/' && chars.peek() == Some(&'-') {
                block_depth += 1;
                chars.next();
                continue;
            }
            if block_depth > 0 && c == '-' && chars.peek() == Some(&'/') {
                block_depth -= 1;
                chars.next();
                continue;
            }
            if block_depth == 0 {
                clean.push(c);
            }
        }
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
        }
        fn strip_kw_ws<'a>(input: &'a str, kw: &str) -> Option<&'a str> {
            let r = input.strip_prefix(kw)?;
            if r.starts_with(char::is_whitespace) {
                Some(r.trim_start())
            } else {
                None
            }
        }
        if imports.is_empty() && (trimmed == "prelude" || strip_kw_ws(trimmed, "prelude").is_some())
        {
            has_prelude = true;
            continue;
        }
        let after_vis = strip_kw_ws(trimmed, "public")
            .or_else(|| strip_kw_ws(trimmed, "private"))
            .or_else(|| strip_kw_ws(trimmed, "meta"))
            .unwrap_or(trimmed);
        let Some(after_import) = strip_kw_ws(after_vis, "import") else {
            // Lean 4 문법상 모듈 헤더(`prelude? import*`)가 끝나고 첫 선언·명령이 시작되면 이후 줄에는 import 가 올 수 없다.
            break;
        };
        let rest = strip_kw_ws(after_import, "all").unwrap_or(after_import);
        for tok in rest.split_whitespace() {
            if tok
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
            {
                imports.push(tok.to_string());
            } else {
                break;
            }
        }
    }
    Ok((has_prelude, imports))
}

fn read_le_u64(data: &[u8], off: usize, ctx: &Path) -> Result<u64, String> {
    let end = off
        .checked_add(8)
        .ok_or_else(|| format!("olean 오프셋 오버플로: {}", ctx.display()))?;
    let slice = data
        .get(off..end)
        .ok_or_else(|| format!("olean 헤더 범위 초과 ({off}..{end}): {}", ctx.display()))?;
    let mut arr = [0u8; 8];
    arr.copy_from_slice(slice);
    Ok(u64::from_le_bytes(arr))
}

fn olean_ptr_to_off(
    ptr: u64,
    base_addr: u64,
    data_len: usize,
    need: usize,
    ctx: &Path,
) -> Result<usize, String> {
    if (ptr & 1) != 0 {
        return Err(format!(
            "olean 힙 포인터에 스칼라 태그 검출: {}",
            ctx.display()
        ));
    }
    if ptr < base_addr {
        return Err(format!(
            "olean 포인터가 base_addr 보다 작음 (0x{ptr:x} < 0x{base_addr:x}): {}",
            ctx.display()
        ));
    }
    let off_u64 = ptr - base_addr;
    let off = usize::try_from(off_u64)
        .map_err(|_| format!("olean 오프셋 변환 실패: {}", ctx.display()))?;
    if off < 88 {
        return Err(format!(
            "olean 객체 오프셋이 헤더 영역(88B) 내부를 가리킴 ({off}): {}",
            ctx.display()
        ));
    }
    let end = off
        .checked_add(need)
        .ok_or_else(|| format!("olean 객체 끝 오프셋 오버플로: {}", ctx.display()))?;
    if end > data_len {
        return Err(format!(
            "olean 객체가 파일 끝을 초과함 ({end} > {data_len}): {}",
            ctx.display()
        ));
    }
    Ok(off)
}

/// Lean 4 v2 `.olean` (`b"olean\x02"`) 바이너리의 `ModuleData.imports` 배열에서
/// 컴파일된 직접 import 모듈 목록을 무손실 추출한다.
/// - `olean\x02` 매직이 아닌 합성 테스트 픽스처는 `Ok(None)` 을 반환한다.
/// - `olean\x02` 매직을 가진 실제 `.olean` 이 손상·절단된 경우 즉시 `Err` 로 실패해 공허 통과를 막는다 (`INV-03`).
pub fn parse_olean_v2_imports(data: &[u8], ctx_path: &Path) -> Result<Option<Vec<String>>, String> {
    if !data.starts_with(b"olean\x02") {
        return Ok(None);
    }
    if data.len() < 96 {
        return Err(format!(
            "손상된 Lean v2 .olean 파일 (96바이트 미만: {}B): {}",
            data.len(),
            ctx_path.display()
        ));
    }
    let base_addr = read_le_u64(data, 80, ctx_path)?;
    let root_ptr = read_le_u64(data, 88, ctx_path)?;
    let root_off = olean_ptr_to_off(root_ptr, base_addr, data.len(), 16, ctx_path)?;
    let root_nobjs = data[root_off + 6];
    let root_tag = data[root_off + 7];
    if root_tag != 0 || root_nobjs < 1 {
        return Err(format!(
            "손상된 .olean ModuleData 루트 생성자 (tag={root_tag}, nobjs={root_nobjs}): {}",
            ctx_path.display()
        ));
    }
    let arr_ptr = read_le_u64(data, root_off + 8, ctx_path)?;
    let arr_off = olean_ptr_to_off(arr_ptr, base_addr, data.len(), 24, ctx_path)?;
    let arr_tag = data[arr_off + 7];
    if arr_tag != 246 {
        return Err(format!(
            "손상된 .olean imports 배열 태그 ({arr_tag} != 246): {}",
            ctx_path.display()
        ));
    }
    let arr_sz_u64 = read_le_u64(data, arr_off + 8, ctx_path)?;
    let arr_sz = usize::try_from(arr_sz_u64)
        .ok()
        .filter(|&n| n <= 262_144)
        .ok_or_else(|| {
            format!(
                "비정상적인 .olean imports 배열 크기 ({arr_sz_u64}): {}",
                ctx_path.display()
            )
        })?;
    let elem_bytes = arr_sz
        .checked_mul(8)
        .ok_or_else(|| format!("olean 배열 바이트 오버플로: {}", ctx_path.display()))?;
    let _ = olean_ptr_to_off(arr_ptr, base_addr, data.len(), 24 + elem_bytes, ctx_path)?;

    let mut out = Vec::with_capacity(arr_sz);
    for i in 0..arr_sz {
        let imp_ptr = read_le_u64(data, arr_off + 24 + i * 8, ctx_path)?;
        let imp_off = olean_ptr_to_off(imp_ptr, base_addr, data.len(), 16, ctx_path)?;
        let imp_nobjs = data[imp_off + 6];
        let imp_tag = data[imp_off + 7];
        if imp_tag != 0 || imp_nobjs < 1 {
            return Err(format!(
                "손상된 .olean Import 원소 생성자 (tag={imp_tag}, nobjs={imp_nobjs}): {}",
                ctx_path.display()
            ));
        }
        let mut cur = read_le_u64(data, imp_off + 8, ctx_path)?;
        let mut parts: Vec<String> = Vec::new();
        let mut depth = 0usize;
        while (cur & 1) == 0 {
            depth += 1;
            if depth > 256 {
                return Err(format!(
                    "손상된 .olean Name 체인 (깊이 > 256): {}",
                    ctx_path.display()
                ));
            }
            let noff = olean_ptr_to_off(cur, base_addr, data.len(), 24, ctx_path)?;
            let ntag = data[noff + 7];
            let pre = read_le_u64(data, noff + 8, ctx_path)?;
            let arg = read_le_u64(data, noff + 16, ctx_path)?;
            match ntag {
                1 => {
                    let soff = olean_ptr_to_off(arg, base_addr, data.len(), 32, ctx_path)?;
                    let stag = data[soff + 7];
                    if stag != 249 {
                        return Err(format!(
                            "손상된 .olean Name.str 문자열 태그 ({stag} != 249): {}",
                            ctx_path.display()
                        ));
                    }
                    let sbytes_u64 = read_le_u64(data, soff + 8, ctx_path)?;
                    let sbytes = usize::try_from(sbytes_u64)
                        .ok()
                        .filter(|&n| (1..=65_536).contains(&n))
                        .ok_or_else(|| {
                            format!(
                                "비정상적인 .olean 문자열 바이트 길이 ({sbytes_u64}): {}",
                                ctx_path.display()
                            )
                        })?;
                    let _ = olean_ptr_to_off(arg, base_addr, data.len(), 32 + sbytes, ctx_path)?;
                    let s = std::str::from_utf8(&data[soff + 32..soff + 32 + sbytes - 1]).map_err(
                        |e| format!("손상된 .olean 모듈명 UTF-8 ({}): {e}", ctx_path.display()),
                    )?;
                    parts.push(s.to_string());
                    cur = pre;
                }
                2 => {
                    if (arg & 1) == 1 {
                        parts.push((arg >> 1).to_string());
                        cur = pre;
                    } else {
                        return Err(format!(
                            "지원되지 않는 .olean big-nat 모듈명 성분: {}",
                            ctx_path.display()
                        ));
                    }
                }
                other => {
                    return Err(format!(
                        "알 수 없는 .olean Name 생성자 태그 ({other}): {}",
                        ctx_path.display()
                    ));
                }
            }
        }
        if !parts.is_empty() {
            parts.reverse();
            out.push(parts.join("."));
        }
    }
    Ok(Some(out))
}

/// `.olean` 본체와 Lean 모듈 시스템 부속 파일(`.olean.server`, `.olean.private`) 전체를 묶어 해시하고,
/// `olean\x02` 바이너리 헤더가 있으면 컴파일된 import 목록도 함께 반환한다.
fn hash_olean_bundle(ol: &Path) -> Result<(String, Option<Vec<String>>), String> {
    let md = fs::metadata(ol).map_err(|e| {
        format!(
            ".olean 파일 누락 또는 메타데이터 읽기 실패 ({}): {e}",
            ol.display()
        )
    })?;
    if !md.is_file() || md.len() == 0 {
        return Err(format!(
            ".olean 파일이 일반 파일이 아니거나 비어 있음: {}",
            ol.display()
        ));
    }
    let bytes =
        fs::read(ol).map_err(|e| format!(".olean 파일 읽기 실패 ({}): {e}", ol.display()))?;
    let v2_imports = parse_olean_v2_imports(&bytes, ol)?;

    let mut h = Sha256::new();
    update_len_prefixed(&mut h, "olean_bundle_v2");
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(&bytes);

    for ext_suffix in ["server", "private"] {
        let mut sib_os = ol.as_os_str().to_owned();
        sib_os.push(format!(".{ext_suffix}"));
        let sib = PathBuf::from(sib_os);
        match fs::read(&sib) {
            Ok(sb) => {
                update_len_prefixed(&mut h, ext_suffix);
                h.update(&[1u8]);
                h.update((sb.len() as u64).to_le_bytes());
                h.update(&sb);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                update_len_prefixed(&mut h, ext_suffix);
                h.update(&[0u8]);
            }
            Err(e) => {
                return Err(format!(
                    ".olean 부속 파일 읽기 실패 ({}): {e}",
                    sib.display()
                ));
            }
        }
    }

    Ok((hex_lower(&h.finalize()), v2_imports))
}

/// `lean-toolchain`, `lakefile.toml`, `lakefile.lean`, `lake-manifest.json` 의 바이트 해시를 계산한다.
pub fn hash_lake_configs(lean_dir: &Path) -> Result<String, String> {
    let mut h = Sha256::new();
    update_len_prefixed(&mut h, "klaw_lake_configs_v2");
    for cfg in [
        "lean-toolchain",
        "lakefile.toml",
        "lakefile.lean",
        "lake-manifest.json",
    ] {
        let p = lean_dir.join(cfg);
        update_len_prefixed(&mut h, cfg);
        match fs::read(&p) {
            Ok(bytes) => {
                h.update(&[1u8]);
                h.update((bytes.len() as u64).to_le_bytes());
                h.update(&bytes);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                h.update(&[0u8]);
            }
            Err(e) => {
                return Err(format!("Lake 설정 파일 읽기 실패 ({}): {e}", p.display()));
            }
        }
    }
    Ok(hex_lower(&h.finalize()))
}

pub fn discover_ext_olean_roots(
    lean_dir: &Path,
    lake_exe: &str,
    lc_id: Option<&LeancheckerIdentity>,
    override_roots: Option<&[PathBuf]>,
) -> Result<Vec<PathBuf>, String> {
    if let Some(ov) = override_roots {
        return Ok(ov.to_vec());
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    let proj_lib = lean_dir.join(".lake/build/lib/lean");
    let proj_lib_canon = fs::canonicalize(&proj_lib).ok();

    let push_unique = |roots: &mut Vec<PathBuf>, cand: PathBuf| {
        if !cand.is_dir() {
            return;
        }
        if let (Some(pc), Ok(cc)) = (&proj_lib_canon, fs::canonicalize(&cand)) {
            if pc == &cc {
                return;
            }
        } else if cand == proj_lib {
            return;
        }
        if !roots.contains(&cand) {
            roots.push(cand);
        }
    };

    let normalize_lp_entry = |p: PathBuf| -> PathBuf {
        if p.is_relative() {
            lean_dir.join(p)
        } else {
            p
        }
    };

    // 1. 실제 실행은 override 여부와 무관하게 항상 `lake env <exec_prog>` 이므로
    //    `lake env` 가 구성한 `LEAN_PATH` 를 항상 최우선 조회한다 (`INV-03`).
    if let Some(lake_lp) = probe_lake_env_lean_path(lean_dir, lake_exe) {
        for p in std::env::split_paths(&lake_lp) {
            push_unique(&mut roots, normalize_lp_entry(p));
        }
    }

    // 2. Lake 외부 패키지 빌드 출력 (`.lake/packages/<pkg>/.lake/build/lib/lean`)
    let pkgs_dir = lean_dir.join(".lake/packages");
    if pkgs_dir.exists() {
        let rd = fs::read_dir(&pkgs_dir).map_err(|e| {
            format!(
                "Lake packages 디렉터리 읽기 실패 ({}): {e}",
                pkgs_dir.display()
            )
        })?;
        let mut pkg_paths = Vec::new();
        for ent_res in rd {
            let ent = ent_res.map_err(|e| {
                format!(
                    "Lake packages 엔트리 읽기 실패 ({}): {e}",
                    pkgs_dir.display()
                )
            })?;
            pkg_paths.push(ent.path());
        }
        pkg_paths.sort();
        for pkg in pkg_paths {
            push_unique(&mut roots, pkg.join(".lake/build/lib/lean"));
            push_unique(&mut roots, pkg.join("build/lib/lean"));
        }
    }

    // 3. 확정된 leanchecker 바이너리의 상위 sysroot (`<sysroot>/lib/lean`) — 부모 LEAN_PATH 보다 반드시 우선!
    if let Some(id) = lc_id {
        if let Some(sysroot) = id.bin_path.parent().and_then(|b| b.parent()) {
            push_unique(&mut roots, sysroot.join("lib").join("lean"));
        }
    }

    // 4. 위 경로들에 `Init.olean` 이 없으면 `lake env lean --print-libdir` 폴백 조회
    let has_init = roots.iter().any(|r| r.join("Init.olean").is_file());
    if !has_init {
        if let Some(libdir) = probe_lean_libdir_via_lake(lean_dir, lake_exe) {
            push_unique(&mut roots, normalize_lp_entry(libdir));
        }
    }

    // 5. 부모 프로세스 LEAN_PATH 는 sysroot 뒤에 후순위 폴백으로만 추가해 코어 .olean 가로채기를 막는다
    if let Some(lp) = std::env::var_os("LEAN_PATH") {
        for p in std::env::split_paths(&lp) {
            push_unique(&mut roots, normalize_lp_entry(p));
        }
    }

    Ok(roots)
}

fn resolve_one_ext_olean(
    ext_mod: &str,
    ext_roots: &[PathBuf],
) -> Result<Option<ExtOleanNode>, String> {
    let rel_stem = ext_mod.replace('.', "/");
    let rel_olean = format!("{rel_stem}.olean");
    for (idx, root) in ext_roots.iter().enumerate() {
        let cand = root.join(&rel_olean);
        if !cand.exists() {
            continue;
        }
        let (olean_sha256, v2_imports_opt) = hash_olean_bundle(&cand)?;
        let imports = match v2_imports_opt {
            Some(imps) => imps,
            None => {
                // 합성 테스트용 외부 `.olean` 은 같은 루트의 `<Mod>.lean` 이 있을 때 전이 import 를 읽는다.
                let sib_lean = root.join(format!("{rel_stem}.lean"));
                if sib_lean.exists() {
                    let (_, imps) = parse_lean_imports_checked(&sib_lean)?;
                    imps
                } else {
                    Vec::new()
                }
            }
        };
        return Ok(Some(ExtOleanNode {
            olean_key: format!("ext:{idx}:{rel_olean}"),
            olean_sha256,
            imports,
        }));
    }
    Ok(None)
}

/// 프로젝트 내 모든 리플레이 대상 모듈(`KLawC` 루트 + `KLawC/**` 하위 모듈)의
/// 전이적 `import` 클로저 `.olean` 머클 해시(`closure_hash(M)`)를 계산한다.
/// - 프로젝트 `.olean` 뿐 아니라 도달 가능한 모든 외부(Lean 코어·패키지) `.olean` 의 상대경로·SHA-256 과
///   `lakefile.toml`/`lake-manifest.json` 설정 해시를 클로저 키에 포함한다 (`#1018` INV-03, INV-06).
pub fn compute_module_closure_hashes_with_ext(
    lean_dir: &Path,
    toolchain: &str,
    leanchecker_sha256: &str,
    ext_roots: &[PathBuf],
) -> Result<ClosureComputation, String> {
    let lake_config_sha256 = hash_lake_configs(lean_dir)?;
    let sub_mods = collect_replay_modules_checked(lean_dir, "KLawC")?;
    if sub_mods.is_empty() {
        return Err("replay 할 모듈이 없음 (KLawC/)".into());
    }
    let root_lean = lean_dir.join("KLawC.lean");
    if !root_lean.is_file() {
        return Err(format!(
            "replay 루트 모듈 파일 누락: {}",
            root_lean.display()
        ));
    }

    let mut ordered_targets = Vec::with_capacity(1 + sub_mods.len());
    ordered_targets.push("KLawC".to_string());
    for m in sub_mods {
        if m != "KLawC" {
            ordered_targets.push(m);
        }
    }
    let all_set: BTreeSet<String> = ordered_targets.iter().cloned().collect();

    let inspect_one = |m: &String| -> Result<(String, ModuleNode), String> {
        let src = lean_dir.join(format!("{}.lean", m.replace('.', "/")));
        if !src.is_file() {
            return Err(format!(
                "모듈 {m} 의 .lean 소스 파일 누락: {}",
                src.display()
            ));
        }
        let ol = crate::mod_olean_path(lean_dir, m);
        let (olean_sha256, v2_imports_opt) = hash_olean_bundle(&ol)
            .map_err(|e| format!("모듈 {m} 의 .olean 검증/해시 실패: {e}"))?;
        let olean_rel = ol
            .strip_prefix(lean_dir)
            .unwrap_or(&ol)
            .to_string_lossy()
            .replace('\\', "/");

        let (has_prelude, mut raw_imports) = parse_lean_imports_checked(&src)?;
        if let Some(v2_imps) = v2_imports_opt {
            raw_imports.extend(v2_imps);
        } else if !has_prelude {
            // Lean 4 의 모든 비-prelude 모듈은 암묵적으로 `Init` 코어 라이브러리를 import 한다.
            raw_imports.push("Init".to_string());
        }

        let mut proj_imports = Vec::new();
        let mut ext_set = BTreeSet::new();
        for imp in raw_imports {
            if imp == "KLawC" || imp.starts_with("KLawC.") {
                if !all_set.contains(&imp) {
                    return Err(format!(
                        "모듈 {m} 이 존재하지 않는 프로젝트 모듈 {imp} 를 import 함"
                    ));
                }
                proj_imports.push(imp);
            } else {
                ext_set.insert(imp);
            }
        }
        proj_imports.sort();
        proj_imports.dedup();
        let ext_imports: Vec<String> = ext_set.into_iter().collect();

        Ok((
            m.clone(),
            ModuleNode {
                olean_rel,
                olean_sha256,
                proj_imports,
                ext_imports,
            },
        ))
    };

    let node_results: Vec<Result<(String, ModuleNode), String>> = if ordered_targets.len() >= 16 {
        ordered_targets.par_iter().map(inspect_one).collect()
    } else {
        ordered_targets.iter().map(inspect_one).collect()
    };

    let mut nodes: BTreeMap<String, ModuleNode> = BTreeMap::new();
    let mut frontier_set: BTreeSet<String> = BTreeSet::new();
    for res in node_results {
        let (m, node) = res?;
        for ext in &node.ext_imports {
            frontier_set.insert(ext.clone());
        }
        nodes.insert(m, node);
    }

    // 외부(Lean 코어·패키지) `.olean` 전이 클로저를 병렬 웨이브 BFS 로 해시한다.
    let mut ext_nodes: BTreeMap<String, ExtOleanNode> = BTreeMap::new();
    let mut unresolved_set: BTreeSet<String> = BTreeSet::new();
    let mut visited_ext: BTreeSet<String> = frontier_set.clone();
    let mut frontier: Vec<String> = frontier_set.into_iter().collect();

    while !frontier.is_empty() {
        let wave_results: Vec<Result<(String, Option<ExtOleanNode>), String>> =
            if frontier.len() >= 8 {
                frontier
                    .par_iter()
                    .map(|em| resolve_one_ext_olean(em, ext_roots).map(|opt| (em.clone(), opt)))
                    .collect()
            } else {
                frontier
                    .iter()
                    .map(|em| resolve_one_ext_olean(em, ext_roots).map(|opt| (em.clone(), opt)))
                    .collect()
            };

        let mut next_frontier = Vec::new();
        for res in wave_results {
            let (em, opt) = res?;
            match opt {
                Some(enode) => {
                    for child in &enode.imports {
                        if child == "KLawC" || child.starts_with("KLawC.") {
                            continue;
                        }
                        if visited_ext.insert(child.clone()) {
                            next_frontier.push(child.clone());
                        }
                    }
                    ext_nodes.insert(em, enode);
                }
                None => {
                    unresolved_set.insert(em);
                }
            }
        }
        next_frontier.sort();
        frontier = next_frontier;
    }

    let unresolved_ext: Vec<String> = unresolved_set.into_iter().collect();
    let ext_complete = unresolved_ext.is_empty();

    // 동일한 직접 외부 import 루트 집합(예: `["Init"]`, `["Init", "Lean"]`)에 대해
    // 전이적 외부 `.olean` (상대경로, SHA-256) 정렬 집합의 머클 다이제스트를 메모이제이션한다.
    let mut ext_merkle_memo: BTreeMap<Vec<String>, (u64, String)> = BTreeMap::new();

    let kernel_mods: Vec<String> = ordered_targets
        .iter()
        .filter(|m| is_kernel_replay_module(m))
        .cloned()
        .collect();

    let mut closures: BTreeMap<String, String> = BTreeMap::new();
    for m in &ordered_targets {
        let mut reach: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        if reach.insert(m.clone()) {
            queue.push_back(m.clone());
        }
        // `KLawC/Core`·`Theories` 커널 트리 변경 시 모든 하위 생성 모듈의 클로저 해시가
        // 누락 없이 갱신되도록 비커널 모듈은 커널 루트 집합을 기본 클로저에 포함한다 (#1018 INV-03).
        if !is_kernel_replay_module(m) {
            for km in &kernel_mods {
                if reach.insert(km.clone()) {
                    queue.push_back(km.clone());
                }
            }
        }
        while let Some(cur) = queue.pop_front() {
            if let Some(node) = nodes.get(&cur) {
                for imp in &node.proj_imports {
                    if reach.insert(imp.clone()) {
                        queue.push_back(imp.clone());
                    }
                }
            }
        }

        let mut olean_pairs: Vec<(&str, &str)> = Vec::with_capacity(reach.len());
        let mut ext_roots_for_mod: BTreeSet<String> = BTreeSet::new();
        for rm in &reach {
            let nd = &nodes[rm];
            olean_pairs.push((nd.olean_rel.as_str(), nd.olean_sha256.as_str()));
            for ext in &nd.ext_imports {
                ext_roots_for_mod.insert(ext.clone());
            }
        }
        olean_pairs.sort_by(|a, b| a.0.cmp(b.0));

        let ext_root_vec: Vec<String> = ext_roots_for_mod.into_iter().collect();
        let (ext_count, ext_merkle_sha) = if let Some(cached) = ext_merkle_memo.get(&ext_root_vec) {
            cached.clone()
        } else {
            let mut ext_reach: BTreeSet<String> = BTreeSet::new();
            let mut eq: VecDeque<String> = VecDeque::new();
            for er in &ext_root_vec {
                if ext_reach.insert(er.clone()) {
                    eq.push_back(er.clone());
                }
            }
            while let Some(cur_e) = eq.pop_front() {
                if let Some(en) = ext_nodes.get(&cur_e) {
                    for child in &en.imports {
                        if child != "KLawC"
                            && !child.starts_with("KLawC.")
                            && ext_reach.insert(child.clone())
                        {
                            eq.push_back(child.clone());
                        }
                    }
                }
            }
            let mut ext_pairs: Vec<(&str, &str)> = Vec::with_capacity(ext_reach.len());
            let mut missing_names: Vec<&str> = Vec::new();
            for em in &ext_reach {
                if let Some(en) = ext_nodes.get(em) {
                    ext_pairs.push((en.olean_key.as_str(), en.olean_sha256.as_str()));
                } else {
                    missing_names.push(em.as_str());
                }
            }
            ext_pairs.sort_by(|a, b| a.0.cmp(b.0));
            missing_names.sort_unstable();

            let mut eh = Sha256::new();
            update_len_prefixed(&mut eh, "klaw_ext_olean_merkle_v2");
            eh.update((ext_pairs.len() as u64).to_le_bytes());
            for (ekey, esha) in &ext_pairs {
                update_len_prefixed(&mut eh, ekey);
                update_len_prefixed(&mut eh, esha);
            }
            eh.update((missing_names.len() as u64).to_le_bytes());
            for mn in &missing_names {
                update_len_prefixed(&mut eh, mn);
            }
            let pair = (ext_pairs.len() as u64, hex_lower(&eh.finalize()));
            ext_merkle_memo.insert(ext_root_vec, pair.clone());
            pair
        };

        let mut h = Sha256::new();
        update_len_prefixed(&mut h, "klaw_lean_replay_closure_v2");
        update_len_prefixed(&mut h, toolchain);
        update_len_prefixed(&mut h, leanchecker_sha256);
        update_len_prefixed(&mut h, &lake_config_sha256);
        update_len_prefixed(&mut h, m);
        h.update((olean_pairs.len() as u64).to_le_bytes());
        for (rel, sha) in olean_pairs {
            update_len_prefixed(&mut h, rel);
            update_len_prefixed(&mut h, sha);
        }
        h.update(ext_count.to_le_bytes());
        update_len_prefixed(&mut h, &ext_merkle_sha);
        closures.insert(m.clone(), hex_lower(&h.finalize()));
    }

    Ok(ClosureComputation {
        ordered_targets,
        closures,
        lake_config_sha256,
        ext_complete,
        unresolved_ext,
    })
}

pub fn replay_cache_path(lean_dir: &Path) -> PathBuf {
    lean_dir.join(REPLAY_CACHE_REL)
}

fn load_replay_cache(lean_dir: &Path) -> Option<ReplayCacheFile> {
    let cp = replay_cache_path(lean_dir);
    if !cp.exists() {
        return None;
    }
    let raw = match fs::read_to_string(&cp) {
        Ok(s) => s,
        Err(err) => {
            eprintln!(
                "[주의] klaw_replay_cache.json 읽기 실패 ({}): {err} — 전체 모듈 리플레이로 복구합니다",
                cp.display()
            );
            return None;
        }
    };
    match serde_json::from_str::<ReplayCacheFile>(&raw) {
        Ok(c) if c.schema == REPLAY_CACHE_SCHEMA => Some(c),
        Ok(c) => {
            eprintln!(
                "[주의] klaw_replay_cache.json 스키마 버전 불일치 ({} != {REPLAY_CACHE_SCHEMA}) — 전체 리플레이로 갱신합니다",
                c.schema
            );
            None
        }
        Err(err) => {
            eprintln!(
                "[주의] klaw_replay_cache.json 손상 감지 ({}): {err} — 전체 모듈 리플레이로 복구합니다",
                cp.display()
            );
            None
        }
    }
}

#[cfg(unix)]
fn sync_parent_dir_best_effort(parent: Option<&Path>) {
    if let Some(p) = parent {
        if let Ok(d) = fs::File::open(p) {
            let _ = d.sync_all();
        }
    }
}

#[cfg(not(unix))]
fn sync_parent_dir_best_effort(_parent: Option<&Path>) {}

fn save_replay_cache_atomic(lean_dir: &Path, cache: &ReplayCacheFile) -> Result<(), String> {
    let dst = replay_cache_path(lean_dir);
    let parent = dst.parent();
    if let Some(p) = parent {
        fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let val = serde_json::to_value(cache).map_err(|e| format!("replay cache 직렬화 실패: {e}"))?;
    let mut bytes = indent1(&val);
    bytes.push(b'\n');

    let tmp = crate::unique_tmp_path(&dst);
    {
        let mut f = crate::create_new_file(&tmp)?;
        if let Err(err) = f.write_all(&bytes).and_then(|_| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}: {err}", tmp.display()));
        }
    }
    if let Err(err) = fs::rename(&tmp, &dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: {err}", dst.display()));
    }
    sync_parent_dir_best_effort(parent);
    Ok(())
}

pub fn run_replay_cached<F>(
    lean_dir: &Path,
    lake_exe: &str,
    cache_enabled: bool,
    replay_log: Option<&Path>,
    run_lake_logged: &F,
) -> i32
where
    F: Fn(&[String], Option<&Path>) -> (i32, Vec<u8>),
{
    let opts = ReplayOpts::from_env(cache_enabled);
    run_replay_with_opts(lean_dir, lake_exe, &opts, replay_log, run_lake_logged)
}

pub fn run_replay_with_opts<F>(
    lean_dir: &Path,
    lake_exe: &str,
    opts: &ReplayOpts,
    replay_log: Option<&Path>,
    run_lake_logged: &F,
) -> i32
where
    F: Fn(&[String], Option<&Path>) -> (i32, Vec<u8>),
{
    let toolchain = match fs::read_to_string(lean_dir.join("lean-toolchain")) {
        Ok(s) => s.trim().to_string(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            eprintln!(
                "FAIL({}): lean-toolchain 읽기 실패: {e}",
                lean_dir.display()
            );
            return 1;
        }
    };

    let lc_id_opt = match resolve_leanchecker_identity(
        lean_dir,
        &toolchain,
        lake_exe,
        opts.leanchecker_bin_override.as_deref(),
    ) {
        Ok(v) => v,
        Err(reason) => {
            eprintln!("FAIL({}): {reason}", lean_dir.display());
            return 1;
        }
    };

    let ext_roots = match discover_ext_olean_roots(
        lean_dir,
        lake_exe,
        lc_id_opt.as_ref(),
        opts.ext_olean_roots_override.as_deref(),
    ) {
        Ok(r) => r,
        Err(reason) => {
            eprintln!("FAIL({}): {reason}", lean_dir.display());
            return 1;
        }
    };

    let lc_sha_for_hash = lc_id_opt
        .as_ref()
        .map(|id| id.sha256_tag.as_str())
        .unwrap_or("unhashed_leanchecker");
    let checker_prog = lc_id_opt
        .as_ref()
        .map(|id| id.exec_prog.as_str())
        .unwrap_or("leanchecker");

    let comp = match compute_module_closure_hashes_with_ext(
        lean_dir,
        &toolchain,
        lc_sha_for_hash,
        &ext_roots,
    ) {
        Ok(c) => c,
        Err(reason) => {
            eprintln!("FAIL({}): {reason}", lean_dir.display());
            return 1;
        }
    };

    let can_cache =
        opts.cache_enabled && !toolchain.is_empty() && lc_id_opt.is_some() && comp.ext_complete;
    let total_mods = comp.ordered_targets.len();

    if opts.strict_fresh {
        println!(
            "[lake:replay] KLAW_STRICT_FRESH_REPLAY=1 활성 — 전체 {total_mods}개 모듈 및 `--fresh KLawC` 커널 리플레이 실행"
        );
        let mut args_all = vec!["env".to_string(), checker_prog.to_string()];
        args_all.extend(comp.ordered_targets.iter().cloned());
        let (rrc_all, mut combined_log) = run_lake_logged(&args_all, replay_log);
        if rrc_all != 0 {
            eprintln!(
                "FAIL({}): leanchecker 전체 모듈 replay 실패 (종료 코드 {rrc_all})",
                lean_dir.display()
            );
            return 1;
        }
        // LeanChecker.lean 의 `--fresh` 는 단일 루트 모듈(`KLawC`)만 받는다 (scripts/lake_gate.sh 동일 규약).
        let fresh_log = replay_log.map(|lp| PathBuf::from(format!("{}.fresh", lp.display())));
        let args_fresh = vec![
            "env".to_string(),
            checker_prog.to_string(),
            "--fresh".to_string(),
            "KLawC".to_string(),
        ];
        let (rrc_fresh, fresh_bytes) = run_lake_logged(&args_fresh, fresh_log.as_deref());
        if let Some(lp) = replay_log {
            combined_log.extend_from_slice(&fresh_bytes);
            let _ = crate::write_bytes(lp, &combined_log);
        }
        if rrc_fresh != 0 {
            eprintln!(
                "FAIL({}): leanchecker --fresh KLawC replay 실패 (종료 코드 {rrc_fresh})",
                lean_dir.display()
            );
            return 1;
        }
        if can_cache {
            let new_cache = ReplayCacheFile {
                schema: REPLAY_CACHE_SCHEMA,
                lean_toolchain: toolchain,
                leanchecker_sha256: lc_id_opt.unwrap().sha256_tag,
                lake_config_sha256: comp.lake_config_sha256,
                verified_modules: comp.closures,
            };
            if let Err(err) = save_replay_cache_atomic(lean_dir, &new_cache) {
                eprintln!(
                    "FAIL({}): KLAW_STRICT_FRESH_REPLAY=1 모드에서 klaw_replay_cache.json 저장 실패: {err}",
                    lean_dir.display()
                );
                return 1;
            }
        }
        return 0;
    }

    if opts.cache_enabled && !can_cache {
        if !comp.ext_complete {
            eprintln!(
                "[주의] 외부 import .olean 해시 미해소 ({:?}) — 과소 무효화 방지를 위해 클로저 캐시를 비활성화하고 전체 {total_mods}개 모듈을 리플레이합니다",
                comp.unresolved_ext
            );
        } else {
            eprintln!(
                "[주의] lean-toolchain 또는 leanchecker 바이너리 해시를 확정할 수 없어 클로저 캐시를 건너뛰고 전체 {total_mods}개 모듈을 리플레이합니다"
            );
        }
    }

    let prev_cache = if can_cache {
        let want_lc = lc_id_opt.as_ref().map(|id| id.sha256_tag.as_str());
        load_replay_cache(lean_dir).filter(|c| {
            c.lean_toolchain == toolchain
                && Some(c.leanchecker_sha256.as_str()) == want_lc
                && c.lake_config_sha256 == comp.lake_config_sha256
        })
    } else {
        None
    };

    let mut dirty_targets = Vec::new();
    for m in &comp.ordered_targets {
        let want_hash = &comp.closures[m];
        let hit = prev_cache
            .as_ref()
            .and_then(|c| c.verified_modules.get(m))
            .is_some_and(|saved| saved == want_hash);
        if !hit {
            dirty_targets.push(m.clone());
        }
    }

    let cached_count = total_mods.saturating_sub(dirty_targets.len());
    if dirty_targets.is_empty() {
        println!(
            "[lake:replay] leanchecker 전이 .olean 클로저 캐시 적중 ({total_mods}/{total_mods} 모듈 변경 없음 — 실행 생략)"
        );
        if let Some(lp) = replay_log {
            if !lp.is_file() {
                let msg = format!("leanchecker replay cached: 0/{total_mods} dirty modules\n");
                let _ = crate::write_bytes(lp, msg.as_bytes());
            }
        }
        // 스테일 모듈이 지워져 캐시 엔트리 수가 줄어든 경우 살아 있는 모듈만 남기도록 원자적 갱신 (`INV-07`).
        if let Some(prev) = prev_cache {
            if prev.verified_modules.len() != comp.closures.len() {
                let pruned = ReplayCacheFile {
                    schema: REPLAY_CACHE_SCHEMA,
                    lean_toolchain: toolchain,
                    leanchecker_sha256: lc_id_opt.unwrap().sha256_tag,
                    lake_config_sha256: comp.lake_config_sha256,
                    verified_modules: comp.closures,
                };
                if let Err(err) = save_replay_cache_atomic(lean_dir, &pruned) {
                    eprintln!("[주의] klaw_replay_cache.json 스테일 정리 저장 실패: {err}");
                }
            }
        }
        return 0;
    }

    println!(
        "[lake:replay] leanchecker 증분 리플레이: 변경 클로저 {}/{total_mods} 모듈 (캐시 재사용 {cached_count})",
        dirty_targets.len()
    );
    let mut args = vec!["env".to_string(), checker_prog.to_string()];
    args.extend(dirty_targets);
    let (rrc, _) = run_lake_logged(&args, replay_log);
    if rrc != 0 {
        eprintln!(
            "FAIL({}): leanchecker replay 실패 (종료 코드 {rrc})",
            lean_dir.display()
        );
        return 1;
    }

    if can_cache {
        let new_cache = ReplayCacheFile {
            schema: REPLAY_CACHE_SCHEMA,
            lean_toolchain: toolchain,
            leanchecker_sha256: lc_id_opt.unwrap().sha256_tag,
            lake_config_sha256: comp.lake_config_sha256,
            verified_modules: comp.closures,
        };
        if let Err(err) = save_replay_cache_atomic(lean_dir, &new_cache) {
            eprintln!("[주의] klaw_replay_cache.json 저장 실패: {err}");
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::Mutex;

    static REPLAY_OPTS_ENV_LOCK: Mutex<()> = Mutex::new(());

    fn mk_replay_test_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "klaw_lean_replay_{}_{}_{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_mod(lean_dir: &Path, mod_name: &str, src_body: &str, olean_tag: &str) {
        let rel_stem = mod_name.replace('.', "/");
        let src_p = lean_dir.join(format!("{rel_stem}.lean"));
        fs::create_dir_all(src_p.parent().unwrap()).unwrap();
        fs::write(&src_p, src_body.as_bytes()).unwrap();

        let ol_p = crate::mod_olean_path(lean_dir, mod_name);
        fs::create_dir_all(ol_p.parent().unwrap()).unwrap();
        fs::write(&ol_p, format!("olean:{mod_name}:{olean_tag}\n").as_bytes()).unwrap();
    }

    /// 합성 Lean sysroot (`<sysroot>/bin/leanchecker`, `<sysroot>/lib/lean/{Init,Lean}.olean`) 를 준비한다.
    fn seed_fake_sysroot(root: &Path) -> (PathBuf, PathBuf) {
        let sysroot = root.join("fake_sysroot");
        let bin_dir = sysroot.join("bin");
        let lib_dir = sysroot.join("lib").join("lean");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&lib_dir).unwrap();
        let fake_lc = bin_dir.join("fake_leanchecker.bin");
        fs::write(&fake_lc, b"leanchecker-binary-v1").unwrap();
        fs::write(lib_dir.join("Init.lean"), "prelude\n").unwrap();
        fs::write(lib_dir.join("Init.olean"), b"olean:Init:v1\n").unwrap();
        fs::write(lib_dir.join("Lean.lean"), "import Init\n").unwrap();
        fs::write(lib_dir.join("Lean.olean"), b"olean:Lean:v1\n").unwrap();
        (fake_lc, lib_dir)
    }

    /// 테스트용 최소 유효 Lean 4 v2 (`b"olean\x02"`) 컴팩트 리전 바이너리를 생성한다.
    fn build_minimal_olean_v2(import_mods: &[&str], payload_salt: &[u8]) -> Vec<u8> {
        let base_addr: u64 = 0x1000_0000;
        let mut buf = vec![0u8; 96];
        buf[0..6].copy_from_slice(b"olean\x02");
        buf[6] = 1;
        buf[7..13].copy_from_slice(b"4.35.0");
        buf[40..80].copy_from_slice(b"eb6cafb7290e8bd5f2937522d8d804f58f02bafc");
        buf[80..88].copy_from_slice(&base_addr.to_le_bytes());

        let align8 = |b: &mut Vec<u8>| {
            while b.len() % 8 != 0 {
                b.push(0);
            }
        };
        let push_u64 = |b: &mut Vec<u8>, v: u64| {
            b.extend_from_slice(&v.to_le_bytes());
        };

        let mut import_ptrs = Vec::with_capacity(import_mods.len());
        for m in import_mods {
            let mut cur_name_ptr: u64 = 1; // Name.anonymous = box(0)
            for seg in m.split('.') {
                align8(&mut buf);
                let str_off = buf.len() as u64;
                let sbytes = (seg.len() + 1) as u64;
                buf.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 249]); // LeanString tag = 249
                push_u64(&mut buf, sbytes);
                push_u64(&mut buf, sbytes);
                push_u64(&mut buf, seg.chars().count() as u64);
                buf.extend_from_slice(seg.as_bytes());
                buf.push(0);

                align8(&mut buf);
                let name_off = buf.len() as u64;
                buf.extend_from_slice(&[0, 0, 0, 0, 24, 0, 2, 1]); // Name.str tag = 1, nobjs = 2
                push_u64(&mut buf, cur_name_ptr);
                push_u64(&mut buf, base_addr + str_off);
                cur_name_ptr = base_addr + name_off;
            }
            align8(&mut buf);
            let imp_off = buf.len() as u64;
            buf.extend_from_slice(&[0, 0, 0, 0, 16, 0, 1, 0]); // Import ctor tag = 0, nobjs = 1
            push_u64(&mut buf, cur_name_ptr);
            import_ptrs.push(base_addr + imp_off);
        }

        align8(&mut buf);
        let arr_off = buf.len() as u64;
        buf.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 246]); // LeanArray tag = 246
        push_u64(&mut buf, import_ptrs.len() as u64);
        push_u64(&mut buf, import_ptrs.len() as u64);
        for p in import_ptrs {
            push_u64(&mut buf, p);
        }

        align8(&mut buf);
        let root_off = buf.len() as u64;
        buf.extend_from_slice(&[0, 0, 0, 0, 16, 0, 1, 0]); // ModuleData ctor tag = 0, nobjs >= 1
        push_u64(&mut buf, base_addr + arr_off);
        buf.extend_from_slice(payload_salt);

        let root_ptr = base_addr + root_off;
        buf[88..96].copy_from_slice(&root_ptr.to_le_bytes());
        buf
    }

    fn seed_klawc_fixture(lean_dir: &Path) {
        fs::create_dir_all(lean_dir).unwrap();
        fs::write(
            lean_dir.join("lean-toolchain"),
            "leanprover/lean4:v4.35.0\n",
        )
        .unwrap();
        fs::write(
            lean_dir.join("lakefile.toml"),
            "name = \"klawc\"\ndefaultTargets = [\"KLawC\"]\n",
        )
        .unwrap();
        fs::write(
            lean_dir.join("lake-manifest.json"),
            "{\"version\":\"1.3.0\",\"packages\":[]}\n",
        )
        .unwrap();
        write_mod(
            lean_dir,
            "KLawC.Core.Refs",
            "-- core refs\ndef coreRef := 1\n",
            "v1",
        );
        write_mod(lean_dir, "KLawC.Core", "import KLawC.Core.Refs\n", "v1");
        write_mod(lean_dir, "KLawC.Theories", "import KLawC.Core\n", "v1");
        write_mod(lean_dir, "KLawC.AuditCmd", "import Lean\n", "v1");
        write_mod(
            lean_dir,
            "KLawC.Laws.B000",
            "import KLawC.Core.Refs\ndef L000 := 1\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Laws.B001",
            "import KLawC.Core.Refs\ndef L001 := 1\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Laws.B042",
            "import KLawC.Core.Refs\ndef L042 := 1\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Laws.B127",
            "import KLawC.Core.Refs\ndef L127 := 1\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Refs.R010",
            "import KLawC.Core.Refs\nimport KLawC.Laws.B042\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Refs.R020",
            "import KLawC.Core.Refs\nimport KLawC.Laws.B000\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Checks.W0000",
            "import KLawC.Core\nimport KLawC.Theories\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Checks.K0000",
            "import KLawC.Core\nimport KLawC.Theories\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Shards.S000",
            "import KLawC.AuditCmd\nimport KLawC.Core\nimport KLawC.Theories\nimport KLawC.Laws.B000\nimport KLawC.Laws.B001\nimport KLawC.Refs.R020\nimport KLawC.Checks.W0000\nimport KLawC.Checks.K0000\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Shards.S001",
            "import KLawC.AuditCmd\nimport KLawC.Core\nimport KLawC.Theories\nimport KLawC.Laws.B042\nimport KLawC.Laws.B127\nimport KLawC.Refs.R010\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC",
            "import KLawC.Core\nimport KLawC.Theories\nimport KLawC.Shards.S000\nimport KLawC.Shards.S001\n",
            "v1",
        );
    }

    #[test]
    fn inv10_positive_core_olean_toolchain_leanchecker_and_strict_fresh_invalidate_all_modules() {
        let root = mk_replay_test_dir("pos_core_tc_lc");
        let lean_dir = root.join("lean");
        seed_klawc_fixture(&lean_dir);

        let (fake_lc, ext_lib) = seed_fake_sysroot(&root);
        let fake_lake = root.join("fake_lake.bin");
        fs::write(&fake_lake, b"lake-wrapper-v1").unwrap();
        let replay_log = root.join("lake.log.replay");

        let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let runner = |args: &[String], lp: Option<&Path>| -> (i32, Vec<u8>) {
            calls.borrow_mut().push(args.to_vec());
            let line = format!("replayed: {}\n", args.join(" "));
            if let Some(p) = lp {
                let _ = crate::write_bytes(p, line.as_bytes());
            }
            (0, line.into_bytes())
        };

        let opts = ReplayOpts {
            cache_enabled: true,
            strict_fresh: false,
            leanchecker_bin_override: Some(fake_lc.clone()),
            ext_olean_roots_override: Some(vec![ext_lib.clone()]),
        };
        let want_lc_prog = fs::canonicalize(&fake_lc)
            .unwrap()
            .to_string_lossy()
            .into_owned();

        // 1. 최초 콜드 리플레이: 15개 전 모듈 실행 및 해시된 바이너리 경로 직접 호출 확인
        let rc0 = run_replay_with_opts(
            &lean_dir,
            &fake_lake.to_string_lossy(),
            &opts,
            Some(&replay_log),
            &runner,
        );
        assert_eq!(rc0, 0);
        let c0 = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c0.len(), 1);
        assert_eq!(c0[0][0], "env");
        assert_eq!(
            c0[0][1], want_lc_prog,
            "해시된 leanchecker 바이너리 경로가 lake env 에 그대로 전달되어야 함"
        );
        assert_eq!(c0[0][2], "KLawC");
        let total_mods = c0[0].len() - 2;
        assert_eq!(total_mods, 15);
        assert!(replay_cache_path(&lean_dir).is_file());
        let baseline_cache: ReplayCacheFile =
            serde_json::from_str(&fs::read_to_string(replay_cache_path(&lean_dir)).unwrap())
                .unwrap();

        // 2. 무변경 재실행: 0회 호출 (캐시 100% 적중)
        let rc_warm = run_replay_with_opts(
            &lean_dir,
            &fake_lake.to_string_lossy(),
            &opts,
            Some(&replay_log),
            &runner,
        );
        assert_eq!(rc_warm, 0);
        assert!(
            calls.borrow().is_empty(),
            "무변경 시 leanchecker 를 호출하면 안 됨"
        );

        // 3. 양성(a): KLawC/Core 수정 -> Core 및 의존 하위 모듈 13/15개(독립인 Core.Refs, AuditCmd 제외) 리플레이
        write_mod(
            &lean_dir,
            "KLawC.Core",
            "import KLawC.Core.Refs\ndef coreAdded := 42\n",
            "v2_core_edited",
        );
        let rc_core = run_replay_with_opts(
            &lean_dir,
            &fake_lake.to_string_lossy(),
            &opts,
            Some(&replay_log),
            &runner,
        );
        assert_eq!(rc_core, 0);
        let c_core = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c_core.len(), 1);
        let replayed_core: BTreeSet<&str> = c_core[0][2..].iter().map(String::as_str).collect();
        assert_eq!(replayed_core.len(), 13);
        let after_cache: ReplayCacheFile =
            serde_json::from_str(&fs::read_to_string(replay_cache_path(&lean_dir)).unwrap())
                .unwrap();
        for must_replay in [
            "KLawC",
            "KLawC.Core",
            "KLawC.Theories",
            "KLawC.Laws.B000",
            "KLawC.Laws.B001",
            "KLawC.Laws.B042",
            "KLawC.Laws.B127",
            "KLawC.Refs.R010",
            "KLawC.Refs.R020",
            "KLawC.Checks.W0000",
            "KLawC.Checks.K0000",
            "KLawC.Shards.S000",
            "KLawC.Shards.S001",
        ] {
            assert!(
                replayed_core.contains(must_replay),
                "KLawC.Core 수정 시 하위 모듈 {must_replay} 가 반드시 리플레이되어야 함"
            );
            assert_ne!(
                baseline_cache.verified_modules[must_replay],
                after_cache.verified_modules[must_replay],
                "KLawC.Core 수정 시 {must_replay} 의 closure_hash 가 변경되어야 함"
            );
        }

        // KLawC/Core/Refs (기저 리프 커널 모듈) 수정 시 Core 포함 14/15개 하위 모듈 리플레이
        write_mod(
            &lean_dir,
            "KLawC.Core.Refs",
            "-- core refs v2\ndef coreRef := 2\n",
            "v2_core_refs",
        );
        let rc_core_leaf = run_replay_with_opts(
            &lean_dir,
            &fake_lake.to_string_lossy(),
            &opts,
            Some(&replay_log),
            &runner,
        );
        assert_eq!(rc_core_leaf, 0);
        let c_leaf = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c_leaf.len(), 1);
        assert!(c_leaf[0].contains(&"KLawC.Core.Refs".to_string()));
        assert!(c_leaf[0].contains(&"KLawC.Laws.B042".to_string()));
        assert_eq!(c_leaf[0].len() - 2, 14);

        // 4. 양성(b): lean-toolchain 버전 변경 -> 15개 전 모듈 closure_hash 무효화 및 전수 리플레이
        fs::write(
            lean_dir.join("lean-toolchain"),
            "leanprover/lean4:v4.36.0\n",
        )
        .unwrap();
        let rc_tc = run_replay_with_opts(
            &lean_dir,
            &fake_lake.to_string_lossy(),
            &opts,
            Some(&replay_log),
            &runner,
        );
        assert_eq!(rc_tc, 0);
        let c_tc = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c_tc.len(), 1);
        assert_eq!(
            c_tc[0].len() - 2,
            total_mods,
            "툴체인 변경 시 전 모듈 리플레이 필수"
        );

        // 5. 양성(c): leanchecker 바이너리 해시 변경 -> 15개 전 모듈 전수 리플레이
        fs::write(&fake_lc, b"leanchecker-binary-v2-upgraded").unwrap();
        let rc_lc = run_replay_with_opts(
            &lean_dir,
            &fake_lake.to_string_lossy(),
            &opts,
            Some(&replay_log),
            &runner,
        );
        assert_eq!(rc_lc, 0);
        let c_lc = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c_lc.len(), 1);
        assert_eq!(
            c_lc[0].len() - 2,
            total_mods,
            "leanchecker 바이너리 변경 시 전 모듈 리플레이 필수"
        );

        // 6. 양성(d): KLAW_STRICT_FRESH_REPLAY=1 -> 캐시가 100% 적중 상태여도 전 모듈 + `--fresh KLawC` 2단계 실행
        let strict_opts = ReplayOpts {
            cache_enabled: true,
            strict_fresh: true,
            leanchecker_bin_override: Some(fake_lc.clone()),
            ext_olean_roots_override: Some(vec![ext_lib.clone()]),
        };
        let rc_fresh = run_replay_with_opts(
            &lean_dir,
            &fake_lake.to_string_lossy(),
            &strict_opts,
            Some(&replay_log),
            &runner,
        );
        assert_eq!(rc_fresh, 0);
        let c_fresh = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(
            c_fresh.len(),
            2,
            "strict fresh 모드는 전 모듈 리플레이 + --fresh KLawC 를 모두 실행해야 함"
        );
        assert_eq!(c_fresh[0].len() - 2, total_mods);
        assert_eq!(
            c_fresh[1],
            vec!["env", want_lc_prog.as_str(), "--fresh", "KLawC"]
        );

        // 7. INV-03 공허 통과 방지: .olean 파일 누락 또는 리플레이 실패 시 즉시 비영(1) 종료 및 캐시 오염 금지
        let saved_before_fail = fs::read(replay_cache_path(&lean_dir)).unwrap();
        write_mod(
            &lean_dir,
            "KLawC.Laws.B042",
            "import KLawC.Core.Refs\ndef L042 := 999\n",
            "v_fail",
        );
        let fail_runner = |_args: &[String], _lp: Option<&Path>| -> (i32, Vec<u8>) {
            (1, b"kernel declaration error\n".to_vec())
        };
        let rc_fail = run_replay_with_opts(
            &lean_dir,
            &fake_lake.to_string_lossy(),
            &opts,
            Some(&replay_log),
            &fail_runner,
        );
        assert_eq!(rc_fail, 1);
        assert_eq!(
            fs::read(replay_cache_path(&lean_dir)).unwrap(),
            saved_before_fail,
            "실패한 리플레이가 klaw_replay_cache.json 을 덮어쓰면 안 됨"
        );

        fs::remove_file(crate::mod_olean_path(&lean_dir, "KLawC.Laws.B042")).unwrap();
        let rc_missing_olean = run_replay_with_opts(
            &lean_dir,
            &fake_lake.to_string_lossy(),
            &opts,
            Some(&replay_log),
            &runner,
        );
        assert_eq!(
            rc_missing_olean, 1,
            ".olean 누락 시 공허 통과 없이 실패해야 함"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_negative_single_bucket_b042_replays_only_reverse_closure_and_prunes_stale() {
        let root = mk_replay_test_dir("neg_b042_only");
        let lean_dir = root.join("lean");
        seed_klawc_fixture(&lean_dir);

        let (fake_lc, ext_lib) = seed_fake_sysroot(&root);
        let fake_lake = root.join("fake_lake.bin");
        fs::write(&fake_lake, b"lake-v1").unwrap();

        let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let runner = |args: &[String], _lp: Option<&Path>| -> (i32, Vec<u8>) {
            calls.borrow_mut().push(args.to_vec());
            (0, Vec::new())
        };
        let opts = ReplayOpts {
            cache_enabled: true,
            strict_fresh: false,
            leanchecker_bin_override: Some(fake_lc.clone()),
            ext_olean_roots_override: None, // fake_sysroot/lib/lean 자동 탐색 검증
        };
        let _ = ext_lib;

        // 콜드 실행으로 캐시 적재
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &opts,
                None,
                &runner
            ),
            0
        );
        calls.borrow_mut().clear();

        // 음성 대조(INV-10): 단일 버킷 KLawC/Laws/B042.lean 과 그 역의존(Refs.R010, Shards.S001, 루트 KLawC)의 .olean 만 갱신
        write_mod(
            &lean_dir,
            "KLawC.Laws.B042",
            "import KLawC.Core.Refs\ndef L042 := 2\n",
            "v2_b042",
        );
        fs::write(
            crate::mod_olean_path(&lean_dir, "KLawC.Refs.R010"),
            b"olean:KLawC.Refs.R010:v2_from_b042\n",
        )
        .unwrap();
        fs::write(
            crate::mod_olean_path(&lean_dir, "KLawC.Shards.S001"),
            b"olean:KLawC.Shards.S001:v2_from_b042\n",
        )
        .unwrap();
        fs::write(
            crate::mod_olean_path(&lean_dir, "KLawC"),
            b"olean:KLawC:v2_from_b042\n",
        )
        .unwrap();

        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &opts,
                None,
                &runner
            ),
            0
        );
        let c1 = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c1.len(), 1);
        let replayed: Vec<&str> = c1[0][2..].iter().map(String::as_str).collect();
        assert_eq!(
            replayed,
            vec![
                "KLawC",
                "KLawC.Laws.B042",
                "KLawC.Refs.R010",
                "KLawC.Shards.S001",
            ],
            "B042 변경 시 무관한 형제 버킷(B000, B001, B127), 무관한 Refs(R020), Checks(W0000, K0000), Shards(S000), Core/Theories 는 재실행 대상에서 완전히 제외되어야 함"
        );

        // 스테일 모듈(KLawC.Laws.B127) 소멸 시 캐시 엔트리에서 자동 정리(INV-07)
        fs::remove_file(lean_dir.join("KLawC/Laws/B127.lean")).unwrap();
        write_mod(
            &lean_dir,
            "KLawC.Shards.S001",
            "import KLawC.AuditCmd\nimport KLawC.Core\nimport KLawC.Theories\nimport KLawC.Laws.B042\nimport KLawC.Refs.R010\n",
            "v3_no_b127",
        );
        fs::write(
            crate::mod_olean_path(&lean_dir, "KLawC"),
            b"olean:KLawC:v3_no_b127\n",
        )
        .unwrap();
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &opts,
                None,
                &runner
            ),
            0
        );
        let cache_after: ReplayCacheFile =
            serde_json::from_str(&fs::read_to_string(replay_cache_path(&lean_dir)).unwrap())
                .unwrap();
        assert!(
            !cache_after.verified_modules.contains_key("KLawC.Laws.B127"),
            "삭제된 스테일 모듈 KLawC.Laws.B127 이 klaw_replay_cache.json 에 남으면 안 됨"
        );

        // compare-build --strict-bytes 호환성: 캐시 파일이 반드시 `.lake/` 내부에만 존재해야 함
        for ent in fs::read_dir(&root).unwrap().flatten() {
            let nm = ent.file_name().to_string_lossy().into_owned();
            assert!(
                matches!(nm.as_str(), "lean" | "fake_lake.bin" | "fake_sysroot"),
                "unexpected file outside .lake: {nm}"
            );
        }
        assert!(lean_dir.join(".lake/klaw_replay_cache.json").is_file());
        assert!(!lean_dir.join("klaw_replay_cache.json").exists());

        // 환경변수 파싱 검증(KLAW_STRICT_FRESH_REPLAY / KLAW_LEANCHECKER_BIN)
        {
            let _g = REPLAY_OPTS_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::env::set_var("KLAW_STRICT_FRESH_REPLAY", "1");
            std::env::set_var("KLAW_LEANCHECKER_BIN", &fake_lc);
            let eo = ReplayOpts::from_env(true);
            std::env::remove_var("KLAW_STRICT_FRESH_REPLAY");
            std::env::remove_var("KLAW_LEANCHECKER_BIN");
            assert!(eo.strict_fresh);
            assert_eq!(
                eo.leanchecker_bin_override.as_deref(),
                Some(fake_lc.as_path())
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_external_olean_v2_manifest_non_utf8_and_unresolved_checker_guards() {
        let root = mk_replay_test_dir("ext_olean_guards");
        let lean_dir = root.join("lean");
        seed_klawc_fixture(&lean_dir);
        let (fake_lc, ext_lib) = seed_fake_sysroot(&root);
        let fake_lake = root.join("fake_lake.bin");
        fs::write(&fake_lake, b"not-an-executable-lake").unwrap();

        // 실제 Lean 4 v2 `b"olean\x02"` 컴팩트 리전 바이너리로 외부 `Lean.olean` -> `Lean.Environment.olean` 전이 의존 구성
        fs::remove_file(ext_lib.join("Lean.lean")).unwrap();
        fs::create_dir_all(ext_lib.join("Lean")).unwrap();
        fs::write(
            ext_lib.join("Lean.olean"),
            build_minimal_olean_v2(&["Init", "Lean.Environment"], b"lean-root-v1"),
        )
        .unwrap();
        fs::write(
            ext_lib.join("Lean/Environment.olean"),
            build_minimal_olean_v2(&["Init"], b"lean-env-v1"),
        )
        .unwrap();

        let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let runner = |args: &[String], _lp: Option<&Path>| -> (i32, Vec<u8>) {
            calls.borrow_mut().push(args.to_vec());
            (0, Vec::new())
        };
        let opts = ReplayOpts {
            cache_enabled: true,
            strict_fresh: false,
            leanchecker_bin_override: Some(fake_lc.clone()),
            ext_olean_roots_override: Some(vec![ext_lib.clone()]),
        };

        // 1. 콜드 리플레이 -> 15개 전 모듈 캐시 생성
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &opts,
                None,
                &runner
            ),
            0
        );
        assert_eq!(calls.borrow_mut().drain(..).count(), 1);

        // 2. 프로젝트 .olean·toolchain·leanchecker 는 그대로 두고 전이 외부 `Lean/Environment.olean` 만 1바이트 변경
        //    -> `import Lean` 에 전이 의존하는 모듈(`KLawC.AuditCmd` 및 커널 기저를 공유하는 비커널 모듈)만 무효화되고
        //       `Init` 만 의존하는 `Core`, `Core.Refs`, `Theories` 는 캐시를 유지해야 함
        fs::write(
            ext_lib.join("Lean/Environment.olean"),
            build_minimal_olean_v2(&["Init"], b"lean-env-v2-mutated"),
        )
        .unwrap();
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &opts,
                None,
                &runner
            ),
            0
        );
        let c_ext_lean = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c_ext_lean.len(), 1);
        let rep_lean: BTreeSet<&str> = c_ext_lean[0][2..].iter().map(String::as_str).collect();
        assert!(rep_lean.contains("KLawC.AuditCmd"));
        assert!(rep_lean.contains("KLawC"));
        assert!(!rep_lean.contains("KLawC.Core"));
        assert!(!rep_lean.contains("KLawC.Core.Refs"));
        assert!(!rep_lean.contains("KLawC.Theories"));

        // 3. 코어 기저 `Init.olean.private` 부속 파일 변경 -> 15/15 전 모듈 무효화
        fs::write(ext_lib.join("Init.olean.private"), b"private-ext-mutated").unwrap();
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &opts,
                None,
                &runner
            ),
            0
        );
        let c_init = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c_init.len(), 1);
        assert_eq!(
            c_init[0].len() - 2,
            15,
            "Init.olean 부속 변경 시 15개 전 모듈이 무효화되어야 함"
        );

        // 4. `lake-manifest.json` 변경 -> 15/15 전 모듈 무효화
        fs::write(
            lean_dir.join("lake-manifest.json"),
            "{\"version\":\"1.3.0\",\"packages\":[{\"name\":\"std\"}]}\n",
        )
        .unwrap();
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &opts,
                None,
                &runner
            ),
            0
        );
        let c_man = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c_man.len(), 1);
        assert_eq!(
            c_man[0].len() - 2,
            15,
            "lake-manifest.json 변경 시 전 모듈이 무효화되어야 함"
        );

        // 5. `lake_wrapper` 폴백 제거 검증: elan 미일치 + lake probe 실패 시 `Ok(None)` 반환 및 전수 리플레이 강제
        let unresolvable_tc = "leanprover/lean4:v0.0.0-nonexistent-test-toolchain";
        let resolved = resolve_leanchecker_sha256(
            &lean_dir,
            unresolvable_tc,
            &fake_lake.to_string_lossy(),
            None,
        )
        .unwrap();
        assert_eq!(
            resolved, None,
            "leanchecker 를 확정할 수 없을 때 lake 바이너리 해시로 대체하면 안 됨"
        );
        fs::write(
            lean_dir.join("lean-toolchain"),
            format!("{unresolvable_tc}\n"),
        )
        .unwrap();
        let uncached_opts = ReplayOpts {
            cache_enabled: true,
            strict_fresh: false,
            leanchecker_bin_override: None,
            ext_olean_roots_override: Some(vec![ext_lib.clone()]),
        };
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &uncached_opts,
                None,
                &runner
            ),
            0
        );
        let c_uncached = calls.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(c_uncached.len(), 1);
        assert_eq!(c_uncached[0][1], "leanchecker");
        assert_eq!(c_uncached[0].len() - 2, 15);

        // 6. 외부 `.olean` 미해소 시 캐시 적중 금지(전수 리플레이 폴백)
        fs::write(
            lean_dir.join("lean-toolchain"),
            "leanprover/lean4:v4.35.0\n",
        )
        .unwrap();
        let empty_ext_dir = root.join("empty_ext");
        fs::create_dir_all(&empty_ext_dir).unwrap();
        let missing_ext_opts = ReplayOpts {
            cache_enabled: true,
            strict_fresh: false,
            leanchecker_bin_override: Some(fake_lc.clone()),
            ext_olean_roots_override: Some(vec![empty_ext_dir]),
        };
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &missing_ext_opts,
                None,
                &runner
            ),
            0
        );
        assert_eq!(
            calls.borrow_mut().drain(..).next().unwrap().len() - 2,
            15,
            "외부 .olean 을 해소할 수 없으면 캐시 적중을 허용하지 않고 전수 리플레이해야 함"
        );

        // 7. 손상된 `olean\x02` 헤더 또는 비-UTF-8 `.lean` 소스는 침묵 축소 없이 즉시 실패(1) (`INV-03`)
        fs::write(
            ext_lib.join("Lean/Environment.olean"),
            b"olean\x02corrupt_short",
        )
        .unwrap();
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &opts,
                None,
                &runner
            ),
            1,
            "손상된 olean\\x02 헤더는 즉시 실패해야 함"
        );
        fs::write(
            ext_lib.join("Lean/Environment.olean"),
            build_minimal_olean_v2(&["Init"], b"lean-env-restored"),
        )
        .unwrap();

        // 8. 상대 경로 KLAW_LEANCHECKER_BIN 정규화 검증(프로세스 cwd 에 파일을 전혀 쓰지 않고 임시 디렉터리 내부만 사용):
        //    cwd -> temp 내 파일로의 상대 경로를 조립해 전달해도 resolve_leanchecker_identity 가
        //    cwd 기준 절대 경로로 정규화해 해시·실행 경로를 일치시킴을 검증 (`INV-03`/`INV-09`).
        let rel_box = root.join("rel_override_box");
        fs::create_dir_all(&rel_box).unwrap();
        let temp_rel_lc = rel_box.join("rel_lc.bin");
        fs::write(&temp_rel_lc, b"REAL-TEMP-REL-CHECKER-BYTES").unwrap();
        fs::write(lean_dir.join("rel_lc.bin"), b"WRONG-LEAN-DIR-CHECKER-BYTES").unwrap();
        let cwd_canon = fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let target_canon = fs::canonicalize(&temp_rel_lc).unwrap();
        let cwd_comps: Vec<_> = cwd_canon.components().collect();
        let tgt_comps: Vec<_> = target_canon.components().collect();
        let common_len = cwd_comps
            .iter()
            .zip(tgt_comps.iter())
            .take_while(|(a, b)| a == b)
            .count();
        // lean_dir 안에만 존재하는 상대 파일명을 전달했을 때 lean_dir 미끼로 빠지지 않고 cwd 기준으로 거부하는지 항상 검증
        let unique_decoy_name = format!("klaw_only_in_lean_dir_decoy_{}.bin", std::process::id());
        fs::write(lean_dir.join(&unique_decoy_name), b"WRONG-LEAN-DIR-DECOY").unwrap();
        assert!(
            resolve_leanchecker_identity(
                &lean_dir,
                "leanprover/lean4:v4.35.0",
                &fake_lake.to_string_lossy(),
                Some(Path::new(&unique_decoy_name)),
            )
            .is_err(),
            "cwd 에 없는 상대 경로 override 가 lean_dir 내부 동명 미끼 파일로 해소되면 안 됨"
        );
        let _ = fs::remove_file(lean_dir.join(&unique_decoy_name));

        #[cfg(unix)]
        assert!(
            common_len > 0,
            "Unix 정규화 경로는 항상 루트('/')를 공유해야 함"
        );
        if common_len > 0 {
            let mut rel_from_cwd = PathBuf::new();
            for _ in common_len..cwd_comps.len() {
                rel_from_cwd.push("..");
            }
            for comp in &tgt_comps[common_len..] {
                rel_from_cwd.push(comp.as_os_str());
            }
            assert!(rel_from_cwd.is_relative());
            let rel_id = resolve_leanchecker_identity(
                &lean_dir,
                "leanprover/lean4:v4.35.0",
                &fake_lake.to_string_lossy(),
                Some(&rel_from_cwd),
            )
            .unwrap()
            .unwrap();
            let real_sha = crate::sha256_file(&target_canon.to_string_lossy()).unwrap();
            assert!(rel_id.bin_path.is_absolute());
            assert_eq!(rel_id.bin_path, target_canon);
            assert_eq!(rel_id.exec_prog, target_canon.to_string_lossy());
            assert_eq!(rel_id.sha256_tag, format!("override:{real_sha}"));
        } else {
            eprintln!(
                "[lean_replay test] cross-drive cwd ({}) vs temp ({}): verified decoy rejection above",
                cwd_canon.display(),
                target_canon.display()
            );
        }

        // 탭 구분 import (`import\t...`) 및 헤더 종료 후 본문 내 가짜 `import ...` 무시 검증
        let hdr_probe = root.join("header_tab_probe.lean");
        fs::write(
            &hdr_probe,
            "prelude\t\nimport\tKLawC.Core\npublic\timport\tall\tKLawC.Theories\ndef body := 1\nimport FakeBodyAfterDecl\n",
        )
        .unwrap();
        let (hp_pre, hp_imps) = parse_lean_imports_checked(&hdr_probe).unwrap();
        assert!(hp_pre);
        assert_eq!(
            hp_imps,
            vec!["KLawC.Core".to_string(), "KLawC.Theories".to_string()]
        );

        // 9. KLAW_LEANCHECKER_BIN override + `lake env` LEAN_PATH 최우선 및 상대 LEAN_PATH(lean_dir 기준) 검증 (`INV-03`/`INV-10`):
        //    실행이 항상 `lake env <exec_prog>` 이므로 override 시에도 `lake env` LEAN_PATH 가
        //    override sysroot(`lib/lean`) 및 부모 LEAN_PATH 보다 반드시 앞서야 하며,
        //    `lake env` LEAN_PATH 의 코어 `.olean` 변경 시 캐시가 무효화되어 재리플레이가 수행되어야 함.
        {
            let _g = REPLAY_OPTS_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let lake_env_lp = root.join("lake_env_toolchain_lib");
            fs::create_dir_all(lake_env_lp.join("Lean")).unwrap();
            fs::write(
                lake_env_lp.join("Init.olean"),
                build_minimal_olean_v2(&[], b"lake-env-init-v1"),
            )
            .unwrap();
            fs::write(
                lake_env_lp.join("Lean.olean"),
                build_minimal_olean_v2(&["Init", "Lean.Environment"], b"lake-env-lean-root-v1"),
            )
            .unwrap();
            fs::write(
                lake_env_lp.join("Lean/Environment.olean"),
                build_minimal_olean_v2(&["Init"], b"lake-env-lean-env-v1"),
            )
            .unwrap();
            let rel_in_lean = lean_dir.join("rel_lp_only_in_lean_dir");
            fs::create_dir_all(&rel_in_lean).unwrap();

            #[cfg(unix)]
            let mock_lake = {
                use std::os::unix::fs::PermissionsExt;
                let p = root.join("mock_lake_env.sh");
                let script = format!(
                    "#!/bin/sh\nif [ \"$1\" = \"env\" ] && [ \"$2\" = \"printenv\" ] && [ \"$3\" = \"LEAN_PATH\" ]; then\n  printf '%s:rel_lp_only_in_lean_dir\\n' '{}'\n  exit 0\nfi\nexit 1\n",
                    lake_env_lp.display()
                );
                fs::write(&p, script).unwrap();
                fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
                p
            };
            #[cfg(windows)]
            let mock_lake = {
                let p = root.join("mock_lake_env.cmd");
                let script = format!(
                    "@echo off\r\nif \"%~1\"==\"env\" (\r\n  echo {};rel_lp_only_in_lean_dir\r\n  exit /b 0\r\n)\r\nexit /b 1\r\n",
                    lake_env_lp.display()
                );
                fs::write(&p, script).unwrap();
                p
            };

            let decoy_lp = root.join("parent_lean_path_decoy");
            fs::create_dir_all(&decoy_lp).unwrap();
            fs::write(
                decoy_lp.join("Init.olean"),
                b"olean:Init:parent-decoy-stale\n",
            )
            .unwrap();
            let prev_lp = std::env::var_os("LEAN_PATH");
            let joined_parent =
                std::env::join_paths([decoy_lp.as_path(), Path::new("rel_lp_only_in_lean_dir")])
                    .unwrap();
            std::env::set_var("LEAN_PATH", &joined_parent);

            let id_for_roots = resolve_leanchecker_identity(
                &lean_dir,
                "leanprover/lean4:v4.35.0",
                &mock_lake.to_string_lossy(),
                Some(&fake_lc),
            )
            .unwrap();
            let discovered = discover_ext_olean_roots(
                &lean_dir,
                &mock_lake.to_string_lossy(),
                id_for_roots.as_ref(),
                None,
            )
            .unwrap();
            match prev_lp {
                Some(v) => std::env::set_var("LEAN_PATH", v),
                None => std::env::remove_var("LEAN_PATH"),
            }

            let lake_pos = discovered
                .iter()
                .position(|p| fs::canonicalize(p).ok() == fs::canonicalize(&lake_env_lp).ok())
                .expect(
                    "lake env LEAN_PATH must be discovered even with KLAW_LEANCHECKER_BIN override",
                );
            let rel_pos = discovered
                .iter()
                .position(|p| fs::canonicalize(p).ok() == fs::canonicalize(&rel_in_lean).ok())
                .expect("relative LEAN_PATH entry must resolve against lean_dir");
            let sysroot_pos = discovered
                .iter()
                .position(|p| fs::canonicalize(p).ok() == fs::canonicalize(&ext_lib).ok())
                .expect("sysroot lib/lean must be in discovered roots");
            let decoy_pos = discovered
                .iter()
                .position(|p| fs::canonicalize(p).ok() == fs::canonicalize(&decoy_lp).ok())
                .expect("parent LEAN_PATH must remain as fallback");
            assert!(
                lake_pos < sysroot_pos && sysroot_pos < decoy_pos,
                "precedence must be lake_env ({lake_pos}) < override sysroot ({sysroot_pos}) < parent LEAN_PATH ({decoy_pos})"
            );
            let _ = rel_pos;

            // override sysroot 의 Init.olean 은 그대로 둔 채 `lake env` LEAN_PATH 의 Init.olean 만 변경해도
            // 자동 탐색(`ext_olean_roots_override: None`)에서 캐시가 무효화되어 리플레이가 실행되어야 함
            let auto_override_opts = ReplayOpts {
                cache_enabled: true,
                strict_fresh: false,
                leanchecker_bin_override: Some(fake_lc.clone()),
                ext_olean_roots_override: None,
            };
            calls.borrow_mut().clear();
            assert_eq!(
                run_replay_with_opts(
                    &lean_dir,
                    &mock_lake.to_string_lossy(),
                    &auto_override_opts,
                    None,
                    &runner
                ),
                0
            );
            calls.borrow_mut().clear();
            assert_eq!(
                run_replay_with_opts(
                    &lean_dir,
                    &mock_lake.to_string_lossy(),
                    &auto_override_opts,
                    None,
                    &runner
                ),
                0
            );
            assert!(
                calls.borrow().is_empty(),
                "변경 없는 2회차는 캐시 적중(0 호출)이어야 함"
            );
            fs::write(
                lake_env_lp.join("Init.olean"),
                build_minimal_olean_v2(&[], b"lake-env-init-v2-mutated-in-place"),
            )
            .unwrap();
            assert_eq!(
                run_replay_with_opts(
                    &lean_dir,
                    &mock_lake.to_string_lossy(),
                    &auto_override_opts,
                    None,
                    &runner
                ),
                0
            );
            assert!(
                !calls.borrow().is_empty(),
                "override 모드에서도 lake env LEAN_PATH 의 Init.olean 변경 시 캐시가 무효화되어야 함"
            );
            calls.borrow_mut().clear();
            let _ = fs::remove_dir_all(&rel_in_lean);
        }

        fs::write(
            lean_dir.join("KLawC/Laws/B042.lean"),
            &[0xff, 0xfe, b'i', b'm', b'p', b'o', b'r', b't'],
        )
        .unwrap();
        assert_eq!(
            run_replay_with_opts(
                &lean_dir,
                &fake_lake.to_string_lossy(),
                &opts,
                None,
                &runner
            ),
            1,
            "비-UTF-8 .lean 소스는 import 누락으로 침묵 스킵하지 않고 즉시 실패해야 함"
        );

        let _ = fs::remove_dir_all(&root);
    }
}

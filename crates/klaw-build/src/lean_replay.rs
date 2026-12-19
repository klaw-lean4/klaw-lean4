//! `#1018` Chunk 2: 모듈 `M` 별 전이적 `import` 클로저 `.olean` 머클 해시 캐시
//! (`.lake/klaw_replay_cache.json`) 및 릴리스 게이트용 `KLAW_STRICT_FRESH_REPLAY=1`
//! 전체 `--fresh` 커널 리플레이 모드.

use crate::pyjson::indent1;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const REPLAY_CACHE_SCHEMA: u32 = 1;
pub const REPLAY_CACHE_REL: &str = ".lake/klaw_replay_cache.json";

#[derive(Clone, Debug)]
pub struct ReplayOpts {
    pub cache_enabled: bool,
    pub strict_fresh: bool,
    pub leanchecker_bin_override: Option<PathBuf>,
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
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReplayCacheFile {
    pub schema: u32,
    pub lean_toolchain: String,
    pub leanchecker_sha256: String,
    #[serde(default)]
    pub verified_modules: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
struct ModuleNode {
    olean_rel: String,
    olean_sha256: String,
    proj_imports: Vec<String>,
    ext_imports: Vec<String>,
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

/// `leanchecker` 바이너리 정체성 해시를 계산한다.
/// - `KLAW_LEANCHECKER_BIN` 이 지정됐으나 파일이 없으면 침묵 폴백 없이 `Err` 로 실패한다 (`INV-03`).
/// - 바이너리 경로를 확정할 수 없으면 `Ok(None)` 을 반환해 캐시 스킵을 비활성화하고 전수 리플레이를 강제한다.
pub fn resolve_leanchecker_sha256(
    lean_dir: &Path,
    toolchain: &str,
    lake_exe: &str,
    override_bin: Option<&Path>,
) -> Result<Option<String>, String> {
    if let Some(ov) = override_bin {
        if !ov.is_file() {
            return Err(format!(
                "KLAW_LEANCHECKER_BIN 경로가 일반 파일이 아님: {}",
                ov.display()
            ));
        }
        let sha = crate::sha256_file(&ov.to_string_lossy())
            .map_err(|e| format!("leanchecker 해시 실패 ({}): {e}", ov.display()))?;
        return Ok(Some(format!("override:{sha}")));
    }
    if let Some(elan_bin) = elan_leanchecker_candidate(toolchain) {
        if let Ok(sha) = crate::sha256_file(&elan_bin.to_string_lossy()) {
            return Ok(Some(format!("elan:{sha}")));
        }
    }
    if let Some(probed) = probe_leanchecker_via_lake(lean_dir, lake_exe) {
        if let Ok(sha) = crate::sha256_file(&probed.to_string_lossy()) {
            return Ok(Some(format!("probed:{sha}")));
        }
    }
    let lake_p = Path::new(lake_exe);
    if lake_p.is_file() {
        if let Ok(sha) = crate::sha256_file(&lake_p.to_string_lossy()) {
            return Ok(Some(format!("lake_wrapper:{sha}")));
        }
    }
    Ok(None)
}

/// 프로젝트 내 모든 리플레이 대상 모듈(`KLawC` 루트 + `KLawC/**` 하위 모듈)의
/// 전이적 `import` 클로저 `.olean` 머클 해시(`closure_hash(M)`)를 계산한다.
pub fn compute_module_closure_hashes(
    lean_dir: &Path,
    toolchain: &str,
    leanchecker_sha256: &str,
) -> Result<(Vec<String>, BTreeMap<String, String>), String> {
    let sub_mods = crate::collect_replay_modules(lean_dir, "KLawC");
    if sub_mods.is_empty() {
        return Err("replay 할 모듈이 없음 (KLawC/)".into());
    }
    let root_lean = lean_dir.join("KLawC.lean");
    if !root_lean.is_file() {
        return Err(format!("replay 루트 모듈 파일 누락: {}", root_lean.display()));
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
            return Err(format!("모듈 {m} 의 .lean 소스 파일 누락: {}", src.display()));
        }
        let ol = crate::mod_olean_path(lean_dir, m);
        let md = fs::metadata(&ol).map_err(|e| {
            format!(
                "모듈 {m} 의 .olean 파일 누락 또는 읽기 실패 ({}): {e}",
                ol.display()
            )
        })?;
        if !md.is_file() || md.len() == 0 {
            return Err(format!(
                "모듈 {m} 의 .olean 파일이 일반 파일이 아니거나 비어 있음: {}",
                ol.display()
            ));
        }
        let olean_sha256 = crate::sha256_file(&ol.to_string_lossy())
            .map_err(|e| format!("모듈 {m} 의 .olean 해시 실패 ({}): {e}", ol.display()))?;
        let olean_rel = ol
            .strip_prefix(lean_dir)
            .unwrap_or(&ol)
            .to_string_lossy()
            .replace('\\', "/");

        let raw_imports = crate::parse_lean_imports(&src);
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
    for res in node_results {
        let (m, node) = res?;
        nodes.insert(m, node);
    }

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

        // 도달 가능한 모든 `.olean` (상대경로, SHA-256) 정렬 집합 + 외부 import 집합의 결정적 머클 해시
        let mut olean_pairs: Vec<(&str, &str)> = Vec::with_capacity(reach.len());
        let mut ext_union: BTreeSet<&str> = BTreeSet::new();
        for rm in &reach {
            let nd = &nodes[rm];
            olean_pairs.push((nd.olean_rel.as_str(), nd.olean_sha256.as_str()));
            for ext in &nd.ext_imports {
                ext_union.insert(ext.as_str());
            }
        }
        olean_pairs.sort_by(|a, b| a.0.cmp(b.0));

        let mut h = Sha256::new();
        update_len_prefixed(&mut h, "klaw_lean_replay_closure_v1");
        update_len_prefixed(&mut h, toolchain);
        update_len_prefixed(&mut h, leanchecker_sha256);
        update_len_prefixed(&mut h, m);
        h.update((olean_pairs.len() as u64).to_le_bytes());
        for (rel, sha) in olean_pairs {
            update_len_prefixed(&mut h, rel);
            update_len_prefixed(&mut h, sha);
        }
        h.update((ext_union.len() as u64).to_le_bytes());
        for ext in ext_union {
            update_len_prefixed(&mut h, ext);
        }
        closures.insert(m.clone(), hex_lower(&h.finalize()));
    }

    Ok((ordered_targets, closures))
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

fn save_replay_cache_atomic(lean_dir: &Path, cache: &ReplayCacheFile) -> Result<(), String> {
    let dst = replay_cache_path(lean_dir);
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("{}: {e}", parent.display()))?;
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
    let toolchain = fs::read_to_string(lean_dir.join("lean-toolchain"))
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let lc_sha_opt = match resolve_leanchecker_sha256(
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

    let can_cache = opts.cache_enabled && !toolchain.is_empty() && lc_sha_opt.is_some();
    let lc_sha_for_hash = lc_sha_opt.as_deref().unwrap_or("unhashed_leanchecker");

    let (ordered_targets, closures) =
        match compute_module_closure_hashes(lean_dir, &toolchain, lc_sha_for_hash) {
            Ok(pair) => pair,
            Err(reason) => {
                eprintln!("FAIL({}): {reason}", lean_dir.display());
                return 1;
            }
        };

    let total_mods = ordered_targets.len();

    if opts.strict_fresh {
        println!(
            "[lake:replay] KLAW_STRICT_FRESH_REPLAY=1 활성 — 전체 {total_mods}개 모듈 및 `--fresh KLawC` 커널 리플레이 실행"
        );
        let mut args_all = vec!["env".to_string(), "leanchecker".to_string()];
        args_all.extend(ordered_targets.iter().cloned());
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
            "leanchecker".to_string(),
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
                leanchecker_sha256: lc_sha_opt.unwrap(),
                verified_modules: closures,
            };
            if let Err(err) = save_replay_cache_atomic(lean_dir, &new_cache) {
                eprintln!("[주의] klaw_replay_cache.json 저장 실패: {err}");
            }
        }
        return 0;
    }

    if opts.cache_enabled && !can_cache {
        eprintln!(
            "[주의] lean-toolchain 또는 leanchecker 바이너리 해시를 확정할 수 없어 클로저 캐시를 건너뛰고 전체 {total_mods}개 모듈을 리플레이합니다"
        );
    }

    let prev_cache = if can_cache {
        load_replay_cache(lean_dir).filter(|c| {
            c.lean_toolchain == toolchain
                && Some(c.leanchecker_sha256.as_str()) == lc_sha_opt.as_deref()
        })
    } else {
        None
    };

    let mut dirty_targets = Vec::new();
    for m in &ordered_targets {
        let want_hash = &closures[m];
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
                let msg = format!(
                    "leanchecker replay cached: 0/{total_mods} dirty modules\n"
                );
                let _ = crate::write_bytes(lp, msg.as_bytes());
            }
        }
        // 스테일 모듈이 지워져 캐시 엔트리 수가 줄어든 경우 살아 있는 모듈만 남기도록 원자적 갱신 (`INV-07`).
        if let Some(prev) = prev_cache {
            if prev.verified_modules.len() != closures.len() {
                let pruned = ReplayCacheFile {
                    schema: REPLAY_CACHE_SCHEMA,
                    lean_toolchain: toolchain,
                    leanchecker_sha256: lc_sha_opt.unwrap(),
                    verified_modules: closures,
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
    let mut args = vec!["env".to_string(), "leanchecker".to_string()];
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
            leanchecker_sha256: lc_sha_opt.unwrap(),
            verified_modules: closures,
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

    fn seed_klawc_fixture(lean_dir: &Path) {
        fs::create_dir_all(lean_dir).unwrap();
        fs::write(lean_dir.join("lean-toolchain"), "leanprover/lean4:v4.35.0\n").unwrap();
        write_mod(
            lean_dir,
            "KLawC.Core.Refs",
            "-- core refs\ndef coreRef := 1\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Core",
            "import KLawC.Core.Refs\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.Theories",
            "import KLawC.Core\n",
            "v1",
        );
        write_mod(
            lean_dir,
            "KLawC.AuditCmd",
            "import Lean\n",
            "v1",
        );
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

        let fake_lc = root.join("fake_leanchecker.bin");
        fs::write(&fake_lc, b"leanchecker-binary-v1").unwrap();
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
        };

        // 1. 최초 콜드 리플레이: 15개 전 모듈 실행 및 캐시 생성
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
        assert_eq!(c0[0][1], "leanchecker");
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
        assert!(calls.borrow().is_empty(), "무변경 시 leanchecker 를 호출하면 안 됨");

        // 3. 양성(a): KLawC/Core 수정 -> 전 하위 모듈 closure_hash 변경 및 전수 리플레이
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
        // Core 자체 + Core 에 의존하는 Theories 및 모든 비커널 생성 모듈(Laws/Refs/Checks/Shards/KLawC) = 13개 모듈(Core.Refs, AuditCmd 제외 전부!)
        let replayed_core: BTreeSet<&str> = c_core[0][2..].iter().map(String::as_str).collect();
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
            let after_cache: ReplayCacheFile =
                serde_json::from_str(&fs::read_to_string(replay_cache_path(&lean_dir)).unwrap())
                    .unwrap();
            assert_ne!(
                baseline_cache.verified_modules[must_replay],
                after_cache.verified_modules[must_replay],
                "KLawC.Core 수정 시 {must_replay} 의 closure_hash 가 변경되어야 함"
            );
        }

        // KLawC/Core/Refs (기저 리프 커널 모듈) 수정 시 Core 포함 모든 하위 모듈 리플레이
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
        assert_eq!(c_leaf[0].len() - 2, 14); // AuditCmd(import Lean 전용) 외 14개 전부

        // 4. 양성(b): lean-toolchain 버전 변경 -> 15개 전 모듈 closure_hash 무효화 및 전수 리플레이
        fs::write(lean_dir.join("lean-toolchain"), "leanprover/lean4:v4.36.0\n").unwrap();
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
        assert_eq!(c_tc[0].len() - 2, total_mods, "툴체인 변경 시 전 모듈 리플레이 필수");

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
        assert_eq!(c_fresh.len(), 2, "strict fresh 모드는 전 모듈 리플레이 + --fresh KLawC 를 모두 실행해야 함");
        assert_eq!(c_fresh[0].len() - 2, total_mods);
        assert_eq!(c_fresh[1], vec!["env", "leanchecker", "--fresh", "KLawC"]);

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
        assert_eq!(rc_missing_olean, 1, ".olean 누락 시 공허 통과 없이 실패해야 함");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_negative_single_bucket_b042_replays_only_reverse_closure_and_prunes_stale() {
        let root = mk_replay_test_dir("neg_b042_only");
        let lean_dir = root.join("lean");
        seed_klawc_fixture(&lean_dir);

        let fake_lc = root.join("fake_leanchecker.bin");
        fs::write(&fake_lc, b"leanchecker-v1").unwrap();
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
        };

        // 콜드 실행으로 캐시 적재
        assert_eq!(
            run_replay_with_opts(&lean_dir, &fake_lake.to_string_lossy(), &opts, None, &runner),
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
            run_replay_with_opts(&lean_dir, &fake_lake.to_string_lossy(), &opts, None, &runner),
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
            run_replay_with_opts(&lean_dir, &fake_lake.to_string_lossy(), &opts, None, &runner),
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
                matches!(nm.as_str(), "lean" | "fake_lake.bin" | "fake_leanchecker.bin"),
                "unexpected file outside .lake: {nm}"
            );
        }
        assert!(lean_dir.join(".lake/klaw_replay_cache.json").is_file());
        assert!(!lean_dir.join("klaw_replay_cache.json").exists());

        // 환경변수 파싱 검증(KLAW_STRICT_FRESH_REPLAY / KLAW_LEANCHECKER_BIN)
        {
            let _g = REPLAY_OPTS_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            std::env::set_var("KLAW_STRICT_FRESH_REPLAY", "1");
            std::env::set_var("KLAW_LEANCHECKER_BIN", &fake_lc);
            let eo = ReplayOpts::from_env(true);
            std::env::remove_var("KLAW_STRICT_FRESH_REPLAY");
             std::env::remove_var("KLAW_LEANCHECKER_BIN");
            assert!(eo.strict_fresh);
            assert_eq!(eo.leanchecker_bin_override.as_deref(), Some(fake_lc.as_path()));
        }

        let _ = fs::remove_dir_all(&root);
    }
}

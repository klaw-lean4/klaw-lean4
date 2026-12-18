//! 오래된 빌드 출력 폴더를 찾아 보고하거나 지운다 (#150, #434).
//! Python `ops/server/bin/klaw-janitor`의 삭제 안전 조건을 보존한 무의존성 Rust 구현.
//!
//! #735: 심볼릭 링크 별칭으로 쓰이는 폴더, 중첩 저장소·다른 계정 파일이 섞인 폴더를 지우지
//! 않도록 판정을 고치고, 왜 건너뛰었는지·무엇을 다 적지 못했는지를 보고에 남긴다. 설정이
//! 비었거나 읽지 못한 루트가 있으면 성공으로 끝나지 않는다.

use klaw_ops::{
    discord_configured, home_dir, notify_discord, now_unix, read_env_file, GREEN, RED, YELLOW,
};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::UNIX_EPOCH;

#[cfg(unix)]
extern "C" {
    fn getuid() -> u32;
}

pub fn current_uid() -> u32 {
    #[cfg(unix)]
    unsafe {
        getuid()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

fn meta_uid(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.uid()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

fn meta_disk_bytes(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

fn meta_mtime(meta: &fs::Metadata) -> Option<f64> {
    let modified = meta.modified().ok()?;
    match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => Some(d.as_secs_f64()),
        Err(_) => Some(0.0),
    }
}

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        home_dir()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        PathBuf::from(raw)
    }
}

/// 심볼릭 링크 별칭을 실제 경로와 견줄 수 있게 정규화한다(#735).
///
/// 경로가 아직 없어도(지워진 파일·아직 쓰이지 않은 하위 경로) 가장 가까운 있는 조상까지를
/// 실제 경로로 바꾸고 나머지 조각을 붙인다. 그래야 별칭으로 열린 파일도 실제 폴더와 견줄 수 있다.
fn canonical_or(p: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(p) {
        return c;
    }
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        let Some(name) = cur.file_name().map(|n| n.to_os_string()) else {
            return p.to_path_buf();
        };
        missing.push(name);
        let Some(parent) = cur.parent().map(Path::to_path_buf) else {
            return p.to_path_buf();
        };
        if let Ok(mut c) = fs::canonicalize(&parent) {
            for part in missing.iter().rev() {
                c.push(part);
            }
            return c;
        }
        if parent == cur {
            return p.to_path_buf();
        }
        cur = parent;
    }
}

#[derive(Debug, Clone)]
enum GlobTok {
    Star,
    Any,
    Lit(char),
    Class { negate: bool, ranges: Vec<(char, char)> },
}

fn parse_glob(pat: &str) -> Vec<GlobTok> {
    let chars: Vec<char> = pat.chars().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        match chars[i] {
            '*' => {
                if !matches!(out.last(), Some(GlobTok::Star)) {
                    out.push(GlobTok::Star);
                }
                i += 1;
            }
            '?' => {
                out.push(GlobTok::Any);
                i += 1;
            }
            '[' => {
                let mut j = i + 1;
                let mut negate = false;
                if j < n && chars[j] == '!' {
                    negate = true;
                    j += 1;
                }
                let first = j;
                if j < n && chars[j] == ']' {
                    j += 1;
                }
                while j < n && chars[j] != ']' {
                    j += 1;
                }
                if j >= n {
                    out.push(GlobTok::Lit('['));
                    i += 1;
                    continue;
                }
                let body = &chars[first..j];
                let mut ranges = Vec::new();
                let mut k = 0;
                while k < body.len() {
                    if k + 2 < body.len() && body[k + 1] == '-' {
                        ranges.push((body[k], body[k + 2]));
                        k += 3;
                    } else {
                        ranges.push((body[k], body[k]));
                        k += 1;
                    }
                }
                out.push(GlobTok::Class { negate, ranges });
                i = j + 1;
            }
            c => {
                out.push(GlobTok::Lit(c));
                i += 1;
            }
        }
    }
    out
}

impl GlobTok {
    fn matches_char(&self, ch: char) -> bool {
        match self {
            GlobTok::Star => true,
            GlobTok::Any => true,
            GlobTok::Lit(c) => *c == ch,
            GlobTok::Class { negate, ranges } => {
                let hit = ranges.iter().any(|&(lo, hi)| lo <= hi && ch >= lo && ch <= hi);
                if *negate { !hit } else { hit }
            }
        }
    }
}

/// Python `fnmatch.fnmatchcase` 호환 glob 매칭 (`*`, `?`, `[seq]`, `[!seq]`).
pub fn fnmatch_glob(pat: &str, name: &str) -> bool {
    let toks = parse_glob(pat);
    let text: Vec<char> = name.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < text.len() {
        if pi < toks.len() && matches!(toks[pi], GlobTok::Star) {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if pi < toks.len() && toks[pi].matches_char(text[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            star_ti += 1;
            ti = star_ti;
            pi = sp + 1;
        } else {
            return false;
        }
    }
    while pi < toks.len() && matches!(toks[pi], GlobTok::Star) {
        pi += 1;
    }
    pi == toks.len()
}

/// `KEEP` 패턴과 후보를 견준다. `/` 가 든 패턴은 이름이 아니라 경로 전체와 견주고,
/// `~/…` 로 적은 패턴은 홈 경로와 견준다(#735: 경로 패턴이 조용히 무효였던 문제).
fn matches_keep(path: &Path, name: &str, keep_patterns: &[String]) -> bool {
    let full = path.to_string_lossy().to_string();
    let home = home_dir().to_string_lossy().to_string();
    let tilde_form = if full.starts_with(&home) {
        full.replacen(&home, "~", 1)
    } else {
        full.clone()
    };
    keep_patterns.iter().any(|pat| {
        // 끝 슬래시는 디렉터리 표기일 뿐이라 걷어낸 값으로 견준다(#743 재리뷰:
        // `~/builds/keep-gold/`·`~/builds/keep-*/` 가 무효라 삭제될 수 있었다).
        let pat = pat.trim_end_matches('/');
        if pat.contains('/') {
            fnmatch_glob(pat, &full) || fnmatch_glob(pat, &tilde_form)
        } else {
            fnmatch_glob(pat, name)
        }
    })
}

fn insert_proc_link(out: &mut BTreeSet<PathBuf>, link: PathBuf) {
    if !link.is_absolute() {
        return;
    }
    if !link.exists() {
        if let Some(s) = link.to_str() {
            if let Some(stripped) = s.strip_suffix(" (deleted)") {
                let sp = PathBuf::from(stripped);
                if sp.is_absolute() {
                    out.insert(canonical_or(&sp));
                }
            }
        }
    }
    out.insert(canonical_or(&link));
}

/// 지정한 `uid` 소유 프로세스의 현재 작업 디렉터리(`cwd`)와 열린 파일 기술자(`fd`) 경로 집합을 수집한다.
///
/// `uid` 가 0(root)이면 모든 계정의 프로세스를 본다. root 가 아니면 다른 계정의 `/proc/<pid>/fd`
/// 를 읽을 수 없어 자기 계정 프로세스만 볼 수 있다(알려진 한계, #735).
pub fn in_use_paths_for_uid(uid: u32) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let proc_root = Path::new("/proc");
    let Ok(entries) = fs::read_dir(proc_root) else {
        return out;
    };
    for e in entries.flatten() {
        let fname = e.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let pid_dir = e.path();
        let Ok(pmeta) = fs::metadata(&pid_dir) else {
            continue;
        };
        if uid != 0 && meta_uid(&pmeta) != uid {
            continue;
        }
        if let Ok(cwd) = fs::read_link(pid_dir.join("cwd")) {
            insert_proc_link(&mut out, cwd);
        }
        // 실행 중인 바이너리 자신도 사용 중이다. `cwd` 와 `fd` 만 보면 다른 폴더에서 돌아가는
        // 산출물 바이너리의 상위 폴더가 후보로 남아 실제로 삭제된다(#657).
        if let Ok(exe) = fs::read_link(pid_dir.join("exe")) {
            insert_proc_link(&mut out, exe);
        }
        if let Ok(fds) = fs::read_dir(pid_dir.join("fd")) {
            for fd in fds.flatten() {
                if let Ok(target) = fs::read_link(fd.path()) {
                    insert_proc_link(&mut out, target);
                }
            }
        }
    }
    out
}

fn has_git_marker(dir: &Path) -> bool {
    // 일반 저장소(.git/ 디렉터리), git worktree(.git 파일), 심볼릭 링크 모두 제외한다.
    fs::symlink_metadata(dir.join(".git")).is_ok()
}

/// 사용 중인 경로와 후보를 견준다. 별칭(심볼릭 링크)으로 연 경로도 실제 경로로 바꿔 견준다(#735).
fn is_dir_in_use(dir: &Path, used: &BTreeSet<PathBuf>) -> bool {
    let real = canonical_or(dir);
    used.iter().any(|u| {
        let uc = canonical_or(u);
        uc.starts_with(&real) || u.starts_with(&real) || uc.starts_with(dir) || u.starts_with(dir)
    })
}

/// 후보를 건너뛰는 이유. `Quiet` 은 흔하고 설명이 필요 없는 경우(파일·최근 변경 등)이고,
/// `Report` 는 사람이 알아야 하는 안전 조건(중첩 저장소·다른 계정 소유·사용 중·읽지 못함)이다.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Skip {
    Quiet(String),
    Report(String),
}

impl Skip {
    fn reason(&self) -> &str {
        match self {
            Skip::Quiet(r) | Skip::Report(r) => r,
        }
    }
}

/// 심볼릭 링크를 따라가지 않고 하위 트리의 최근 변경 여부와 디스크 사용량을 함께 확인한다.
/// 하위 항목 중 하나라도 최근 변경·중첩 저장소·다른 계정 소유·읽기 실패면 이유를 돌려준다.
fn scan_inactive_subtree(dir: &Path, cutoff: f64, expected_uid: u32) -> Result<u64, Skip> {
    let root_meta =
        fs::symlink_metadata(dir).map_err(|e| Skip::Quiet(format!("최상위를 읽지 못함: {e}")))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(Skip::Quiet("디렉터리가 아님".to_string()));
    }
    if meta_mtime(&root_meta).unwrap_or(f64::MAX) >= cutoff {
        return Err(Skip::Quiet("최근 변경".to_string()));
    }

    let mut total_bytes = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let rd = fs::read_dir(&cur)
            .map_err(|e| Skip::Report(format!("읽지 못함: {}: {e}", cur.display())))?;
        for entry_res in rd {
            let entry = entry_res
                .map_err(|e| Skip::Report(format!("읽지 못함: {}: {e}", cur.display())))?;
            let p = entry.path();
            let meta = fs::symlink_metadata(&p)
                .map_err(|e| Skip::Report(format!("읽지 못함: {}: {e}", p.display())))?;
            if meta_mtime(&meta).unwrap_or(f64::MAX) >= cutoff {
                return Err(Skip::Quiet(format!("최근 변경: {}", p.display())));
            }
            // 하위 폴더의 저장소도 지우면 안 된다(#735: 최상위 `.git` 만 보던 문제).
            if entry.file_name() == ".git" {
                return Err(Skip::Report(format!("중첩 git 저장소: {}", p.display())));
            }
            // 다른 계정 파일이 섞인 폴더는 지우지 않는다.
            if meta_uid(&meta) != expected_uid {
                return Err(Skip::Report(format!(
                    "다른 계정({}) 소유 항목: {}",
                    meta_uid(&meta),
                    p.display()
                )));
            }
            if meta.file_type().is_symlink() {
                total_bytes = total_bytes.saturating_add(meta_disk_bytes(&meta));
            } else if meta.is_dir() {
                stack.push(p);
            } else {
                total_bytes = total_bytes.saturating_add(meta_disk_bytes(&meta));
            }
        }
    }
    Ok(total_bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub path: PathBuf,
    pub size: u64,
}

fn evaluate_candidate(
    path: &Path,
    keep_patterns: &[String],
    cutoff: f64,
    expected_uid: u32,
    used_paths: &BTreeSet<PathBuf>,
) -> Result<Candidate, Skip> {
    let Some(name_os) = path.file_name() else {
        return Err(Skip::Quiet("이름이 없음".to_string()));
    };
    let Some(name) = name_os.to_str() else {
        // 지우지 않되, 조용히 빠뜨리지도 않는다.
        return Err(Skip::Report(format!("이름이 UTF-8 이 아님: {}", path.display())));
    };
    if matches_keep(path, name, keep_patterns) {
        return Err(Skip::Quiet(format!("KEEP 패턴과 일치: {name}")));
    }
    let meta =
        fs::symlink_metadata(path).map_err(|e| Skip::Quiet(format!("최상위를 읽지 못함: {e}")))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(Skip::Quiet("디렉터리가 아님".to_string()));
    }
    if meta_uid(&meta) != expected_uid {
        return Err(Skip::Quiet("다른 계정 소유".to_string()));
    }
    if has_git_marker(path) {
        return Err(Skip::Report(format!("git 저장소: {}", path.display())));
    }
    if is_dir_in_use(path, used_paths) {
        return Err(Skip::Report(format!("사용 중: {}", path.display())));
    }
    let size = scan_inactive_subtree(path, cutoff, expected_uid)?;
    Ok(Candidate {
        path: path.to_path_buf(),
        size,
    })
}

/// 루트 하나를 읽지 못한 이유.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootError {
    pub root: PathBuf,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct ScanReport {
    pub candidates: Vec<Candidate>,
    pub excluded: Vec<(PathBuf, String)>,
    pub root_errors: Vec<RootError>,
}

pub fn scan_roots(
    roots: &[PathBuf],
    keep_patterns: &[String],
    cutoff: f64,
    expected_uid: u32,
    used_paths: &BTreeSet<PathBuf>,
) -> ScanReport {
    let mut report = ScanReport::default();
    let mut seen = BTreeSet::new();
    for root in roots {
        let rd = match fs::read_dir(root) {
            Ok(rd) => rd,
            Err(e) => {
                report.root_errors.push(RootError {
                    root: root.clone(),
                    reason: e.to_string(),
                });
                continue;
            }
        };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for path in entries {
            match evaluate_candidate(&path, keep_patterns, cutoff, expected_uid, used_paths) {
                Ok(cand) => {
                    let dedup_key =
                        fs::canonicalize(&cand.path).unwrap_or_else(|_| cand.path.clone());
                    if seen.insert(dedup_key) {
                        report.candidates.push(cand);
                    }
                }
                Err(Skip::Quiet(_)) => {}
                Err(Skip::Report(reason)) => report.excluded.push((path, reason)),
            }
        }
    }
    report
}

/// 시험과 호출부를 위해 후보만 돌려준다.
pub fn collect_candidates(
    roots: &[PathBuf],
    keep_patterns: &[String],
    cutoff: f64,
    expected_uid: u32,
    used_paths: &BTreeSet<PathBuf>,
) -> Vec<Candidate> {
    scan_roots(roots, keep_patterns, cutoff, expected_uid, used_paths).candidates
}

#[derive(Debug, Default)]
pub struct DeleteOutcome {
    pub removed: Vec<Candidate>,
    pub skipped_changed: Vec<(PathBuf, String)>,
    pub failed: Vec<(PathBuf, String)>,
}

/// 실제 삭제 직전에 각 후보의 안전 조건을 다시 검사해 스캔-삭제 사이 변경(TOCTOU)을 방어한다.
pub fn delete_candidates_safely<F, U>(
    candidates: &[Candidate],
    keep_patterns: &[String],
    keep_days: f64,
    expected_uid: u32,
    mut refresh_used: U,
    mut before_each: F,
) -> DeleteOutcome
where
    U: FnMut(u32) -> BTreeSet<PathBuf>,
    F: FnMut(&Path),
{
    let mut outcome = DeleteOutcome::default();
    for cand in candidates {
        before_each(&cand.path);
        let fresh_cutoff = now_unix() - keep_days * 86400.0;
        let fresh_used = refresh_used(expected_uid);
        if let Err(skip) = evaluate_candidate(
            &cand.path,
            keep_patterns,
            fresh_cutoff,
            expected_uid,
            &fresh_used,
        ) {
            outcome
                .skipped_changed
                .push((cand.path.clone(), skip.reason().to_string()));
            continue;
        }
        match fs::remove_dir_all(&cand.path) {
            Ok(()) => outcome.removed.push(cand.clone()),
            Err(e) => outcome.failed.push((cand.path.clone(), e.to_string())),
        }
    }
    outcome
}

/// 쉼표 목록. `brackets` 면 `[...]` 안의 쉼표로 자르지 않는다(`KEEP` 의 문자 클래스, #735).
pub fn split_csv(raw: &str, brackets: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    for c in raw.chars() {
        if brackets {
            if c == '[' {
                depth += 1;
            } else if c == ']' && depth > 0 {
                depth -= 1;
            }
        }
        if c == ',' && depth == 0 {
            out.push(cur.trim().to_string());
            cur.clear();
            continue;
        }
        cur.push(c);
    }
    out.push(cur.trim().to_string());
    out.into_iter().filter(|x| !x.is_empty()).collect()
}

fn parse_csv_list(cfg: &BTreeMap<String, String>, key: &str) -> Vec<String> {
    cfg.get(key)
        .map(|s| split_csv(s, key == "KEEP"))
        .unwrap_or_default()
}

fn fmt_gb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

/// `DELETE` 값을 해석한다. `1`/`true`/`yes`/`on` 만 삭제를 켜고, 그 밖의 값은 설정 오류다(#735).
pub fn parse_delete(raw: Option<&str>) -> Result<bool, String> {
    let Some(raw) = raw.map(str::trim) else {
        return Ok(false);
    };
    match raw.to_ascii_lowercase().as_str() {
        "" | "0" | "false" | "no" | "off" => Ok(false),
        "1" | "true" | "yes" | "on" => Ok(true),
        other => Err(format!("DELETE 는 1 또는 0 이어야 합니다(받은 값: {other})")),
    }
}

/// 삭제 결과의 제목·색·종료 코드. 하나도 지우지 못했는데 초록 성공으로 끝나지 않게 한다(#735).
pub fn summarize_delete(
    found: usize,
    removed: usize,
    removed_gb: f64,
    failed: usize,
    skipped: usize,
) -> (String, u32, ExitCode) {
    if failed > 0 {
        return (
            format!(
                "🧹 빌드 출력 정리 일부 실패: 지움 {removed}개 ({removed_gb:.2} GB), 실패 {failed}개"
            ),
            RED,
            ExitCode::FAILURE,
        );
    }
    if removed == 0 {
        return (
            format!("🧹 지우지 못함: 후보 {found}개 모두 보류({skipped}개)"),
            YELLOW,
            ExitCode::FAILURE,
        );
    }
    let skipped_note = if skipped == 0 {
        String::new()
    } else {
        format!(", 보류 {skipped}개")
    };
    (
        format!("🧹 빌드 출력 정리 완료: {removed}개 ({removed_gb:.2} GB{skipped_note})"),
        GREEN,
        ExitCode::SUCCESS,
    )
}

/// 목록을 상한까지만 적고 남은 수를 밝힌다.
fn push_capped(lines: &mut Vec<String>, items: &[String], cap: usize) {
    for l in items.iter().take(cap) {
        lines.push(l.clone());
    }
    if items.len() > cap {
        lines.push(format!("- …외 {}개", items.len() - cap));
    }
}

fn run_with_config(cfg: &BTreeMap<String, String>, dry: bool, quiet: bool) -> ExitCode {
    // KEEP_DAYS 가 잘못되었으면 추측하지 않고 삭제·보고 전에 멈춘다(#657).
    let keep_days = match parse_keep_days(cfg.get("KEEP_DAYS").map(String::as_str)) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("klaw-janitor: 설정 오류: {msg} — 삭제도 보고도 하지 않습니다");
            return ExitCode::from(2);
        }
    };
    let delete_setting = match parse_delete(cfg.get("DELETE").map(String::as_str)) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("klaw-janitor: 설정 오류: {msg} — 삭제도 보고도 하지 않습니다");
            return ExitCode::from(2);
        }
    };
    let raw_roots = parse_csv_list(cfg, "ROOTS");
    if raw_roots.is_empty() {
        // 지울 곳을 모르는 채로 성공하면 타이머는 영원히 조용히 돈다(#735).
        eprintln!(
            "klaw-janitor: 설정 오류: ROOTS 가 비어 있습니다 — 볼 폴더를 janitor.env 에 적어 주세요"
        );
        return ExitCode::from(2);
    }
    let roots: Vec<PathBuf> = raw_roots.iter().map(|r| expand_tilde(r)).collect();
    let keep_patterns = parse_csv_list(cfg, "KEEP");
    let do_delete = !dry && delete_setting;

    let uid = current_uid();
    let cutoff = now_unix() - keep_days * 86400.0;
    let used = in_use_paths_for_uid(uid);
    let report = scan_roots(&roots, &keep_patterns, cutoff, uid, &used);
    let found = report.candidates;

    let mut root_error_lines: Vec<String> = Vec::new();
    for re in &report.root_errors {
        root_error_lines.push(format!(
            "- 루트를 읽지 못함: `{}`: {}",
            re.root.display(),
            re.reason
        ));
    }
    let excluded_lines: Vec<String> = report
        .excluded
        .iter()
        .map(|(p, why)| format!("- 안전 조건으로 건너뜀({why}): `{}`", p.display()))
        .collect();
    let mut excluded_capped: Vec<String> = Vec::new();
    push_capped(&mut excluded_capped, &excluded_lines, 5);

    // 알림이 설정됐는데 보내지 못하면 종료 코드 1로 드러낸다. 설정 자체가 없으면
    // 알림 없는 실행이 정상이라 실패로 세지 않는다(다른 바이너리와 같은 계약).
    let notify_failed = std::cell::Cell::new(false);
    let notify = |title: &str, color: u32, lines: &[String]| {
        if !notify_discord(cfg, title, color, lines) && discord_configured(cfg) {
            eprintln!("klaw-janitor: 알림을 보내지 못했습니다");
            notify_failed.set(true);
        }
    };
    let code_for = |base: ExitCode| -> ExitCode {
        if report.root_errors.is_empty() && !notify_failed.get() {
            base
        } else {
            ExitCode::FAILURE
        }
    };

    if found.is_empty() {
        let mut lines = root_error_lines.clone();
        lines.extend(excluded_capped.clone());
        let title = if report.root_errors.is_empty() {
            "klaw-janitor: 정리 대상 없음".to_string()
        } else {
            format!(
                "🧹 정리하지 못함: 루트 {}개를 읽지 못했습니다",
                report.root_errors.len()
            )
        };
        // 알림을 먼저 보낸 뒤 인쇄한다. 인쇄가 EPIPE 로 패닉해도 알림이 빠지지 않는다(#904).
        if !report.root_errors.is_empty() && !dry && !quiet {
            notify(&title, RED, &lines);
        }
        print_safe(&title, &lines);
        return code_for(ExitCode::SUCCESS);
    }

    let total_gb: f64 = found.iter().map(|c| fmt_gb(c.size)).sum();
    if !do_delete {
        let items: Vec<String> = found
            .iter()
            .map(|c| format!("- `{}` ({:.2} GB)", c.path.display(), fmt_gb(c.size)))
            .collect();
        // 루트 오류를 목록보다 먼저 둔다. 후보 목록이 본문 상한을 채워도 읽지 못한 루트가 남는다 (#912).
        let mut lines: Vec<String> = root_error_lines.clone();
        push_capped(&mut lines, &items, 20);
        lines.extend(excluded_capped.clone());
        let title = if delete_setting && dry {
            format!(
                "🧹 정리 후보 {}개 ({total_gb:.2} GB, DELETE=1, --dry-run)",
                found.len()
            )
        } else {
            format!("🧹 정리 후보 {}개 ({total_gb:.2} GB, DELETE=0)", found.len())
        };
        if !dry && !quiet {
            notify(&title, YELLOW, &lines);
        }
        print_safe(&title, &lines);
        return code_for(ExitCode::SUCCESS);
    }

    let outcome = delete_candidates_safely(
        &found,
        &keep_patterns,
        keep_days,
        uid,
        in_use_paths_for_uid,
        |_| {},
    );
    let removed_gb: f64 = outcome.removed.iter().map(|c| fmt_gb(c.size)).sum();
    let removed_items: Vec<String> = outcome
        .removed
        .iter()
        .map(|c| format!("- `{}` ({:.2} GB)", c.path.display(), fmt_gb(c.size)))
        .collect();
    let skipped_items: Vec<String> = outcome
        .skipped_changed
        .iter()
        .map(|(p, why)| format!("- 보류({why}): `{}`", p.display()))
        .collect();
    let failed_items: Vec<String> = outcome
        .failed
        .iter()
        .map(|(p, err)| format!("- 실패: `{}`: {err}", p.display()))
        .collect();

    // 삭제 실패·루트 오류를 삭제·보류 목록보다 먼저 둔다 (#912).
    let mut lines: Vec<String> = Vec::new();
    push_capped(&mut lines, &failed_items, 10);
    lines.extend(root_error_lines.clone());
    push_capped(&mut lines, &removed_items, 20);
    push_capped(&mut lines, &skipped_items, 5);
    lines.extend(excluded_capped.clone());

    let (title, color, code) = summarize_delete(
        found.len(),
        outcome.removed.len(),
        removed_gb,
        outcome.failed.len(),
        outcome.skipped_changed.len(),
    );

    if !dry && !quiet {
        notify(&title, color, &lines);
    }
    print_safe(&title, &lines);
    code_for(code)
}

pub const USAGE: &str = "쓰기: klaw-janitor [--dry-run] [--quiet] | --help";

pub const DEFAULT_KEEP_DAYS: f64 = 7.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Args {
    pub dry: bool,
    pub quiet: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgError {
    /// `--help`/`-h`: 사용법만 보여 주고 삭제·보고 없이 끝난다.
    Help,
    /// 모르는 인자: `DELETE=1` 이어도 삭제 전에 종료 코드 2로 거부한다.
    Invalid(String),
}

/// 인자를 해석한다. 모르는 플래그를 모의 실행으로 오해하거나 무시하지 않는다(#657).
pub fn parse_args(args: &[String]) -> Result<Args, ArgError> {
    let mut out = Args::default();
    let mut want_help = false;
    for a in args {
        match a.as_str() {
            "--help" | "-h" => want_help = true,
            "--dry-run" => out.dry = true,
            "--quiet" => out.quiet = true,
            other => return Err(ArgError::Invalid(format!("알 수 없는 인자: {other}"))),
        }
    }
    if want_help {
        return Err(ArgError::Help);
    }
    Ok(out)
}

/// `KEEP_DAYS`(일) 를 읽는다. 키가 없으면 기본 7일, 있는데 0 이하·NaN·무한·숫자 아님은 설정 오류다.
pub fn parse_keep_days(raw: Option<&str>) -> Result<f64, String> {
    let Some(raw) = raw.map(str::trim) else {
        return Ok(DEFAULT_KEEP_DAYS);
    };
    if raw.is_empty() {
        return Ok(DEFAULT_KEEP_DAYS);
    }
    match raw.parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 => Ok(v),
        Ok(_) => Err(format!("KEEP_DAYS 는 0보다 큰 유한한 수여야 합니다: {raw}")),
        Err(_) => Err(format!("KEEP_DAYS 가 숫자가 아닙니다: {raw}")),
    }
}

/// argv 를 UTF-8 로 읽는다. 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다 (#904).
fn args_utf8() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => out.push(s),
            Err(os) => return Err(format!("인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy())),
        }
    }
    Ok(out)
}

/// 표준 출력에 쓴다. 닫힌 파이프(EPIPE)로 패닉해 알림·종료 코드를 해치지 않는다(#904).
fn print_safe(title: &str, lines: &[String]) {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut w = stdout.lock();
    let _ = writeln!(w, "{title}");
    for l in lines {
        let _ = writeln!(w, "{l}");
    }
    let _ = w.flush();
}

fn main() -> ExitCode {
    let args = match args_utf8() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("klaw-janitor: {msg}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let parsed = match parse_args(&args) {
        Ok(a) => a,
        Err(ArgError::Help) => {
            eprintln!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(ArgError::Invalid(msg)) => {
            eprintln!("klaw-janitor: {msg}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut cfg = read_env_file(&home_dir().join(".config/klaw/health.env"));
    cfg.extend(read_env_file(&home_dir().join(".config/klaw/janitor.env")));
    run_with_config(&cfg, parsed.dry, parsed.quiet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let p = env::temp_dir().join(format!("klaw_janitor_{tag}_{}_{seq}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct ChildGuard(Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(unix)]
    fn set_old_mtime(path: &Path) {
        let status = Command::new("touch")
            .args(["-h", "-m", "-t", "202001010000"])
            .arg(path)
            .status()
            .expect("run touch");
        assert!(status.success(), "touch failed for {}", path.display());
    }

    #[test]
    fn test_expand_tilde() {
        let home = home_dir();
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/builds/out"), home.join("builds/out"));
        assert_eq!(expand_tilde("/var/tmp/out"), PathBuf::from("/var/tmp/out"));
    }

    #[test]
    fn test_fnmatch_glob_patterns() {
        assert!(fnmatch_glob("keep*", "keep-gold"));
        assert!(fnmatch_glob("keep*", "keep"));
        assert!(!fnmatch_glob("keep*", "plain-old"));
        assert!(fnmatch_glob("gold*,release-*", "gold*") || fnmatch_glob("release-*", "release-2026"));
        assert!(fnmatch_glob("build-?", "build-1"));
        assert!(!fnmatch_glob("build-?", "build-12"));
        assert!(fnmatch_glob("run-[0-9][0-9]", "run-42"));
        assert!(!fnmatch_glob("run-[0-9][0-9]", "run-ab"));
        assert!(fnmatch_glob("[!._]*", "plain-old"));
        assert!(!fnmatch_glob("[!._]*", ".hidden"));
        assert!(fnmatch_glob("[]a]", "]"));
        assert!(fnmatch_glob("[]a]", "a"));
        assert!(fnmatch_glob("unclosed[abc", "unclosed[abc"));
    }

    #[test]
    fn test_issue_735_keep_matches_paths_and_keeps_char_class_commas() {
        // 문자 클래스 안의 쉼표로 목록을 자르면 `[0-9,]` 패턴이 깨진다.
        assert_eq!(
            split_csv("build-[0-9,]* ,gold-*", true),
            vec!["build-[0-9,]*".to_string(), "gold-*".to_string()]
        );
        assert!(fnmatch_glob("build-[0-9,]*", "build-1,2"));
        // 경로를 적은 패턴도 후보를 지킨다.
        let home = home_dir();
        let p = home.join("builds/keep-gold");
        let keep = vec!["~/builds/keep-*".to_string()];
        assert!(
            matches_keep(&p, "keep-gold", &keep),
            "경로 패턴 `~/builds/keep-*` 이 무효가 되면 안 된다"
        );
        let keep_abs = vec![format!("{}/builds/keep-*", home.display())];
        assert!(matches_keep(&p, "keep-gold", &keep_abs));
        // 이름 패턴은 예전처럼 이름만 견준다.
        let keep_name = vec!["keep-*".to_string()];
        assert!(matches_keep(&p, "keep-gold", &keep_name));
        assert!(!matches_keep(&home.join("builds/other"), "other", &keep_name));
        // 끝 슬래시가 있는 경로 패턴도 후보를 지킨다(#743 재리뷰 차단).
        for pat in ["~/builds/keep-gold/", "~/builds/keep-*/", "~/builds/keep-gold//"] {
            assert!(
                matches_keep(&p, "keep-gold", &[pat.to_string()]),
                "끝 슬래시 패턴 `{pat}` 이 무효가 되면 안 된다"
            );
        }
        let keep_abs_slash = vec![format!("{}/builds/keep-gold/", home.display())];
        assert!(matches_keep(&p, "keep-gold", &keep_abs_slash));
        assert!(!matches_keep(
            &home.join("builds/other"),
            "other",
            &["~/builds/keep-*/".to_string()]
        ));
    }

    #[test]
    fn test_issue_735_delete_value_is_strict() {
        assert_eq!(parse_delete(None), Ok(false));
        assert_eq!(parse_delete(Some("")), Ok(false));
        assert_eq!(parse_delete(Some("0")), Ok(false));
        assert_eq!(parse_delete(Some("1")), Ok(true));
        assert_eq!(parse_delete(Some("true")), Ok(true));
        assert_eq!(parse_delete(Some(" ON ")), Ok(true));
        assert!(parse_delete(Some("yes please")).is_err());
        assert!(parse_delete(Some("2")).is_err());
    }

    #[test]
    fn test_issue_735_zero_removed_is_not_a_green_success() {
        let (title, color, code) = summarize_delete(3, 0, 0.0, 0, 3);
        assert_eq!(color, YELLOW, "하나도 못 지웠는데 초록이면 안 된다: {title}");
        assert_eq!(code, ExitCode::FAILURE);
        assert!(title.contains("지우지 못함"), "{title}");
        let (title, color, code) = summarize_delete(2, 1, 1.5, 0, 1);
        assert_eq!(color, GREEN);
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(title.contains("보류 1개"));
        let (_, color, code) = summarize_delete(2, 1, 1.5, 1, 0);
        assert_eq!(color, RED);
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[cfg(unix)]
    #[test]
    fn test_issue_434_five_folder_reproduction_and_extras() {
        let td = TempDir::new("repro434");
        let root = td.path().join("root");
        let ext_old = td.path().join("external-old");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&ext_old).unwrap();

        // 1. plain-old: 오래된 빈 폴더 (유일한 정리 후보)
        let plain_old = root.join("plain-old");
        fs::create_dir_all(&plain_old).unwrap();

        // 2a. active-git: 오래된 폴더 + .git/ 디렉터리
        let active_git = root.join("active-git");
        fs::create_dir_all(active_git.join(".git")).unwrap();
        set_old_mtime(&active_git.join(".git"));

        // 2b. active-worktree: 오래된 폴더 + worktree .git 파일
        let active_wt = root.join("active-worktree");
        fs::create_dir_all(&active_wt).unwrap();
        fs::write(active_wt.join(".git"), "gitdir: /tmp/fake-worktree\n").unwrap();
        set_old_mtime(&active_wt.join(".git"));

        // 3. recent-child: 최상위 mtime은 오래됐지만 최근 파일 포함
        let recent_child = root.join("recent-child");
        fs::create_dir_all(recent_child.join("nested")).unwrap();
        fs::write(recent_child.join("nested/fresh.txt"), "recent artifact\n").unwrap();
        set_old_mtime(&recent_child.join("nested"));

        // 4a. active-use: 실행 중인 프로세스의 cwd
        let active_use = root.join("active-use");
        fs::create_dir_all(&active_use).unwrap();

        // 4b. active-fd: 현재 프로세스가 열어 둔 파일 포함
        let active_fd = root.join("active-fd");
        fs::create_dir_all(&active_fd).unwrap();
        let fd_file_path = active_fd.join("held.log");
        fs::write(&fd_file_path, "open fd\n").unwrap();
        set_old_mtime(&fd_file_path);

        // 5. keep-gold: 최상위 mtime이 오래됐고 KEEP=keep*에 해당
        let keep_gold = root.join("keep-gold");
        fs::create_dir_all(&keep_gold).unwrap();

        // 6. symlink-old: 외부 오래된 폴더를 가리키는 최상위 심볼릭 링크
        set_old_mtime(&ext_old);
        std::os::unix::fs::symlink(&ext_old, root.join("symlink-old")).unwrap();
        set_old_mtime(&root.join("symlink-old"));

        for d in [
            &plain_old,
            &active_git,
            &active_wt,
            &recent_child,
            &active_use,
            &active_fd,
            &keep_gold,
        ] {
            set_old_mtime(d);
        }

        let _child = ChildGuard(
            Command::new("sleep")
                .arg("30")
                .current_dir(&active_use)
                .spawn()
                .expect("spawn sleep in active-use"),
        );
        let _open_file = fs::File::open(&fd_file_path).unwrap();

        let uid = current_uid();
        let cutoff = now_unix() - 7.0 * 86400.0;
        let used = in_use_paths_for_uid(uid);
        let keep = vec!["keep*".to_string()];

        let found = collect_candidates(&[root], &keep, cutoff, uid, &used);
        let names: Vec<String> = found
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["plain-old"]);
    }

    #[cfg(unix)]
    #[test]
    fn test_issue_735_alias_path_counts_as_in_use() {
        let td = TempDir::new("alias735");
        let real = td.path().join("real-out");
        fs::create_dir_all(&real).unwrap();
        let alias = td.path().join("alias-out");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        set_old_mtime(&real);

        // 별칭으로 열린 파일이 있는 상황을 그대로 흉내 낸다.
        let mut used = BTreeSet::new();
        used.insert(alias.join("sub/held.log"));
        assert!(
            is_dir_in_use(&real, &used),
            "별칭 경로로 쓰는 폴더를 사용 중으로 잡아야 한다"
        );

        // 후보에서도 빠져야 한다(지워지면 안 된다).
        let cutoff = now_unix() - 7.0 * 86400.0;
        let found = collect_candidates(
            &[td.path().to_path_buf()],
            &[],
            cutoff,
            current_uid(),
            &used,
        );
        assert!(
            !found.iter().any(|c| c.path == real),
            "별칭으로 사용 중인 폴더가 후보에 올랐다"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_issue_735_nested_git_repo_is_reported_not_deleted() {
        let td = TempDir::new("nested735");
        let root = td.path().join("root");
        let outer = root.join("old-with-repo");
        let nested = outer.join("sub-proj");
        fs::create_dir_all(nested.join(".git")).unwrap();
        fs::write(nested.join("head.txt"), "x\n").unwrap();
        set_old_mtime(&nested.join(".git"));
        set_old_mtime(&nested.join("head.txt"));
        set_old_mtime(&nested);
        set_old_mtime(&outer);

        let cutoff = now_unix() - 7.0 * 86400.0;
        let report = scan_roots(&[root], &[], cutoff, current_uid(), &BTreeSet::new());
        assert!(
            report.candidates.is_empty(),
            "중첩 저장소가 든 폴더를 후보로 올리면 지워진다: {:?}",
            report.candidates
        );
        let reasons: Vec<String> = report.excluded.iter().map(|(_, r)| r.clone()).collect();
        assert!(
            reasons.iter().any(|r| r.contains("중첩 git 저장소")),
            "건너뛴 이유가 보고에 남아야 한다: {reasons:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_issue_735_missing_roots_and_unreadable_root_are_not_success() {
        let td = TempDir::new("roots735");
        let mut cfg = BTreeMap::new();
        cfg.insert("KEEP_DAYS".into(), "7".into());
        assert_eq!(
            run_with_config(&cfg, false, true),
            ExitCode::from(2),
            "ROOTS 가 없으면 성공으로 끝나면 안 된다"
        );

        let mut cfg2 = BTreeMap::new();
        cfg2.insert("KEEP_DAYS".into(), "7".into());
        cfg2.insert("ROOTS".into(), td.path().join("nope").display().to_string());
        assert_eq!(
            run_with_config(&cfg2, false, true),
            ExitCode::FAILURE,
            "읽지 못한 루트는 실패로 보고해야 한다"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_issue_735_delete_true_deletes_and_reports_candidates() {
        let td = TempDir::new("delete735");
        let root = td.path().join("root");
        let old = root.join("old-out");
        fs::create_dir_all(&old).unwrap();
        set_old_mtime(&old);

        let mut cfg = BTreeMap::new();
        cfg.insert("ROOTS".into(), root.display().to_string());
        cfg.insert("KEEP_DAYS".into(), "7".into());
        cfg.insert("DELETE".into(), "true".into());
        let code = run_with_config(&cfg, false, true);
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(!old.exists(), "DELETE=true 는 삭제를 켜야 한다");

        let mut bad = BTreeMap::new();
        bad.insert("ROOTS".into(), root.display().to_string());
        bad.insert("DELETE".into(), "maybe".into());
        assert_eq!(run_with_config(&bad, false, true), ExitCode::from(2));
    }

    #[cfg(unix)]
    #[test]
    fn test_owner_uid_filter() {
        let td = TempDir::new("uid434");
        let old_dir = td.path().join("other-owner");
        fs::create_dir_all(&old_dir).unwrap();
        set_old_mtime(&old_dir);

        let cutoff = now_unix() - 7.0 * 86400.0;
        let used = BTreeSet::new();
        let my_uid = current_uid();
        let other_uid = my_uid.wrapping_add(1);

        assert_eq!(
            collect_candidates(&[td.path().to_path_buf()], &[], cutoff, other_uid, &used),
            vec![]
        );
        assert_eq!(
            collect_candidates(&[td.path().to_path_buf()], &[], cutoff, my_uid, &used).len(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_pre_delete_toctou_recheck_skips_modified_dir() {
        let td = TempDir::new("toctou434");
        let root = td.path().join("root");
        let safe_del = root.join("safe-delete");
        let race_mod = root.join("race-modified");
        fs::create_dir_all(&safe_del).unwrap();
        fs::create_dir_all(&race_mod).unwrap();
        set_old_mtime(&safe_del);
        set_old_mtime(&race_mod);

        let uid = current_uid();
        let cutoff = now_unix() - 7.0 * 86400.0;
        let found = collect_candidates(&[root], &[], cutoff, uid, &BTreeSet::new());
        assert_eq!(found.len(), 2);

        let outcome = delete_candidates_safely(
            &found,
            &[],
            7.0,
            uid,
            |_| BTreeSet::new(),
            |p| {
                if p.ends_with("race-modified") {
                    // 스캔과 삭제 사이에 새 산출물이 기록된 경합 상황 재현
                    fs::write(p.join("late-output.txt"), "active write\n").unwrap();
                }
            },
        );
        assert_eq!(outcome.removed.len(), 1);
        assert!(outcome.removed[0].path.ends_with("safe-delete"));
        assert!(!safe_del.exists());
        assert_eq!(outcome.skipped_changed.len(), 1);
        assert_eq!(outcome.skipped_changed[0].0, race_mod);
        assert!(race_mod.join("late-output.txt").is_file());
        assert!(outcome.failed.is_empty());
    }

    #[test]
    fn test_issue_657_arg_parser_rejects_unknown_flags() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        assert_eq!(parse_args(&a(&["--help"])), Err(ArgError::Help));
        assert_eq!(parse_args(&a(&["-h"])), Err(ArgError::Help));
        // DELETE=1 에서 `--dryrun` 오타는 삭제가 아니라 사용 오류로 끝나야 한다
        assert!(matches!(parse_args(&a(&["--dryrun"])), Err(ArgError::Invalid(_))));
        assert!(matches!(parse_args(&a(&["--interval", "999"])), Err(ArgError::Invalid(_))));
        assert!(matches!(parse_args(&a(&["dry-run"])), Err(ArgError::Invalid(_))));
        assert_eq!(parse_args(&a(&[])), Ok(Args::default()));
        assert_eq!(parse_args(&a(&["--dry-run", "--quiet"])), Ok(Args { dry: true, quiet: true }));
    }

    #[test]
    fn test_issue_657_keep_days_validation() {
        assert_eq!(parse_keep_days(None), Ok(DEFAULT_KEEP_DAYS));
        assert_eq!(parse_keep_days(Some("")), Ok(DEFAULT_KEEP_DAYS));
        assert_eq!(parse_keep_days(Some("7")), Ok(7.0));
        assert_eq!(parse_keep_days(Some(" 0.5 ")), Ok(0.5));
        for raw in ["0", "-1", "-0.5", "NaN", "nan", "inf", "-inf", "abc"] {
            assert!(
                parse_keep_days(Some(raw)).is_err(),
                "KEEP_DAYS={raw} 는 설정 오류여야 한다"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_issue_657_running_binary_folder_is_in_use() {
        let exe = env::current_exe().expect("current_exe");
        let parent = exe.parent().expect("exe parent").to_path_buf();
        let used = in_use_paths_for_uid(current_uid());
        assert!(
            is_dir_in_use(&parent, &used),
            "실행 중 바이너리 폴더 `{}` 가 사용 중으로 잡히지 않는다",
            parent.display()
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_issue_657_invalid_keep_days_stops_before_delete() {
        for raw in ["-1", "0", "NaN", "abc"] {
            let td = TempDir::new(&format!("keep657_{}", raw.replace('-', "neg")));
            let root = td.path().join("root");
            let fresh = root.join("just-made");
            fs::create_dir_all(&fresh).unwrap();

            let mut cfg = BTreeMap::new();
            cfg.insert("ROOTS".into(), root.display().to_string());
            cfg.insert("KEEP_DAYS".into(), raw.to_string());
            cfg.insert("DELETE".into(), "1".into());

            let code = run_with_config(&cfg, false, true);
            assert!(fresh.exists(), "KEEP_DAYS={raw} 에서 방금 만든 폴더가 지워졌다");
            assert_eq!(code, ExitCode::from(2), "KEEP_DAYS={raw} 는 설정 오류로 멈춰야 한다");
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_remove_dir_all_failure_reflected_in_exit_code() {
        use std::os::unix::fs::PermissionsExt;

        let td = TempDir::new("fail434");
        if current_uid() == 0 {
            // root 계정은 DAC 권한 제한을 우회하므로 비루트 환경에서만 검증한다.
            return;
        }
        let root = td.path().join("root");
        let locked = root.join("locked-old");
        let inner = locked.join("sub");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("a.bin"), "x").unwrap();
        set_old_mtime(&inner.join("a.bin"));
        set_old_mtime(&inner);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        set_old_mtime(&locked);

        let mut cfg = BTreeMap::new();
        cfg.insert("ROOTS".into(), root.display().to_string());
        cfg.insert("KEEP_DAYS".into(), "7".into());
        cfg.insert("DELETE".into(), "1".into());

        let code = run_with_config(&cfg, false, true);
        // 정리(Drop)가 가능하도록 권한 복구
        let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o700));
        assert_eq!(code, ExitCode::FAILURE);
        assert!(locked.exists());
    }
}

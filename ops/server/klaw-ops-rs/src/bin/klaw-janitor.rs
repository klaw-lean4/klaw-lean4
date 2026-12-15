//! 오래된 빌드 출력 폴더를 찾아 보고하거나 지운다 (#150, #434).
//! Python `ops/server/bin/klaw-janitor`의 삭제 안전 조건을 보존한 무의존성 Rust 구현.

use klaw_ops::{home_dir, notify_discord, now_unix, read_env_file, GREEN, RED, YELLOW};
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

fn matches_keep(name: &str, keep_patterns: &[String]) -> bool {
    keep_patterns.iter().any(|pat| fnmatch_glob(pat, name))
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
                    out.insert(sp);
                }
            }
        }
    }
    out.insert(link);
}

/// 지정한 `uid` 소유 프로세스의 현재 작업 디렉터리(`cwd`)와 열린 파일 기술자(`fd`) 경로 집합을 수집한다.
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
        if meta_uid(&pmeta) != uid {
            continue;
        }
        if let Ok(cwd) = fs::read_link(pid_dir.join("cwd")) {
            insert_proc_link(&mut out, cwd);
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

fn is_dir_in_use(dir: &Path, used: &BTreeSet<PathBuf>) -> bool {
    let real = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    used.iter().any(|u| u.starts_with(&real) || u.starts_with(dir))
}

/// 심볼릭 링크를 따라가지 않고 하위 트리의 최근 변경 여부와 디스크 사용량을 함께 확인한다.
/// 하위 항목 중 하나라도 `mtime >= cutoff`이거나 읽을 수 없는 항목이 있으면 `None`을 반환한다.
fn scan_inactive_subtree(dir: &Path, cutoff: f64) -> Option<u64> {
    let root_meta = fs::symlink_metadata(dir).ok()?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return None;
    }
    if meta_mtime(&root_meta)? >= cutoff {
        return None;
    }

    let mut total_bytes = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let rd = fs::read_dir(&cur).ok()?;
        for entry_res in rd {
            let entry = entry_res.ok()?;
            let p = entry.path();
            let meta = fs::symlink_metadata(&p).ok()?;
            if meta_mtime(&meta)? >= cutoff {
                return None;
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
    Some(total_bytes)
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
) -> Option<Candidate> {
    let name = path.file_name()?.to_str()?;
    if matches_keep(name, keep_patterns) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    if meta_uid(&meta) != expected_uid {
        return None;
    }
    if has_git_marker(path) {
        return None;
    }
    if is_dir_in_use(path, used_paths) {
        return None;
    }
    let size = scan_inactive_subtree(path, cutoff)?;
    Some(Candidate {
        path: path.to_path_buf(),
        size,
    })
}

pub fn collect_candidates(
    roots: &[PathBuf],
    keep_patterns: &[String],
    cutoff: f64,
    expected_uid: u32,
    used_paths: &BTreeSet<PathBuf>,
) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for root in roots {
        let Ok(rd) = fs::read_dir(root) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for path in entries {
            if let Some(cand) = evaluate_candidate(&path, keep_patterns, cutoff, expected_uid, used_paths) {
                let dedup_key = fs::canonicalize(&cand.path).unwrap_or_else(|_| cand.path.clone());
                if seen.insert(dedup_key) {
                    out.push(cand);
                }
            }
        }
    }
    out
}

#[derive(Debug, Default)]
pub struct DeleteOutcome {
    pub removed: Vec<Candidate>,
    pub skipped_changed: Vec<PathBuf>,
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
        if evaluate_candidate(&cand.path, keep_patterns, fresh_cutoff, expected_uid, &fresh_used).is_none() {
            outcome.skipped_changed.push(cand.path.clone());
            continue;
        }
        match fs::remove_dir_all(&cand.path) {
            Ok(()) => outcome.removed.push(cand.clone()),
            Err(e) => outcome.failed.push((cand.path.clone(), e.to_string())),
        }
    }
    outcome
}

fn parse_csv_list(cfg: &BTreeMap<String, String>, key: &str) -> Vec<String> {
    cfg.get(key)
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn fmt_gb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

fn run_with_config(cfg: &BTreeMap<String, String>, dry: bool, quiet: bool) -> ExitCode {
    let raw_roots = parse_csv_list(cfg, "ROOTS");
    if raw_roots.is_empty() {
        return ExitCode::SUCCESS;
    }
    let roots: Vec<PathBuf> = raw_roots.iter().map(|r| expand_tilde(r)).collect();
    let keep_days: f64 = cfg
        .get("KEEP_DAYS")
        .and_then(|s| s.parse().ok())
        .unwrap_or(7.0);
    let keep_patterns = parse_csv_list(cfg, "KEEP");
    let do_delete = !dry && cfg.get("DELETE").map(String::as_str) == Some("1");

    let uid = current_uid();
    let cutoff = now_unix() - keep_days * 86400.0;
    let used = in_use_paths_for_uid(uid);
    let found = collect_candidates(&roots, &keep_patterns, cutoff, uid, &used);

    if found.is_empty() {
        println!("klaw-janitor: 정리 대상 없음");
        return ExitCode::SUCCESS;
    }

    let total_gb: f64 = found.iter().map(|c| fmt_gb(c.size)).sum();
    if !do_delete {
        let lines: Vec<String> = found
            .iter()
            .take(20)
            .map(|c| format!("- `{}` ({:.2} GB)", c.path.display(), fmt_gb(c.size)))
            .collect();
        let title = format!("🧹 정리 후보 {}개 ({total_gb:.2} GB, DELETE=0)", found.len());
        println!("{title}");
        for l in &lines {
            println!("{l}");
        }
        if !dry && !quiet {
            notify_discord(cfg, &title, YELLOW, &lines);
        }
        return ExitCode::SUCCESS;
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
    let mut lines: Vec<String> = outcome
        .removed
        .iter()
        .take(20)
        .map(|c| format!("- `{}` ({:.2} GB)", c.path.display(), fmt_gb(c.size)))
        .collect();
    for p in outcome.skipped_changed.iter().take(5) {
        lines.push(format!("- 보류(직전 변경 감지): `{}`", p.display()));
    }
    for (p, err) in outcome.failed.iter().take(10) {
        lines.push(format!("- 실패: `{}`: {err}", p.display()));
    }

    let (title, color, code) = if outcome.failed.is_empty() {
        let skipped_note = if outcome.skipped_changed.is_empty() {
            String::new()
        } else {
            format!(", 보류 {}개", outcome.skipped_changed.len())
        };
        (
            format!(
                "🧹 빌드 출력 정리 완료: {}개 ({removed_gb:.2} GB{skipped_note})",
                outcome.removed.len()
            ),
            GREEN,
            ExitCode::SUCCESS,
        )
    } else {
        (
            format!(
                "🧹 빌드 출력 정리 일부 실패: 지움 {}개 ({removed_gb:.2} GB), 실패 {}개",
                outcome.removed.len(),
                outcome.failed.len()
            ),
            RED,
            ExitCode::FAILURE,
        )
    };

    println!("{title}");
    for l in &lines {
        println!("{l}");
    }
    if !dry && !quiet {
        notify_discord(cfg, &title, color, &lines);
    }
    code
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let dry = args.iter().any(|a| a == "--dry-run");
    let quiet = args.iter().any(|a| a == "--quiet");
    let mut cfg = read_env_file(&home_dir().join(".config/klaw/health.env"));
    cfg.extend(read_env_file(&home_dir().join(".config/klaw/janitor.env")));
    run_with_config(&cfg, dry, quiet)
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
        assert_eq!(outcome.skipped_changed, vec![race_mod.clone()]);
        assert!(race_mod.join("late-output.txt").is_file());
        assert!(outcome.failed.is_empty());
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

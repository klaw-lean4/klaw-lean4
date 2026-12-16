//! 저장소 소스 변경을 감시하고 전체 빌드를 다시 실행 (`scripts/auto_build.py` Rust 포팅, #366).
//!
//! 사용:
//!   klaw-tools auto-build [--once] [--interval 1.0] [--debounce 1.5] [--root DIR] [-- <cmd...>]

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

const EXCLUDED_DIRS: &[&str] = &[
    ".git",
    ".lake",
    ".venv",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    ".pytest_cache",
    "target",
];

pub type Snapshot = BTreeMap<String, (u128, u64)>;

pub fn take_snapshot(root: &Path, ignore: &HashSet<String>) -> Snapshot {
    let mut out = BTreeMap::new();
    fn walk(root: &Path, cur: &Path, ignore: &HashSet<String>, out: &mut Snapshot) {
        let Ok(rd) = fs::read_dir(cur) else { return };
        let mut ents: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        ents.sort();
        for p in ents {
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else { continue };
            let Ok(meta) = fs::symlink_metadata(&p) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if EXCLUDED_DIRS.contains(&name) {
                    continue;
                }
                walk(root, &p, ignore, out);
            } else if meta.is_file() {
                if name.ends_with(".pyc") || name.ends_with(".pyo") {
                    continue;
                }
                let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                if ignore.contains(&rel) {
                    continue;
                }
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                out.insert(rel, (mtime, meta.len()));
            }
        }
    }
    walk(root, root, ignore, &mut out);
    out
}

fn run_command(cmd: &[String], cwd: &Path) -> i32 {
    println!("\n== 자동 빌드 시작: {}", cmd.join(" "));
    let started = Instant::now();
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]).current_dir(cwd);
    if cmd == ["bash", "scripts/check.sh"] && std::env::var_os("CHECK_JOBS").is_none() {
        c.env("CHECK_JOBS", "4");
    }
    let code = match c.status() {
        Ok(st) => st.code().unwrap_or(1),
        Err(e) => {
            eprintln!("== 오류: 명령 실행 실패 ({}): {e}", cmd[0]);
            127
        }
    };
    let elapsed = started.elapsed().as_secs_f64();
    if code == 0 {
        println!("== 자동 빌드 성공 ({elapsed:.1}s)");
    } else {
        println!("== 자동 빌드 실패: exit {code} ({elapsed:.1}s)");
    }
    code
}

pub fn run(args: &[String]) -> i32 {
    let mut once = false;
    let mut interval = 1.0f64;
    let mut debounce = 1.5f64;
    let mut root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut cmd: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--once" => { once = true; i += 1; }
            "--interval" if i + 1 < args.len() => { interval = args[i + 1].parse().unwrap_or(1.0); i += 2; }
            "--debounce" if i + 1 < args.len() => { debounce = args[i + 1].parse().unwrap_or(1.5); i += 2; }
            "--root" if i + 1 < args.len() => { root = PathBuf::from(&args[i + 1]); i += 2; }
            "--" => { cmd = args[i + 1..].to_vec(); break; }
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools auto-build [--once] [--interval SEC] [--debounce SEC] [--root DIR] [-- CMD...]");
                return 0;
            }
            other => { eprintln!("auto-build: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    if cmd.is_empty() {
        cmd = vec!["bash".into(), "scripts/check.sh".into()];
    }
    if once {
        return run_command(&cmd, &root);
    }
    watch(&root, &cmd, interval, debounce, None);
    0
}

fn watch(root: &Path, cmd: &[String], interval: f64, debounce: f64, max_builds: Option<usize>) {
    let ignore = HashSet::new();
    let mut prev = take_snapshot(root, &ignore);
    let mut builds = 0usize;
    println!("== 감시 시작: {} (interval={interval}s, debounce={debounce}s)", root.display());
    loop {
        thread::sleep(Duration::from_secs_f64(interval.max(0.1)));
        let cur = take_snapshot(root, &ignore);
        if cur == prev {
            continue;
        }
        let mut stable = cur;
        let mut deadline = Instant::now() + Duration::from_secs_f64(debounce.max(0.1));
        loop {
            thread::sleep(Duration::from_secs_f64(interval.max(0.1)));
            let cand = take_snapshot(root, &ignore);
            if cand == stable {
                if Instant::now() >= deadline {
                    break;
                }
            } else {
                stable = cand;
                deadline = Instant::now() + Duration::from_secs_f64(debounce.max(0.1));
            }
        }
        let _ = run_command(cmd, root);
        builds += 1;
        if max_builds.is_some_and(|max| builds >= max) {
            return;
        }
        // 빌드 중 생긴 소스 변경까지 기준에 흡수하지 않는다. 다음 감시에서
        // 빌드 전 안정 스냅샷과 비교해 다시 빌드한다.
        prev = stable;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_detects_file_changes() {
        let dir = std::env::temp_dir().join(format!("klaw_autobuild_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(dir.join("a.rs"), "fn main() {}").unwrap();
        fs::write(dir.join("target/ignored.bin"), "xxx").unwrap();
        let snap = take_snapshot(&dir, &HashSet::new());
        assert!(snap.contains_key("a.rs"));
        assert!(!snap.contains_key("target/ignored.bin"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn watch_rebuilds_when_source_changes_during_build() {
        let dir = std::env::temp_dir().join(format!("klaw_autobuild_during_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("src.txt"), "v1\n").unwrap();
        fs::write(
            dir.join("build.sh"),
            "#!/bin/sh\ncount=$(cat count.txt 2>/dev/null || echo 0)\ncount=$((count + 1))\necho $count > count.txt\nif [ $count -eq 1 ]; then echo changed-during-build >> src.txt; fi\n",
        )
        .unwrap();

        let trigger_dir = dir.clone();
        let trigger = thread::spawn(move || {
            thread::sleep(Duration::from_millis(250));
            fs::write(trigger_dir.join("src.txt"), "v1\ntrigger\n").unwrap();
        });
        watch(
            &dir,
            &["sh".into(), "build.sh".into()],
            0.05,
            0.05,
            Some(2),
        );
        trigger.join().unwrap();
        assert_eq!(fs::read_to_string(dir.join("count.txt")).unwrap().trim(), "2");
        let _ = fs::remove_dir_all(&dir);
    }
}

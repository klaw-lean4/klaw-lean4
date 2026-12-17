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

fn file_content_sha256(path: &Path) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let digest = h.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&digest);
    Some(arr)
}

/// 빌드 전 안정 스냅샷(`stable`)과 빌드 완료 직후 스냅샷(`post`)을 비교해 다음 감시 기준 스냅샷을 계산한다.
/// - 빌드 도중 mtime 이 바뀌었더라도 파일 내용(SHA-256)이 빌드 전(`pre_hashes`)과 동일하면 빌드 명령의 무변경 재기록으로 보고 새 mtime 을 기준에 흡수한다(무한 재빌드 방지).
/// - 빌드 도중 실제 내용이 바뀌었거나 추가·삭제된 파일 중 직전 빌드에서도 반복 변경된 자체 수정 산출물(`prev_during_files`)만 개별적으로 `post` 상태로 흡수해 루프를 끊고,
///   이번 빌드에서 처음 편집된 별도 파일(`fresh`)은 기준선에 삼키지 않고 남겨 재빌드를 보장한다 (#665).
fn next_baseline_after_build(
    root: &Path,
    stable: &Snapshot,
    post: Snapshot,
    pre_hashes: &BTreeMap<String, [u8; 32]>,
    prev_during_files: &mut HashSet<String>,
) -> Snapshot {
    if post == *stable {
        prev_during_files.clear();
        return post;
    }
    let mut next = stable.clone();
    let mut changed_files = HashSet::new();

    for (rel, &post_meta) in &post {
        match stable.get(rel) {
            Some(&pre_meta) if pre_meta == post_meta => {}
            Some(&(_, pre_len)) if pre_len == post_meta.1 => {
                let same_content = match (pre_hashes.get(rel), file_content_sha256(&root.join(rel))) {
                    (Some(pre_h), Some(post_h)) => pre_h == &post_h,
                    _ => false,
                };
                if same_content {
                    next.insert(rel.clone(), post_meta);
                } else {
                    changed_files.insert(rel.clone());
                }
            }
            _ => {
                changed_files.insert(rel.clone());
            }
        }
    }
    for rel in stable.keys() {
        if !post.contains_key(rel) {
            changed_files.insert(rel.clone());
        }
    }

    if changed_files.is_empty() {
        prev_during_files.clear();
        return next;
    }

    let mut fresh_changes = false;
    for rel in &changed_files {
        if prev_during_files.contains(rel) {
            // 직전 빌드에서도 수정된 파일은 빌드 산출물 루프로 간주해 해당 파일만 흡수한다.
            if let Some(&post_meta) = post.get(rel) {
                next.insert(rel.clone(), post_meta);
            } else {
                next.remove(rel);
            }
        } else {
            fresh_changes = true;
        }
    }

    if !fresh_changes {
        eprintln!(
            "== 경고: 빌드 실행 중 동일 감시 파일 변경이 연속 감지되어 자동 재빌드 루프를 멈추고 현재 스냅샷을 기준으로 삼습니다."
        );
        prev_during_files.clear();
        return next;
    }
    prev_during_files.extend(changed_files);
    next
}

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

fn parse_pos_finite(flag: &str, raw: &str) -> Result<f64, String> {
    let v = raw
        .parse::<f64>()
        .map_err(|_| format!("auto-build: 잘못된 {flag} 값: {raw}"))?;
    if !v.is_finite() || v <= 0.0 {
        return Err(format!("auto-build: {flag} 은 양의 유한 실수여야 합니다: {raw}"));
    }
    Ok(v)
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
            "--interval" => {
                let Some(raw) = args.get(i + 1) else {
                    eprintln!("auto-build: --interval 값이 필요합니다");
                    return 2;
                };
                match parse_pos_finite("--interval", raw) {
                    Ok(v) => interval = v,
                    Err(e) => { eprintln!("{e}"); return 2; }
                }
                i += 2;
            }
            "--debounce" => {
                let Some(raw) = args.get(i + 1) else {
                    eprintln!("auto-build: --debounce 값이 필요합니다");
                    return 2;
                };
                match parse_pos_finite("--debounce", raw) {
                    Ok(v) => debounce = v,
                    Err(e) => { eprintln!("{e}"); return 2; }
                }
                i += 2;
            }
            "--root" => {
                let Some(raw) = args.get(i + 1) else {
                    eprintln!("auto-build: --root 값이 필요합니다");
                    return 2;
                };
                root = PathBuf::from(raw);
                i += 2;
            }
            "--" => { cmd = args[i + 1..].to_vec(); break; }
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools auto-build [--once] [--interval SEC] [--debounce SEC] [--root DIR] [-- CMD...]");
                return 0;
            }
            other => { eprintln!("auto-build: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    if !root.is_dir() {
        eprintln!("auto-build: --root 디렉터리가 없습니다: {}", root.display());
        return 2;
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
    let mut prev_during_files: HashSet<String> = HashSet::new();
    println!("== 감시 시작: {} (interval={interval}s, debounce={debounce}s)", root.display());
    loop {
        thread::sleep(Duration::from_secs_f64(interval.max(0.1)));
        let cur = take_snapshot(root, &ignore);
        if cur == prev {
            prev_during_files.clear();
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
        let pre_hashes: BTreeMap<String, [u8; 32]> = stable
            .keys()
            .filter_map(|rel| file_content_sha256(&root.join(rel)).map(|h| (rel.clone(), h)))
            .collect();
        let _ = run_command(cmd, root);
        builds += 1;
        if max_builds.is_some_and(|max| builds >= max) {
            return;
        }
        let post = take_snapshot(root, &ignore);
        prev = next_baseline_after_build(root, &stable, post, &pre_hashes, &mut prev_during_files);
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

    #[test]
    fn baseline_absorbs_same_content_touch_and_caps_self_modifying_loop() {
        let dir = std::env::temp_dir().join(format!("klaw_autobuild_loop_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("doc.md");
        fs::write(&src, "same-body\n").unwrap();
        let ignore = HashSet::new();
        let stable = take_snapshot(&dir, &ignore);
        let pre_hashes: BTreeMap<String, [u8; 32]> = stable
            .keys()
            .filter_map(|rel| file_content_sha256(&dir.join(rel)).map(|h| (rel.clone(), h)))
            .collect();

        // 1) 같은 내용을 다시 써서 mtime 만 달라진 경우에는 새 mtime 을 흡수해 재빌드를 유발하지 않는다.
        thread::sleep(Duration::from_millis(15));
        fs::write(&src, "same-body\n").unwrap();
        let post_same = take_snapshot(&dir, &ignore);
        let mut prev_during: HashSet<String> = HashSet::new();
        let next = next_baseline_after_build(&dir, &stable, post_same.clone(), &pre_hashes, &mut prev_during);
        assert_eq!(next, post_same);
        assert!(prev_during.is_empty());

        // 2) 실제 내용이 바뀐 첫 번째 빌드 중 변경은 재빌드(stable 유지)를 유발하지만,
        //    그 재빌드에서도 같은 파일만 또 바뀌면 무한 루프를 막기 위해 post 로 수렴한다.
        fs::write(&src, "modified-1\n").unwrap();
        let post_diff1 = take_snapshot(&dir, &ignore);
        let next1 = next_baseline_after_build(&dir, &stable, post_diff1.clone(), &pre_hashes, &mut prev_during);
        assert_eq!(next1, stable);
        assert!(prev_during.contains("doc.md"));

        let pre_hashes2: BTreeMap<String, [u8; 32]> = post_diff1
            .keys()
            .filter_map(|rel| file_content_sha256(&dir.join(rel)).map(|h| (rel.clone(), h)))
            .collect();
        fs::write(&src, "modified-2\n").unwrap();
        let post_diff2 = take_snapshot(&dir, &ignore);
        let next2 = next_baseline_after_build(&dir, &post_diff1, post_diff2.clone(), &pre_hashes2, &mut prev_during);
        assert_eq!(next2, post_diff2);
        assert!(prev_during.is_empty());

        // 3) 2차 빌드 중 동일 산출물(doc.md)이 반복 변경될 때 무관한 별도 파일(b.rs)을 새로 편집하면
        //    doc.md 만 흡수하고 b.rs 는 기준선에 남기지 않아 재빌드가 유지돼야 한다 (#665).
        let other = dir.join("b.rs");
        fs::write(&other, "fn b() { /* v0 */ }\n").unwrap();
        let s1 = take_snapshot(&dir, &ignore);
        let h1: BTreeMap<String, [u8; 32]> = s1
            .keys()
            .filter_map(|rel| file_content_sha256(&dir.join(rel)).map(|h| (rel.clone(), h)))
            .collect();
        fs::write(&src, "gen-1\n").unwrap();
        let p1 = take_snapshot(&dir, &ignore);
        let b1 = next_baseline_after_build(&dir, &s1, p1.clone(), &h1, &mut prev_during);
        assert_eq!(b1, s1);

        let h2: BTreeMap<String, [u8; 32]> = p1
            .keys()
            .filter_map(|rel| file_content_sha256(&dir.join(rel)).map(|h| (rel.clone(), h)))
            .collect();
        fs::write(&src, "gen-2\n").unwrap();
        fs::write(&other, "fn b() { /* edited by user */ }\n").unwrap();
        let p2 = take_snapshot(&dir, &ignore);
        let b2 = next_baseline_after_build(&dir, &p1, p2.clone(), &h2, &mut prev_during);
        // doc.md 는 흡수됐으나 b.rs 는 p1 상태로 유지되어 다음 폴링에서 재빌드가 트리거된다.
        assert_eq!(b2.get("doc.md"), p2.get("doc.md"));
        assert_eq!(b2.get("b.rs"), p1.get("b.rs"));
        assert_ne!(b2, p2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_rejects_missing_root_and_invalid_duration_args() {
        let missing = std::env::temp_dir().join(format!("klaw_autobuild_no_such_{}", std::process::id()));
        let _ = fs::remove_dir_all(&missing);
        assert_eq!(
            run(&["--root".into(), missing.to_string_lossy().into_owned(), "--once".into()]),
            2
        );
        for bad in ["inf", "NaN", "-1", "0", "abc"] {
            assert_eq!(run(&["--interval".into(), bad.into(), "--once".into()]), 2, "interval={bad}");
            assert_eq!(run(&["--debounce".into(), bad.into(), "--once".into()]), 2, "debounce={bad}");
        }
    }
}

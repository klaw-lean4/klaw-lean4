//! 두 빌드 출력 디렉터리 비교 (`scripts/compare_build.py` 포팅, #366).
//!
//! 사용법: `klaw-tools compare-build OLD_OUT NEW_OUT`

use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const SKIP_FILES: &[&str] = &["build_stages.json"];
const SKIP_DIRS: &[&str] = &[".lake"];

fn walk(root: &Path) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            let p = entry.path();
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&s.as_ref()) {
                    stack.push(p);
                }
            } else if (ft.is_file() || ft.is_symlink()) && !SKIP_FILES.contains(&s.as_ref()) {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.insert(rel.to_path_buf());
                }
            }
        }
    }
    out
}

fn same_jsonl_ignoring_meta_version(p: &Path, q: &Path) -> bool {
    let parse_rows = |path: &Path| -> Option<Vec<Value>> {
        let text = fs::read_to_string(path).ok()?;
        let mut rows = Vec::new();
        for ln in text.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            let mut r: Value = serde_json::from_str(ln).ok()?;
            if r.get("_meta").is_some() {
                if let Some(m) = r.as_object_mut() {
                    m.remove("version");
                }
            }
            rows.push(r);
        }
        Some(rows)
    };
    match (parse_rows(p), parse_rows(q)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn same_state_json(p: &Path, q: &Path) -> bool {
    let load_norm = |path: &Path| -> Option<Value> {
        let text = fs::read_to_string(path).ok()?;
        let mut v: Value = serde_json::from_str(&text).ok()?;
        if let Some(sig) = v.get_mut("args_sig").and_then(|x| x.as_array_mut()) {
            if !sig.is_empty() {
                sig[0] = Value::Null;
            }
        }
        Some(v)
    };
    match (load_norm(p), load_norm(q)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn same_file(old: &Path, new: &Path, rel: &Path) -> bool {
    let p = old.join(rel);
    let q = new.join(rel);
    let Ok(sym_p) = fs::symlink_metadata(&p) else { return false };
    let Ok(sym_q) = fs::symlink_metadata(&q) else { return false };
    if sym_p.file_type().is_symlink() || sym_q.file_type().is_symlink() {
        if !(sym_p.file_type().is_symlink() && sym_q.file_type().is_symlink()) {
            return false;
        }
        return match (fs::read_link(&p), fs::read_link(&q)) {
            (Ok(tp), Ok(tq)) => tp == tq,
            _ => false,
        };
    }
    let name = rel.file_name().and_then(|x| x.to_str()).unwrap_or("");
    let in_sem_dir = rel
        .parent()
        .and_then(|d| d.file_name())
        .and_then(|x| x.to_str())
        == Some("sem");
    if in_sem_dir && name.ends_with(".jsonl") {
        return same_jsonl_ignoring_meta_version(&p, &q);
    }
    if name == "state.json" {
        return same_state_json(&p, &q);
    }
    if sym_p.len() != sym_q.len() {
        return false;
    }
    match (fs::read(&p), fs::read(&q)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub fn compare(old: &Path, new: &Path) -> (usize, Vec<String>) {
    let fo = walk(old);
    let fn_ = walk(new);
    let mut bad = Vec::new();
    for r in fo.difference(&fn_) {
        bad.push(format!("only in old: {}", r.display()));
    }
    for r in fn_.difference(&fo) {
        bad.push(format!("only in new: {}", r.display()));
    }
    let mut common = 0usize;
    for r in fo.intersection(&fn_) {
        common += 1;
        if !same_file(old, new, r) {
            bad.push(format!("differs: {}", r.display()));
        }
    }
    (common, bad)
}

pub fn run(args: &[String]) -> i32 {
    if args.len() != 2 || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools compare-build OLD_OUT NEW_OUT");
        return if args.first().map(String::as_str) == Some("-h") || args.first().map(String::as_str) == Some("--help") {
            0
        } else {
            2
        };
    }
    for path in args {
        if !Path::new(path).is_dir() {
            eprintln!("compare-build: 디렉터리가 없음: {path}");
            return 2;
        }
    }
    let (common, bad) = compare(Path::new(&args[0]), Path::new(&args[1]));
    if common == 0 && bad.is_empty() {
        eprintln!(
            "compare-build: 비교할 빌드 산출물이 없음: {}, {}",
            args[0], args[1]
        );
        return 2;
    }
    for b in &bad {
        println!("{b}");
    }
    println!("{common} files compared, {} differences", bad.len());
    if bad.is_empty() {
        println!("SAME");
        0
    } else {
        println!("DIFFERENT");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_ignores_state_version_and_sem_meta_version() {
        let root = std::env::temp_dir().join(format!("klaw_cb_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(a.join("sem")).unwrap();
        fs::create_dir_all(b.join("sem")).unwrap();
        fs::write(a.join("state.json"), r#"{"args_sig":["v1","x"],"ok":1}"#).unwrap();
        fs::write(b.join("state.json"), r#"{"args_sig":["v2","x"],"ok":1}"#).unwrap();
        fs::write(a.join("sem/001.jsonl"), "{\"_meta\":true,\"version\":\"1\"}\n{\"k\":1}\n").unwrap();
        fs::write(b.join("sem/001.jsonl"), "{\"_meta\":true,\"version\":\"2\"}\n{\"k\":1}\n").unwrap();
        fs::write(a.join("build_stages.json"), "{\"t\":1}").unwrap();
        fs::write(b.join("build_stages.json"), "{\"t\":99}").unwrap();

        let (common, bad) = compare(&a, &b);
        assert_eq!(common, 2);
        assert!(bad.is_empty(), "unexpected diffs: {bad:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn run_rejects_missing_directories() {
        let root = std::env::temp_dir().join(format!("klaw_cb_missing_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let args = vec![
            root.join("old").to_string_lossy().into_owned(),
            root.join("new").to_string_lossy().into_owned(),
        ];
        assert_eq!(run(&args), 2);

        // 디렉터리는 존재하지만 비교 대상 파일이 0개인 경우도 침묵 SAME 대신 exit 2 로 거부한다.
        fs::create_dir_all(root.join("old")).unwrap();
        fs::create_dir_all(root.join("new")).unwrap();
        assert_eq!(run(&args), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn compare_handles_nested_sem_build_subdirs_and_symlinks() {
        let root = std::env::temp_dir().join(format!("klaw_cb_665_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(a.join("law/sem")).unwrap();
        fs::create_dir_all(b.join("law/sem")).unwrap();
        fs::create_dir_all(a.join("ordin/p00/sem")).unwrap();
        fs::create_dir_all(b.join("ordin/p00/sem")).unwrap();
        fs::create_dir_all(a.join("build")).unwrap();
        fs::create_dir_all(b.join("build")).unwrap();

        fs::write(a.join("law/sem/001.jsonl"), "{\"_meta\":true,\"version\":\"1\"}\n{\"k\":1}\n").unwrap();
        fs::write(b.join("law/sem/001.jsonl"), "{\"_meta\":true,\"version\":\"2\"}\n{\"k\":1}\n").unwrap();
        fs::write(a.join("ordin/p00/sem/002.jsonl"), "{\"_meta\":true,\"version\":\"1\"}\n{\"k\":2}\n").unwrap();
        fs::write(b.join("ordin/p00/sem/002.jsonl"), "{\"_meta\":true,\"version\":\"9\"}\n{\"k\":2}\n").unwrap();
        fs::write(a.join("build/out.txt"), "v1").unwrap();
        fs::write(b.join("build/out.txt"), "v2").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("target_a", a.join("latest")).unwrap();
            std::os::unix::fs::symlink("target_b", b.join("latest")).unwrap();
        }

        let (_, bad) = compare(&a, &b);
        // 중첩 sem/*.jsonl 은 버전만 다를 때 동일 판정
        assert!(!bad.iter().any(|d| d.contains("sem/")), "{bad:?}");
        // build 하위 폴더 차이는 감지해야 함
        assert!(bad.iter().any(|d| d.contains("build/out.txt")), "{bad:?}");
        #[cfg(unix)]
        assert!(bad.iter().any(|d| d.contains("latest")), "{bad:?}");

        let _ = fs::remove_dir_all(&root);
    }
}

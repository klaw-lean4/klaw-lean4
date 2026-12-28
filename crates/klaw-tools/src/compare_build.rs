//! 두 빌드 출력 디렉터리 비교 (`scripts/compare_build.py` 포팅, #366).
//!
//! 사용법: `klaw-tools compare-build OLD_OUT NEW_OUT`
//!
//! 비교 범위(#737):
//! - 디렉터리·심볼릭 링크·FIFO·소켓까지 수집한다. 빈 디렉터리나 소켓이 한쪽에만 있어도 차이다.
//! - 읽을 수 없는 디렉터리는 "차이 없음"이 아니라 읽기 실패로 보고한다. 그 아래 항목은
//!   반대쪽에만 있다고 오표시하지 않는다.
//! - 이름 기준 제외(`build_stages.json`, `.lake`)는 최상위에만 적용한다. 하위 폴더의 같은 이름은 비교한다.
//! - `.jsonl` 은 `_meta` 가 `true` 인 행에서만 `version` 을 무시한다. 경로 깊이와 무관하게 같다.
//! - `state.json` 은 빌드 상태 모양(`sha256` 객체 + 문자열 `args_sig` 배열)일 때만 `args_sig[0]` 을 정규화한다.
//! - 파일은 권한(실행 비트 포함)까지 비교하고, 내용은 통째로 읽지 않고 청크로 비교한다.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const SKIP_FILES: &[&str] = &["build_stages.json"];
const SKIP_DIRS: &[&str] = &[".lake"];

#[derive(Clone, PartialEq, Eq, Debug)]
enum Kind {
    Dir,
    File,
    Symlink,
    Other(String),
}

struct Tree {
    entries: BTreeMap<PathBuf, Kind>,
    problems: BTreeMap<PathBuf, String>,
    opaque: BTreeSet<PathBuf>,
}

fn rel_of(root: &Path, p: &Path) -> PathBuf {
    p.strip_prefix(root).unwrap_or(p).to_path_buf()
}

fn walk(root: &Path) -> Tree {
    let mut tree = Tree {
        entries: BTreeMap::new(),
        problems: BTreeMap::new(),
        opaque: BTreeSet::new(),
    };
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let at_root = dir == root;
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                let rel = rel_of(root, &dir);
                tree.problems.insert(rel.clone(), e.to_string());
                tree.opaque.insert(rel.clone());
                tree.entries.insert(rel, Kind::Dir);
                continue;
            }
        };
        for entry in rd {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    tree.problems.insert(rel_of(root, &dir), e.to_string());
                    continue;
                }
            };
            let p = entry.path();
            let rel = rel_of(root, &p);
            let Ok(ft) = entry.file_type() else {
                tree.problems
                    .insert(rel, "파일 종류를 읽지 못함".to_string());
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            // 이름 제외는 최상위에서 종류와 무관하게 적용한다 (#870).
            if at_root
                && (SKIP_FILES.contains(&name.as_str()) || SKIP_DIRS.contains(&name.as_str()))
            {
                continue;
            }
            if ft.is_dir() {
                tree.entries.insert(rel, Kind::Dir);
                stack.push(p);
            } else if ft.is_symlink() {
                tree.entries.insert(rel, Kind::Symlink);
            } else if ft.is_file() {
                tree.entries.insert(rel, Kind::File);
            } else {
                let kind = special_kind(&p);
                tree.entries.insert(rel, Kind::Other(kind));
            }
        }
    }
    tree
}

/// FIFO·소켓·장치 파일을 종류별로 구분한다.
fn special_kind(p: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if let Ok(m) = fs::symlink_metadata(p) {
            let ft = m.file_type();
            if ft.is_fifo() {
                return "fifo".to_string();
            }
            if ft.is_socket() {
                return "socket".to_string();
            }
            if ft.is_char_device() {
                return "char-device".to_string();
            }
            if ft.is_block_device() {
                return "block-device".to_string();
            }
        }
    }
    let _ = p;
    "special".to_string()
}

/// `_meta` 가 `true` 인 행에서만 version 을 지운다. 데이터 행(`_meta:false`)은 version 차이도 비교한다.
fn same_jsonl(p: &Path, q: &Path) -> bool {
    let parse_rows = |path: &Path| -> Option<Vec<Value>> {
        let text = fs::read_to_string(path).ok()?;
        let mut rows = Vec::new();
        for ln in text.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            let mut r: Value = serde_json::from_str(ln).ok()?;
            let is_meta = r.get("_meta").and_then(Value::as_bool).unwrap_or(false);
            if is_meta {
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

/// 빌드 상태(`klaw-build` 가 쓰는 state.json) 모양인지 본다.
fn load_build_state(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    let mut v: Value = serde_json::from_str(&text).ok()?;
    let o = v.as_object()?;
    if !o.get("sha256").is_some_and(|x| x.is_object()) {
        return None;
    }
    let sig_ok = o
        .get("args_sig")
        .and_then(|x| x.as_array())
        .is_some_and(|a| a.iter().all(|v| v.is_string()));
    if !sig_ok {
        return None;
    }
    if let Some(sig) = v.get_mut("args_sig").and_then(|x| x.as_array_mut()) {
        if let Some(first) = sig.first_mut() {
            // 출력 경로는 두 빌드에서 당연히 다르므로 정규화한다.
            *first = Value::Null;
        }
    }
    Some(v)
}

fn same_state_json(p: &Path, q: &Path) -> bool {
    match (load_build_state(p), load_build_state(q)) {
        (Some(a), Some(b)) => a == b,
        // 빌드 상태 모양이 아니면 이름과 무관하게 그대로 비교한다.
        _ => same_bytes(p, q),
    }
}

fn read_chunk(f: &mut File, buf: &mut [u8]) -> Option<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match f.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(filled)
}

/// 큰 파일도 통째로 메모리에 올리지 않고 청크로 비교한다.
fn same_bytes(p: &Path, q: &Path) -> bool {
    let (Ok(mp), Ok(mq)) = (fs::metadata(p), fs::metadata(q)) else {
        return false;
    };
    if mp.len() != mq.len() {
        return false;
    }
    let (Ok(mut a), Ok(mut b)) = (File::open(p), File::open(q)) else {
        return false;
    };
    let mut ba = vec![0u8; 1 << 16];
    let mut bb = vec![0u8; 1 << 16];
    loop {
        let (Some(na), Some(nb)) = (read_chunk(&mut a, &mut ba), read_chunk(&mut b, &mut bb))
        else {
            return false;
        };
        if na != nb || ba[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

#[cfg(unix)]
fn same_mode(p: &Path, q: &Path) -> Result<bool, std::io::Error> {
    use std::os::unix::fs::PermissionsExt;
    // 링크 자체 기준으로 모드를 본다. `fs::metadata` 는 심볼릭 링크 치환을 따라가고
    // 오류를 MODE_DIFF 와 구분하지 못한다(#1167 validNB-1).
    let a = fs::symlink_metadata(p)?;
    let b = fs::symlink_metadata(q)?;
    Ok(a.permissions().mode() & 0o7777 == b.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn same_mode(_p: &Path, _q: &Path) -> Result<bool, std::io::Error> {
    Ok(true)
}

fn same_file(old: &Path, new: &Path, rel: &Path, kind: &Kind) -> bool {
    let p = old.join(rel);
    let q = new.join(rel);
    match kind {
        // 디렉터리 권한도 비교한다 (#870).
        Kind::Dir => same_mode(&p, &q).unwrap_or(false),
        Kind::Symlink => match (fs::read_link(&p), fs::read_link(&q)) {
            (Ok(tp), Ok(tq)) => tp == tq,
            _ => false,
        },
        // 종류가 같은 특수 파일(FIFO·소켓 등)도 권한까지 비교한다 (INV-05).
        Kind::Other(_) => same_mode(&p, &q).unwrap_or(false),
        Kind::File => {
            let name = rel
                .file_name()
                .map(|x| x.to_string_lossy().into_owned())
                .unwrap_or_default();
            let is_jsonl = rel
                .extension()
                .map(|e| e.to_string_lossy().eq_ignore_ascii_case("jsonl"))
                .unwrap_or(false);
            // state.json·.jsonl 도 권한 비교를 건너뛰지 않는다 (#870).
            if !same_mode(&p, &q).unwrap_or(false) {
                return false;
            }
            if name == "state.json" {
                return same_state_json(&p, &q);
            }
            if is_jsonl {
                return same_jsonl(&p, &q);
            }
            same_bytes(&p, &q)
        }
    }
}

fn kind_label(k: &Kind) -> String {
    match k {
        Kind::Dir => " (디렉터리)".to_string(),
        Kind::Symlink => " (심볼릭 링크)".to_string(),
        Kind::Other(t) => format!(" ({t})"),
        Kind::File => String::new(),
    }
}

fn under_opaque(rel: &Path, opaque: &BTreeSet<PathBuf>) -> bool {
    if opaque.is_empty() {
        return false;
    }
    rel.ancestors()
        .any(|a| !a.as_os_str().is_empty() && opaque.contains(a))
}

pub fn compare(old: &Path, new: &Path) -> (usize, usize, Vec<String>) {
    let fo = walk(old);
    let fn_ = walk(new);
    let mut bad: Vec<String> = Vec::new();

    let mut problem_rels: BTreeSet<PathBuf> = fo.problems.keys().cloned().collect();
    problem_rels.extend(fn_.problems.keys().cloned());
    for rel in problem_rels {
        let what = match (fo.problems.get(&rel), fn_.problems.get(&rel)) {
            (Some(a), Some(b)) => format!("양쪽: {a} / {b}"),
            (Some(a), None) => format!("이전: {a}"),
            (None, Some(b)) => format!("새: {b}"),
            (None, None) => String::new(),
        };
        bad.push(format!("읽을 수 없음: {} ({what})", rel.display()));
    }

    for (r, k) in &fo.entries {
        if fn_.entries.contains_key(r) {
            continue;
        }
        if under_opaque(r, &fn_.opaque) || under_opaque(r, &fo.opaque) {
            continue;
        }
        bad.push(format!("only in old: {}{}", r.display(), kind_label(k)));
    }
    for (r, k) in &fn_.entries {
        if fo.entries.contains_key(r) {
            continue;
        }
        if under_opaque(r, &fo.opaque) || under_opaque(r, &fn_.opaque) {
            continue;
        }
        bad.push(format!("only in new: {}{}", r.display(), kind_label(k)));
    }

    let mut common = 0usize;
    let mut files_compared = 0usize;
    for (r, k_old) in &fo.entries {
        let Some(k_new) = fn_.entries.get(r) else {
            continue;
        };
        common += 1;
        if matches!(k_old, Kind::File) && matches!(k_new, Kind::File) {
            files_compared += 1;
        }
        if k_old != k_new {
            bad.push(format!(
                "종류 다름: {} ({k_old:?} → {k_new:?})",
                r.display()
            ));
            continue;
        }
        if under_opaque(r, &fo.opaque) || under_opaque(r, &fn_.opaque) {
            continue;
        }
        if !same_file(old, new, r, k_old) {
            bad.push(format!("differs: {}", r.display()));
        }
    }
    (common, files_compared, bad)
}

fn compare_strict_bytes(old: &Path, new: &Path) -> (usize, Vec<String>) {
    let a = walk(old);
    let b = walk(new);
    let mut diffs = Vec::new();
    let mut compared = 0usize;

    let mut problem_rels: BTreeSet<PathBuf> = a.problems.keys().cloned().collect();
    problem_rels.extend(b.problems.keys().cloned());
    for rel in problem_rels {
        let what = match (a.problems.get(&rel), b.problems.get(&rel)) {
            (Some(ea), Some(eb)) => format!("양쪽: {ea} / {eb}"),
            (Some(ea), None) => format!("이전: {ea}"),
            (None, Some(eb)) => format!("새: {eb}"),
            (None, None) => String::new(),
        };
        diffs.push(format!("READ_ERR {} ({what})", rel.display()));
    }

    let keys: BTreeSet<&PathBuf> = a.entries.keys().chain(b.entries.keys()).collect();
    let mut ba = vec![0u8; 1 << 16];
    let mut bb = vec![0u8; 1 << 16];
    for k in keys {
        match (a.entries.get(k), b.entries.get(k)) {
            (Some(_), None) => {
                if !under_opaque(k, &b.opaque) && !under_opaque(k, &a.opaque) {
                    diffs.push(format!("ONLY_OLD {}", k.display()));
                }
            }
            (None, Some(_)) => {
                if !under_opaque(k, &a.opaque) && !under_opaque(k, &b.opaque) {
                    diffs.push(format!("ONLY_NEW {}", k.display()));
                }
            }
            (Some(Kind::File), Some(Kind::File)) => {
                compared += 1;
                let pa = old.join(k);
                let pb = new.join(k);
                match same_mode(&pa, &pb) {
                    Ok(true) => {}
                    Ok(false) => {
                        diffs.push(format!("MODE_DIFF {}", k.display()));
                        continue;
                    }
                    // 동시 삭제·권한 제거로 메타데이터를 읽지 못한 경우는 차이가 아니라 읽기 오류다.
                    Err(_) => {
                        diffs.push(format!("READ_ERR {}", k.display()));
                        continue;
                    }
                }
                let (Ok(ma), Ok(mb)) = (fs::metadata(&pa), fs::metadata(&pb)) else {
                    diffs.push(format!("READ_ERR {}", k.display()));
                    continue;
                };
                if ma.len() != mb.len() {
                    diffs.push(format!("DIFF {}", k.display()));
                    continue;
                }
                let (Ok(mut fa), Ok(mut fb)) = (File::open(&pa), File::open(&pb)) else {
                    diffs.push(format!("READ_ERR {}", k.display()));
                    continue;
                };
                loop {
                    let (Some(na), Some(nb)) =
                        (read_chunk(&mut fa, &mut ba), read_chunk(&mut fb, &mut bb))
                    else {
                        diffs.push(format!("READ_ERR {}", k.display()));
                        break;
                    };
                    if na != nb || ba[..na] != bb[..nb] {
                        diffs.push(format!("DIFF {}", k.display()));
                        break;
                    }
                    if na == 0 {
                        break;
                    }
                }
            }
            (Some(Kind::Dir), Some(Kind::Dir)) => {
                if !a.opaque.contains(k) && !b.opaque.contains(k) {
                    match same_mode(&old.join(k), &new.join(k)) {
                        Ok(true) => {}
                        Ok(false) => diffs.push(format!("MODE_DIFF {}", k.display())),
                        Err(_) => diffs.push(format!("READ_ERR {}", k.display())),
                    }
                }
            }
            (Some(Kind::Symlink), Some(Kind::Symlink)) => {
                match (fs::read_link(old.join(k)), fs::read_link(new.join(k))) {
                    (Ok(ta), Ok(tb)) => {
                        if ta != tb {
                            diffs.push(format!("LINK_DIFF {}", k.display()));
                        }
                    }
                    _ => diffs.push(format!("READ_ERR {}", k.display())),
                }
            }
            (Some(ka), Some(kb)) if ka == kb => {
                // 동일 종류 특수 파일(FIFO·소켓 등)도 모드를 비교한다 (INV-05).
                if matches!(ka, Kind::Other(_)) {
                    match same_mode(&old.join(k), &new.join(k)) {
                        Ok(true) => {}
                        Ok(false) => diffs.push(format!("MODE_DIFF {}", k.display())),
                        Err(_) => diffs.push(format!("READ_ERR {}", k.display())),
                    }
                }
            }
            _ => diffs.push(format!("TYPE_DIFF {}", k.display())),
        }
    }
    (compared, diffs)
}

pub fn run(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("-h")
        || args.first().map(String::as_str) == Some("--help")
    {
        println!("usage: klaw-tools compare-build [--strict-bytes] OLD_OUT NEW_OUT\n  (top-level build_stages.json and .lake are excluded in both modes)");
        // -h 뒤 여분 인자를 성공으로 삼키지 않는다 (#870).
        return if args.len() == 1 { 0 } else { 2 };
    }
    let strict_bytes = args.first().map(String::as_str) == Some("--strict-bytes");
    let paths = if strict_bytes { &args[1..] } else { args };
    if paths.len() != 2 {
        eprintln!("usage: klaw-tools compare-build [--strict-bytes] OLD_OUT NEW_OUT");
        return 2;
    }
    for path in paths {
        if !Path::new(path).is_dir() {
            eprintln!("compare-build: 디렉터리가 없음: {path}");
            return 2;
        }
    }
    let old_p = Path::new(&paths[0]);
    let new_p = Path::new(&paths[1]);
    if strict_bytes {
        let co = match fs::canonicalize(old_p) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("compare-build: 경로 정규화 실패 ({}): {e}", paths[0]);
                return 2;
            }
        };
        let cn = match fs::canonicalize(new_p) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("compare-build: 경로 정규화 실패 ({}): {e}", paths[1]);
                return 2;
            }
        };
        if co == cn {
            eprintln!("compare-build: 동일 디렉터리 자기 비교는 금지됩니다 (INV-03): {}", paths[0]);
            return 2;
        }
        let (files_compared, bad) = compare_strict_bytes(old_p, new_p);
        if files_compared == 0 && bad.is_empty() {
            eprintln!("compare-build: 비교할 빌드 산출물이 없음: {}, {}", paths[0], paths[1]);
            return 2;
        }
        for b in &bad {
            println!("{b}");
        }
        println!("{files_compared} files compared (strict-bytes), {} differences", bad.len());
        return if bad.is_empty() {
            println!("SAME");
            0
        } else {
            println!("DIFFERENT");
            1
        };
    }
    let (_common, files_compared, bad) = compare(old_p, new_p);
    // 빈 디렉터리·링크만 공통이면 파일 비교가 0건이라 SAME 으로 통과하지 않는다 (INV-03).
    if files_compared == 0 && bad.is_empty() {
        eprintln!(
            "compare-build: 비교할 빌드 산출물이 없음: {}, {}",
            paths[0], paths[1]
        );
        return 2;
    }
    for b in &bad {
        println!("{b}");
    }
    println!("{files_compared} files compared, {} differences", bad.len());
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
        // 빌드 상태 모양(sha256·files_sha256·args_sig)을 갖춘 state.json 만 args_sig[0] 을 정규화한다.
        fs::write(
            a.join("state.json"),
            r#"{"sha256":{"1":"aa"},"files_sha256":null,"args_sig":["/out/a","x"],"edges":[]}"#,
        )
        .unwrap();
        fs::write(
            b.join("state.json"),
            r#"{"sha256":{"1":"aa"},"files_sha256":null,"args_sig":["/out/b","x"],"edges":[]}"#,
        )
        .unwrap();
        fs::write(
            a.join("sem/001.jsonl"),
            "{\"_meta\":true,\"version\":\"1\"}\n{\"k\":1}\n",
        )
        .unwrap();
        fs::write(
            b.join("sem/001.jsonl"),
            "{\"_meta\":true,\"version\":\"2\"}\n{\"k\":1}\n",
        )
        .unwrap();
        fs::write(a.join("build_stages.json"), "{\"t\":1}").unwrap();
        fs::write(b.join("build_stages.json"), "{\"t\":99}").unwrap();

        let (common, _, bad) = compare(&a, &b);
        assert_eq!(common, 3, "state.json·sem/·sem/001.jsonl");
        assert!(bad.is_empty(), "unexpected diffs: {bad:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_strict_bytes_rejects_self_compare_and_single_byte_diff() {
        let root = std::env::temp_dir().join(format!("klaw_cb_strict_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("out.jsonl"), "hello\n").unwrap();
        fs::write(b.join("out.jsonl"), "hello\n").unwrap();

        // 동일 디렉터리 자기 비교 차단 (INV-03)
        assert_eq!(
            run(&["--strict-bytes".into(), a.to_string_lossy().into_owned(), a.to_string_lossy().into_owned()]),
            2
        );
        // 바이트 동일 통과
        assert_eq!(
            run(&["--strict-bytes".into(), a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()]),
            0
        );
        // 1바이트 차이 즉시 실패
        fs::write(b.join("out.jsonl"), "hellO\n").unwrap();
        assert_eq!(
            run(&["--strict-bytes".into(), a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()]),
            1
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 읽을 수 없는 하위 디렉터리는 SAME 으로 통과하지 않는다.
    #[cfg(unix)]
    #[test]
    fn unreadable_subdirectories_are_reported_instead_of_same() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("klaw_cb_unreadable_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(a.join("locked")).unwrap();
        fs::create_dir_all(b.join("locked")).unwrap();
        fs::write(a.join("locked/x.txt"), "1").unwrap();
        fs::write(b.join("locked/x.txt"), "1").unwrap();
        fs::write(a.join("ok.txt"), "1").unwrap();
        fs::write(b.join("ok.txt"), "1").unwrap();

        fs::set_permissions(a.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(b.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let (_c, _, both) = compare(&a, &b);

        // 한쪽만 읽을 수 없어도 반대쪽 파일을 `only in` 으로 오표시하지 않고 읽기 실패로 알린다.
        fs::set_permissions(b.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let (_c2, _, one) = compare(&a, &b);
        fs::set_permissions(a.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();

        assert!(both.iter().any(|d| d.contains("읽을 수 없음")), "{both:?}");
        assert!(one.iter().any(|d| d.contains("읽을 수 없음")), "{one:?}");
        assert!(
            !one.iter()
                .any(|d| d.contains("only in new") && d.contains("locked/x.txt")),
            "{one:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 빈 디렉터리·소켓 같은 수집 대상 밖 항목도 있어도 없어도 같지 않다.
    #[cfg(unix)]
    #[test]
    fn empty_dirs_sockets_and_fifos_are_compared() {
        let root = std::env::temp_dir().join(format!("klaw_cb_special_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(a.join("empty")).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("same.txt"), "x").unwrap();
        fs::write(b.join("same.txt"), "x").unwrap();
        let sock = std::os::unix::net::UnixListener::bind(a.join("sock")).unwrap();
        let (_c, _, bad) = compare(&a, &b);
        drop(sock);
        assert!(bad.iter().any(|d| d.contains("empty")), "{bad:?}");
        assert!(bad.iter().any(|d| d.contains("sock")), "{bad:?}");
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 이름 기준 제외는 최상위에만 적용한다.
    #[test]
    fn nested_build_stages_and_lake_are_compared() {
        let root = std::env::temp_dir().join(format!("klaw_cb_nested_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        for d in [&a, &b] {
            fs::create_dir_all(d.join("sub/.lake")).unwrap();
            fs::write(d.join("same.txt"), "x").unwrap();
        }
        fs::write(a.join("build_stages.json"), "{\"t\":1}").unwrap();
        fs::write(b.join("build_stages.json"), "{\"t\":2}").unwrap();
        fs::write(a.join("sub/build_stages.json"), "{\"t\":1}").unwrap();
        fs::write(b.join("sub/build_stages.json"), "{\"t\":2}").unwrap();
        fs::write(a.join("sub/.lake/cache.bin"), "1").unwrap();
        fs::write(b.join("sub/.lake/cache.bin"), "2").unwrap();

        let (_c, _, bad) = compare(&a, &b);
        assert!(
            bad.iter().any(|d| d.contains("sub/build_stages.json")),
            "{bad:?}"
        );
        assert!(
            bad.iter().any(|d| d.contains("sub/.lake/cache.bin")),
            "{bad:?}"
        );
        assert!(
            !bad.iter().any(|d| d == "differs: build_stages.json"),
            "{bad:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: `_meta` 가 false 인 데이터 행은 version 차이를 숨기지 않는다.
    #[test]
    fn data_rows_with_meta_false_keep_version_difference() {
        let root = std::env::temp_dir().join(format!("klaw_cb_metafalse_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(a.join("sem")).unwrap();
        fs::create_dir_all(b.join("sem")).unwrap();
        fs::write(
            a.join("sem/001.jsonl"),
            "{\"_meta\":true,\"version\":\"1\"}\n{\"_meta\":false,\"version\":\"1\",\"k\":1}\n",
        )
        .unwrap();
        fs::write(
            b.join("sem/001.jsonl"),
            "{\"_meta\":true,\"version\":\"2\"}\n{\"_meta\":false,\"version\":\"2\",\"k\":1}\n",
        )
        .unwrap();
        let (_c, _, bad) = compare(&a, &b);
        assert!(bad.iter().any(|d| d.contains("sem/001.jsonl")), "{bad:?}");
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: `sem` 바로 아래가 아닌 중첩 경로의 `.jsonl` 도 `_meta` 행의 version 만 무시한다.
    #[test]
    fn nested_jsonl_meta_rows_ignore_version_too() {
        let root = std::env::temp_dir().join(format!("klaw_cb_nestedsem_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(a.join("sem/sub")).unwrap();
        fs::create_dir_all(b.join("sem/sub")).unwrap();
        fs::write(
            a.join("sem/sub/001.jsonl"),
            "{\"_meta\":true,\"version\":\"1\"}\n{\"k\":1}\n",
        )
        .unwrap();
        fs::write(
            b.join("sem/sub/001.jsonl"),
            "{\"_meta\":true,\"version\":\"2\"}\n{\"k\":1}\n",
        )
        .unwrap();
        let (_c, _, bad) = compare(&a, &b);
        assert!(bad.is_empty(), "{bad:?}");
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 이름이 `state.json` 이어도 빌드 상태 모양이 아니면 그대로 비교한다.
    #[test]
    fn state_json_normalization_only_for_build_state_shape() {
        let root = std::env::temp_dir().join(format!("klaw_cb_state_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir_all(b.join("sub")).unwrap();
        fs::write(
            a.join("sub/state.json"),
            r#"{"args_sig":["/out/a"],"note":1}"#,
        )
        .unwrap();
        fs::write(
            b.join("sub/state.json"),
            r#"{"args_sig":["/out/b"],"note":1}"#,
        )
        .unwrap();
        let (_c, _, bad) = compare(&a, &b);
        assert!(bad.iter().any(|d| d.contains("sub/state.json")), "{bad:?}");
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 실행 비트·권한 차이도 본다.
    #[cfg(unix)]
    #[test]
    fn permission_and_exec_bit_differences_are_compared() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("klaw_cb_mode_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("run.sh"), "echo hi\n").unwrap();
        fs::write(b.join("run.sh"), "echo hi\n").unwrap();
        fs::set_permissions(a.join("run.sh"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(b.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        let (_c, _, bad) = compare(&a, &b);
        assert!(bad.iter().any(|d| d.contains("run.sh")), "{bad:?}");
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

        fs::write(
            a.join("law/sem/001.jsonl"),
            "{\"_meta\":true,\"version\":\"1\"}\n{\"k\":1}\n",
        )
        .unwrap();
        fs::write(
            b.join("law/sem/001.jsonl"),
            "{\"_meta\":true,\"version\":\"2\"}\n{\"k\":1}\n",
        )
        .unwrap();
        fs::write(
            a.join("ordin/p00/sem/002.jsonl"),
            "{\"_meta\":true,\"version\":\"1\"}\n{\"k\":2}\n",
        )
        .unwrap();
        fs::write(
            b.join("ordin/p00/sem/002.jsonl"),
            "{\"_meta\":true,\"version\":\"9\"}\n{\"k\":2}\n",
        )
        .unwrap();
        fs::write(a.join("build/out.txt"), "v1").unwrap();
        fs::write(b.join("build/out.txt"), "v2").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("target_a", a.join("latest")).unwrap();
            std::os::unix::fs::symlink("target_b", b.join("latest")).unwrap();
        }

        let (_, _, bad) = compare(&a, &b);
        // 중첩 sem/*.jsonl 은 버전만 다를 때 동일 판정
        assert!(!bad.iter().any(|d| d.contains("sem/")), "{bad:?}");
        // build 하위 폴더 차이는 감지해야 함
        assert!(bad.iter().any(|d| d.contains("build/out.txt")), "{bad:?}");
        #[cfg(unix)]
        assert!(bad.iter().any(|d| d.contains("latest")), "{bad:?}");

        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn mode_of_state_json_jsonl_and_dirs_is_compared_870() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let a = std::env::temp_dir().join(format!("klaw_cmp_mode_a870_{}", std::process::id()));
            let b = std::env::temp_dir().join(format!("klaw_cmp_mode_b870_{}", std::process::id()));
            let _ = fs::remove_dir_all(&a);
            let _ = fs::remove_dir_all(&b);
            fs::create_dir_all(a.join("sub")).unwrap();
            fs::create_dir_all(b.join("sub")).unwrap();
            fs::write(
                a.join("state.json"),
                "{\"sha256\":{},\"args_sig\":[\"x\"]}\n",
            )
            .unwrap();
            fs::write(
                b.join("state.json"),
                "{\"sha256\":{},\"args_sig\":[\"y\"]}\n",
            )
            .unwrap();
            fs::write(a.join("x.jsonl"), "{\"_meta\":true,\"version\":\"1\"}\n").unwrap();
            fs::write(b.join("x.jsonl"), "{\"_meta\":true,\"version\":\"2\"}\n").unwrap();
            fs::set_permissions(a.join("state.json"), fs::Permissions::from_mode(0o644)).unwrap();
            fs::set_permissions(b.join("state.json"), fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(a.join("x.jsonl"), fs::Permissions::from_mode(0o644)).unwrap();
            fs::set_permissions(b.join("x.jsonl"), fs::Permissions::from_mode(0o600)).unwrap();
            fs::set_permissions(a.join("sub"), fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(b.join("sub"), fs::Permissions::from_mode(0o700)).unwrap();
            let (_, _, bad) = compare(&a, &b);
            assert!(bad.iter().any(|x| x.contains("state.json")), "{bad:?}");
            assert!(bad.iter().any(|x| x.contains("x.jsonl")), "{bad:?}");
            assert!(bad.iter().any(|x| x.contains("sub")), "{bad:?}");
            let _ = fs::remove_dir_all(&a);
            let _ = fs::remove_dir_all(&b);
        }
    }

    #[test]
    fn root_name_exclusion_is_kind_independent_and_help_extra_args_fails_870() {
        let a = std::env::temp_dir().join(format!("klaw_cmp_kind_a870_{}", std::process::id()));
        let b = std::env::temp_dir().join(format!("klaw_cmp_kind_b870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&a);
        let _ = fs::remove_dir_all(&b);
        fs::create_dir_all(a.join("build_stages.json")).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join(".lake"), "file").unwrap();
        fs::write(b.join(".lake"), "other").unwrap();
        fs::write(b.join("real.txt"), "x").unwrap();
        fs::write(a.join("real.txt"), "x").unwrap();
        let (_, files, bad) = compare(&a, &b);
        assert!(
            bad.is_empty(),
            "최상위 제외 이름은 종류와 무관하게 건너뛴다: {bad:?}"
        );
        assert_eq!(
            files, 1,
            "디렉터리·제외 항목은 files compared 에 세지 않는다"
        );
        assert_eq!(run(&["-h".into(), "extra".into()]), 2);
        let _ = fs::remove_dir_all(&a);
        let _ = fs::remove_dir_all(&b);
    }
}

#[cfg(test)]
mod review990_tests {
    use super::*;
    #[test]
    fn empty_dirs_only_is_not_same_990() {
        let root = std::env::temp_dir().join(format!("klaw_cb990_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("a/sub")).unwrap();
        fs::create_dir_all(root.join("b/sub")).unwrap();
        let rc = run(&[
            root.join("a").to_string_lossy().into_owned(),
            root.join("b").to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 2, "파일 0건 비교는 SAME 이 아니다");
        fs::write(root.join("a/sub/f.txt"), "x").unwrap();
        fs::write(root.join("b/sub/f.txt"), "x").unwrap();
        let rc = run(&[
            root.join("a").to_string_lossy().into_owned(),
            root.join("b").to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn stage0_repro_strict_bytes_detects_symlink_targets_and_unreadable_dirs() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = std::env::temp_dir().join(format!("klaw_cb_stage0_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("same.jsonl"), "{\"ok\":1}\n").unwrap();
        fs::write(b.join("same.jsonl"), "{\"ok\":1}\n").unwrap();

        // 반례 1: 심볼릭 링크 대상이 다르면 strict-bytes 도 차이로 보고해야 함
        symlink("target_a", a.join("latest")).unwrap();
        symlink("target_b", b.join("latest")).unwrap();
        let (_, bad_link) = compare_strict_bytes(&a, &b);
        assert!(
            !bad_link.is_empty(),
            "strict-bytes must not report SAME when symlink targets differ"
        );
        fs::remove_file(a.join("latest")).unwrap();
        fs::remove_file(b.join("latest")).unwrap();

        // 반례 2: 읽을 수 없는 하위 디렉터리(walk problems)를 무시하고 SAME 으로 통과하면 안 됨
        fs::create_dir_all(a.join("locked")).unwrap();
        fs::create_dir_all(b.join("locked")).unwrap();
        fs::write(a.join("locked/secret.txt"), "A").unwrap();
        fs::write(b.join("locked/secret.txt"), "B").unwrap();
        fs::set_permissions(a.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(b.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let (_, bad_perm) = compare_strict_bytes(&a, &b);
        fs::set_permissions(a.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(b.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&root);
        assert!(
            !bad_perm.is_empty(),
            "strict-bytes must report unreadable subdirectories instead of vacuous SAME"
        );
    }

    #[test]
    fn inv10_strict_bytes_multi_chunk_only_old_new_and_type_diff() {
        let root = std::env::temp_dir().join(format!(
            "klaw_cb_inv10_multi_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();

        // 1) 64KiB 청크 경계를 넘는 150KiB 대용량 파일 바이트 일치 및 꼬리 1바이트 변이 탐지
        let mut big_a = vec![b"x"[0]; 150 * 1024];
        big_a[140_000] = b"A"[0];
        let mut big_b = big_a.clone();
        fs::write(a.join("big.bin"), &big_a).unwrap();
        fs::write(b.join("big.bin"), &big_b).unwrap();
        assert_eq!(
            run(&[
                "--strict-bytes".into(),
                a.to_string_lossy().into_owned(),
                b.to_string_lossy().into_owned(),
            ]),
            0
        );

        big_b[140_000] = b"B"[0];
        fs::write(b.join("big.bin"), &big_b).unwrap();
        let (cnt, diffs) = compare_strict_bytes(&a, &b);
        assert_eq!(cnt, 1);
        assert!(diffs.iter().any(|d| d.starts_with("DIFF ")), "{diffs:?}");

        // 2) ONLY_OLD, ONLY_NEW, TYPE_DIFF 탐지
        fs::write(b.join("big.bin"), &big_a).unwrap();
        fs::write(a.join("only_old.txt"), "1").unwrap();
        fs::write(b.join("only_new.txt"), "2").unwrap();
        fs::write(a.join("clash"), "file").unwrap();
        fs::create_dir_all(b.join("clash")).unwrap();
        let (_, diffs2) = compare_strict_bytes(&a, &b);
        assert!(diffs2.iter().any(|d| d.contains("ONLY_OLD") && d.contains("only_old.txt")), "{diffs2:?}");
        assert!(diffs2.iter().any(|d| d.contains("ONLY_NEW") && d.contains("only_new.txt")), "{diffs2:?}");
        assert!(diffs2.iter().any(|d| d.contains("TYPE_DIFF") && d.contains("clash")), "{diffs2:?}");

        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod issue1158_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn inv10_strict_bytes_and_compare_check_special_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;
        let root = std::env::temp_dir().join(format!("klaw_cb_issue1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("old");
        let b = root.join("new");
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir_all(b.join("sub")).unwrap();
        fs::write(a.join("sub/f.txt"), "x").unwrap();
        fs::write(b.join("sub/f.txt"), "x").unwrap();
        fs::set_permissions(a.join("sub/f.txt"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(b.join("sub/f.txt"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(a.join("sub"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(b.join("sub"), fs::Permissions::from_mode(0o700)).unwrap();
        let _sa = UnixListener::bind(a.join("sock")).unwrap();
        let _sb = UnixListener::bind(b.join("sock")).unwrap();
        fs::set_permissions(a.join("sock"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(b.join("sock"), fs::Permissions::from_mode(0o666)).unwrap();

        let (_, diffs) = compare_strict_bytes(&a, &b);
        assert!(diffs.iter().any(|d| d == "MODE_DIFF sub/f.txt"), "{diffs:?}");
        assert!(diffs.iter().any(|d| d == "MODE_DIFF sub"), "{diffs:?}");
        assert!(
            diffs.iter().any(|d| d == "MODE_DIFF sock"),
            "동일 종류 특수 파일의 권한 차이를 무시하면 안 된다: {diffs:?}"
        );
        let (_, _, bad) = compare(&a, &b);
        assert!(
            bad.iter().any(|d| d.contains("sock")),
            "기본 compare 도 특수 파일 권한 차이를 보고해야 한다: {bad:?}"
        );

        // 권한을 맞추면 양쪽 모드 모두 SAME 이어야 한다.
        fs::set_permissions(a.join("sub/f.txt"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(a.join("sub"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(a.join("sock"), fs::Permissions::from_mode(0o666)).unwrap();
        let (_, diffs_eq) = compare_strict_bytes(&a, &b);
        assert!(diffs_eq.is_empty(), "mode equal must be SAME: {diffs_eq:?}");
        let (_, _, bad_eq) = compare(&a, &b);
        assert!(bad_eq.is_empty(), "mode equal must be SAME: {bad_eq:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn inv10_strict_bytes_canonicalize_failure_closes_with_exit_2() {
        use std::os::unix::io::AsRawFd;
        let root = std::env::temp_dir().join(format!("klaw_cb_canon1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let old = root.join("old");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("f.txt"), "x").unwrap();
        let gone = root.join("gone");
        fs::create_dir_all(&gone).unwrap();
        let fd = File::open(&gone).unwrap();
        fs::remove_dir(&gone).unwrap();
        let ghost = format!("/proc/self/fd/{}", fd.as_raw_fd());
        assert!(Path::new(&ghost).is_dir(), "전제: is_dir 은 통과한다");
        assert!(
            fs::canonicalize(&ghost).is_err(),
            "전제: canonicalize 는 실패한다"
        );
        let rc = run(&[
            "--strict-bytes".into(),
            old.to_string_lossy().into_owned(),
            ghost,
        ]);
        assert_eq!(rc, 2, "canonicalize 실패는 fail-closed 종료 2 여야 한다");
        drop(fd);
        let _ = fs::remove_dir_all(&root);
    }

    /// same_mode 는 링크 자체 기준(symlink_metadata)으로 보고, 읽기 실패를 오류로 돌려준다 (#1167 validNB-1).
    #[cfg(unix)]
    #[test]
    fn inv10_same_mode_uses_symlink_metadata_and_reports_io_error() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root =
            std::env::temp_dir().join(format!("klaw_cb_samemode1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let f = root.join("f.txt");
        let g = root.join("g.txt");
        fs::write(&f, "x").unwrap();
        fs::write(&g, "y").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&g, fs::Permissions::from_mode(0o644)).unwrap();
        let link = root.join("link.txt");
        symlink(&f, &link).unwrap();

        // 양성: 같은 모드의 일반 파일 촍은 같다.
        assert_eq!(same_mode(&f, &g).unwrap(), true);
        // 음성: 링크 촍은 대상(0o644)을 따라가지 않고 링크 자체 모드(0o777)를 본다.
        assert_eq!(same_mode(&link, &f).unwrap(), false);
        // 음성: 없는 경로는 MODE_DIFF 가 아닌 오류로 드러난다.
        assert!(same_mode(&f, &root.join("missing.txt")).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}

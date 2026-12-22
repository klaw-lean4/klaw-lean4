#![allow(dead_code)]
//! build.rs 캐시 서명·감시 경로 계산 (#865, #800 1~3절).
//!
//! `build.rs` 와 단위 시험이 같은 코드를 쓰도록 crate 루트에 둔다.
//! - 디렉터리 감시(`rerun-if-changed=<dir>`)를 함께 내보내 새 파일·삭제도 재실행을 일으킨다.
//! - 해시 스트림은 파일 개수와 경로·내용 길이를 먼저 넣어 경계가 모호하지 않다.
//! - 링크 순환은 방문 기록으로 끊고, 같은 실항목의 별칭은 한 번만 센다.
//! - git 서명은 브랜치 ref·packed-refs·index 를 감시하고 더러운 작업 트리를 값에 싣는다.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

pub struct Collected {
    pub files: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
}

fn check_name(name: &str, p: &Path) -> Result<(), String> {
    if name.contains('\n') || name.contains('\r') {
        return Err(format!(
            "파일 이름에 개행이 있어 cargo 지시문으로 안전하게 내보낼 수 없습니다: {}",
            p.display()
        ));
    }
    Ok(())
}

fn ext_matches(name: &str, want: Option<&str>) -> Result<bool, String> {
    let Some(want) = want else { return Ok(true) };
    match Path::new(name).extension() {
        None => Ok(false),
        Some(ext) => {
            let ext = ext
                .to_str()
                .ok_or_else(|| format!("비UTF-8 확장자 파일은 수집 기준을 정할 수 없습니다: {name}"))?;
            Ok(ext.eq_ignore_ascii_case(want))
        }
    }
}

/// `dir` 아래 파일을 모은다. `excluded_dirs` 이름의 폴더는 내려가지 않는다.
pub fn collect_files(dir: &Path, ext: Option<&str>, excluded_dirs: &[&str]) -> Result<Collected, String> {
    let mut out = Collected { files: Vec::new(), dirs: Vec::new() };
    let meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(x) => return Err(format!("수집 기준 경로 {}: {x}", dir.display())),
    };
    if !meta.is_dir() && !meta.file_type().is_symlink() {
        return Ok(out);
    }
    let canon = fs::canonicalize(dir).map_err(|x| format!("수집 기준 경로 {}: {x}", dir.display()))?;
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    visited_dirs.insert(canon);
    out.dirs.push(dir.to_path_buf());
    walk(dir, ext, excluded_dirs, &mut out, &mut visited_dirs, &mut seen_files)?;
    Ok(out)
}

fn walk(
    dir: &Path,
    ext: Option<&str>,
    excluded_dirs: &[&str],
    out: &mut Collected,
    visited_dirs: &mut HashSet<PathBuf>,
    seen_files: &mut HashSet<PathBuf>,
) -> Result<(), String> {
    let rd = fs::read_dir(dir).map_err(|x| format!("디렉터리 {} 읽기 실패: {x}", dir.display()))?;
    let mut ents: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|x| format!("디렉터리 {} 항목 읽기 실패: {x}", dir.display()))?;
        let p = ent.path();
        let ft = ent.file_type().map_err(|x| format!("{}: {x}", p.display()))?;
        let raw_name = ent.file_name();
        let name = raw_name
            .into_string()
            .map_err(|_| format!("비UTF-8 파일 이름은 수집할 수 없습니다: {}", p.display()))?;
        check_name(&name, &p)?;
        ents.push((name, p, ft));
    }
    ents.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (name, p, ft) in ents {
        if name.starts_with('.') || name == "target" || name == ".lake" {
            continue;
        }
        let is_link = ft.is_symlink();
        let (target_is_dir, target_is_file) = if is_link {
            match fs::metadata(&p) {
                Ok(m) => (m.is_dir(), m.is_file()),
                Err(x) => return Err(format!("깨진 심볼릭 링크는 수집할 수 없습니다 ({}): {x}", p.display())),
            }
        } else {
            (ft.is_dir(), ft.is_file())
        };
        if target_is_dir {
            if excluded_dirs.iter().any(|x| *x == name) {
                continue;
            }
            let canon = fs::canonicalize(&p).map_err(|x| format!("디렉터리 경로 {}: {x}", p.display()))?;
            if !visited_dirs.insert(canon) {
                // 링크 순환·별칭: 이미 센 디렉터리이므로 내려가지 않는다.
                continue;
            }
            out.dirs.push(p.clone());
            walk(&p, ext, excluded_dirs, out, visited_dirs, seen_files)?;
        } else if target_is_file {
            if !ext_matches(&name, ext)? {
                continue;
            }
            let canon = fs::canonicalize(&p).map_err(|x| format!("파일 경로 {}: {x}", p.display()))?;
            if seen_files.insert(canon) {
                out.files.push(p);
            }
        }
    }
    Ok(())
}

/// `cargo:rerun-if-changed=` 지시문 한 줄. 경로 개행은 거부한다(#800).
pub fn rerun_line(p: &Path) -> Result<String, String> {
    let s = p
        .to_str()
        .ok_or_else(|| format!("비UTF-8 경로는 감시 지시문으로 내보낼 수 없습니다: {}", p.display()))?;
    if s.contains('\n') || s.contains('\r') {
        return Err(format!("경로에 개행이 있어 감시 지시문으로 내보낼 수 없습니다: {s:?}"));
    }
    Ok(format!("cargo:rerun-if-changed={s}"))
}

fn hex8(digest: &[u8]) -> String {
    let mut s = String::with_capacity(16);
    for b in digest.iter().take(8) {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// 파일 목록의 길이 접두사 서명(16진 16자). 내용을 읽지 못하면 침묵 생략 대신 오류.
pub fn hash_files(base: &Path, files: &[PathBuf]) -> Result<String, String> {
    let mut fs_sorted: Vec<&PathBuf> = files.iter().collect();
    fs_sorted.sort();
    fs_sorted.dedup();
    let mut h = Sha256::new();
    h.update((fs_sorted.len() as u64).to_le_bytes());
    for p in fs_sorted {
        let rel = p.strip_prefix(base).unwrap_or(p);
        let rel_s = rel
            .to_str()
            .ok_or_else(|| format!("비UTF-8 경로는 해시할 수 없습니다: {}", p.display()))?
            .replace('\\', "/");
        if rel_s.contains('\0') {
            return Err(format!("경로에 NUL 이 있습니다: {}", p.display()));
        }
        let bytes = fs::read(p).map_err(|x| format!("파일 {} 읽기 실패: {x}", p.display()))?;
        h.update((rel_s.len() as u64).to_le_bytes());
        h.update(rel_s.as_bytes());
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Ok(hex8(&h.finalize()))
}

/// Rust(`.rs`) 파일은 주석·공백·`#[cfg(test)]` 항목을 토큰 기반으로 제거해(`strip_rust_for_hash`,
/// 토큰화 실패 시 `TOKENIZE-FAIL` fail-closed 표식 포함) 해싱하고, 그 외 파일(`.lean` 등)은
/// 원문 바이트 그대로 길이 접두사 서명을 계산한다(#1052 NB-3).
pub fn hash_files_rust_normalized(
    base: &Path,
    files: &[PathBuf],
    extra_entries: &[(&str, &[u8])],
) -> Result<String, String> {
    let mut fs_sorted: Vec<&PathBuf> = files.iter().collect();
    fs_sorted.sort();
    fs_sorted.dedup();
    let total_entries = fs_sorted.len() + extra_entries.len();
    let mut h = Sha256::new();
    h.update((total_entries as u64).to_le_bytes());
    for p in fs_sorted {
        let rel = p.strip_prefix(base).unwrap_or(p);
        let rel_s = rel
            .to_str()
            .ok_or_else(|| format!("비UTF-8 경로는 해시할 수 없습니다: {}", p.display()))?
            .replace('\\', "/");
        if rel_s.contains('\0') {
            return Err(format!("경로에 NUL 이 있습니다: {}", p.display()));
        }
        let bytes = fs::read(p).map_err(|x| format!("파일 {} 읽기 실패: {x}", p.display()))?;
        let is_rs = p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("rs"));
        h.update((rel_s.len() as u64).to_le_bytes());
        h.update(rel_s.as_bytes());
        if is_rs {
            let src = std::str::from_utf8(&bytes)
                .map_err(|x| format!("Rust 소스 비UTF-8 ({}): {x}", p.display()))?;
            let norm = strip_rust_for_hash(src);
            let nb = norm.as_bytes();
            h.update((nb.len() as u64).to_le_bytes());
            h.update(nb);
        } else {
            h.update((bytes.len() as u64).to_le_bytes());
            h.update(&bytes);
        }
    }
    let mut extras: Vec<(&str, &[u8])> = extra_entries.to_vec();
    extras.sort_by_key(|(k, _)| *k);
    for (label, payload) in extras {
        h.update((label.len() as u64).to_le_bytes());
        h.update(label.as_bytes());
        h.update((payload.len() as u64).to_le_bytes());
        h.update(payload);
    }
    Ok(hex8(&h.finalize()))
}

/// Lean 파이프라인 입력: 루트 `KLawC.lean`·매니페스트·툴체인과 `KLawC/` 아래 `.lean`
/// (예제 `KLawC/Examples` 는 제외) (#800).
pub fn collect_lean_pipeline(repo_root: &Path) -> Result<Collected, String> {
    let lean = repo_root.join("lean");
    let mut out = Collected { files: Vec::new(), dirs: Vec::new() };
    if !lean.is_dir() {
        return Ok(out);
    }
    out.dirs.push(lean.clone());
    for f in ["KLawC.lean", "lakefile.toml", "lakefile.lean", "lean-toolchain", "lake-manifest.json"] {
        let p = lean.join(f);
        if fs::symlink_metadata(&p).is_ok() {
            if !fs::metadata(&p).map(|m| m.is_file()).unwrap_or(false) {
                return Err(format!("Lean 파이프라인 입력 {} 이 일반 파일이 아닙니다", p.display()));
            }
            out.files.push(p);
        }
    }
    let klawc = lean.join("KLawC");
    let got = collect_files(&klawc, Some("lean"), &["Examples"])?;
    out.dirs.extend(got.dirs);
    out.files.extend(got.files);
    Ok(out)
}

pub struct GitInfo {
    pub head: String,
    pub watch: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

fn run_git(repo_root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo_root)
        .output()
        .map_err(|x| format!("git 실행 실패: {x}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} 실패 (exit {:?}): {}",
            args.join(" "),
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git_path(repo_root: &Path, name: &str) -> Option<PathBuf> {
    let s = run_git(repo_root, &["rev-parse", "--git-path", name]).ok()?;
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let p = PathBuf::from(s);
    Some(if p.is_absolute() { p } else { repo_root.join(p) })
}

/// git 서명과 감시 경로. `--show-toplevel` 이 저장소 루트와 다르면 상위 저장소 HEAD 를 쓰지 않는다.
pub fn git_info(repo_root: &Path) -> GitInfo {
    let mut info = GitInfo { head: "unknown".into(), watch: Vec::new(), warnings: Vec::new() };
    let top = match run_git(repo_root, &["rev-parse", "--show-toplevel"]) {
        Ok(s) => s.trim().to_string(),
        Err(x) => {
            info.warnings.push(format!("git 저장소 정보를 읽지 못해 HEAD 를 unknown 으로 둡니다: {x}"));
            return info;
        }
    };
    let same = match (fs::canonicalize(&top), fs::canonicalize(repo_root)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same {
        info.warnings.push(format!(
            "저장소 루트({})와 git 최상위({top})가 달라 상위 저장소 HEAD 를 쓰지 않습니다",
            repo_root.display()
        ));
        return info;
    }
    // dirty 서명은 작업 트리 전체(status/diff)를 해시하므로, 감시 경로 밖 추적
    // 파일만 바뀌어도 build.rs 가 다시 돌아야 한다. 추적 파일을 전부 감시한다.
    // 새 파일은 git add 시 index 가 바뀌어 잡히고, 삭제는 파일 경로 감시가 잡는다.
    match run_git(repo_root, &["ls-files", "-z"]) {
        Ok(list) => {
            for rel in list.split('\0').filter(|x| !x.is_empty()) {
                if rel.contains('\n') || rel.contains('\r') || rel.contains('\u{fffd}') {
                    info.warnings.push(format!(
                        "추적 파일 이름({rel:?})을 cargo 감시 지시문으로 안전하게 내보낼 수 없어 감시에서 뺍니다"
                    ));
                    continue;
                }
                info.watch.push(repo_root.join(rel));
            }
        }
        Err(x) => {
            info.warnings
                .push(format!("추적 파일 목록을 읽지 못해 dirty 서명 감시가 부분적입니다: {x}"));
        }
    }
    for name in ["HEAD", "index", "packed-refs"] {
        if let Some(p) = git_path(repo_root, name) {
            if p.exists() {
                info.watch.push(p);
            }
        }
    }
    if let Ok(r) = run_git(repo_root, &["symbolic-ref", "-q", "HEAD"]) {
        let r = r.trim();
        if !r.is_empty() {
            if let Some(p) = git_path(repo_root, r) {
                if p.exists() {
                    info.watch.push(p);
                }
            }
        }
    }
    let sha = match run_git(repo_root, &["rev-parse", "--short=12", "HEAD"]) {
        Ok(s) if !s.trim().is_empty() => s.trim().to_string(),
        Ok(_) => {
            info.warnings.push("git HEAD 커밋이 없어 HEAD 를 unknown 으로 둡니다".into());
            return info;
        }
        Err(x) => {
            info.warnings.push(format!("git HEAD 를 읽지 못해 unknown 으로 둡니다: {x}"));
            return info;
        }
    };
    let mut sig = sha.clone();
    let status = run_git(repo_root, &["status", "--porcelain", "--untracked-files=no"]);
    let diff = Command::new("git")
        .args(["diff", "HEAD", "--binary"])
        .current_dir(repo_root)
        .output();
    match (status, diff) {
        (Ok(st), Ok(df)) if df.status.success() => {
            if !st.trim().is_empty() || !df.stdout.is_empty() {
                let mut h = Sha256::new();
                h.update(st.as_bytes());
                h.update([0u8]);
                h.update(&df.stdout);
                sig = format!("{sha}-dirty-{}", hex8(&h.finalize()));
            }
        }
        (Ok(_), Ok(df)) => {
            info.warnings.push(format!(
                "git diff HEAD 실패 (exit {:?}): {}",
                df.status.code(),
                String::from_utf8_lossy(&df.stderr).trim()
            ));
        }
        (Err(x), _) => {
            info.warnings.push(format!("작업 트리 상태를 읽지 못해 dirty 표시를 생략합니다: {x}"));
        }
        (_, Err(x)) => {
            info.warnings.push(format!("git diff HEAD 를 실행하지 못해 dirty 표시를 생략합니다: {x}"));
        }
    }
    info.head = sig;
    info
}

/// 길이 접두사 바이트 조각들의 SHA-256 16진 16자 서명.
pub fn hash_parts(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    h.update((parts.len() as u64).to_le_bytes());
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(*p);
    }
    hex8(&h.finalize())
}

fn skip_json_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn read_json_string(s: &str, quote_pos: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(quote_pos) != Some(&b'"') {
        return None;
    }
    let mut i = quote_pos + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            let rest = s.get(i + 1..)?;
            let ch = rest.chars().next()?;
            match ch {
                '"' | '\\' | '/' => { out.push(ch); i += 2; }
                'b' => { out.push('\u{0008}'); i += 2; }
                'f' => { out.push('\u{000c}'); i += 2; }
                'n' => { out.push('\n'); i += 2; }
                'r' => { out.push('\r'); i += 2; }
                't' => { out.push('\t'); i += 2; }
                'u' => {
                    if let Some(hex4) = s.get(i + 2..i + 6) {
                        if hex4.bytes().all(|x| x.is_ascii_hexdigit()) {
                            if let Ok(code) = u32::from_str_radix(hex4, 16) {
                                if let Some(uch) = char::from_u32(code) {
                                    out.push(uch);
                                    i += 6;
                                    continue;
                                }
                            }
                        }
                    }
                    out.push('u');
                    i += 2;
                }
                _ => {
                    out.push('\\');
                    out.push(ch);
                    i += 1 + ch.len_utf8();
                }
            }
            continue;
        }
        if b == b'"' {
            return Some((out, i + 1));
        }
        let ch = s.get(i..)?.chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

fn find_matching_json_delim(s: &str, open_pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let open_b = *bytes.get(open_pos)?;
    let close_b = match open_b {
        b'{' => b'}',
        b'[' => b']',
        _ => return None,
    };
    let mut depth = 0i32;
    let mut i = open_pos;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            let (_, next) = read_json_string(s, i)?;
            i = next;
            continue;
        }
        if b == open_b {
            depth += 1;
        } else if b == close_b {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        let ch = s.get(i..)?.chars().next()?;
        i += ch.len_utf8();
    }
    None
}

fn skip_json_value(s: &str, pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let i = skip_json_ws(bytes, pos);
    let b = *bytes.get(i)?;
    match b {
        b'"' => read_json_string(s, i).map(|(_, next)| next),
        b'{' | b'[' => find_matching_json_delim(s, i).map(|end| end + 1),
        _ => {
            let mut j = i;
            while j < bytes.len() {
                let c = bytes[j];
                if c.is_ascii_whitespace() || c == b',' || c == b'}' || c == b']' {
                    break;
                }
                j += 1;
            }
            (j > i).then_some(j)
        }
    }
}

fn scan_top_level_json_object_fields(obj: &str) -> Result<Vec<(String, usize, usize)>, String> {
    let bytes = obj.as_bytes();
    let open = skip_json_ws(bytes, 0);
    if bytes.get(open) != Some(&b'{') {
        return Err("JSON 객체 여는 중괄호가 없습니다".to_string());
    }
    let close = find_matching_json_delim(obj, open)
        .ok_or_else(|| "JSON 객체 닫는 중괄호가 없습니다".to_string())?;
    let mut fields = Vec::new();
    let mut i = skip_json_ws(bytes, open + 1);
    while i < close {
        if bytes[i] == b',' {
            i = skip_json_ws(bytes, i + 1);
            continue;
        }
        if bytes[i] != b'"' {
            return Err("JSON 객체 키 문자열이 예상된 위치에 없습니다".to_string());
        }
        let (key, after_key) = read_json_string(obj, i)
            .ok_or_else(|| "JSON 객체 키 문자열이 닫히지 않았습니다".to_string())?;
        let colon = skip_json_ws(bytes, after_key);
        if bytes.get(colon) != Some(&b':') {
            return Err(format!("JSON 키 {key:?} 뒤에 콜론(:)이 없습니다"));
        }
        let val_start = skip_json_ws(bytes, colon + 1);
        let val_end = skip_json_value(obj, val_start)
            .ok_or_else(|| format!("JSON 키 {key:?} 의 값을 파싱하지 못했습니다"))?;
        fields.push((key, val_start, val_end));
        i = skip_json_ws(bytes, val_end);
    }
    Ok(fields)
}

pub fn parse_repos_lock_revs(json_text: &str) -> Result<BTreeMap<String, String>, String> {
    let root_fields = scan_top_level_json_object_fields(json_text)
        .map_err(|m| format!("repos.lock.json 루트 파싱 실패: {m}"))?;
    let (_, repos_start, repos_end) = root_fields
        .into_iter()
        .find(|(k, _, _)| k == "repos")
        .ok_or_else(|| "repos.lock.json: 최상위 \"repos\" 키가 없습니다".to_string())?;
    let repos_obj = &json_text[repos_start..repos_end];
    let repo_entries = scan_top_level_json_object_fields(repos_obj)
        .map_err(|m| format!("repos.lock.json \"repos\" 객체 파싱 실패: {m}"))?;

    let mut out = BTreeMap::new();
    for (repo_name, obj_start, obj_end) in repo_entries {
        let repo_slice = &repos_obj[obj_start..obj_end];
        let fields = scan_top_level_json_object_fields(repo_slice)
            .map_err(|m| format!("repos.lock.json {repo_name} 객체 파싱 실패: {m}"))?;
        for (fk, vs, _ve) in fields {
            if fk == "rev" {
                let (rev, _) = read_json_string(repo_slice, vs)
                    .ok_or_else(|| format!("repos.lock.json: {repo_name}.rev 가 문자열이 아닙니다"))?;
                if rev.trim().is_empty() {
                    return Err(format!("repos.lock.json: {repo_name}.rev 가 비어 있습니다"));
                }
                out.insert(repo_name.clone(), rev);
                break;
            }
        }
    }
    Ok(out)
}

pub fn require_repo_rev<'a>(
    revs: &'a BTreeMap<String, String>,
    repo_name: &str,
) -> Result<&'a str, String> {
    let rev = revs
        .get(repo_name)
        .ok_or_else(|| format!("repos.lock.json: 필수 저장소 {repo_name:?} 의 rev 가 없습니다"))?;
    let trimmed = rev.trim();
    if trimmed.len() < 6 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "repos.lock.json: 필수 저장소 {repo_name:?} 의 rev({rev:?}) 가 유효한 16진 커밋 해시가 아닙니다"
        ));
    }
    Ok(trimmed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RustTokKind {
    Ident,
    Literal,
    Lifetime,
    Punct,
}

#[derive(Clone, Copy, Debug)]
struct RustTok<'a> {
    kind: RustTokKind,
    text: &'a str,
}

impl<'a> RustTok<'a> {
    fn is_ident(&self, s: &str) -> bool {
        self.kind == RustTokKind::Ident && self.text == s
    }
    /// 식별자 저장·비교용 정규화 이름. raw identifier(`r#std`)는 접두사를 벗겨
    /// 비-raw 형태(`std`)와 같은 이름으로 취급한다(INV-06). 키워드 판정(`is_ident`,
    /// `is_rust_keyword`)은 원문 `text` 기준을 유지해 `r#fn` 같은 키워드형 이름이
    /// 선언 키워드로 오인되지 않게 한다.
    fn name(&self) -> &'a str {
        self.text.strip_prefix("r#").unwrap_or(self.text)
    }
    fn is_punct(&self, s: &str) -> bool {
        self.kind == RustTokKind::Punct && self.text == s
    }
}

fn try_lex_raw_string(src: &str, i: usize) -> Result<Option<usize>, String> {
    let bytes = src.as_bytes();
    let r_pos = match bytes[i] {
        b'r' => i,
        b'b' | b'c' if bytes.get(i + 1) == Some(&b'r') => i + 1,
        _ => return Ok(None),
    };
    let mut j = r_pos + 1;
    while j < bytes.len() && bytes[j] == b'#' {
        j += 1;
    }
    if bytes.get(j) != Some(&b'"') {
        return Ok(None);
    }
    let hashes = j - (r_pos + 1);
    let mut k = j + 1;
    while k < bytes.len() {
        if bytes[k] == b'"'
            && k + 1 + hashes <= bytes.len()
            && bytes[k + 1..k + 1 + hashes].iter().all(|&b| b == b'#')
        {
            return Ok(Some(k + 1 + hashes));
        }
        k += 1;
    }
    Err("닫히지 않은 원시 문자열 리터럴".to_string())
}

fn try_lex_quoted_string(src: &str, i: usize) -> Result<Option<usize>, String> {
    let bytes = src.as_bytes();
    let q_pos = match bytes[i] {
        b'"' => i,
        b'b' | b'c' if bytes.get(i + 1) == Some(&b'"') => i + 1,
        _ => return Ok(None),
    };
    let mut k = q_pos + 1;
    while k < bytes.len() {
        if bytes[k] == b'\\' {
            let rest = src.get(k + 1..).ok_or_else(|| "문자열 끝의 잘못된 이스케이프".to_string())?;
            let ch = rest.chars().next().ok_or_else(|| "문자열 끝의 빈 이스케이프".to_string())?;
            k += 1 + ch.len_utf8();
            continue;
        }
        if bytes[k] == b'"' {
            return Ok(Some(k + 1));
        }
        let ch = src[k..].chars().next().unwrap();
        k += ch.len_utf8();
    }
    Err("닫히지 않은 문자열 리터럴".to_string())
}

fn try_lex_char_or_lifetime(src: &str, i: usize) -> Result<Option<(RustTokKind, usize)>, String> {
    let bytes = src.as_bytes();
    let (q_pos, is_byte_prefix) = if bytes[i] == b'\'' {
        (i, false)
    } else if bytes[i] == b'b' && bytes.get(i + 1) == Some(&b'\'') {
        (i + 1, true)
    } else {
        return Ok(None);
    };
    let after = q_pos + 1;
    if after >= bytes.len() {
        return if is_byte_prefix {
            Err("닫히지 않은 바이트 문자 리터럴".to_string())
        } else {
            Ok(Some((RustTokKind::Punct, i + 1)))
        };
    }
    if bytes[after] == b'\\' {
        let esc_pos = after + 1;
        let rest = src.get(esc_pos..).ok_or_else(|| "닫히지 않은 문자 리터럴 이스케이프".to_string())?;
        let esc_ch = rest.chars().next().ok_or_else(|| "빈 문자 리터럴 이스케이프".to_string())?;
        if esc_ch == 'u' && bytes.get(esc_pos + 1) == Some(&b'{') {
            let mut m = esc_pos + 2;
            while m < bytes.len() && bytes[m] != b'}' {
                m += 1;
            }
            if bytes.get(m) == Some(&b'}') && bytes.get(m + 1) == Some(&b'\'') {
                return Ok(Some((RustTokKind::Literal, m + 2)));
            }
        } else if esc_ch == 'x' && esc_pos + 3 < bytes.len() && bytes[esc_pos + 3] == b'\'' {
            return Ok(Some((RustTokKind::Literal, esc_pos + 4)));
        } else {
            let close = esc_pos + esc_ch.len_utf8();
            if bytes.get(close) == Some(&b'\'') {
                return Ok(Some((RustTokKind::Literal, close + 1)));
            }
        }
        return Err("닫히지 않은 이스케이프 문자 리터럴".to_string());
    }
    if let Some(ch) = src[after..].chars().next() {
        if ch != '\'' && ch != '\n' && ch != '\r' {
            let close = after + ch.len_utf8();
            if bytes.get(close) == Some(&b'\'') {
                return Ok(Some((RustTokKind::Literal, close + 1)));
            }
        }
    }
    if is_byte_prefix {
        return Err("닫히지 않은 바이트 문자 리터럴".to_string());
    }
    if let Some(first) = src[after..].chars().next() {
        if first == '_' || first.is_alphabetic() {
            let mut end = after + first.len_utf8();
            while let Some(c) = src[end..].chars().next() {
                if c == '_' || c.is_alphanumeric() {
                    end += c.len_utf8();
                } else {
                    break;
                }
            }
            return Ok(Some((RustTokKind::Lifetime, end)));
        }
    }
    Ok(Some((RustTokKind::Punct, i + 1)))
}

fn lex_multi_punct(bytes: &[u8], i: usize) -> Option<usize> {
    const OPS3: &[&[u8]] = &[b"..=", b"...", b"<<=", b">>="];
    const OPS2: &[&[u8]] = &[
        b"&&", b"||", b"<=", b">=", b"==", b"!=", b"->", b"=>", b"::", b"..",
        b"<<", b">>", b"+=", b"-=", b"*=", b"/=", b"%=", b"&=", b"|=", b"^=",
    ];
    for op in OPS3 {
        if bytes.get(i..i + 3) == Some(*op) { return Some(3); }
    }
    for op in OPS2 {
        if bytes.get(i..i + 2) == Some(*op) { return Some(2); }
    }
    None
}

fn tokenize_rust(src: &str) -> Result<Vec<RustTok<'_>>, String> {
    let bytes = src.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = src[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' { i += 1; }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1i32;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth != 0 { return Err("닫히지 않은 블록 주석".to_string()); }
            continue;
        }
        if let Some(end) = try_lex_raw_string(src, i)? {
            toks.push(RustTok { kind: RustTokKind::Literal, text: &src[i..end] });
            i = end;
            continue;
        }
        if let Some((kind, end)) = try_lex_char_or_lifetime(src, i)? {
            toks.push(RustTok { kind, text: &src[i..end] });
            i = end;
            continue;
        }
        if let Some(end) = try_lex_quoted_string(src, i)? {
            toks.push(RustTok { kind: RustTokKind::Literal, text: &src[i..end] });
            i = end;
            continue;
        }
        if bytes[i] == b'r' && bytes.get(i + 1) == Some(&b'#') {
            if let Some(c0) = src.get(i + 2..).and_then(|s| s.chars().next()) {
                if c0 == '_' || c0.is_alphabetic() {
                    let mut end = i + 2 + c0.len_utf8();
                    while let Some(c) = src[end..].chars().next() {
                        if c == '_' || c.is_alphanumeric() { end += c.len_utf8(); } else { break; }
                    }
                    toks.push(RustTok { kind: RustTokKind::Ident, text: &src[i..end] });
                    i = end;
                    continue;
                }
            }
        }
        if ch == '_' || ch.is_alphanumeric() {
            let mut end = i + ch.len_utf8();
            while let Some(c) = src[end..].chars().next() {
                if c == '_' || c.is_alphanumeric() { end += c.len_utf8(); } else { break; }
            }
            toks.push(RustTok { kind: RustTokKind::Ident, text: &src[i..end] });
            i = end;
            continue;
        }
        if let Some(oplen) = lex_multi_punct(bytes, i) {
            toks.push(RustTok { kind: RustTokKind::Punct, text: &src[i..i + oplen] });
            i += oplen;
        } else {
            let end = i + ch.len_utf8();
            toks.push(RustTok { kind: RustTokKind::Punct, text: &src[i..end] });
            i = end;
        }
    }
    Ok(toks)
}

fn is_cfg_test_pred(pred: &[RustTok<'_>]) -> bool {
    let trimmed = match pred.last() {
        Some(t) if t.is_punct(",") => &pred[..pred.len() - 1],
        _ => pred,
    };
    if trimmed.len() == 1 && trimmed[0].is_ident("test") { return true; }
    if trimmed.len() >= 4
        && trimmed[0].is_ident("all")
        && trimmed[1].is_punct("(")
        && trimmed[trimmed.len() - 1].is_punct(")")
    {
        let inner = &trimmed[2..trimmed.len() - 1];
        let mut depth = 0i32;
        let mut seg_start = 0usize;
        for (idx, t) in inner.iter().enumerate() {
            if t.is_punct("(") || t.is_punct("[") || t.is_punct("{") { depth += 1; }
            else if t.is_punct(")") || t.is_punct("]") || t.is_punct("}") { depth -= 1; }
            else if depth == 0 && t.is_punct(",") {
                if is_cfg_test_pred(&inner[seg_start..idx]) { return true; }
                seg_start = idx + 1;
            }
        }
        if seg_start < inner.len() && is_cfg_test_pred(&inner[seg_start..]) { return true; }
    }
    false
}

fn parse_outer_attr(toks: &[RustTok<'_>], idx: usize) -> Option<(usize, bool)> {
    if !toks.get(idx)?.is_punct("#") || !toks.get(idx + 1)?.is_punct("[") { return None; }
    let mut depth = 0i32;
    let mut close = None;
    for (k, t) in toks.iter().enumerate().skip(idx + 1) {
        if t.is_punct("[") { depth += 1; }
        else if t.is_punct("]") {
            depth -= 1;
            if depth == 0 { close = Some(k); break; }
        }
    }
    let close = close?;
    let inner = &toks[idx + 2..close];
    let is_test = inner.len() >= 4
        && inner[0].is_ident("cfg")
        && inner[1].is_punct("(")
        && inner[inner.len() - 1].is_punct(")")
        && is_cfg_test_pred(&inner[2..inner.len() - 1]);
    Some((close + 1, is_test))
}

/// `#[cfg(test)]` 아이템 하나의 끝(다음 토큰 인덱스)을 찾는다.
///
/// 헤더의 `=`를 전부 초기화로 보면 generic 기본값(`struct S<T = u8> { .. }`),
/// 연관 타입 바인딩(`where T: Trait<Item = u8>`), const-generic 기본값
/// (`fn t<const N: bool = { 1 < 2 }>()`)에서 본문 닫는 중괄호를 놓쳐 뒤따르는
/// 생산 아이템까지 삼킨다(#1055 B3-1, 과소 무효화). 그래서 각괄호 깊이를 추적해
/// 각괄호 안의 `=`·`;`·중괄호를 아이템 경계로 세지 않고, 각괄호 안 const 식
/// 중괄호(`{ 1 < 2 }`) 안의 `<`/`>`도 각괄호 깊이에 반영하지 않는다.
/// 초기화 `=`(각괄호·괄호·대괄호·중괄호 깊이 0)는 그 뒤 `<` 비교를 각괄호로
/// 오인하지 않게 표시해 두고, 아이템은 최상위 `;`에서 끝난다.
/// 판단이 모호한 형태는 삼키는 쪽이 아니라 남기는 쪽(과잉 무효화)으로 기운다.
fn skip_single_rust_item(toks: &[RustTok<'_>], mut i: usize) -> usize {
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut angle = 0i32;
    // 각괄호 안 const 식 중괄호 깊이. 이 안의 `<`/`>`/`;`는 경계가 아니다.
    let mut brace_in_angle = 0i32;
    let mut saw_top_eq = false;
    while i < toks.len() {
        let t = &toks[i];
        if brace_in_angle > 0 {
            if t.is_punct("{") {
                brace_in_angle += 1;
            } else if t.is_punct("}") {
                brace_in_angle -= 1;
            }
            i += 1;
            continue;
        }
        if angle > 0 {
            if t.is_punct("(") {
                paren += 1;
            } else if t.is_punct(")") {
                paren = (paren - 1).max(0);
            } else if t.is_punct("[") {
                bracket += 1;
            } else if t.is_punct("]") {
                bracket = (bracket - 1).max(0);
            } else if paren == 0 && bracket == 0 {
                if t.is_punct("{") {
                    brace_in_angle = 1;
                } else if t.is_punct("<") {
                    angle += 1;
                } else if t.is_punct("<<") {
                    angle += 2;
                } else if t.is_punct(">") {
                    angle -= 1;
                } else if t.is_punct(">=") {
                    if angle == 1 {
                        angle = 0;
                        saw_top_eq = true;
                    } else {
                        angle -= 1;
                    }
                } else if t.is_punct(">>") {
                    angle = (angle - 2).max(0);
                } else if t.is_punct(">>=") {
                    if angle <= 2 {
                        angle = 0;
                        saw_top_eq = true;
                    } else {
                        angle -= 2;
                    }
                }
            }
            i += 1;
            continue;
        }
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren = (paren - 1).max(0);
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket = (bracket - 1).max(0);
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace -= 1;
            if brace <= 0 && paren == 0 && bracket == 0 && !saw_top_eq {
                // `use a::{b, c};` 처럼 `}` 뒤에 세미콜론이 붙는 아이템은 세미콜론까지 포함한다.
                if toks.get(i + 1).is_some_and(|n| n.is_punct(";")) {
                    return i + 2;
                }
                return i + 1;
            }
            brace = brace.max(0);
        } else if paren == 0 && bracket == 0 && brace == 0 {
            if t.is_punct("<") && !saw_top_eq {
                angle += 1;
            } else if t.is_punct("<<") && !saw_top_eq {
                angle += 2;
            } else if t.is_punct("=") {
                saw_top_eq = true;
            } else if t.is_punct(";") {
                return i + 1;
            }
        }
        i += 1;
    }
    toks.len()
}

/// 중괄호 블록의 종류. `#[cfg(test)]` 제거는 아이템이 선언되는 블록(모듈·impl·trait·extern)에서만
/// 허용한다. 구조체 필드·열거형 변형·match 팔·함수 문장에 붙은 속성을 아이템으로 오인해
/// 뒤따르는 생산 코드를 삼키지 않기 위해서다(삼키지 않는 쪽은 과잉 무효화 방향으로만 안전).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RustBlockKind {
    Items,
    Fields,
    FnBody,
    Arms,
    Expr,
}

/// 여는 중괄호 `open_idx` 가 속한 선언/문장 헤더의 시작 토큰 인덱스를 역스캔으로 찾는다.
/// 시그니처 각괄호 안 const 식 중괄호(`Cap<{ 1 + 1 }>`, `Foo<{ N > 1 }>`)를 앞선 형제 아이템의
/// 닫는 `}` 로 오인해 탐색을 조기 중단하지 않도록 역방향 각괄호·중괄호 깊이를 함께 추적한다.
fn find_block_header_start(toks: &[RustTok<'_>], open_idx: usize) -> usize {
    let mut depth = 0i32;
    let mut angle = 0i32;
    let mut brace_in_angle = 0i32;
    let mut brace_in_angle_close = 0usize;
    let mut bracket_close = 0usize;
    let mut start = 0usize;
    let mut k = open_idx;
    while k > 0 {
        k -= 1;
        let t = &toks[k];
        if brace_in_angle > 0 {
            if t.is_punct("}") {
                brace_in_angle += 1;
            } else if t.is_punct("{") {
                brace_in_angle -= 1;
                if brace_in_angle == 0 {
                    // 각괄호 안 const 제네릭 블록은 문법상 반드시 `<`, `<<`, `,`, `=` 직후에 열려야 한다.
                    // 그렇지 않으면(`impl Tr for Local {} a > { ... }` 등) 앞선 형제 블록의 닫힘이었다.
                    let is_const_arg_brace = k > 0
                        && (toks[k - 1].is_punct("<")
                            || toks[k - 1].is_punct("<<")
                            || toks[k - 1].is_punct(",")
                            || toks[k - 1].is_punct("="));
                    if !is_const_arg_brace {
                        start = brace_in_angle_close + 1;
                        break;
                    }
                }
            }
            if k == 0 {
                start = 0;
                break;
            }
            continue;
        }
        if t.is_punct(")") || t.is_punct("]") {
            if depth == 0 && t.is_punct("]") {
                bracket_close = k;
            }
            depth += 1;
        } else if t.is_punct("(") || t.is_punct("[") {
            if depth > 0 {
                depth -= 1;
                // 내부 속성 `#![...]`는 아이템 선두의 경계다. 이 토큰을 그대로
                // 헤더로 흡수하면 `#![...] pub mod m {`의 `rust_item_start`가
                // 속성 뒤 `pub`에서 시작해 `item_start <= header_start`가 깨져
                // 인라인 `mod`를 오식별한다(#1140 NB-1 정밀도 보완).
                if depth == 0
                    && k >= 2
                    && toks[k - 1].is_punct("!")
                    && toks[k - 2].is_punct("#")
                {
                    start = bracket_close + 1;
                    break;
                }
            } else {
                start = k + 1;
                break;
            }
        } else if depth == 0 {
            if t.is_punct("{") || t.is_punct(";") || t.is_punct("=>") {
                // 각괄호 밖의 여는 `{`, `;`, `=>` 는 언제나 바깥 블록·앞 문장·match 팔의 경계다.
                start = k + 1;
                break;
            } else if t.kind == RustTokKind::Ident
                && matches!(
                    t.text,
                    "if" | "while" | "loop" | "else" | "match" | "let" | "return"
                )
            {
                // 제어문·문장 시작 키워드는 각괄호 제네릭 인자 바깥에서만 나타난다(`if a > b {` 등 보호).
                start = k;
                break;
            } else if t.is_punct(">") {
                angle += 1;
            } else if t.is_punct(">>") {
                angle += 2;
            } else if angle > 0 && t.is_punct("}") {
                brace_in_angle = 1;
                brace_in_angle_close = k;
            } else if angle > 0 && t.is_punct("<") {
                angle -= 1;
            } else if angle > 0 && t.is_punct("<<") {
                angle = (angle - 2).max(0);
            } else if angle == 0 && t.is_punct("}") {
                start = k + 1;
                break;
            }
            // 최상위 `,` 는 다항 `where` 절(`impl<T> S<T> where T: Copy, T: Mk {`)의 predicate 구분자다.
            // 여기서 멈추면 헤더가 `T: Mk` 조각만 남아 `impl`/`trait`/`fn` 키워드를 놓치므로
            // 멈추지 않고 계속 역스캔해 선언 머리까지 이어 간다(#1060 B-3).
        }
        if k == 0 {
            start = 0;
            break;
        }
    }
    start
}

fn classify_rust_block(toks: &[RustTok<'_>], open_idx: usize) -> RustBlockKind {
    let start = find_block_header_start(toks, open_idx);
    // 첫 최상위 선언 키워드가 블록 종류를 정한다.
    // - `extern "C" fn` 처럼 extern 뒤에 최상위 fn 이 오면 함수 본문(FnBody)이다.
    // - 선언 키워드(`mod`/`impl`/`trait`/`extern`/`fn`/`struct`/`enum`/`union`)는 반드시 헤더 시작(`start`)부터
    //   유효한 아이템 접두사(속성·가시성·수식어)만으로 이어져야 인정한다(`-> impl Copy`, `let x: &impl Copy = { .. }` 배제, #1060 BLK-1c).
    let mut first: Option<&str> = None;
    let mut has_fn = false;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut angle = 0i32;
    let mut brace_in_angle = 0i32;
    for idx in start..open_idx {
        let t = &toks[idx];
        if brace_in_angle > 0 {
            if t.is_punct("{") {
                brace_in_angle += 1;
            } else if t.is_punct("}") {
                brace_in_angle -= 1;
            }
            continue;
        }
        if angle > 0 {
            if t.is_punct("(") {
                paren += 1;
            } else if t.is_punct(")") {
                paren = (paren - 1).max(0);
            } else if t.is_punct("[") {
                bracket += 1;
            } else if t.is_punct("]") {
                bracket = (bracket - 1).max(0);
            } else if paren == 0 && bracket == 0 {
                if t.is_punct("{") {
                    brace_in_angle = 1;
                } else if t.is_punct("<") {
                    angle += 1;
                } else if t.is_punct("<<") {
                    angle += 2;
                } else if t.is_punct(">") || t.is_punct(">=") {
                    angle -= 1;
                } else if t.is_punct(">>") || t.is_punct(">>=") {
                    angle = (angle - 2).max(0);
                }
            }
            continue;
        }
        if t.is_punct("(") {
            paren += 1;
            continue;
        } else if t.is_punct(")") {
            paren = (paren - 1).max(0);
            continue;
        } else if t.is_punct("[") {
            bracket += 1;
            continue;
        } else if t.is_punct("]") {
            bracket = (bracket - 1).max(0);
            continue;
        } else if paren == 0 && bracket == 0 {
            if t.is_punct("<") && first.is_some() {
                angle += 1;
                continue;
            } else if t.is_punct("<<") && first.is_some() {
                angle += 2;
                continue;
            }
        }
        if paren != 0 || bracket != 0 {
            continue;
        }
        if t.kind == RustTokKind::Ident {
            if t.text == "match" {
                if first.is_none() {
                    first = Some("match");
                }
            } else if matches!(
                t.text,
                "mod" | "impl" | "trait" | "extern" | "fn" | "struct" | "enum" | "union"
            ) && rust_item_start(toks, idx) <= start
            {
                if first.is_none() {
                    first = Some(t.text);
                }
                if t.text == "fn" {
                    has_fn = true;
                }
            }
        }
    }
    match first {
        Some("mod" | "impl" | "trait") => RustBlockKind::Items,
        Some("extern") if has_fn => RustBlockKind::FnBody,
        Some("extern") => RustBlockKind::Items,
        Some("fn") => RustBlockKind::FnBody,
        Some("struct" | "enum" | "union") => RustBlockKind::Fields,
        Some("match") => RustBlockKind::Arms,
        _ => RustBlockKind::Expr,
    }
}

fn strip_cfg_test_items<'a>(toks: &[RustTok<'a>]) -> Vec<RustTok<'a>> {
    let mut out = Vec::with_capacity(toks.len());
    let mut stack: Vec<RustBlockKind> = Vec::new();
    let mut i = 0usize;
    while i < toks.len() {
        if let Some((mut next, mut has_cfg_test)) = parse_outer_attr(toks, i) {
            let attr_group_start = i;
            while let Some((n2, t2)) = parse_outer_attr(toks, next) {
                has_cfg_test |= t2;
                next = n2;
            }
            let in_item_scope = stack.last().is_none_or(|k| *k == RustBlockKind::Items);
            if has_cfg_test && in_item_scope {
                i = skip_single_rust_item(toks, next);
                continue;
            }
            out.extend_from_slice(&toks[attr_group_start..next]);
            i = next;
            continue;
        }
        let t = &toks[i];
        if t.is_punct("{") {
            stack.push(classify_rust_block(toks, i));
        } else if t.is_punct("}") {
            stack.pop();
        }
        out.push(toks[i]);
        i += 1;
    }
    out
}

fn join_tokens(toks: &[RustTok<'_>]) -> String {
    let cap: usize = toks.iter().map(|t| t.text.len() + 1).sum();
    let mut out = String::with_capacity(cap);
    for (idx, t) in toks.iter().enumerate() {
        if idx > 0 { out.push(' '); }
        out.push_str(t.text);
    }
    out
}

pub fn strip_rust_for_hash(src: &str) -> String {
    match tokenize_rust(src) {
        Ok(toks) => join_tokens(&strip_cfg_test_items(&toks)),
        // 토큰화 실패를 원문 그대로 통과시키면 정규화 성공 결과와 충돌할 수 있다.
        // 실패 표식을 붙여 어떤 성공 결과와도 같아지지 않게 한다(fail-closed).
        Err(e) => format!("TOKENIZE-FAIL\0{e}\0{src}"),
    }
}

/// 아이템 가시성 등급. 타 모듈에서 `use m::*;` 글로브 수입 시 비공개 항목·비공개 `use` 가
/// 바깥 스코프의 실제 값 후보 탐색을 조기 단락·억제하지 않도록 구분한다(#1087 후속, #1125 blk1 회귀).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum RustVis {
    /// `pub` 또는 `pub(crate)` — 크레이트 전역 가시.
    PubCrate,
    /// `pub(super)` — 선언 모듈의 부모 모듈 및 그 하위에서 가시.
    PubSuper,
    /// `pub(in path)` 등 경로 제한 가시성 — 후보 수집은 허용하되 단락·억제는 보수적으로 보류.
    PubRestricted,
    /// 비공개(또는 `pub(self)`) — 선언 모듈 자신 및 그 하위 모듈/블록에서만 가시.
    #[default]
    Private,
}

/// 아이템 시작 토큰 `start..kw_idx` 구간(속성 포함)에서 가시성 지정자를 추출한다.
fn extract_item_vis(toks: &[RustTok<'_>], start: usize, kw_idx: usize) -> RustVis {
    let mut k = start;
    while k < kw_idx {
        if toks[k].is_punct("#") && toks.get(k + 1).is_some_and(|n| n.is_punct("[")) {
            let mut depth = 0i32;
            k += 1;
            while k < kw_idx {
                if toks[k].is_punct("[") {
                    depth += 1;
                } else if toks[k].is_punct("]") {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                k += 1;
            }
            k += 1;
            continue;
        }
        if toks[k].is_ident("pub") {
            if toks.get(k + 1).is_some_and(|n| n.is_punct("(")) {
                let mut depth = 0i32;
                let mut close = None;
                for (m, mt) in toks.iter().enumerate().take(kw_idx).skip(k + 1) {
                    if mt.is_punct("(") {
                        depth += 1;
                    } else if mt.is_punct(")") {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(m);
                            break;
                        }
                    }
                }
                if let Some(c) = close {
                    let inner = &toks[(k + 2)..c];
                    if inner.len() == 1 && inner[0].is_ident("crate") {
                        return RustVis::PubCrate;
                    }
                    if inner.len() == 1 && inner[0].is_ident("self") {
                        return RustVis::Private;
                    }
                    if inner.len() == 1 && inner[0].is_ident("super") {
                        return RustVis::PubSuper;
                    }
                    return RustVis::PubRestricted;
                }
                return RustVis::PubRestricted;
            }
            return RustVis::PubCrate;
        }
        k += 1;
    }
    RustVis::Private
}

/// `use` 아이템의 가시성을 추출한다(`pub use`/`pub(crate) use`/`pub(super) use`/
/// `pub(in ...) use`/비공개 `use`). 속성과 가시성 괄호는 `use` 앞에 온다.
fn extract_use_vis(toks: &[RustTok<'_>], use_idx: usize) -> RustVis {
    let mut start = use_idx;
    loop {
        if start == 0 {
            break;
        }
        let prev = &toks[start - 1];
        if prev.is_ident("pub") {
            start -= 1;
            continue;
        }
        if prev.is_punct(")") {
            let mut depth = 0i32;
            let mut open = None;
            for k in (0..start).rev() {
                if toks[k].is_punct(")") {
                    depth += 1;
                } else if toks[k].is_punct("(") {
                    depth -= 1;
                    if depth == 0 {
                        open = Some(k);
                        break;
                    }
                }
            }
            match open {
                Some(o) if o >= 1 && toks[o - 1].is_ident("pub") => {
                    start = o - 1;
                    continue;
                }
                _ => break,
            }
        }
        if prev.is_punct("]") {
            let mut depth = 0i32;
            let mut open = None;
            for k in (0..start).rev() {
                if toks[k].is_punct("]") {
                    depth += 1;
                } else if toks[k].is_punct("[") {
                    depth -= 1;
                    if depth == 0 {
                        open = Some(k);
                        break;
                    }
                }
            }
            match open {
                Some(o) if o >= 1 && toks[o - 1].is_punct("#") => {
                    start = o - 1;
                    continue;
                }
                _ => break,
            }
        }
        break;
    }
    extract_item_vis(toks, start, use_idx)
}

/// 같은 파일 안의 이름 있는 정의 하나. `extract_fn_normalized`의 피호출 폐쇄 추적 단위다.
struct RustDef {
    kind: &'static str,
    name: String,
    start: usize,
    end: usize,
    vis: RustVis,
    /// 값 이름공간 바인딩(`fn`/`const`/`static`/단위·튜플 구조체 생성자)의 가시성.
    /// 값 바인딩이 없는 정의(`type`/`trait`/`enum`/중괄호 `struct` 등)는 `None`(#1125 blk1 재검증 BLK-1).
    val_vis: Option<RustVis>,
    has_body: bool,
    owner_types: Vec<String>,
    owner_traits: Vec<String>,
    variants: Vec<String>,
}

/// 구조체 정의의 값 이름공간(값 생성자) 가시성을 판정한다(#1125 blk1 재검증 BLK-1).
/// - 중괄호 구조체(`struct S { .. }`): 값 생성자가 없으므로 `None`.
/// - 단위 구조체(`struct S;`): 아이템 가시성 그대로 값 생성자.
/// - 튜플 구조체(`struct S(..);`): 생성자 가시성은 아이템과 모든 튜플 필드 가시성의
///   최소 가시성이다. 필드 중 비공개/제한 가시성이 하나라도 있으면 보수적으로
///   비공개(`Private`)로 낮춰, 뷰어가 선언 모듈 밖일 때 값 바인딩 확정을 막는다
///   (과잉무효화 방향, 과소무효화 없음).
fn struct_value_binding_vis(
    toks: &[RustTok<'_>],
    name_idx: usize,
    end: usize,
    item_vis: RustVis,
) -> Option<RustVis> {
    let mut k = name_idx + 1;
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace_in_angle = 0i32;
    let mut saw_where = false;
    while k < end {
        let t = &toks[k];
        if brace_in_angle > 0 {
            if t.is_punct("{") {
                brace_in_angle += 1;
            } else if t.is_punct("}") {
                brace_in_angle -= 1;
            }
            k += 1;
            continue;
        }
        if angle > 0 {
            if t.is_punct("(") {
                paren += 1;
            } else if t.is_punct(")") {
                paren = (paren - 1).max(0);
            } else if t.is_punct("[") {
                bracket += 1;
            } else if t.is_punct("]") {
                bracket = (bracket - 1).max(0);
            } else if paren == 0 && bracket == 0 {
                if t.is_punct("{") {
                    brace_in_angle = 1;
                } else if t.is_punct("<") {
                    angle += 1;
                } else if t.is_punct("<<") {
                    angle += 2;
                } else if t.is_punct(">") {
                    angle -= 1;
                } else if t.is_punct(">=") {
                    angle -= 1;
                } else if t.is_punct(">>") || t.is_punct(">>=") {
                    angle = (angle - 2).max(0);
                }
            }
            k += 1;
            continue;
        }
        if paren > 0 || bracket > 0 {
            if t.is_punct("(") {
                paren += 1;
            } else if t.is_punct(")") {
                paren = (paren - 1).max(0);
            } else if t.is_punct("[") {
                bracket += 1;
            } else if t.is_punct("]") {
                bracket = (bracket - 1).max(0);
            }
            k += 1;
            continue;
        }
        if t.is_ident("where") {
            saw_where = true;
            k += 1;
            continue;
        }
        if t.is_punct("<") {
            angle += 1;
            k += 1;
            continue;
        }
        if t.is_punct("<<") {
            angle += 2;
            k += 1;
            continue;
        }
        if t.is_punct("(") {
            if saw_where {
                // where 절 경계 타입의 괄호(`where T: Fn(u32)`) — 튜플 필드가 아니다.
                paren += 1;
                k += 1;
                continue;
            }
            let open = k;
            let mut depth = 0i32;
            let mut close = end;
            for (m, mt) in toks.iter().enumerate().take(end).skip(open) {
                if mt.is_punct("(") {
                    depth += 1;
                } else if mt.is_punct(")") {
                    depth -= 1;
                    if depth == 0 {
                        close = m;
                        break;
                    }
                }
            }
            return Some(tuple_struct_ctor_vis(toks, open + 1, close, item_vis));
        }
        if t.is_punct("{") {
            // 중괄호 구조체 — 값 생성자 없음.
            return None;
        }
        if t.is_punct(";") {
            // 단위 구조체 — 아이템 가시성이 곧 값 생성자 가시성.
            return Some(item_vis);
        }
        if t.is_punct("[") {
            bracket += 1;
        }
        k += 1;
    }
    None
}

/// 튜플 구조체 필드 목록 `toks[field_start..field_end]` 의 가시성을 합쳐 값 생성자
/// 가시성을 계산한다. 모든 필드가 `pub`/`pub(crate)` 이면 아이템 가시성, 하나라도
/// 비공개·`pub(super)`·`pub(in ...)` 이면 보수적으로 `Private`.
fn tuple_struct_ctor_vis(
    toks: &[RustTok<'_>],
    field_start: usize,
    field_end: usize,
    item_vis: RustVis,
) -> RustVis {
    if item_vis == RustVis::Private {
        return RustVis::Private;
    }
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut seg_start = field_start;
    let mut all_pub_crate = true;
    let check_field = |s: usize, e: usize, all_pub_crate: &mut bool| {
        if s < e && extract_item_vis(toks, s, e) != RustVis::PubCrate {
            *all_pub_crate = false;
        }
    };
    let mut k = field_start;
    while k < field_end {
        let t = &toks[k];
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren = (paren - 1).max(0);
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket = (bracket - 1).max(0);
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace = (brace - 1).max(0);
        } else if paren == 0 && bracket == 0 && brace == 0 {
            if t.is_punct("<") {
                angle += 1;
            } else if t.is_punct("<<") {
                angle += 2;
            } else if angle > 0 {
                if t.is_punct(">") || t.is_punct(">=") {
                    angle -= 1;
                } else if t.is_punct(">>") || t.is_punct(">>=") {
                    angle = (angle - 2).max(0);
                }
            } else if t.is_punct(",") {
                check_field(seg_start, k, &mut all_pub_crate);
                seg_start = k + 1;
            }
        }
        k += 1;
    }
    check_field(seg_start, field_end, &mut all_pub_crate);
    if all_pub_crate {
        item_vis
    } else {
        RustVis::Private
    }
}

/// 정의 키워드 앞의 가시성·수식어·속성을 아이템 시작에 포함한다.
/// `#[cfg(unix)]`/`#[derive(..)]`/`#[repr(..)]` 변경이 서명에서 사라지면 안 되기 때문이다.
fn rust_item_start(toks: &[RustTok<'_>], kw_idx: usize) -> usize {
    let mut start = kw_idx;
    loop {
        if start == 0 {
            break;
        }
        let prev = &toks[start - 1];
        if prev.kind == RustTokKind::Ident
            && matches!(
                prev.text,
                "pub" | "async" | "unsafe" | "const" | "extern" | "default" | "auto"
            )
        {
            start -= 1;
            continue;
        }
        // `extern "C" fn` 의 ABI 리터럴.
        if prev.kind == RustTokKind::Literal
            && start >= 2
            && toks[start - 2].is_ident("extern")
        {
            start -= 2;
            continue;
        }
        // `#[...]` 속성.
        if prev.is_punct("]") {
            let mut depth = 0i32;
            let mut open = None;
            for k in (0..start).rev() {
                if toks[k].is_punct("]") {
                    depth += 1;
                } else if toks[k].is_punct("[") {
                    depth -= 1;
                    if depth == 0 {
                        open = Some(k);
                        break;
                    }
                }
            }
            match open {
                Some(o) if o >= 1 && toks[o - 1].is_punct("#") => {
                    start = o - 1;
                    continue;
                }
                _ => break,
            }
        }
        // `pub(crate)` 등 가시성 괄호.
        if prev.is_punct(")") {
            let mut depth = 0i32;
            let mut open = None;
            for k in (0..start).rev() {
                if toks[k].is_punct(")") {
                    depth += 1;
                } else if toks[k].is_punct("(") {
                    depth -= 1;
                    if depth == 0 {
                        open = Some(k);
                        break;
                    }
                }
            }
            match open {
                Some(o) if o >= 1 && toks[o - 1].is_ident("pub") => {
                    start = o - 1;
                    continue;
                }
                _ => break,
            }
        }
        break;
    }
    start
}

/// 아이템 시작 위치 `start` 직전이 실제 아이템 선언 경계(파일 시작, `;`, `}`, `{`,
/// 또는 내부 속성 `#![...]` 뒤)인지 확인한다. 제네릭 `<const N: usize>` 파라미터처럼
/// `<`/`<<`/`,` 뒤에 오는 `const N:` 을 최상위 상수 정의로 오색인하지 않기 위함이다(#1060 NB-1).
fn is_item_boundary_before(toks: &[RustTok<'_>], mut pos: usize) -> bool {
    while pos >= 3 && toks[pos - 1].is_punct("]") {
        let mut depth = 0i32;
        let mut open = None;
        for k in (0..pos).rev() {
            if toks[k].is_punct("]") {
                depth += 1;
            } else if toks[k].is_punct("[") {
                depth -= 1;
                if depth == 0 {
                    open = Some(k);
                    break;
                }
            }
        }
        match open {
            Some(o) if o >= 2 && toks[o - 1].is_punct("!") && toks[o - 2].is_punct("#") => {
                pos = o - 2;
            }
            _ => break,
        }
    }
    pos == 0
        || toks[pos - 1].is_punct(";")
        || toks[pos - 1].is_punct("}")
        || toks[pos - 1].is_punct("{")
}

/// `impl ... {` 또는 `trait Name ... {` 블록 헤더에서 소속 타입·트레이트 식별자들을 추출한다.
fn extract_block_owners(toks: &[RustTok<'_>], open_idx: usize) -> (Vec<String>, Vec<String>) {
    let start = find_block_header_start(toks, open_idx);
    let mut kw_pos = None;
    let mut kw_kind = "";
    for (idx, t) in toks.iter().enumerate().take(open_idx).skip(start) {
        if (t.is_ident("impl") || t.is_ident("trait")) && rust_item_start(toks, idx) <= start {
            kw_pos = Some(idx);
            kw_kind = t.text;
            break;
        }
    }
    let Some(kw) = kw_pos else {
        return (Vec::new(), Vec::new());
    };
    if kw_kind == "trait" {
        if let Some(name_tok) = toks.get(kw + 1) {
            if name_tok.kind == RustTokKind::Ident {
                let n = name_tok.name().to_string();
                return (vec![n.clone()], vec![n]);
            }
        }
        return (Vec::new(), Vec::new());
    }
    // `impl` 직후 `<...>` 제네릭 파라미터 목록을 건너뛴다.
    let mut pos = kw + 1;
    if toks.get(pos).is_some_and(|t| t.is_punct("<") || t.is_punct("<<")) {
        let mut angle = 0i32;
        let mut paren = 0i32;
        let mut bracket = 0i32;
        let mut brace_in_angle = 0i32;
        while pos < open_idx {
            let t = &toks[pos];
            if brace_in_angle > 0 {
                if t.is_punct("{") {
                    brace_in_angle += 1;
                } else if t.is_punct("}") {
                    brace_in_angle -= 1;
                }
            } else if t.is_punct("(") {
                paren += 1;
            } else if t.is_punct(")") {
                paren = (paren - 1).max(0);
            } else if t.is_punct("[") {
                bracket += 1;
            } else if t.is_punct("]") {
                bracket = (bracket - 1).max(0);
            } else if paren == 0 && bracket == 0 {
                if t.is_punct("{") && angle > 0 {
                    brace_in_angle = 1;
                } else if t.is_punct("<") {
                    angle += 1;
                } else if t.is_punct("<<") {
                    angle += 2;
                } else if t.is_punct(">") || t.is_punct(">=") {
                    angle -= 1;
                    if angle <= 0 {
                        pos += 1;
                        break;
                    }
                } else if t.is_punct(">>") || t.is_punct(">>=") {
                    angle -= 2;
                    if angle <= 0 {
                        pos += 1;
                        break;
                    }
                }
            }
            pos += 1;
        }
    }
    // 최상위 `where` 전까지 스캔하며 최상위 `for` 위치로 trait / target 구간을 나눈다.
    let mut where_pos = open_idx;
    let mut for_pos = None;
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace_in_angle = 0i32;
    for (idx, t) in toks.iter().enumerate().take(open_idx).skip(pos) {
        if brace_in_angle > 0 {
            if t.is_punct("{") {
                brace_in_angle += 1;
            } else if t.is_punct("}") {
                brace_in_angle -= 1;
            }
            continue;
        }
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren = (paren - 1).max(0);
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket = (bracket - 1).max(0);
        } else if paren == 0 && bracket == 0 {
            if angle > 0 && t.is_punct("{") {
                brace_in_angle = 1;
            } else if t.is_punct("<") {
                angle += 1;
            } else if t.is_punct("<<") {
                angle += 2;
            } else if angle > 0 && (t.is_punct(">") || t.is_punct(">=")) {
                angle -= 1;
            } else if angle > 0 && (t.is_punct(">>") || t.is_punct(">>=")) {
                angle = (angle - 2).max(0);
            } else if angle == 0 {
                if t.is_ident("where") {
                    where_pos = idx;
                    break;
                } else if t.is_ident("for") && for_pos.is_none() {
                    for_pos = Some(idx);
                }
            }
        }
    }
    let collect_idents = |lo: usize, hi: usize| -> Vec<String> {
        let mut out = Vec::new();
        for t in &toks[lo..hi] {
            if t.kind == RustTokKind::Ident && !is_rust_keyword(t.text) {
                let s = t.name().to_string();
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        out
    };
    if let Some(fp) = for_pos {
        let traits = collect_idents(pos, fp);
        let types = collect_idents(fp + 1, where_pos);
        (types, traits)
    } else {
        (collect_idents(pos, where_pos), Vec::new())
    }
}

/// `enum` 아이템 토큰 구간에서 최상위 변형 이름들을 추출한다(`use Mode::*` 추적용).
fn extract_enum_variants(toks: &[RustTok<'_>], kw_idx: usize, end: usize) -> Vec<String> {
    let mut i = kw_idx + 2;
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace_in_angle = 0i32;
    let mut body_open = None;
    while i < end {
        let t = &toks[i];
        if brace_in_angle > 0 {
            if t.is_punct("{") {
                brace_in_angle += 1;
            } else if t.is_punct("}") {
                brace_in_angle -= 1;
            }
        } else if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren = (paren - 1).max(0);
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket = (bracket - 1).max(0);
        } else if paren == 0 && bracket == 0 {
            if angle > 0 && t.is_punct("{") {
                brace_in_angle = 1;
            } else if t.is_punct("<") {
                angle += 1;
            } else if t.is_punct("<<") {
                angle += 2;
            } else if angle > 0 && (t.is_punct(">") || t.is_punct(">=")) {
                angle -= 1;
            } else if angle > 0 && (t.is_punct(">>") || t.is_punct(">>=")) {
                angle = (angle - 2).max(0);
            } else if angle == 0 && t.is_punct("{") {
                body_open = Some(i);
                break;
            }
        }
        i += 1;
    }
    let Some(open) = body_open else {
        return Vec::new();
    };
    let mut variants = Vec::new();
    let mut j = open + 1;
    let mut brace = 1i32;
    let mut expect_variant = true;
    while j < end && brace > 0 {
        let t = &toks[j];
        if brace == 1 && paren == 0 && bracket == 0 && angle == 0 {
            if t.is_punct("#") && toks.get(j + 1).is_some_and(|n| n.is_punct("[")) {
                let mut d = 0i32;
                j += 1;
                while j < end {
                    if toks[j].is_punct("[") {
                        d += 1;
                    } else if toks[j].is_punct("]") {
                        d -= 1;
                        if d == 0 {
                            break;
                        }
                    }
                    j += 1;
                }
                j += 1;
                continue;
            }
            if expect_variant && t.kind == RustTokKind::Ident && !is_rust_keyword(t.text) {
                variants.push(t.name().to_string());
                expect_variant = false;
                j += 1;
                continue;
            }
            if t.is_punct(",") {
                expect_variant = true;
                j += 1;
                continue;
            }
        }
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren = (paren - 1).max(0);
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket = (bracket - 1).max(0);
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace -= 1;
        }
        j += 1;
    }
    variants
}

/// 토큰 스트림에서 이름 있는 정의(fn·macro_rules·const·static·type·struct·enum·union·trait)를
/// 전부 색인한다. 같은 이름의 정의가 여럿이면(cfg 변형·impl 메서드 등) 전부 남긴다.
/// 하나만 고르면 다른 변형의 변경을 놓치는 과소 무효화가 되기 때문이다.
fn index_rust_defs(toks: &[RustTok<'_>]) -> Vec<RustDef> {
    let mut defs = Vec::new();
    let mut block_stack: Vec<(RustBlockKind, Vec<String>, Vec<String>)> = Vec::new();
    for i in 0..toks.len() {
        if toks[i].is_punct("{") {
            let kind = classify_rust_block(toks, i);
            let (owners_ty, owners_tr) = if kind == RustBlockKind::Items {
                extract_block_owners(toks, i)
            } else {
                (Vec::new(), Vec::new())
            };
            block_stack.push((kind, owners_ty, owners_tr));
            continue;
        }
        if toks[i].is_punct("}") {
            block_stack.pop();
            continue;
        }
        if toks[i].kind != RustTokKind::Ident {
            continue;
        }
        if block_stack
            .last()
            .is_some_and(|(k, _, _)| matches!(k, RustBlockKind::Fields | RustBlockKind::Arms))
        {
            continue;
        }
        let name_idx = match toks[i].text {
            "fn" => {
                let ok = toks.get(i + 1).is_some_and(|t| t.kind == RustTokKind::Ident)
                    && toks
                        .get(i + 2)
                        .is_some_and(|t| t.is_punct("(") || t.is_punct("<") || t.is_punct("<<"));
                if !ok {
                    continue;
                }
                i + 1
            }
            "macro_rules" => {
                let ok = toks.get(i + 1).is_some_and(|t| t.is_punct("!"))
                    && toks.get(i + 2).is_some_and(|t| t.kind == RustTokKind::Ident);
                if !ok {
                    continue;
                }
                i + 2
            }
            "macro" => {
                let has_name = toks.get(i + 1).is_some_and(|t| t.kind == RustTokKind::Ident);
                let ok = has_name
                    && (toks.get(i + 2).is_some_and(|t| t.is_punct("{"))
                        || (toks.get(i + 2).is_some_and(|t| t.is_punct("(")) && {
                            let mut d = 0i32;
                            let mut close_paren = None;
                            for (k, tk) in toks.iter().enumerate().skip(i + 2) {
                                if tk.is_punct("(") {
                                    d += 1;
                                } else if tk.is_punct(")") {
                                    d -= 1;
                                    if d == 0 {
                                        close_paren = Some(k);
                                        break;
                                    }
                                }
                            }
                            close_paren
                                .and_then(|c| toks.get(c + 1))
                                .is_some_and(|t| t.is_punct("{"))
                        }));
                if !ok {
                    continue;
                }
                i + 1
            }
            "const" => {
                let ok = toks
                    .get(i + 1)
                    .is_some_and(|t| t.kind == RustTokKind::Ident && t.text != "_")
                    && toks.get(i + 2).is_some_and(|t| t.is_punct(":"));
                if !ok {
                    continue;
                }
                i + 1
            }
            "static" => {
                if toks.get(i + 1).is_some_and(|t| t.is_ident("mut"))
                    && toks.get(i + 2).is_some_and(|t| t.kind == RustTokKind::Ident)
                    && toks.get(i + 3).is_some_and(|t| t.is_punct(":"))
                {
                    i + 2
                } else if toks.get(i + 1).is_some_and(|t| t.kind == RustTokKind::Ident)
                    && toks.get(i + 2).is_some_and(|t| t.is_punct(":"))
                {
                    i + 1
                } else {
                    continue;
                }
            }
            "type" => {
                let ok = toks.get(i + 1).is_some_and(|t| t.kind == RustTokKind::Ident)
                    && toks.get(i + 2).is_some_and(|t| {
                        t.is_punct("<")
                            || t.is_punct("<<")
                            || t.is_punct("=")
                            || t.is_punct(":")
                            || t.is_punct(";")
                            || t.is_ident("where")
                    });
                if !ok {
                    continue;
                }
                i + 1
            }
            "struct" | "enum" | "union" | "trait" => {
                let ok = toks.get(i + 1).is_some_and(|t| t.kind == RustTokKind::Ident)
                    && toks.get(i + 2).is_some_and(|t| {
                        t.is_punct("<")
                            || t.is_punct("<<")
                            || t.is_punct("{")
                            || t.is_punct("(")
                            || t.is_punct(";")
                            || t.is_punct(":")
                            || t.is_ident("where")
                    });
                if !ok {
                    continue;
                }
                i + 1
            }
            _ => continue,
        };
        let kind: &'static str = match toks[i].text {
            "macro_rules" | "macro" => "macro",
            "fn" => "fn",
            "const" => "const",
            "static" => "static",
            "type" => "type",
            "struct" => "struct",
            "enum" => "enum",
            "union" => "union",
            "trait" => "trait",
            _ => continue,
        };
        let start = rust_item_start(toks, i);
        if !is_item_boundary_before(toks, start) {
            continue;
        }
        let end = skip_single_rust_item(toks, start);
        if end <= start {
            continue;
        }
        let has_body = toks[end - 1].is_punct("}")
            || (end >= start + 2 && toks[end - 1].is_punct(";") && toks[end - 2].is_punct("}"));
        let (owner_types, owner_traits) = match block_stack.last() {
            Some((RustBlockKind::Items, tys, trs)) => (tys.clone(), trs.clone()),
            _ => (Vec::new(), Vec::new()),
        };
        let variants = if kind == "enum" {
            extract_enum_variants(toks, i, end)
        } else {
            Vec::new()
        };
        let vis = extract_item_vis(toks, start, i);
        let val_vis = match kind {
            "fn" | "const" | "static" => Some(vis),
            "struct" => struct_value_binding_vis(toks, name_idx, end, vis),
            _ => None,
        };
        defs.push(RustDef {
            kind,
            name: toks[name_idx].name().to_string(),
            start,
            end,
            vis,
            val_vis,
            has_body,
            owner_types,
            owner_traits,
            variants,
        });
    }
    defs
}

fn is_rust_keyword(s: &str) -> bool {
    matches!(
        s,
        "as" | "async" | "await" | "break" | "const" | "continue" | "crate" | "dyn" | "else"
            | "enum" | "extern" | "false" | "fn" | "for" | "if" | "impl" | "in" | "let"
            | "loop" | "match" | "mod" | "move" | "mut" | "pub" | "ref" | "return" | "self"
            | "Self" | "static" | "struct" | "super" | "trait" | "true" | "type" | "unsafe"
            | "use" | "where" | "while" | "yield" | "try" | "union" | "macro_rules"
    )
}

/// 같은 파일에 선언된 모듈 이름. `inner::helper()` 같은 자격 호출이 같은 파일
/// 헬퍼인지 가리는 데 쓴다. 외부 타입 자격 호출(`String::new`)까지 같은 이름
/// 정의를 끌어오면 이름 충돌 캐스케이드로 추출이 파일 전체로 번진다.
fn index_rust_mod_names(toks: &[RustTok<'_>]) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    for i in 0..toks.len() {
        if toks[i].is_ident("mod")
            && toks.get(i + 1).is_some_and(|t| t.kind == RustTokKind::Ident)
            && toks
                .get(i + 2)
                .is_some_and(|t| t.is_punct("{") || t.is_punct(";"))
        {
            names.insert(toks[i + 1].name().to_string());
        }
    }
    names
}

#[derive(Clone, Debug)]
struct UseAliasTarget {
    qualifier: Option<String>,
    target: String,
    roots: Vec<String>,
    /// 경로가 선행 `::`(`use ::std::...`, `use ::core as ...`)로 시작해 외부 크레이트 루트를 강제하는지 여부.
    leading_colon: bool,
    /// `use` 문 자체의 가시성(`pub use` 재수출 vs 모듈 내부 전용 비공개 `use`).
    vis: RustVis,
    /// 이 별칭을 도입한 `use` 를 둘러싼 중괄호 블록(여는 `{` 토큰 인덱스). 파일 루트는 `usize::MAX`.
    /// Rust `use` 아이템은 선언 위치와 무관하게 블록 전체에 호이스팅되며,
    /// 하위 인라인 `mod` 경계는 `use super::*;` / `use crate::*;` 등 재수입 없이는 넘지 않는다(#1060 B-1a, B-1b).
    scope: usize,
    /// `#[cfg(...)]` / `#[cfg_attr(...)]` 가 붙은 `use` 가 도입한 별칭인지 여부.
    /// cfg 조건이 꺼진 빌드에서는 이 별칭이 존재하지 않으므로 값 바인딩 확정·
    /// plain 후보 억제의 근거로 쓰지 않는다(fail-closed, 과소무효화 0 우선).
    /// 후보 이름 추적 자체는 유지해 cfg 가 켜진 빌드의 피호출 변경도 회전시킨다.
    cfg_gated: bool,
}

#[derive(Clone, Debug)]
struct ScopedGlob {
    scope: usize,
    leading_colon: bool,
    /// 이 `use` 아이템의 가시성. 비공개 글로브는 선언 모듈 밖으로 이름을 재수출하지 않는다(#1125 blk1 회귀).
    vis: RustVis,
    path: Vec<String>,
    /// `#[cfg(...)]` 가 붙은 글로브 `use` 인지 여부. cfg 가 꺼진 빌드에서는
    /// 이 글로브가 들여온 이름이 존재하지 않으므로 확정 근거로 쓰지 않는다.
    cfg_gated: bool,
}

/// 아이템/문장 경계 매크로 호출 1건(#1143 이식). 이름 민감 매크로 불확실성 판정에 쓴다.
#[derive(Clone, Debug)]
struct ItemMacroCall {
    scope: usize,
    macro_name: String,
    arg_idents: Vec<String>,
    /// 호출 인자에 `::*` 또는 `use ... *` 글로브 토큰이 직접 전달됐는지 여부.
    arg_has_glob: bool,
    /// 호출 매크로 자체가 경로 지정(`dep::emit!()`, `::dep::emit!()` 등)인지 여부.
    /// 로컬 `macro_rules!` 요약이 최종 이름만 키로 삼으므로 경로 매크로는 fail-closed로 취급한다.
    macro_is_path_qualified: bool,
    /// 호출 인자 내부에 경로 지정 중첩 매크로(`wrap!(dep::emit!();)` 등)가 있는지 여부.
    arg_has_path_nested_macro: bool,
    /// 호출 인자 내부에 중첩된 매크로 호출 이름 목록(`wrap!(mk_glob!();)` 등).
    arg_nested_macros: Vec<String>,
}

/// 로컬 `macro_rules!` 정의 본문의 이름 민감 판정용 요약(#1143 이식).
#[derive(Default, Clone, Debug)]
struct MacroDefBody {
    idents: std::collections::BTreeSet<String>,
    has_glob: bool,
    has_nested_macro: bool,
}

#[derive(Default)]
struct RustUseIndex {
    /// `use path::item as alias;` 또는 `use path::item;` → 바인딩 이름별 대상 목록.
    aliases: BTreeMap<String, Vec<UseAliasTarget>>,
    /// `use EnumOrMod::*;` → 글롭 대상 이름 집합.
    globs: std::collections::BTreeSet<String>,
    /// 스코프별 글롭 수입 목록 — 예: `mod a { pub use super::*; }`.
    /// 비공개 글로브는 선언 모듈 밖으로 이름을 재수출하지 않고, 선행 `::` 글로브는
    /// 동명 로컬 모듈로 해소하지 않으며, cfg 글로브는 확정 근거가 아니다(#1125, #1135).
    scoped_globs: Vec<ScopedGlob>,
    /// `[pub] extern crate foo [as bar];` 및 아웃오브라인 `[pub] mod foo;` 의 비-값(타입/모듈) 이름공간 바인딩.
    non_value_bindings: Vec<(usize, RustVis, String)>,
    /// 모듈 아이템 위치 또는 블록 문장 경계 매크로 호출이 있는 스코프
    /// (둘러싼 여는 `{` 인덱스, 루트는 `usize::MAX`).
    /// 매크로가 `pub use ...::*;` 글로브 재수출·별칭·정의·하위 모듈을 생성할 수 있어,
    /// 문자 그대로의 `use`만 색인하면 그 스코프 경유 이름 바인딩을 놓친다(INV-06).
    /// 함수 본문 문장 매크로(`mk_use!();`)가 `use crate::deep_h as helper;` 를
    /// 생성하는 형태도 포함한다(#1140 BLK-2).
    /// 해당 스코프를 거치는 이름 해석은 해석 불가 글로브와 같은 fail-closed 후보 확장을 받는다.
    macro_item_scopes: std::collections::BTreeSet<usize>,
    /// 위 매크로 호출 인자 토큰의 식별자 집합(raw 접두사 정규화).
    /// `mk_alias!(crate::deep_h)` 처럼 원본 이름이 인자로만 등장하면 문자 그대로의
    /// 별칭 대상(`$p` 의 `p`)만으로는 후보에 들어가지 않으므로, 후보 확장에 포함한다
    /// (#1140 BLK-1, #1143 `arg_idents` 이식).
    macro_arg_idents: std::collections::BTreeSet<String>,
    /// 이름이 확인된 매크로 호출의 최종 경로 세그먼트.
    /// 형제 매크로 본문 의존성은 실제 호출된 매크로에 한해 상속한다.
    macro_invocations: std::collections::BTreeSet<String>,
    /// 비-표준(또는 가려진 표준) 매크로 호출의 최종 세그먼트 토큰 인덱스 집합(#1140 BLK-N4).
    /// 문장 경계뿐 아니라 식 위치(`let v = crate::eval_deep!();`)와 경로 수식 매크로 호출에서도
    /// 호출 지점 피호출 후보를 매크로 도달 가능 정의로 확장한다.
    non_std_macro_call_toks: std::collections::BTreeSet<usize>,
    /// 상위 모듈(`lib.rs`)에서 `#[macro_use] mod ext;`·`#[macro_use] extern crate ...;`처럼
    /// 본문을 알 수 없는 외부 매크로 스코프가 유입됐는지 여부(#1140 BLK-B).
    has_unbounded_macro_use: bool,
    /// `[pub] extern crate foo [as bar];` 로 extern prelude 에 등록된 이름 집합
    /// (선행 `::name::...` 재결박 판별용, #1143 이식). `extern crate self as name;` 도 포함한다.
    extern_crate_bindings: std::collections::BTreeSet<String>,
    /// `extern crate self as name;` 로 크레이트 루트(`usize::MAX`) extern prelude 에 재결박된 이름과
    /// 전체 선언의 `#[cfg]` 게이트 여부(`false` = 비게이트 선언 존재, `true` = 전부 cfg 게이트, #1143 BLK-1).
    /// 이 이름으로 시작하는 선행 `::` 경로만 `crate` 기준 경로로 리베이스한다. 진짜 외부 crate
    /// 바인딩(`extern crate std;`, `extern crate foo as bar;`)은 리베이스하지 않고 보존한다.
    extern_crate_self_bindings: BTreeMap<String, bool>,
    /// Self 재결박의 선언 스코프·가시성·이름·cfg 게이트 여부. 모듈 스코프 탐색과 글로브 재수출·글로브
    /// 임포트 경로에서 크레이트 루트(`usize::MAX`) 모듈 후보로 해석한다(#1151 BLK-1).
    extern_crate_self_rebindings: Vec<(usize, RustVis, String, bool)>,
    /// 모듈·블록 아이템/문장 경계 매크로 호출 목록(#1143 이식).
    item_macro_calls: Vec<ItemMacroCall>,
    /// 로컬 `macro_rules!` 정의 본문 요약(매크로 이름별 합집합, #1143 이식).
    macro_def_bodies: BTreeMap<String, MacroDefBody>,
}

/// 이름 바인딩을 만들지 않는 표준 식 전용 매크로. 블록 문장 경계에 있어도
/// `macro_item_scopes` 에 기록하지 않아 외부 값 억제 같은 정밀도를 유지한다(#1143 이식).
fn is_std_expr_only_macro(name: &str) -> bool {
    matches!(
        name,
        "println"
            | "eprintln"
            | "print"
            | "eprint"
            | "format"
            | "format_args"
            | "write"
            | "writeln"
            | "vec"
            | "panic"
            | "unreachable"
            | "unimplemented"
            | "todo"
            | "assert"
            | "assert_eq"
            | "assert_ne"
            | "debug_assert"
            | "debug_assert_eq"
            | "debug_assert_ne"
            | "matches"
            | "dbg"
            | "compile_error"
    )
}

/// 로컬 `macro_rules!` 정의가 이름 `item_name` 을 스코프에 도입할 가능성이 있는지
/// 보수적으로 판정한다(#1143 이식). 로컬 정의가 없으면(외부/절차 매크로) `true`,
/// 정의 본문에 `*`(글로브)·중첩 매크로 호출·`item_name` 토큰이 있어도 `true` 다.
/// 인자 내부 중첩 호출인 경우 표준 식 전용 매크로는 이름 바인딩을 만들지 않는다.
fn local_macro_def_may_bind(
    use_index: &RustUseIndex,
    macro_name: &str,
    item_name: &str,
    is_nested_in_arg: bool,
) -> bool {
    match use_index.macro_def_bodies.get(macro_name) {
        None => !(is_nested_in_arg && is_std_expr_only_macro(macro_name)),
        Some(body) => {
            body.has_glob || body.has_nested_macro || body.idents.contains(item_name)
        }
    }
}

/// 아이템/문장 매크로 호출 `mc` 가 이름 `item_name` 을(직접 정의·별칭 또는
/// 글로브 `*` 를 통해) 스코프에 도입할 가능성이 있는지 판정한다(#1143 이식).
fn macro_call_may_bind(use_index: &RustUseIndex, mc: &ItemMacroCall, item_name: &str) -> bool {
    if mc.arg_has_glob
        || mc.macro_is_path_qualified
        || mc.arg_has_path_nested_macro
        || mc.arg_idents.iter().any(|a| a == item_name)
    {
        return true;
    }
    if local_macro_def_may_bind(use_index, &mc.macro_name, item_name, false) {
        return true;
    }
    mc.arg_nested_macros
        .iter()
        .any(|nm| local_macro_def_may_bind(use_index, nm, item_name, true))
}

/// 스코프 `scope` 의 매크로 호출이 이름 `item_name` 을 바인딩할 수 있는지
/// 이름 민감하게 판정한다(#1143 이식). develop 의 스코프 단위 거친 판정
/// (`macro_item_scopes` 존재만으로 전 이름 불확실)은 무관한 매크로가 있는
/// 모듈의 확정 별칭까지 흔들어 음성 대조를 깨므로, 호출별 판정으로 좁힌다.
/// 호출 기록이 없거나 본문을 알 수 없는 외부 매크로 유입이 있으면
/// fail-closed 로 `true` 를 유지한다(과소무효화 0).
fn macro_scope_may_bind(use_index: &RustUseIndex, scope: usize, item_name: &str) -> bool {
    if !use_index.macro_item_scopes.contains(&scope) {
        return false;
    }
    if use_index.has_unbounded_macro_use {
        return true;
    }
    let mut saw_call = false;
    for mc in &use_index.item_macro_calls {
        if mc.scope == scope {
            saw_call = true;
            if macro_call_may_bind(use_index, mc, item_name) {
                return true;
            }
        }
    }
    !saw_call
}

/// 표준 식 전용 매크로 이름이 로컬 매크로에 가려졌을 가능성(#1140 재검증 BLK).
/// 이름만으로 표준 매크로라고 확정할 수 없으면 문장 매크로 기록 제외를 끄고
/// fail-closed로 기록해야 한다(INV-06). 예: `macro_rules! println { () => {
/// use crate::deep_h as helper; }; }` 뒤의 `println!(); helper()`.
struct StdMacroShadow {
    /// 가려지는 표준 매크로 이름. `None`이면 전 이름(`#[macro_use]` 수입).
    name: Option<String>,
    /// 섀도잉이 보이는 둘러싼 블록(여는 `{` 인덱스, 파일 루트는 `usize::MAX`).
    scope: usize,
    /// 섀도잉 도입 토큰 인덱스.
    pos: usize,
    /// `macro_rules!`·`#[macro_use]`처럼 도입 지점 뒤에서만 보이는지 여부.
    /// `use` 별칭 수입은 블록 전체에 호이스팅돼 순서와 무관하다.
    textual: bool,
    /// 크레이트 루트에 정의된 `#[macro_export]` 매크로처럼 루트 내에서는 순서 무관(`textual=false`)이면서
    /// 선언 이후 하위 모듈(`mod sub;`)로의 텍스트 스코프 상속도 함께 가지는지 여부(#1140 BLK-1).
    root_textual_export: bool,
}

struct StdMacroShadowIndex {
    shadows: Vec<StdMacroShadow>,
    /// 여는 `{` 인덱스 -> 부모 블록 인덱스(파일 루트는 `usize::MAX`).
    block_parent: BTreeMap<usize, usize>,
    /// 로컬 `mod std`·`use ... as std` 등으로 가려진 표준 라이브러리 루트 이름.
    /// 이 이름으로 시작하는 경로는 표준 라이브러리라고 확정할 수 없다.
    local_std_roots: std::collections::BTreeSet<String>,
}

/// `use` 문 안에서 토큰 `idx`의 이름이 바인딩 이름인지 여부.
/// `use crate::mk as println;`의 `println`, `use crate::println;`·
/// `use crate::{println, vec};`의 말단 세그먼트가 해당한다.
/// `use crate::println::thing;`의 중간 세그먼트는 바인딩이 아니다.
fn use_bound_name(toks: &[RustTok<'_>], idx: usize) -> bool {
    if idx > 0 && toks[idx - 1].is_ident("as") {
        return true;
    }
    let next_is_end = toks
        .get(idx + 1)
        .is_some_and(|t| t.is_punct(";") || t.is_punct(",") || t.is_punct("}"));
    let prev_is_seg_start = idx > 0
        && (toks[idx - 1].is_punct("::")
            || toks[idx - 1].is_punct("{")
            || toks[idx - 1].is_punct(",")
            || toks[idx - 1].is_ident("use"));
    next_is_end && prev_is_seg_start
}

/// cfg predicate 토큰을 3값 논리(`Some(true)` 명백히 참, `Some(false)` 명백히 거짓,
/// `None` 확정 불가)로 보수 평가한다.
/// - `true` / 빈 `all()` / 모든 인자가 참인 `all(...)` / 하나 이상 참인 `any(...)` -> `Some(true)`
/// - `false` / 빈 `any()` / 모든 인자가 거짓인 `any(...)` / 하나 이상 거짓인 `all(...)` -> `Some(false)`
/// - `not(x)` -> `cfg_pred_eval(x)` 반전(`None`이면 `None` 유지)
/// - `feature = "..."` 등 확정 불가 조건 -> `None` (fail-closed)
fn cfg_pred_eval(toks: &[RustTok<'_>]) -> Option<bool> {
    if toks.len() == 1 && toks[0].is_ident("false") {
        return Some(false);
    }
    if toks.len() == 1 && toks[0].is_ident("true") {
        return Some(true);
    }
    if toks.len() < 3
        || toks[0].kind != RustTokKind::Ident
        || !toks[1].is_punct("(")
        || !toks[toks.len() - 1].is_punct(")")
    {
        return None;
    }
    // `name(...)` 하나가 슬라이스 전체여야 한다(뒤에 다른 토큰이 붙은 형태 배제).
    let mut depth = 0i32;
    let mut balanced_to_end = false;
    for (idx, t) in toks.iter().enumerate().skip(1) {
        if t.is_punct("(") {
            depth += 1;
        } else if t.is_punct(")") {
            depth -= 1;
            if depth == 0 {
                balanced_to_end = idx == toks.len() - 1;
                break;
            }
        }
    }
    if !balanced_to_end {
        return None;
    }
    let inner = &toks[2..toks.len() - 1];
    // 최상위 `,` 로 인자를 나눈다(후행 쉼표 허용).
    let mut args: Vec<&[RustTok<'_>]> = Vec::new();
    let mut pdepth = 0i32;
    let mut seg = 0usize;
    for (idx, t) in inner.iter().enumerate() {
        if t.is_punct("(") || t.is_punct("[") || t.is_punct("{") {
            pdepth += 1;
        } else if t.is_punct(")") || t.is_punct("]") || t.is_punct("}") {
            pdepth = (pdepth - 1).max(0);
        } else if pdepth == 0 && t.is_punct(",") {
            args.push(&inner[seg..idx]);
            seg = idx + 1;
        }
    }
    if seg < inner.len() {
        args.push(&inner[seg..]);
    }
    match toks[0].name() {
        "any" => {
            if args.iter().any(|a| cfg_pred_eval(a) == Some(true)) {
                Some(true)
            } else if args.iter().all(|a| cfg_pred_eval(a) == Some(false)) {
                Some(false)
            } else {
                None
            }
        }
        "all" => {
            if args.iter().any(|a| cfg_pred_eval(a) == Some(false)) {
                Some(false)
            } else if args.iter().all(|a| cfg_pred_eval(a) == Some(true)) {
                Some(true)
            } else {
                None
            }
        }
        "not" if args.len() == 1 => cfg_pred_eval(args[0]).map(|v| !v),
        _ => None,
    }
}

/// 속성 대괄호 안 내용(`#[...]`·`#![...]`의 `[...]` 내부)이 `no_std` 또는
/// `no_implicit_prelude`를 활성화할 수 있는지 보수적으로 판정한다.
/// - 직접 속성(`no_std`, `no_implicit_prelude`, raw identifier `r#...` 포함): 활성.
/// - `cfg_attr(조건, 속성...)`(`r#cfg_attr` 및 중첩 `cfg_attr` 포함): 조건이 명백히 거짓
///   (`any()`, `false`, `not(all())` 등)이면 제외하고, 그 밖의 조건은 각 하위 속성에 대해
///   재귀 판정하여 하나라도 활성이면 활성으로 본다(#1140 BLK-A).
///
/// 문자열 리터럴(`doc = "no_std"`)은 식별자가 아니므로 잡지 않는다.
fn attr_implies_no_prelude(inner: &[RustTok<'_>]) -> bool {
    if inner.is_empty() {
        return false;
    }
    if inner[0].kind == RustTokKind::Ident
        && matches!(inner[0].name(), "no_std" | "no_implicit_prelude")
    {
        return true;
    }
    if !(inner[0].kind == RustTokKind::Ident
        && inner[0].name() == "cfg_attr"
        && inner.get(1).is_some_and(|t| t.is_punct("("))
        && inner.last().is_some_and(|t| t.is_punct(")")))
    {
        return false;
    }
    let mut pdepth = 0i32;
    let mut balanced_to_end = false;
    for (idx, t) in inner.iter().enumerate().skip(1) {
        if t.is_punct("(") {
            pdepth += 1;
        } else if t.is_punct(")") {
            pdepth -= 1;
            if pdepth == 0 {
                balanced_to_end = idx == inner.len() - 1;
                break;
            }
        }
    }
    if !balanced_to_end {
        return false;
    }
    let body = &inner[2..inner.len() - 1];
    let mut depth = 0i32;
    let mut comma = None;
    for (idx, t) in body.iter().enumerate() {
        if t.is_punct("(") || t.is_punct("[") || t.is_punct("{") {
            depth += 1;
        } else if t.is_punct(")") || t.is_punct("]") || t.is_punct("}") {
            depth = (depth - 1).max(0);
        } else if depth == 0 && t.is_punct(",") {
            comma = Some(idx);
            break;
        }
    }
    let Some(comma) = comma else {
        return false;
    };
    if cfg_pred_eval(&body[..comma]) == Some(false) {
        return false;
    }
    let rest = &body[comma + 1..];
    let mut sub_depth = 0i32;
    let mut seg = 0usize;
    for (idx, t) in rest.iter().enumerate() {
        if t.is_punct("(") || t.is_punct("[") || t.is_punct("{") {
            sub_depth += 1;
        } else if t.is_punct(")") || t.is_punct("]") || t.is_punct("}") {
            sub_depth = (sub_depth - 1).max(0);
        } else if sub_depth == 0 && t.is_punct(",") {
            if attr_implies_no_prelude(&rest[seg..idx]) {
                return true;
            }
            seg = idx + 1;
        }
    }
    seg < rest.len() && attr_implies_no_prelude(&rest[seg..])
}

/// 크레이트·모듈·아이템에 붙은 내부(`#![...]`)·외부(`#[...]`) 속성 중
/// `no_std` 또는 `no_implicit_prelude`를 활성화할 수 있는 것이 있는지 보수적으로 본다.
/// `#[no_implicit_prelude] pub mod m`·`#[cfg_attr(not(any()), no_implicit_prelude)] pub mod m`
/// 처럼 프렐류드 부재가 모듈 단위로도 성립하므로 외부 속성까지 확인한다(#1140 BLK-1).
/// 반면 조건이 명백히 거짓인 `#![cfg_attr(any(), no_std)]`은 프렐류드 부재 환경이
/// 아니므로 제외한다(#1140 NB-1). 일반 `std` 프렐류드가 있는 크레이트에서는 비표준
/// 글로브 수입이 표준 프렐류드 매크로와 동명이면 `E0659: ambiguous`로 컴파일 자체가
/// 무효이므로, 글로브 매크로 섀도잉은 프렐류드가 없는 환경에서만 성립한다(INV-06).
/// 속성 하나라도 걸리면 크레이트 전체를 프렐류드 부재 후보로 보는 과잉무효화 방향의
/// 보수적 판정이다.
fn has_no_prelude_env_attr(toks: &[RustTok<'_>]) -> bool {
    let mut i = 0usize;
    while i + 1 < toks.len() {
        if toks[i].is_punct("#") {
            let open = if toks.get(i + 1).is_some_and(|t| t.is_punct("!")) {
                i + 2
            } else {
                i + 1
            };
            if toks.get(open).is_some_and(|t| t.is_punct("[")) {
                let mut depth = 0i32;
                let mut close = None;
                let mut k = open;
                while k < toks.len() {
                    if toks[k].is_punct("[") {
                        depth += 1;
                    } else if toks[k].is_punct("]") {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(k);
                            break;
                        }
                    }
                    k += 1;
                }
                if let Some(close) = close {
                    if attr_implies_no_prelude(&toks[open + 1..close]) {
                        return true;
                    }
                    i = close + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    false
}

#[derive(Clone, Debug, Default)]
struct SiblingMacroDeps {
    identifiers: std::collections::BTreeSet<String>,
    invocations: std::collections::BTreeSet<String>,
}

#[derive(Clone, Debug, Default)]
struct ParentCrateEnv {
    /// 상위 크레이트 루트(`lib.rs` 등)에서 `#![no_std]`, `#![no_implicit_prelude]`,
    /// 또는 하위 모듈 선언의 `#[no_implicit_prelude]`가 활성일 수 있는지 여부.
    no_prelude_env: bool,
    /// 상위 모듈(`lib.rs`)에서 `mod <submod>;` 선언 이전의 조상 블록에서 유입된
    /// 텍스트 스코프 매크로 섀도잉(`macro_rules! println`, `#[macro_use] mod ...` 등).
    textual_shadows: Vec<Option<String>>,
    /// 상위 모듈의 가시 텍스트 매크로 정의 본문이 참조할 수 있는 식별자 집합.
    parent_macro_idents: std::collections::BTreeSet<String>,
    /// 전달된 형제 소스에 정의된 매크로별 본문 의존성. 직접 진입은 아래 가시 집합으로 제한한다.
    sibling_macro_deps: BTreeMap<String, SiblingMacroDeps>,
    /// 하위 모듈이 직접 호출할 수 있는 exported 또는 `macro_use` 형제 매크로 이름.
    sibling_macro_entry_points: std::collections::BTreeSet<String>,
    /// 형제 파일의 매크로 별칭 이름에서 매크로 원래 이름으로 가는 보수적 간선.
    sibling_macro_aliases: BTreeMap<String, std::collections::BTreeSet<String>>,
    /// 상위 모듈에 `#[macro_use] mod ext;`·`#[macro_use] extern crate ...;` 등 본문 미확정
    /// 매크로 수입이 있는지 여부.
    has_unbounded_macro_use: bool,
    /// 상위 크레이트 루트(`lib.rs`)에서 가려진 표준 라이브러리 루트 이름 집합.
    local_std_roots: std::collections::BTreeSet<String>,
}

fn is_ancestor_block_scope(
    block_parent: &BTreeMap<usize, usize>,
    child_scope: usize,
    anc_scope: usize,
) -> bool {
    let mut cur = child_scope;
    loop {
        if cur == anc_scope {
            return true;
        }
        if cur == usize::MAX {
            return false;
        }
        cur = block_parent.get(&cur).copied().unwrap_or(usize::MAX);
    }
}

fn validate_rust_delimiter_balance(toks: &[RustTok<'_>], label: &str) -> Result<(), String> {
    let mut stack: Vec<&'static str> = Vec::new();
    for t in toks {
        if t.kind != RustTokKind::Punct {
            continue;
        }
        match t.text {
            "(" => stack.push(")"),
            "[" => stack.push("]"),
            "{" => stack.push("}"),
            ")" | "]" | "}" => {
                if stack.pop() != Some(t.text) {
                    return Err(format!(
                        "{label} 구분자 `{}` 불균형 (fail-closed)",
                        t.text
                    ));
                }
            }
            _ => {}
        }
    }
    if let Some(expected) = stack.last() {
        return Err(format!(
            "{label} 닫히지 않은 구분자(기대: `{expected}`) 불균형 (fail-closed)"
        ));
    }
    Ok(())
}

/// 최상위 메타 속성이 `cfg`/`cfg_attr`로 아이템을 제거하는지, 또는 `path` 등으로 파일 경로를
/// 우회하는지 보수적으로 판정한다(#1140 BLK-B B2 / BLK-3).
/// 알 수 없는 조건이나 `#[path = ...]`/`#[cfg_eval]` 우회는 `None`으로 남겨 호출자가 fail-closed 하게 한다.
fn cfg_meta_item_active(inner: &[RustTok<'_>]) -> Option<bool> {
    let mut p = 0usize;
    if inner.get(p).is_some_and(|t| t.is_punct("::")) {
        p += 1;
    }
    let Some(first_ident) = inner.get(p).filter(|t| t.kind == RustTokKind::Ident) else {
        return None;
    };
    let mut kind = first_ident.name();
    p += 1;
    while inner.get(p).is_some_and(|t| t.is_punct("::")) {
        let Some(seg) = inner.get(p + 1).filter(|t| t.kind == RustTokKind::Ident) else {
            return None;
        };
        kind = seg.name();
        p += 2;
    }
    if matches!(kind, "path" | "cfg_eval") {
        return None;
    }
    if !matches!(kind, "cfg" | "cfg_attr") {
        return Some(true);
    }
    let tail = &inner[p..];
    if tail.len() < 2
        || !tail[0].is_punct("(")
        || !tail.last().is_some_and(|t| t.is_punct(")"))
    {
        return None;
    }
    let mut depth = 0i32;
    let mut close = None;
    for (idx, tok) in tail.iter().enumerate() {
        if tok.is_punct("(") {
            depth += 1;
        } else if tok.is_punct(")") {
            depth -= 1;
            if depth == 0 {
                close = Some(idx);
                break;
            }
        }
    }
    if close != Some(tail.len() - 1) {
        return None;
    }
    let body = &tail[1..tail.len() - 1];
    if kind == "cfg" {
        return cfg_pred_eval(body);
    }

    let args = split_cfg_meta_args(body)?;
    if args.len() < 2 || args[0].is_empty() {
        return None;
    }
    let predicate = cfg_pred_eval(args[0]);
    let mut nested_active = Some(true);
    for attr in &args[1..] {
        match cfg_meta_item_active(attr) {
            Some(false) => nested_active = Some(false),
            Some(true) => {}
            None if nested_active != Some(false) => nested_active = None,
            None => {}
        }
    }
    match predicate {
        Some(false) => Some(true),
        Some(true) => nested_active,
        None if nested_active == Some(true) => Some(true),
        None => None,
    }
}

/// cfg_attr 안의 최상위 쉼표로 메타 속성 인자를 분리한다.
fn split_cfg_meta_args<'a, 'src>(
    toks: &'a [RustTok<'src>],
) -> Option<Vec<&'a [RustTok<'src>]>> {
    let mut stack: Vec<&str> = Vec::new();
    let mut args = Vec::new();
    let mut start = 0usize;
    for (idx, tok) in toks.iter().enumerate() {
        match tok.text {
            "(" => stack.push(")"),
            "[" => stack.push("]"),
            "{" => stack.push("}"),
            ")" | "]" | "}" => {
                if stack.pop() != Some(tok.text) {
                    return None;
                }
            }
            "," if stack.is_empty() => {
                args.push(&toks[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return None;
    }
    if start < toks.len() {
        args.push(&toks[start..]);
    }
    Some(args)
}

/// 모듈 아이템에 붙은 연속 외부 속성을 평가한다. 가시성 `pub`/`pub(...)`은 건너뛴다.
fn item_cfg_activation(toks: &[RustTok<'_>], item_idx: usize) -> Option<bool> {
    let mut j = item_idx;
    if j >= 1 && toks[j - 1].is_punct(")") {
        let mut depth = 0i32;
        let mut k = j;
        while k > 0 {
            k -= 1;
            if toks[k].is_punct(")") {
                depth += 1;
            } else if toks[k].is_punct("(") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if k >= 1 && toks[k - 1].is_ident("pub") {
            j = k - 1;
        }
    } else if j >= 1 && toks[j - 1].is_ident("pub") {
        j -= 1;
    }

    let mut combined = Some(true);
    while j >= 1 && toks[j - 1].is_punct("]") {
        let close = j - 1;
        let mut depth = 0i32;
        let mut open = None;
        for k in (0..=close).rev() {
            if toks[k].is_punct("]") {
                depth += 1;
            } else if toks[k].is_punct("[") {
                depth -= 1;
                if depth == 0 {
                    open = Some(k);
                    break;
                }
            }
        }
        let Some(open) = open else {
            return None;
        };
        let attr_start = if open >= 1 && toks[open - 1].is_punct("#") {
            Some((open - 1, false))
        } else if open >= 2 && toks[open - 1].is_punct("!") && toks[open - 2].is_punct("#") {
            Some((open - 2, true))
        } else {
            None
        };
        let Some((next_j, is_inner)) = attr_start else {
            break;
        };
        if !is_inner {
            match cfg_meta_item_active(&toks[open + 1..close]) {
                Some(false) => combined = Some(false),
                Some(true) => {}
                None if combined != Some(false) => combined = None,
                None => {}
            }
        }
        j = next_j;
    }
    combined
}

fn item_has_named_attribute(toks: &[RustTok<'_>], item_idx: usize, name: &str) -> bool {
    let mut j = item_idx;
    if j >= 1 && toks[j - 1].is_punct(")") {
        let mut depth = 0i32;
        let mut k = j;
        while k > 0 {
            k -= 1;
            if toks[k].is_punct(")") {
                depth += 1;
            } else if toks[k].is_punct("(") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if k >= 1 && toks[k - 1].is_ident("pub") {
            j = k - 1;
        }
    } else if j >= 1 && toks[j - 1].is_ident("pub") {
        j -= 1;
    }
    while j >= 1 && toks[j - 1].is_punct("]") {
        let mut depth = 0i32;
        let mut k = j;
        while k > 0 {
            k -= 1;
            if toks[k].is_punct("]") {
                depth += 1;
            } else if toks[k].is_punct("[") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if k == 0 || !toks[k - 1].is_punct("#") {
            break;
        }
        if toks[(k + 1)..(j - 1)]
            .iter()
            .any(|t| t.kind == RustTokKind::Ident && t.name() == name)
        {
            return true;
        }
        j = k - 1;
    }
    false
}

fn is_macro_token_tree_open_brace(toks: &[RustTok<'_>], open_idx: usize) -> bool {
    if open_idx >= 3
        && toks[open_idx - 3].is_ident("macro_rules")
        && toks[open_idx - 2].is_punct("!")
        && toks[open_idx - 1].kind == RustTokKind::Ident
    {
        return true;
    }
    if open_idx >= 2
        && toks[open_idx - 2].is_ident("macro")
        && toks[open_idx - 1].kind == RustTokKind::Ident
    {
        return true;
    }
    if open_idx >= 1 && toks[open_idx - 1].is_punct(")") {
        let mut depth = 0i32;
        let mut k = open_idx;
        while k > 0 {
            k -= 1;
            if toks[k].is_punct(")") {
                depth += 1;
            } else if toks[k].is_punct("(") {
                depth -= 1;
                if depth == 0 {
                    if k >= 2
                        && toks[k - 2].is_ident("macro")
                        && toks[k - 1].kind == RustTokKind::Ident
                    {
                        return true;
                    }
                    break;
                }
            }
        }
    }
    open_idx >= 2
        && toks[open_idx - 1].is_punct("!")
        && toks[open_idx - 2].kind == RustTokKind::Ident
        && !is_rust_keyword(toks[open_idx - 2].text)
}

fn has_active_out_of_line_mod_decl(toks: &[RustTok<'_>]) -> bool {
    let mut macro_tree_stack: Vec<bool> = Vec::new();
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for (i, tok) in toks.iter().enumerate() {
        if tok.is_punct("{") {
            let prev_in_macro = macro_tree_stack.last().copied().unwrap_or(false);
            let in_macro = prev_in_macro
                || (paren_depth == 0
                    && bracket_depth == 0
                    && is_macro_token_tree_open_brace(toks, i));
            macro_tree_stack.push(in_macro);
        } else if tok.is_punct("}") {
            macro_tree_stack.pop();
        } else if tok.is_punct("(") {
            paren_depth += 1;
        } else if tok.is_punct(")") {
            paren_depth = paren_depth.saturating_sub(1);
        } else if tok.is_punct("[") {
            bracket_depth += 1;
        } else if tok.is_punct("]") {
            bracket_depth = bracket_depth.saturating_sub(1);
        } else if tok.is_ident("mod")
            && paren_depth == 0
            && bracket_depth == 0
            && !macro_tree_stack.last().copied().unwrap_or(false)
            && toks.get(i + 1).is_some_and(|t| t.kind == RustTokKind::Ident)
            && toks.get(i + 2).is_some_and(|t| t.is_punct(";"))
            && item_cfg_activation(toks, i) != Some(false)
        {
            return true;
        }
    }
    false
}

fn is_root_item_scope(toks: &[RustTok<'_>], item_idx: usize) -> bool {
    let mut brace_depth = 0usize;
    for tok in toks.iter().take(item_idx) {
        if tok.is_punct("{") {
            brace_depth += 1;
        } else if tok.is_punct("}") {
            brace_depth = brace_depth.saturating_sub(1);
        }
    }
    brace_depth == 0
}

fn macro_rule_body_dependencies(toks: &[RustTok<'_>], def: &RustDef) -> SiblingMacroDeps {
    let mut deps = SiblingMacroDeps::default();
    let Some(macro_idx) = (def.start..def.end.min(toks.len()))
        .find(|&i| toks[i].is_ident("macro_rules") || toks[i].is_ident("macro"))
    else {
        return deps;
    };
    let Some(open_idx) = (macro_idx + 1..def.end.min(toks.len())).find(|&i| {
        toks[i].is_punct("{") || toks[i].is_punct("(") || toks[i].is_punct("[")
    }) else {
        return deps;
    };
    let outer_close = if toks[open_idx].is_punct("{") {
        "}"
    } else if toks[open_idx].is_punct("(") {
        ")"
    } else {
        "]"
    };
    let mut outer_depth: Vec<&str> = Vec::new();
    let mut saw_rule_arrow = false;
    let mut i = open_idx + 1;
    while i < def.end.min(toks.len()) {
        if outer_depth.is_empty() && toks[i].is_punct(outer_close) {
            break;
        }
        if outer_depth.is_empty() && toks[i].is_punct("=>") {
            saw_rule_arrow = true;
            let mut j = i + 1;
            let mut rhs_depth: Vec<&str> = Vec::new();
            while j < def.end.min(toks.len()) {
                if rhs_depth.is_empty()
                    && (toks[j].is_punct(";")
                        || toks[j].is_punct(",")
                        || toks[j].is_punct(outer_close))
                {
                    break;
                }
                if toks[j].kind == RustTokKind::Ident
                    && !is_rust_keyword(toks[j].text)
                    && toks[j].text != "_"
                    && !j
                        .checked_sub(1)
                        .is_some_and(|p| toks[p].is_punct("$"))
                    && !toks.get(j + 1).is_some_and(|t| t.is_punct("!"))
                {
                    deps.identifiers.insert(toks[j].name().to_string());
                }
                if toks[j].is_punct("!")
                    && j > i + 1
                    && toks[j - 1].kind == RustTokKind::Ident
                    && !j
                        .checked_sub(2)
                        .is_some_and(|p| toks[p].is_punct("$"))
                {
                    deps.invocations.insert(toks[j - 1].name().to_string());
                }
                if toks[j].is_punct("{") {
                    rhs_depth.push("}");
                } else if toks[j].is_punct("(") {
                    rhs_depth.push(")");
                } else if toks[j].is_punct("[") {
                    rhs_depth.push("]");
                } else if rhs_depth.last().is_some_and(|close| toks[j].is_punct(close)) {
                    rhs_depth.pop();
                }
                j += 1;
            }
            i = j;
            continue;
        }
        if toks[i].is_punct("{") {
            outer_depth.push("}");
        } else if toks[i].is_punct("(") {
            outer_depth.push(")");
        } else if toks[i].is_punct("[") {
            outer_depth.push("]");
        } else if outer_depth.last().is_some_and(|close| toks[i].is_punct(close)) {
            outer_depth.pop();
        }
        i += 1;
    }
    // `macro m($x:ident) { ... }` (decl_macro 2.0 단일 본문 형태) 폴백: 최상위 `=>` 가 없으면 본문 전체를 스캔한다.
    if !saw_rule_arrow && toks[macro_idx].is_ident("macro") && toks[open_idx].is_punct("{") {
        let mut d: Vec<&str> = Vec::new();
        let mut j = open_idx + 1;
        while j < def.end.min(toks.len()) {
            if d.is_empty() && toks[j].is_punct("}") {
                break;
            }
            if toks[j].kind == RustTokKind::Ident
                && !is_rust_keyword(toks[j].text)
                && toks[j].text != "_"
                && !j.checked_sub(1).is_some_and(|p| toks[p].is_punct("$"))
                && !toks.get(j + 1).is_some_and(|t| t.is_punct("!"))
            {
                deps.identifiers.insert(toks[j].name().to_string());
            }
            if toks[j].is_punct("!")
                && j > open_idx + 1
                && toks[j - 1].kind == RustTokKind::Ident
                && !j.checked_sub(2).is_some_and(|p| toks[p].is_punct("$"))
            {
                deps.invocations.insert(toks[j - 1].name().to_string());
            }
            if toks[j].is_punct("{") {
                d.push("}");
            } else if toks[j].is_punct("(") {
                d.push(")");
            } else if toks[j].is_punct("[") {
                d.push("]");
            } else if d.last().is_some_and(|close| toks[j].is_punct(close)) {
                d.pop();
            }
            j += 1;
        }
    }
    deps
}

fn extract_parent_crate_env(
    parent_src: &str,
    submod_name: &str,
    known_siblings: &[(&str, &str)],
) -> Result<ParentCrateEnv, String> {
    if submod_name.trim().is_empty() {
        return Err("상위 모듈의 대상 하위 모듈 이름이 비어 있습니다 (fail-closed)".to_string());
    }
    let raw_toks = tokenize_rust(parent_src)
        .map_err(|m| format!("상위 모듈 Rust 토큰화 실패: {m}"))?;
    validate_rust_delimiter_balance(&raw_toks, "상위 모듈")?;
    let toks = strip_cfg_test_items(&raw_toks);
    validate_rust_delimiter_balance(&toks, "상위 모듈(cfg(test) 제거 후)")?;
    {
        let mut brace_d = 0usize;
        let mut paren_d = 0usize;
        let mut bracket_d = 0usize;
        let mut crate_active = Some(true);
        let mut idx = 0usize;
        while idx < toks.len() {
            let tk = &toks[idx];
            if brace_d == 0
                && paren_d == 0
                && bracket_d == 0
                && tk.is_punct("#")
                && toks.get(idx + 1).is_some_and(|n| n.is_punct("!"))
                && toks.get(idx + 2).is_some_and(|n| n.is_punct("["))
            {
                let open = idx + 2;
                let mut d = 0i32;
                let mut close = None;
                for (k, inner_tk) in toks.iter().enumerate().skip(open) {
                    if inner_tk.is_punct("[") {
                        d += 1;
                    } else if inner_tk.is_punct("]") {
                        d -= 1;
                        if d == 0 {
                            close = Some(k);
                            break;
                        }
                    }
                }
                let Some(close) = close else {
                    return Err("상위 모듈 내부 속성 `#![...]` 구분자 불균형 (fail-closed)".to_string());
                };
                match cfg_meta_item_active(&toks[open + 1..close]) {
                    Some(false) => crate_active = Some(false),
                    Some(true) => {}
                    None if crate_active != Some(false) => crate_active = None,
                    None => {}
                }
                idx = close + 1;
                continue;
            }
            if tk.is_punct("{") {
                brace_d += 1;
            } else if tk.is_punct("}") {
                brace_d = brace_d.saturating_sub(1);
            } else if tk.is_punct("(") {
                paren_d += 1;
            } else if tk.is_punct(")") {
                paren_d = paren_d.saturating_sub(1);
            } else if tk.is_punct("[") {
                bracket_d += 1;
            } else if tk.is_punct("]") {
                bracket_d = bracket_d.saturating_sub(1);
            }
            idx += 1;
        }
        if crate_active != Some(true) {
            return Err(format!(
                "상위 모듈의 크레이트 수준 `#![cfg]`/`#![cfg_attr]` 활성 상태를 확정할 수 없거나 비활성입니다 (fail-closed: {submod_name})"
            ));
        }
    }
    let no_prelude_env = has_no_prelude_env_attr(&toks);
    let parent_idx = index_std_macro_shadows_with_env(&toks, &ParentCrateEnv::default());
    let mut submod_sites: Vec<(usize, usize)> = Vec::new();
    let mut out_of_line_mod_sites: Vec<(usize, usize, String)> = Vec::new();
    let mut macro_tree_stack: Vec<bool> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for (i, t) in toks.iter().enumerate() {
        if t.is_punct("{") {
            let prev_in_macro = macro_tree_stack.last().copied().unwrap_or(false);
            let in_macro = prev_in_macro
                || (paren_depth == 0
                    && bracket_depth == 0
                    && is_macro_token_tree_open_brace(&toks, i));
            macro_tree_stack.push(in_macro);
            stack.push(i);
        } else if t.is_punct("}") {
            macro_tree_stack.pop();
            stack.pop();
        } else if t.is_punct("(") {
            paren_depth += 1;
        } else if t.is_punct(")") {
            paren_depth = paren_depth.saturating_sub(1);
        } else if t.is_punct("[") {
            bracket_depth += 1;
        } else if t.is_punct("]") {
            bracket_depth = bracket_depth.saturating_sub(1);
        } else if stack.is_empty()
            && paren_depth == 0
            && bracket_depth == 0
            && t.is_ident("mod")
            && toks
                .get(i + 1)
                .is_some_and(|n| n.kind == RustTokKind::Ident && n.name() == submod_name)
            && toks.get(i + 2).is_some_and(|p| p.is_punct(";"))
        {
            match item_cfg_activation(&toks, i) {
                Some(true) => submod_sites.push((i, usize::MAX)),
                Some(false) => {}
                None => {
                    return Err(format!(
                        "상위 모듈의 `mod {submod_name};` 선언 cfg 활성 상태를 판정할 수 없습니다 (fail-closed)"
                    ));
                }
            }
        } else if !macro_tree_stack.last().copied().unwrap_or(false)
            && paren_depth == 0
            && bracket_depth == 0
            && t.is_ident("mod")
            && toks
                .get(i + 1)
                .is_some_and(|n| n.kind == RustTokKind::Ident)
            && toks.get(i + 2).is_some_and(|p| p.is_punct(";"))
        {
            let mname = toks[i + 1].name();
            if stack.is_empty() && mname == submod_name {
                continue;
            }
            if item_cfg_activation(&toks, i) != Some(false) {
                let mscope = stack.last().copied().unwrap_or(usize::MAX);
                out_of_line_mod_sites.push((i, mscope, mname.to_string()));
            }
        }
    }
    if submod_sites.is_empty() {
        return Err(format!(
            "상위 모듈에서 `mod {submod_name};` 선언을 찾지 못했습니다 (fail-closed)"
        ));
    }
    let mut textual_shadows: Vec<Option<String>> = Vec::new();
    let mut has_unbounded_macro_use = false;
    for s in &parent_idx.shadows {
        if !s.textual && !s.root_textual_export {
            continue;
        }
        let visible_to_submod = submod_sites.iter().any(|&(mod_pos, mod_scope)| {
            s.pos < mod_pos && is_ancestor_block_scope(&parent_idx.block_parent, mod_scope, s.scope)
        });
        if visible_to_submod {
            if s.name.is_none() {
                has_unbounded_macro_use = true;
            }
            if !textual_shadows.contains(&s.name) {
                textual_shadows.push(s.name.clone());
            }
        }
    }
    let parent_uses = index_rust_uses_with_env(&toks, &ParentCrateEnv::default());
    let mut parent_macro_idents: std::collections::BTreeSet<String> =
        parent_uses.macro_arg_idents;
    let mut sibling_macro_deps: BTreeMap<String, SiblingMacroDeps> = BTreeMap::new();
    let mut sibling_macro_entry_points = std::collections::BTreeSet::new();
    let mut sibling_macro_aliases: BTreeMap<String, std::collections::BTreeSet<String>> =
        BTreeMap::new();
    for (alias, targets) in &parent_uses.aliases {
        for target in targets {
            let entry = sibling_macro_aliases.entry(alias.clone()).or_default();
            entry.insert(target.target.clone());
            if let Some(name) = target.roots.last() {
                if name != "self" {
                    entry.insert(name.clone());
                }
            }
        }
    }
    for d in index_rust_defs(&toks) {
        if d.kind == "macro" {
            for t in &toks[d.start..d.end.min(toks.len())] {
                if t.kind == RustTokKind::Ident
                    && !is_rust_keyword(t.text)
                    && t.text != "_"
                {
                    parent_macro_idents.insert(t.name().to_string());
                }
            }
            let deps = macro_rule_body_dependencies(&toks, &d);
            let entry = sibling_macro_deps.entry(d.name.clone()).or_default();
            entry.identifiers.extend(deps.identifiers);
            entry.invocations.extend(deps.invocations);
            sibling_macro_entry_points.insert(d.name.clone());
        }
    }
    // #1140 BLK-N1: 상위 `lib.rs` 의 루트/인라인 모듈 스코프 매크로 호출(`include!("macros.rs")` 등)은
    // 외부 파일에서 임의의 텍스트 매크로 또는 `#[macro_export]` 매크로를 주입할 수 있으므로
    // `has_unbounded_macro_use` 와 와일드카드 텍스트 섀도잉(`None`)을 모두 켜서 fail-closed 로 닫는다.
    let parent_has_mod_macro_call = parent_uses.macro_item_scopes.contains(&usize::MAX)
        || parent_uses
            .macro_item_scopes
            .iter()
            .any(|&sc| sc != usize::MAX && inline_mod_open_brace_name(&toks, sc).is_some());
    if parent_has_mod_macro_call {
        has_unbounded_macro_use = true;
        if !textual_shadows.contains(&None) {
            textual_shadows.push(None);
        }
    }
    // #1140 BLK-N1: 상위 `lib.rs` 밖 파일(`mod mac;` 의 `mac.rs`, `inner/mac.rs`, 또는 `KlawPackSources` 형제 모듈)에
    // 정의된 `#[macro_export]` / `#![macro_use]` 매크로를 반영한다.
    // - 소스가 함께 전달된 형제 루트 모듈(`known_siblings`, 예: `conv`/`pickle`/`pyjson`)은 토큰화·균형 검증 후
    //   `#[macro_export]` 매크로별 본문 의존성을 보관하고 실제 호출된 매크로만 후보에 반영한다.
    // - 알려진 형제 안의 아웃오브라인 `mod` 파일은 이 입력에 포함되지 않으므로 모듈이 활성 상태면
    //   `has_unbounded_macro_use` 로 fail-closed 처리하고, 선행 루트 모듈이면 텍스트 섀도잉도 와일드카드로 닫는다.
    // - 소스가 전달되지 않은 미등록 아웃오브라인 모듈(`mod mac;` 또는 인라인 모듈 안의 `mod mac;`)은
    //   본문을 알 수 없는 `#[macro_export]` 매크로를 정의할 수 있으므로 `has_unbounded_macro_use = true` 로
    //   닫고, `mod <submod>;` 보다 앞에 놓인 루트 `mod mac;` 는 내부 `#![macro_use]` 도 가질 수 있으므로
    //   텍스트 섀도잉(`None`)까지 함께 켠다(후행 미등록 `mod ext;` 는 Rust 규칙상 선행 모듈의 텍스트 스코프에는
    //   노출되지 않으므로 텍스트 섀도잉은 켜지 않는다).
    for (mpos, mscope, mname) in &out_of_line_mod_sites {
        let precedes_submod = submod_sites
            .iter()
            .any(|&(sub_pos, _)| *mpos < sub_pos);
        let known_src = if *mscope == usize::MAX {
            known_siblings
                .iter()
                .find(|&&(kname, _)| kname == mname.as_str())
                .map(|&(_, src)| src)
        } else {
            None
        };
        if let Some(sib_src) = known_src {
            let sib_raw = tokenize_rust(sib_src)
                .map_err(|m| format!("형제 모듈 `{mname}` Rust 토큰화 실패: {m}"))?;
            validate_rust_delimiter_balance(&sib_raw, &format!("형제 모듈 `{mname}`"))?;
            let sib_toks = strip_cfg_test_items(&sib_raw);
            validate_rust_delimiter_balance(
                &sib_toks,
                &format!("형제 모듈 `{mname}`(cfg(test) 제거 후)"),
            )?;
            let sib_idx = index_std_macro_shadows_with_env(&sib_toks, &ParentCrateEnv::default());
            let sib_uses = index_rust_uses_with_env(&sib_toks, &ParentCrateEnv::default());
            let sib_has_root_inner_macro_use = sib_idx
                .shadows
                .iter()
                .any(|s| s.textual && s.scope == usize::MAX && s.name.is_none());
            let sibling_textual_macros_visible =
                item_has_named_attribute(&toks, *mpos, "macro_use") || sib_has_root_inner_macro_use;
            let sib_has_pub_glob = sib_uses
                .scoped_globs
                .iter()
                .any(|g| g.vis != RustVis::Private);
            let mut pub_reexported_names = std::collections::BTreeSet::new();
            for (alias, targets) in &sib_uses.aliases {
                for target in targets {
                    let entry = sibling_macro_aliases.entry(alias.clone()).or_default();
                    entry.insert(target.target.clone());
                    if let Some(name) = target.roots.last() {
                        if name != "self" {
                            entry.insert(name.clone());
                        }
                    }
                    if target.vis != RustVis::Private {
                        pub_reexported_names.insert(alias.clone());
                        pub_reexported_names.insert(target.target.clone());
                        if let Some(name) = target.roots.last() {
                            if name != "self" {
                                pub_reexported_names.insert(name.clone());
                            }
                        }
                    }
                }
            }
            sibling_macro_entry_points.extend(pub_reexported_names.iter().cloned());
            parent_macro_idents.extend(sib_uses.macro_arg_idents.iter().cloned());
            for d in index_rust_defs(&sib_toks) {
                let macro_idx = (d.start..d.end.min(sib_toks.len()))
                    .find(|&i| sib_toks[i].is_ident("macro_rules") || sib_toks[i].is_ident("macro"));
                let is_exported = macro_idx
                    .is_some_and(|i| item_has_named_attribute(&sib_toks, i, "macro_export"));
                let is_textual = sibling_textual_macros_visible
                    && (macro_idx.is_some_and(|i| is_root_item_scope(&sib_toks, i))
                        || sib_idx
                            .shadows
                            .iter()
                            .any(|s| s.textual && s.name.as_deref() == Some(d.name.as_str())));
                let is_module_scoped_visible = d.vis != RustVis::Private
                    || sib_has_pub_glob
                    || pub_reexported_names.contains(&d.name);
                if d.kind == "macro" {
                    let deps = macro_rule_body_dependencies(&sib_toks, &d);
                    let entry = sibling_macro_deps.entry(d.name.clone()).or_default();
                    entry.identifiers.extend(deps.identifiers);
                    entry.invocations.extend(deps.invocations);
                    if is_exported || is_textual || is_module_scoped_visible {
                        sibling_macro_entry_points.insert(d.name.clone());
                    }
                }
            }
            if has_active_out_of_line_mod_decl(&sib_toks) {
                has_unbounded_macro_use = true;
                if precedes_submod && !textual_shadows.contains(&None) {
                    textual_shadows.push(None);
                }
            }
            let sib_has_mod_macro_call = sib_uses.macro_item_scopes.contains(&usize::MAX)
                || sib_uses.macro_item_scopes.iter().any(|&sc| {
                    sc != usize::MAX && inline_mod_open_brace_name(&sib_toks, sc).is_some()
                });
            if sib_has_mod_macro_call {
                has_unbounded_macro_use = true;
            }
            if precedes_submod && (sib_has_root_inner_macro_use || sib_has_mod_macro_call) {
                has_unbounded_macro_use = true;
                if !textual_shadows.contains(&None) {
                    textual_shadows.push(None);
                }
            }
        } else {
            has_unbounded_macro_use = true;
            if precedes_submod && !textual_shadows.contains(&None) {
                textual_shadows.push(None);
            }
        }
    }
    Ok(ParentCrateEnv {
        no_prelude_env,
        textual_shadows,
        parent_macro_idents,
        sibling_macro_deps,
        sibling_macro_entry_points,
        sibling_macro_aliases,
        has_unbounded_macro_use,
        local_std_roots: parent_idx.local_std_roots,
    })
}

fn index_std_macro_shadows_with_env(
    toks: &[RustTok<'_>],
    parent_env: &ParentCrateEnv,
) -> StdMacroShadowIndex {
    let mut out = StdMacroShadowIndex {
        shadows: Vec::new(),
        block_parent: BTreeMap::new(),
        local_std_roots: parent_env.local_std_roots.clone(),
    };
    for inherited_name in &parent_env.textual_shadows {
        out.shadows.push(StdMacroShadow {
            name: inherited_name.clone(),
            scope: usize::MAX,
            pos: 0,
            textual: false,
            root_textual_export: false,
        });
    }
    let no_std_env = parent_env.no_prelude_env || has_no_prelude_env_attr(toks);
    let mut stack: Vec<usize> = Vec::new();
    // `use std::println;` 후보 섀도잉. 로컬 `mod std`·`use ... as std`가
    // 파일 어디에든 있으면(도입 순서 무관) 그 수입은 표준 라이브러리가 아니라
    // 로컬 모듈의 매크로일 수 있으므로, 전체 스캔 뒤 로컬 루트 집합으로 확정한다.
    // #[cfg(any())] 는 항상 거짓이므로 mod std 등의 정밀도 오탐 억제에 사용한다.
    // (일반 is_cfg_test_pred 에 넣으면 #[cfg(any())] 를 조건부 cfg 대역으로 쓰는
    //  #1135 테스트 스니펫 자체가 제거되므로 로컬 루트/차폐 판정에만 국소화한다.)
    let item_has_cfg_empty_any = |item_idx: usize| -> bool {
        let mut j = item_idx;
        if j >= 1 && toks[j - 1].is_punct(")") {
            let mut depth = 0i32;
            let mut k = j;
            while k > 0 {
                k -= 1;
                if toks[k].is_punct(")") {
                    depth += 1;
                } else if toks[k].is_punct("(") {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            if k >= 1 && toks[k - 1].is_ident("pub") {
                j = k - 1;
            }
        } else if j >= 1 && toks[j - 1].is_ident("pub") {
            j -= 1;
        }
        while j >= 1 && toks[j - 1].is_punct("]") {
            let mut depth = 0i32;
            let mut k = j;
            while k > 0 {
                k -= 1;
                if toks[k].is_punct("]") {
                    depth += 1;
                } else if toks[k].is_punct("[") {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            if k == 0 || !toks[k - 1].is_punct("#") {
                break;
            }
            let inner = &toks[(k + 1)..(j - 1)];
            if inner.len() == 6
                && inner[0].is_ident("cfg")
                && inner[1].is_punct("(")
                && inner[2].is_ident("any")
                && inner[3].is_punct("(")
                && inner[4].is_punct(")")
                && inner[5].is_punct(")")
            {
                return true;
            }
            j = k - 1;
        }
        false
    };
    let item_has_macro_export = |item_idx: usize| -> bool {
        item_has_named_attribute(toks, item_idx, "macro_export")
    };
    let mut pending_std_root_shadows: Vec<(StdMacroShadow, String)> = Vec::new();
    let mut std_root_alias_edges: Vec<(String, String)> = Vec::new();
    let mut i = 0usize;
    while i < toks.len() {
        if toks[i].is_punct("{") {
            out.block_parent
                .insert(i, stack.last().copied().unwrap_or(usize::MAX));
            stack.push(i);
            i += 1;
            continue;
        }
        if toks[i].is_punct("}") {
            stack.pop();
            i += 1;
            continue;
        }
        let scope = stack.last().copied().unwrap_or(usize::MAX);
        // 동명 로컬 매크로 정의(`macro_rules! println`, `macro println`).
        let macro_def_name = if toks[i].is_ident("macro_rules")
            && toks.get(i + 1).is_some_and(|t| t.is_punct("!"))
        {
            toks.get(i + 2)
        } else if toks[i].is_ident("macro") {
            toks.get(i + 1)
        } else {
            None
        };
        if let Some(name_tok) = macro_def_name {
            if name_tok.kind == RustTokKind::Ident
                && is_std_expr_only_macro(name_tok.name())
            {
                let exported = item_has_macro_export(i);
                let is_root_scope = scope == usize::MAX;
                out.shadows.push(StdMacroShadow {
                    name: Some(name_tok.name().to_string()),
                    scope: if exported { usize::MAX } else { scope },
                    pos: i,
                    textual: !exported,
                    root_textual_export: exported && is_root_scope,
                });
            }
        }
        // `#[macro_use] mod foo;`·`pub mod foo { #![macro_use] ... }`·`#[macro_use] extern crate foo;` 수입 매크로.
        if toks[i].kind == RustTokKind::Ident
            && toks[i].name() == "macro_use"
            && i > 0
            && (toks[i - 1].is_punct("[")
                || toks[i - 1].is_punct(",")
                || toks[i - 1].is_punct("("))
        {
            let mut b = i;
            let mut bdepth = 0i32;
            let mut open_bracket = None;
            while b > 0 {
                b -= 1;
                if toks[b].is_punct("]") {
                    bdepth += 1;
                } else if toks[b].is_punct("[") {
                    if bdepth == 0 {
                        open_bracket = Some(b);
                        break;
                    }
                    bdepth -= 1;
                }
            }
            let is_inner_attr = open_bracket.is_some_and(|ob| {
                ob >= 2 && toks[ob - 1].is_punct("!") && toks[ob - 2].is_punct("#")
            });
            let target_scope = if is_inner_attr && scope != usize::MAX {
                out.block_parent.get(&scope).copied().unwrap_or(usize::MAX)
            } else {
                scope
            };
            out.shadows.push(StdMacroShadow {
                name: None,
                scope: target_scope,
                pos: i,
                textual: true,
                root_textual_export: false,
            });
        }
        // 로컬 `mod std`/`mod core`/`mod alloc`가 표준 루트를 가린다.
        // 단, 상시 비활성 `#[cfg(any())] mod std`는 정밀도 유지를 위해 제외한다(#1140 NB-2).
        if toks[i].is_ident("mod")
            && toks
                .get(i + 1)
                .is_some_and(|t| matches!(t.name(), "std" | "core" | "alloc"))
            && toks
                .get(i + 2)
                .is_some_and(|t| t.is_punct("{") || t.is_punct(";"))
            && !item_has_cfg_empty_any(i)
        {
            out.local_std_roots
                .insert(toks[i + 1].name().to_string());
        }
        // `extern crate foo as std;`도 표준 루트를 가린다.
        if toks[i].is_ident("extern")
            && toks.get(i + 1).is_some_and(|t| t.is_ident("crate"))
            && toks.get(i + 3).is_some_and(|t| t.is_ident("as"))
            && toks
                .get(i + 4)
                .is_some_and(|t| matches!(t.name(), "std" | "core" | "alloc"))
        {
            out.local_std_roots
                .insert(toks[i + 4].name().to_string());
        }
        // `use` 별칭 수입(`use crate::mk_use as println;`, `use crate::println;`).
        // 진짜 표준 수입(`use std::println;`)은 섀도잉이 아니다.
        if toks[i].is_ident("use")
            && (i == 0
                || toks[i - 1].is_punct(";")
                || toks[i - 1].is_punct("{")
                || toks[i - 1].is_punct("}")
                || toks[i - 1].is_punct("]")
                || toks[i - 1].is_punct(")")
                || toks[i - 1].is_ident("pub"))
        {
            let mut depth = 0i32;
            let mut end = None;
            let mut k = i + 1;
            while k < toks.len() {
                if toks[k].is_punct("{") {
                    depth += 1;
                } else if toks[k].is_punct("}") {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                } else if depth == 0 && toks[k].is_punct(";") {
                    end = Some(k);
                    break;
                }
                k += 1;
            }
            if let Some(end) = end {
                let idents: Vec<(usize, &str)> = (i + 1..end)
                    .filter(|&m| toks[m].kind == RustTokKind::Ident)
                    .map(|m| (m, toks[m].name()))
                    .collect();
                let first_brace = (i + 1..end).find(|&m| toks[m].is_punct("{"));
                let prefix_end = first_brace.unwrap_or(end);
                let first = idents.first().map(|&(_, n)| n).unwrap_or_default();
                let std_rooted = matches!(first, "std" | "core" | "alloc")
                    && !idents
                        .iter()
                        .take_while(|&&(m, _)| m < prefix_end)
                        .any(|&(_, n)| matches!(n, "crate" | "super" | "self"));
                let has_glob = (i + 1..end).any(|m| toks[m].is_punct("*"));
                if std_rooted {
                    // 선행 콜론 `use ::std::println;`은 로컬 `mod std`와 무관하게
                    // extern prelude의 진짜 표준 라이브러리라 후보가 아니다.
                    let leading_colon = toks.get(i + 1).is_some_and(|t| t.is_punct("::"));
                    if !leading_colon {
                        for &(m, name) in &idents {
                            if !use_bound_name(toks, m) {
                                continue;
                            }
                            if is_std_expr_only_macro(name) {
                                pending_std_root_shadows.push((
                                    StdMacroShadow {
                                        name: Some(name.to_string()),
                                        scope,
                                        pos: i,
                                        textual: false,
                                        root_textual_export: false,
                                    },
                                    first.to_string(),
                                ));
                            }
                            // 표준 루트 간 별칭(`use core as std;`, `use std::sub as core;`):
                            // 원본 루트가 로컬이면 별칭 루트도 로컬 루트로 전이한다(#1140 BLK-1).
                            if matches!(name, "std" | "core" | "alloc") {
                                std_root_alias_edges.push((first.to_string(), name.to_string()));
                            }
                        }
                        if has_glob {
                            pending_std_root_shadows.push((
                                StdMacroShadow {
                                    name: None,
                                    scope,
                                    pos: i,
                                    textual: false,
                                    root_textual_export: false,
                                },
                                first.to_string(),
                            ));
                        }
                    }
                }
                if !std_rooted {
                    if has_glob && no_std_env {
                        // `#![no_std]`·`#[no_implicit_prelude]`(모듈 외부 속성 포함) 환경에서는
                        // `use crate::m::*; println!();` 글로브 수입이 표준 프렐류드 충돌 없이
                        // 유효 Rust로 컴파일되어 동명 매크로를 가리므로 비표준 글로브가 있는
                        // 스코프는 fail-closed로 기록한다(#1140 BLK-1·BLK-2). 일반 `std` 크레이트의
                        // 비표준 글로브는 프렐류드 매크로와 만나면 컴파일 무효이므로 기록하지
                        // 않는다(#1140 NB-1).
                        out.shadows.push(StdMacroShadow {
                            name: None,
                            scope,
                            pos: i,
                            textual: false,
                            root_textual_export: false,
                        });
                    }
                    for &(m, name) in &idents {
                        if !use_bound_name(toks, m) {
                            continue;
                        }
                        if is_std_expr_only_macro(name) {
                            out.shadows.push(StdMacroShadow {
                                name: Some(name.to_string()),
                                scope,
                                pos: i,
                                textual: false,
                                root_textual_export: false,
                            });
                        }
                        if matches!(name, "std" | "core" | "alloc")
                            && !item_has_cfg_empty_any(i)
                        {
                            out.local_std_roots.insert(name.to_string());
                        }
                    }
                }
                // `use` 트리 중괄호는 스코프 블록이 아니므로 통째로 건너뛴다.
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    loop {
        let mut progressed = false;
        for (src_root, dst_root) in &std_root_alias_edges {
            if out.local_std_roots.contains(src_root)
                && out.local_std_roots.insert(dst_root.clone())
            {
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    for (shadow, root) in pending_std_root_shadows {
        if out.local_std_roots.contains(&root) {
            out.shadows.push(shadow);
        }
    }
    out
}

/// 호출 스코프에서 표준 매크로 `name`이 로컬 매크로에 가려졌을 수 있는지 여부.
/// 섀도잉 스코프가 호출 스코프의 조상(또는 동일)일 때만 보인다.
fn std_macro_may_be_shadowed(
    index: &StdMacroShadowIndex,
    name: &str,
    call_scope: usize,
    call_pos: usize,
) -> bool {
    index.shadows.iter().any(|s| {
        s.name.as_deref().is_none_or(|n| n == name)
            && (!s.textual || s.pos < call_pos)
            && {
                let mut cur = call_scope;
                loop {
                    if cur == s.scope {
                        break true;
                    }
                    if cur == usize::MAX {
                        break false;
                    }
                    cur = index
                        .block_parent
                        .get(&cur)
                        .copied()
                        .unwrap_or(usize::MAX);
                }
            }
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_use_tree(
    toks: &[RustTok<'_>],
    start: usize,
    end: usize,
    prefix: &[String],
    prefix_leading_colon: bool,
    vis: RustVis,
    out: &mut RustUseIndex,
    scope: usize,
    cfg_gated: bool,
) {
    // 최상위 `,` 로 분기들을 나눈다.
    let mut brace = 0i32;
    let mut seg_start = start;
    let mut branches: Vec<(usize, usize)> = Vec::new();
    for (idx, t) in toks.iter().enumerate().take(end).skip(start) {
        if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace = (brace - 1).max(0);
        } else if brace == 0 && t.is_punct(",") {
            if seg_start < idx {
                branches.push((seg_start, idx));
            }
            seg_start = idx + 1;
        }
    }
    if seg_start < end {
        branches.push((seg_start, end));
    }
    for (bs, be) in branches {
        let mut path: Vec<String> = prefix.to_vec();
        let mut k = bs;
        let branch_leading_colon =
            prefix_leading_colon || (prefix.is_empty() && k < be && toks[k].is_punct("::"));
        let mut handled_sub = false;
        while k < be {
            let t = &toks[k];
            if t.is_punct("::") {
                k += 1;
                continue;
            }
            if t.is_punct("*") {
                if let Some(last) = path.last() {
                    out.globs.insert(last.clone());
                }
                if !path.is_empty() {
                    out.scoped_globs.push(ScopedGlob {
                        scope,
                        leading_colon: branch_leading_colon,
                        vis,
                        path: path.clone(),
                        cfg_gated,
                    });
                }
                handled_sub = true;
                break;
            }
            if t.is_punct("{") {
                let mut d = 0i32;
                let mut close = be;
                for (m, mt) in toks.iter().enumerate().take(be).skip(k) {
                    if mt.is_punct("{") {
                        d += 1;
                    } else if mt.is_punct("}") {
                        d -= 1;
                        if d == 0 {
                            close = m;
                            break;
                        }
                    }
                }
                parse_use_tree(
                    toks,
                    k + 1,
                    close,
                    &path,
                    branch_leading_colon,
                    vis,
                    out,
                    scope,
                    cfg_gated,
                );
                handled_sub = true;
                break;
            }
            if t.is_ident("as") {
                if let Some(alias_tok) = toks.get(k + 1) {
                    if alias_tok.kind == RustTokKind::Ident && alias_tok.text != "_" {
                        let (qual, target) = if path.last().map(String::as_str) == Some("self") {
                            let tgt = path
                                .iter()
                                .rev()
                                .nth(1)
                                .cloned()
                                .unwrap_or_else(|| "self".to_string());
                            let q = path.iter().rev().nth(2).cloned();
                            (q, tgt)
                        } else {
                            let tgt = path.last().cloned().unwrap_or_default();
                            let q = if path.len() >= 2 {
                                Some(path[path.len() - 2].clone())
                            } else {
                                None
                            };
                            (q, tgt)
                        };
                        if !target.is_empty() {
                            out.aliases
                                .entry(alias_tok.name().to_string())
                                .or_default()
                                .push(UseAliasTarget {
                                    qualifier: qual,
                                    target,
                                    roots: path.clone(),
                                    leading_colon: branch_leading_colon,
                                    vis,
                                    scope,
                                    cfg_gated,
                                });
                        }
                    }
                }
                handled_sub = true;
                break;
            }
            if t.kind == RustTokKind::Ident {
                path.push(t.name().to_string());
            }
            k += 1;
        }
        if !handled_sub && !path.is_empty() {
            let (bound, qual, target) = if path.last().map(String::as_str) == Some("self") {
                if let Some(tgt) = path.iter().rev().nth(1).cloned() {
                    let q = path.iter().rev().nth(2).cloned();
                    (tgt.clone(), q, tgt)
                } else {
                    continue;
                }
            } else {
                let tgt = path[path.len() - 1].clone();
                let q = if path.len() >= 2 {
                    Some(path[path.len() - 2].clone())
                } else {
                    None
                };
                (tgt.clone(), q, tgt)
            };
            if bound != "_" && !is_rust_keyword(&bound) {
                out.aliases.entry(bound).or_default().push(UseAliasTarget {
                    qualifier: qual,
                    target,
                    roots: path,
                    leading_colon: branch_leading_colon,
                    vis,
                    scope,
                    cfg_gated,
                });
            }
        }
    }
}

/// 아이템 토큰(`use`/`mod`) 바로 앞(가시성 `pub` / `pub(...)` 건너뜀)에 붙은
/// 속성 중 `#[cfg(...)]` / `#[cfg_attr(...)]` 가 있는지 본다. cfg 가 꺼진
/// 빌드에서는 해당 아이템 자체가 사라지므로 별칭·글로브·모듈 분기를
/// 확정 근거로 쓰면 안 된다(fail-closed, 합집합 추적).
fn item_is_cfg_gated(toks: &[RustTok<'_>], item_idx: usize) -> bool {
    let mut j = item_idx;
    // 가시성 건너뛰기: `pub use`, `pub(crate) use` 등.
    if j >= 1 && toks[j - 1].is_punct(")") {
        let mut depth = 0i32;
        let mut k = j;
        while k > 0 {
            k -= 1;
            if toks[k].is_punct(")") {
                depth += 1;
            } else if toks[k].is_punct("(") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if k >= 1 && toks[k - 1].is_ident("pub") {
            j = k - 1;
        }
    } else if j >= 1 && toks[j - 1].is_ident("pub") {
        j -= 1;
    }
    // 연속된 `#[...]` 속성 그룹을 거꾸로 훑는다.
    while j >= 1 && toks[j - 1].is_punct("]") {
        let mut depth = 0i32;
        let mut k = j;
        while k > 0 {
            k -= 1;
            if toks[k].is_punct("]") {
                depth += 1;
            } else if toks[k].is_punct("[") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if k == 0 || !toks[k - 1].is_punct("#") {
            break;
        }
        if toks
            .get(k + 1)
            .is_some_and(|t| {
                t.kind == RustTokKind::Ident && matches!(t.name(), "cfg" | "cfg_attr")
            })
        {
            return true;
        }
        j = k - 1;
    }
    false
}

fn expand_macro_alias_closure(
    seeds: impl IntoIterator<Item = String>,
    local_aliases: &BTreeMap<String, Vec<UseAliasTarget>>,
    parent_aliases: &BTreeMap<String, std::collections::BTreeSet<String>>,
) -> std::collections::BTreeSet<String> {
    let mut visited = std::collections::BTreeSet::new();
    let mut worklist: Vec<String> = seeds.into_iter().collect();
    while let Some(cur) = worklist.pop() {
        if !visited.insert(cur.clone()) {
            continue;
        }
        if let Some(targets) = local_aliases.get(&cur) {
            for ut in targets {
                if !visited.contains(&ut.target) {
                    worklist.push(ut.target.clone());
                }
                if let Some(last) = ut.roots.last() {
                    if last != "self" && !visited.contains(last) {
                        worklist.push(last.clone());
                    }
                }
            }
        }
        if let Some(targets) = parent_aliases.get(&cur) {
            for t in targets {
                if !visited.contains(t) {
                    worklist.push(t.clone());
                }
            }
        }
    }
    visited
}

fn index_rust_uses_with_env(toks: &[RustTok<'_>], parent_env: &ParentCrateEnv) -> RustUseIndex {
    let shadow_index = index_std_macro_shadows_with_env(toks, parent_env);
    let mut out = RustUseIndex {
        macro_arg_idents: parent_env.parent_macro_idents.clone(),
        has_unbounded_macro_use: parent_env.has_unbounded_macro_use,
        ..RustUseIndex::default()
    };
    // 로컬 `macro_rules!` 정의 본문 요약 수집(#1143 이식): 이름 민감
    // 매크로 불확실성 판정(`macro_scope_may_bind`)의 근거다.
    {
        let mut d = 0usize;
        while d + 3 < toks.len() {
            if toks[d].is_ident("macro_rules")
                && toks[d + 1].is_punct("!")
                && toks[d + 2].kind == RustTokKind::Ident
                && (toks[d + 3].is_punct("{")
                    || toks[d + 3].is_punct("(")
                    || toks[d + 3].is_punct("["))
            {
                let (open_ch, close_ch) = match toks[d + 3].text {
                    "(" => ("(", ")"),
                    "[" => ("[", "]"),
                    _ => ("{", "}"),
                };
                let body = out
                    .macro_def_bodies
                    .entry(toks[d + 2].name().to_string())
                    .or_default();
                let mut depth = 0i32;
                let mut m = d + 3;
                while m < toks.len() {
                    if toks[m].is_punct(open_ch) {
                        depth += 1;
                    } else if toks[m].is_punct(close_ch) {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        if toks[m].kind == RustTokKind::Ident {
                            body.idents.insert(toks[m].name().to_string());
                        }
                        if toks[m].is_punct("*") {
                            body.has_glob = true;
                        }
                        if toks[m].is_punct("!")
                            && m > d + 3
                            && toks[m - 1].kind == RustTokKind::Ident
                            && !toks[m - 1].is_ident("macro_rules")
                            && toks.get(m + 1).is_some_and(|n| {
                                n.is_punct("(") || n.is_punct("[") || n.is_punct("{")
                            })
                        {
                            body.has_nested_macro = true;
                        }
                    }
                    m += 1;
                }
                d = m;
            }
            d += 1;
        }
    }
    let mut local_call_arg_idents = std::collections::BTreeSet::new();
    let mut i = 0usize;
    // 현재 토큰을 둘러싼 여는 `{` 의 스택. `use` 별칭의 가시 스코프를 기록한다.
    // (여는 `{` 인덱스, 인라인 `mod` 블록 여부)
    let mut scope_stack: Vec<(usize, bool)> = Vec::new();
    while i < toks.len() {
        // `use` 트리 안의 중괄호는 아래 분기에서 통째로 건너뛰므로 여기서는 코드 블록 중괄호만 다룬다.
        if toks[i].is_punct("{") {
            let is_mod = inline_mod_open_brace_name(toks, i).is_some();
            scope_stack.push((i, is_mod));
            i += 1;
            continue;
        }
        if toks[i].is_punct("}") {
            scope_stack.pop();
            i += 1;
            continue;
        }
        if toks[i].is_ident("use")
            && (i == 0
                || toks[i - 1].is_punct(";")
                || toks[i - 1].is_punct("{")
                || toks[i - 1].is_punct("}")
                || toks[i - 1].is_ident("pub")
                || toks[i - 1].is_punct(")")
                || toks[i - 1].is_punct("]"))
        {
            let scope = scope_stack.last().map(|&(s, _)| s).unwrap_or(usize::MAX);
            let tree_start = i + 1;
            let mut k = tree_start;
            let mut brace = 0i32;
            while k < toks.len() {
                if toks[k].is_punct("{") {
                    brace += 1;
                } else if toks[k].is_punct("}") {
                    brace = (brace - 1).max(0);
                } else if brace == 0 && toks[k].is_punct(";") {
                    break;
                }
                k += 1;
            }
            if k > tree_start {
                let vis = extract_use_vis(toks, i);
                parse_use_tree(
                    toks,
                    tree_start,
                    k,
                    &[],
                    false,
                    vis,
                    &mut out,
                    scope,
                    item_is_cfg_gated(toks, i),
                );
            }
            i = (k + 1).min(toks.len());
            continue;
        }
        if toks[i].is_ident("extern")
            && toks.get(i + 1).is_some_and(|t| t.is_ident("crate"))
            && toks.get(i + 2).is_some_and(|t| t.kind == RustTokKind::Ident)
        {
            let start = rust_item_start(toks, i);
            if is_item_boundary_before(toks, start) {
                let scope = scope_stack.last().map(|&(s, _)| s).unwrap_or(usize::MAX);
                let vis = extract_item_vis(toks, start, i);
                if toks.get(i + 3).is_some_and(|t| t.is_punct(";")) {
                    let bname = toks[i + 2].name().to_string();
                    if scope == usize::MAX && !item_is_cfg_empty_any(toks, i) {
                        out.extern_crate_bindings.insert(bname.clone());
                    }
                    out.non_value_bindings.push((scope, vis, bname));
                    i += 4;
                    continue;
                } else if toks.get(i + 3).is_some_and(|t| t.is_ident("as"))
                    && toks.get(i + 4).is_some_and(|t| t.kind == RustTokKind::Ident)
                    && toks.get(i + 5).is_some_and(|t| t.is_punct(";"))
                {
                    if toks[i + 4].text != "_" {
                        let bname = toks[i + 4].name().to_string();
                        let cfg_empty_any = item_is_cfg_empty_any(toks, i);
                        if scope == usize::MAX && !cfg_empty_any {
                            out.extern_crate_bindings.insert(bname.clone());
                        }
                        // `extern crate self as name;` 만 현재 크레이트 루트로 리베이스되는
                        // 재결박이다. `extern crate foo as bar;` 는 진짜 외부 crate 바인딩이다(#1143 BLK-1).
                        if toks[i + 2].is_ident("self") && !cfg_empty_any {
                            let cfg_gated = item_is_cfg_gated(toks, i);
                            // `::name::...` 및 하위 모듈 extern prelude 폴백은 Rust 2021 에서 크레이트 루트 선언만 참조한다.
                            // 모듈 내부 선언은 extern prelude 에 들어가지 않으며 `#[cfg(any())]` 는 상시 비활성이다
                            // (#1151 validNB-1). 일반 `#[cfg(...)]` 는 평가 불가하므로 불확실 플래그와 함께 유지한다.
                            if scope == usize::MAX {
                                out.extern_crate_self_bindings
                                    .entry(bname.clone())
                                    .and_modify(|prev_cfg| *prev_cfg &= cfg_gated)
                                    .or_insert(cfg_gated);
                            }
                            out.extern_crate_self_rebindings.push((
                                scope,
                                vis,
                                bname.clone(),
                                cfg_gated,
                            ));
                        }
                        out.non_value_bindings.push((scope, vis, bname));
                    }
                    i += 6;
                    continue;
                }
            }
        }
        if toks[i].is_ident("mod")
            && toks.get(i + 1).is_some_and(|t| t.kind == RustTokKind::Ident)
            && toks.get(i + 2).is_some_and(|t| t.is_punct(";"))
        {
            let start = rust_item_start(toks, i);
            if is_item_boundary_before(toks, start) {
                let scope = scope_stack.last().map(|&(s, _)| s).unwrap_or(usize::MAX);
                let vis = extract_item_vis(toks, start, i);
                out.non_value_bindings
                    .push((scope, vis, toks[i + 1].name().to_string()));
                i += 3;
                continue;
            }
        }
        // 모듈 아이템 위치·블록 문장 경계 매크로 호출(`mk_glob!(crate::real);`,
        // `mk_alias!(crate::deep_h);`, 함수 본문 `mk_use!();`, `path::mk! { .. }`,
        // 키워드 접두사 경로 `crate::mk_use!();`·`super::mk_use!();`·`self::mk_use!();`,
        // 선행 콜론 경로 `::foo::mk!();`) 기록.
        // 식 위치 매크로와, 표준 매크로임이 확정되는 식 전용 매크로(`println!`, `vec!`,
        // `std::println!`)는 이름 바인딩을 만들지 않으므로 제외하고, `macro_rules!`
        // 정의 자체도 제외한다. 동명 로컬 정의·별칭 수입·`#[macro_use]`로 가려졌거나
        // 경로가 표준 라이브러리가 아님이 보이면(`crate::println!()`) 이름만으로
        // 표준 매크로라고 확정할 수 없어 제외를 끈다(#1140 재검증 BLK, INV-06).
        // 생성될 수 있는 글로브 재수출·별칭·정의·`use` 를 문자 그대로 색인할 수 없어,
        // 이 스코프 경유 해석을 fail-closed로 표시한다(INV-06, #1140 BLK-1·BLK-2).
        let can_start_macro_path = if toks[i].is_punct("::") {
            let prev_continues_path = i > 0
                && ((toks[i - 1].kind == RustTokKind::Ident
                    && (!is_rust_keyword(toks[i - 1].text)
                        || matches!(
                            toks[i - 1].name(),
                            "self" | "super" | "crate" | "Self"
                        )))
                    || matches!(toks[i - 1].text, ">" | ">>"));
            !prev_continues_path
        } else if toks[i].kind == RustTokKind::Ident {
            !(i > 0 && (toks[i - 1].is_punct("::") || toks[i - 1].is_punct(".")))
                && !(i >= 2
                    && toks[i - 1].is_punct("!")
                    && toks[i - 2].is_ident("macro_rules"))
        } else {
            false
        };
        if can_start_macro_path {
            let is_stmt_boundary = i == 0
                || toks[i - 1].is_punct(";")
                || toks[i - 1].is_punct("{")
                || toks[i - 1].is_punct("}")
                || toks[i - 1].is_punct("]")
                || toks[i - 1].is_punct(")")
                || toks[i - 1].is_ident("pub");
            let leading_colon = toks[i].is_punct("::");
            let path_start = if leading_colon {
                toks.get(i + 1)
                    .is_some_and(|t| t.kind == RustTokKind::Ident)
                    .then_some(i + 1)
            } else if !is_rust_keyword(toks[i].text)
                || (matches!(toks[i].name(), "crate" | "super" | "self")
                    && toks.get(i + 1).is_some_and(|t| t.is_punct("::")))
            {
                Some(i)
            } else {
                None
            };
            if let Some(start) = path_start {
                let mut j = start;
                while toks.get(j + 1).is_some_and(|t| t.is_punct("::"))
                    && toks.get(j + 2).is_some_and(|t| t.kind == RustTokKind::Ident)
                {
                    j += 2;
                }
                let is_mod_scope = scope_stack.last().is_none_or(|&(_, is_mod)| is_mod);
                let scope = scope_stack.last().map(|&(s, _)| s).unwrap_or(usize::MAX);
                let seg_count = (j - start) / 2 + 1;
                let first_seg = toks[start].name();
                let is_std_path = seg_count >= 2
                    && matches!(first_seg, "std" | "core" | "alloc")
                    && !shadow_index.local_std_roots.contains(first_seg);
                let std_excluded = is_std_expr_only_macro(toks[j].name())
                    && (is_std_path
                        || (seg_count == 1
                            && !leading_colon
                            && !std_macro_may_be_shadowed(
                                &shadow_index,
                                toks[j].name(),
                                scope,
                                i,
                            )));
                if toks[j].name() != "macro_rules"
                    && ((is_stmt_boundary && is_mod_scope) || !std_excluded)
                    && toks.get(j + 1).is_some_and(|t| t.is_punct("!"))
                    && toks
                        .get(j + 2)
                        .is_some_and(|t| t.is_punct("(") || t.is_punct("[") || t.is_punct("{"))
                {
                    if is_stmt_boundary {
                        out.macro_item_scopes.insert(scope);
                    }
                    out.non_std_macro_call_toks.insert(j);
                    out.macro_invocations.insert(toks[j].name().to_string());
                    // 호출 인자 식별자 수집(#1140 BLK-1, BLK-N3d, BLK-N4): 인자로만 등장하는 원본 이름
                    // (`mk_alias!(crate::deep_h)` 의 `deep_h`, `crate::apply!(mk_inner)` 의 `mk_inner`)을
                    // 후보 확장 및 고차 매크로 콜백 전파에 넣기 위해 구분자 짝까지 스캔한다.
                    let (open_ch, close_ch) = match toks[j + 2].text {
                        "(" => ("(", ")"),
                        "[" => ("[", "]"),
                        _ => ("{", "}"),
                    };
                    let mut depth = 0i32;
                    let mut m = j + 2;
                    let mut arg_idents: Vec<String> = Vec::new();
                    let mut arg_has_glob = false;
                    let mut arg_has_path_nested_macro = false;
                    let mut arg_nested_macros: Vec<String> = Vec::new();
                    while m < toks.len() {
                        if toks[m].is_punct(open_ch) {
                            depth += 1;
                        } else if toks[m].is_punct(close_ch) {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        } else {
                            if toks[m].kind == RustTokKind::Ident
                                && !is_rust_keyword(toks[m].text)
                                && toks[m].text != "_"
                            {
                                let arg_name = toks[m].name().to_string();
                                out.macro_arg_idents.insert(arg_name.clone());
                                local_call_arg_idents.insert(arg_name.clone());
                                if !arg_idents.contains(&arg_name) {
                                    arg_idents.push(arg_name);
                                }
                            }
                            // 포워딩 매크로 인자의 직접 글로브·중첩 매크로 호출 수집
                            // (#1143 R1 BLK-1: `wrap!(mk_glob!();)`, `wrap!(pub use ..::*;)`).
                            if toks[m].is_punct("*")
                                && (toks[m - 1].is_punct("::")
                                    || toks[m - 1].is_ident("use")
                                    || toks[m - 1].is_punct("{"))
                            {
                                arg_has_glob = true;
                            }
                            if toks[m].is_punct("!")
                                && toks[m - 1].kind == RustTokKind::Ident
                                && !is_rust_keyword(toks[m - 1].text)
                                && !toks[m - 1].is_ident("macro_rules")
                                && toks.get(m + 1).is_some_and(|n| {
                                    n.is_punct("(") || n.is_punct("[") || n.is_punct("{")
                                })
                            {
                                if m >= 2 && toks[m - 2].is_punct("::") {
                                    arg_has_path_nested_macro = true;
                                } else {
                                    let nm = toks[m - 1].name().to_string();
                                    if !arg_nested_macros.contains(&nm) {
                                        arg_nested_macros.push(nm);
                                    }
                                }
                            }
                        }
                        m += 1;
                    }
                    if is_stmt_boundary {
                        let macro_is_path_qualified = j >= 1 && toks[j - 1].is_punct("::");
                        out.item_macro_calls.push(ItemMacroCall {
                            scope,
                            macro_name: toks[j].name().to_string(),
                            macro_is_path_qualified,
                            arg_idents,
                            arg_has_glob,
                            arg_has_path_nested_macro,
                            arg_nested_macros,
                        });
                    }
                }
            }
        }
        i += 1;
    }
    let mut seed_names: std::collections::BTreeSet<String> =
        out.macro_invocations.iter().cloned().collect();
    if !out.macro_invocations.is_empty() {
        seed_names.extend(local_call_arg_idents);
    }
    let mut pending_macro_names: std::collections::BTreeSet<String> = expand_macro_alias_closure(
        seed_names,
        &out.aliases,
        &parent_env.sibling_macro_aliases,
    )
    .into_iter()
    .filter(|name| parent_env.sibling_macro_entry_points.contains(name))
    .collect();
    let mut visited_macro_names = std::collections::BTreeSet::new();
    while let Some(name) = pending_macro_names.iter().next().cloned() {
        pending_macro_names.remove(&name);
        if !visited_macro_names.insert(name.clone()) {
            continue;
        }
        if let Some(deps) = parent_env.sibling_macro_deps.get(&name) {
            out.macro_arg_idents.extend(deps.identifiers.iter().cloned());
            let closed_invocations = expand_macro_alias_closure(
                deps.invocations.iter().cloned(),
                &out.aliases,
                &parent_env.sibling_macro_aliases,
            );
            pending_macro_names.extend(closed_invocations);
            let closed_ident_callbacks = expand_macro_alias_closure(
                deps.identifiers.iter().cloned(),
                &out.aliases,
                &parent_env.sibling_macro_aliases,
            );
            pending_macro_names.extend(
                closed_ident_callbacks
                    .into_iter()
                    .filter(|cand| parent_env.sibling_macro_deps.contains_key(cand)),
            );
        }
    }
    out
}

fn item_is_cfg_empty_any(toks: &[RustTok<'_>], item_idx: usize) -> bool {
    let mut j = item_idx;
    if j >= 1 && toks[j - 1].is_punct(")") {
        let mut depth = 0i32;
        let mut k = j;
        while k > 0 {
            k -= 1;
            if toks[k].is_punct(")") {
                depth += 1;
            } else if toks[k].is_punct("(") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if k >= 1 && toks[k - 1].is_ident("pub") {
            j = k - 1;
        }
    } else if j >= 1 && toks[j - 1].is_ident("pub") {
        j -= 1;
    }
    while j >= 1 && toks[j - 1].is_punct("]") {
        let mut depth = 0i32;
        let mut k = j;
        while k > 0 {
            k -= 1;
            if toks[k].is_punct("]") {
                depth += 1;
            } else if toks[k].is_punct("[") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if k == 0 || !toks[k - 1].is_punct("#") {
            break;
        }
        let inner = &toks[(k + 1)..(j - 1)];
        if inner.len() == 6
            && inner[0].is_ident("cfg")
            && inner[1].is_punct("(")
            && inner[2].is_ident("any")
            && inner[3].is_punct("(")
            && inner[4].is_punct(")")
            && inner[5].is_punct(")")
        {
            return true;
        }
        j = k - 1;
    }
    false
}

struct RustBlockScopes {
    /// 각 토큰을 둘러싼 가장 안쪽 중괄호 블록의 여는 `{` 인덱스(파일 루트는 `usize::MAX`).
    enclosing_block: Vec<usize>,
    /// 여는 `{` 토큰 인덱스가 인라인 `mod name { ... }` 블록이면 모듈 이름, 아니면 `None`.
    mod_block_name: Vec<Option<String>>,
    /// 인라인 `mod name { ... }` 선언의 가시성.
    mod_block_vis: Vec<RustVis>,
    /// 여는 `{` 토큰 인덱스가 `#[cfg(...)] mod name { ... }` 분기인지 여부.
    mod_block_cfg_gated: Vec<bool>,
    /// 여는 `{` 토큰 인덱스가 상시 비활성 `#[cfg(any())] mod name { ... }` 인라인 모듈인지 여부.
    mod_block_cfg_empty_any: Vec<bool>,
    /// 각 토큰이 속한 가장 안쪽 인라인 `mod` 블록의 여는 `{` 인덱스(파일 루트 모듈은 `usize::MAX`).
    enclosing_mod: Vec<usize>,
}

fn inline_mod_open_brace_name<'a>(
    toks: &[RustTok<'a>],
    open_idx: usize,
) -> Option<(&'a str, RustVis)> {
    if open_idx >= 2
        && toks[open_idx - 2].is_ident("mod")
        && toks[open_idx - 1].kind == RustTokKind::Ident
    {
        let item_start = rust_item_start(toks, open_idx - 2);
        if item_start <= find_block_header_start(toks, open_idx) {
            let vis = extract_item_vis(toks, item_start, open_idx - 2);
            return Some((toks[open_idx - 1].name(), vis));
        }
    }
    None
}

fn compute_enclosing_blocks(toks: &[RustTok<'_>]) -> RustBlockScopes {
    let mut enclosing_block = vec![usize::MAX; toks.len()];
    let mut mod_block_name = vec![None; toks.len()];
    let mut mod_block_vis = vec![RustVis::Private; toks.len()];
    let mut mod_block_cfg_gated = vec![false; toks.len()];
    let mut mod_block_cfg_empty_any = vec![false; toks.len()];
    let mut enclosing_mod = vec![usize::MAX; toks.len()];
    let mut block_stack: Vec<usize> = Vec::new();
    let mut mod_stack: Vec<usize> = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        if t.is_punct("}") {
            if let Some(popped) = block_stack.pop() {
                if mod_stack.last().copied() == Some(popped) {
                    mod_stack.pop();
                }
            }
        }
        enclosing_block[i] = block_stack.last().copied().unwrap_or(usize::MAX);
        enclosing_mod[i] = mod_stack.last().copied().unwrap_or(usize::MAX);
        if t.is_punct("{") {
            if let Some((mname, mvis)) = inline_mod_open_brace_name(toks, i) {
                mod_block_name[i] = Some(mname.to_string());
                mod_block_vis[i] = mvis;
                // `mod` 토큰은 여는 `{` 두 칸 앞(`mod name {`)이다.
                mod_block_cfg_gated[i] = item_is_cfg_gated(toks, i - 2);
                mod_block_cfg_empty_any[i] = item_is_cfg_empty_any(toks, i - 2);
                mod_stack.push(i);
            }
            block_stack.push(i);
        }
    }
    RustBlockScopes {
        enclosing_block,
        mod_block_name,
        mod_block_vis,
        mod_block_cfg_gated,
        mod_block_cfg_empty_any,
        enclosing_mod,
    }
}

fn scope_mod(scopes: &RustBlockScopes, scope: usize) -> usize {
    if scope == usize::MAX || scopes.mod_block_name[scope].is_some() {
        scope
    } else {
        scopes.enclosing_mod[scope]
    }
}

/// `viewer_mod` 가 `target_mod` 또는 그 하위 모듈(인라인 `mod` 기준)인지 판정한다.
/// 비공개 아이템은 자신을 선언한 모듈과 그 하위 모듈에서만 보인다(Rust 가시성 규칙).
fn is_mod_at_or_inside(scopes: &RustBlockScopes, viewer_mod: usize, target_mod: usize) -> bool {
    if target_mod == usize::MAX {
        return true;
    }
    let mut cur = viewer_mod;
    loop {
        if cur == target_mod {
            return true;
        }
        if cur == usize::MAX {
            return false;
        }
        cur = scopes.enclosing_mod[cur];
    }
}

/// `decl_mod` 에 선언된 가시성 `vis` 아이템이 `viewer_mod` 에서 보이는 정도.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VisAccess {
    /// 확실히 보인다(글로브 수입이 단절 근거로 쓸 수 있다).
    Definite,
    /// 보일 수도 안 보일 수도 있다(`pub(in path)` 등). 후보로는 남기되 단락·억제는 금지한다.
    Uncertain,
    /// 보이지 않는다(글로브 수입이 이름을 가져오지 못한다).
    None,
}

fn vis_access(
    vis: RustVis,
    scopes: &RustBlockScopes,
    decl_mod: usize,
    viewer_mod: usize,
) -> VisAccess {
    // 선언 모듈과 그 하위에서는 모든 가시성 등급이 확실히 보인다.
    if is_mod_at_or_inside(scopes, viewer_mod, decl_mod) {
        return VisAccess::Definite;
    }
    match vis {
        RustVis::PubCrate => VisAccess::Definite,
        RustVis::Private => VisAccess::None,
        RustVis::PubSuper => {
            let parent = if decl_mod == usize::MAX {
                usize::MAX
            } else {
                scopes.enclosing_mod[decl_mod]
            };
            if is_mod_at_or_inside(scopes, viewer_mod, parent) {
                VisAccess::Definite
            } else {
                VisAccess::None
            }
        }
        RustVis::PubRestricted => VisAccess::Uncertain,
    }
}

type ViewerLca = usize;
/// `(별칭, plain 후보 억제 허용, cfg 불확실 여부, 누적 뷰어 LCA)` — cfg 축(#1135)과
/// 가시성 뷰어 축(#1125)을 한 히트에 합집합으로 싣는다. cfg 불확실 히트는 억제 근거가 아니다.
type ResolvedAliasHit<'a> = (&'a UseAliasTarget, bool, bool, ViewerLca);
const MAX_REEXPORT_VISIT_STATES: usize = 4096;

/// 두 인라인 모듈(`usize::MAX` = 크레이트 루트, 그 외에는 여는 `{` 토큰 인덱스)의
/// 최소 공통 조상(LCA) 모듈을 구한다(#1125 NB-1).
/// `enclosing_mod` 는 항상 바깥 모듈의 여는 `{` 인덱스(`< cur`) 또는 `usize::MAX` 를
/// 가리키므로, 루트가 아닌 두 모듈 중 토큰 인덱스가 더 큰 쪽을 한 단계씩 올리면
/// 순환 없이 정확히 LCA 에서 만난다.
fn mod_lca(scopes: &RustBlockScopes, mut a: ViewerLca, mut b: ViewerLca) -> ViewerLca {
    while a != b {
        if a == usize::MAX || b == usize::MAX {
            return usize::MAX;
        }
        if a > b {
            a = scopes.enclosing_mod[a];
        } else {
            b = scopes.enclosing_mod[b];
        }
    }
    a
}

/// 선언 모듈 `decl_mod` 의 가시성 `vis` 아이템이 재수출 경로상의 누적 뷰어 LCA 모듈
/// `viewer_lca` 에서 보이는지 교차 판정한다(#1125 BLK-1a, NB-1).
/// 인라인 모듈 트리의 조상 사슬 성질에 의해 비어 있지 않은 뷰어 집합 `V` 전원에서
/// `vis_access` 가 `Definite`/`Uncertain`/`None` 으로 교차 판정되는 결과는
/// 전 가시성 등급(`PubCrate`/`Private`/`PubSuper`/`PubRestricted`)에서
/// `vis_access(vis, scopes, decl_mod, lca(V))` 와 정확히 동치다.
fn vis_access_for_viewers(
    vis: RustVis,
    scopes: &RustBlockScopes,
    decl_mod: usize,
    viewer_lca: ViewerLca,
) -> VisAccess {
    vis_access(vis, scopes, decl_mod, viewer_lca)
}

/// `origin_scope` 블록 체인 안에 `cand_scope` 가 있는지 본다. 블록 로컬 `use` 별칭은
/// 그 블록(과 하위 블록) 안에서만 보이므로, 형제 블록의 동명 별칭을 끌어오지 않기 위한 가드다.
/// 인라인 `mod` 경계를 넘으면 그 모듈 스코프까지만 본다.
fn scope_chain_contains(scopes: &RustBlockScopes, origin_scope: usize, cand_scope: usize) -> bool {
    let mut cur = origin_scope;
    loop {
        if cur == cand_scope {
            return true;
        }
        if cur == usize::MAX || scopes.mod_block_name[cur].is_some() {
            return false;
        }
        cur = scopes.enclosing_block[cur];
    }
}

/// `decl_mod` 에 선언된 가시성 `vis` 항목이 `viewer_mod` 에 노출될 가능성이 있는지 판정한다.
fn vis_may_expose(
    vis: RustVis,
    scopes: &RustBlockScopes,
    decl_mod: usize,
    viewer_mod: usize,
) -> bool {
    match vis {
        RustVis::PubCrate | RustVis::PubRestricted => true,
        RustVis::Private => is_mod_at_or_inside(scopes, viewer_mod, decl_mod),
        RustVis::PubSuper => {
            let parent = if decl_mod == usize::MAX {
                usize::MAX
            } else {
                scopes.enclosing_mod[decl_mod]
            };
            is_mod_at_or_inside(scopes, viewer_mod, parent)
        }
    }
}

/// `decl_mod` 에 선언된 가시성 `vis` 항목이 `viewer_mod` 에 확실히 가시적인지 판정한다(단락·억제용).
fn vis_definitely_exposes(
    vis: RustVis,
    scopes: &RustBlockScopes,
    decl_mod: usize,
    viewer_mod: usize,
) -> bool {
    match vis {
        RustVis::PubCrate => true,
        RustVis::Private | RustVis::PubRestricted => {
            is_mod_at_or_inside(scopes, viewer_mod, decl_mod)
        }
        RustVis::PubSuper => {
            let parent = if decl_mod == usize::MAX {
                usize::MAX
            } else {
                scopes.enclosing_mod[decl_mod]
            };
            is_mod_at_or_inside(scopes, viewer_mod, parent)
        }
    }
}

fn is_extern_prelude_crate(s: &str) -> bool {
    matches!(s, "std" | "core" | "alloc" | "proc_macro" | "test")
}

fn def_binds_value_ns(d: &RustDef) -> bool {
    matches!(d.kind, "fn" | "const" | "static") || (d.kind == "struct" && !d.has_body)
}

fn scope_has_child_inline_mod(scopes: &RustBlockScopes, s: usize, name: &str) -> bool {
    scopes
        .mod_block_name
        .iter()
        .enumerate()
        .any(|(open_i, mname)| {
            mname.as_deref() == Some(name) && scopes.enclosing_block[open_i] == s
        })
}

fn scope_has_visible_child_inline_mod(
    scopes: &RustBlockScopes,
    s: usize,
    viewer_mod: usize,
    name: &str,
) -> bool {
    let decl_mod = scope_mod(scopes, s);
    scopes
        .mod_block_name
        .iter()
        .enumerate()
        .any(|(open_i, mname)| {
            mname.as_deref() == Some(name)
                && scopes.enclosing_block[open_i] == s
                && vis_may_expose(scopes.mod_block_vis[open_i], scopes, decl_mod, viewer_mod)
        })
}

fn collect_visible_lexical_scopes(scopes: &RustBlockScopes, start_scope: usize) -> Vec<usize> {
    let cur_mod = scope_mod(scopes, start_scope);
    let mut out = Vec::new();
    let mut s = start_scope;
    loop {
        out.push(s);
        if s == cur_mod || s == usize::MAX || scopes.mod_block_name[s].is_some() {
            break;
        }
        s = scopes.enclosing_block[s];
    }
    if !out.contains(&cur_mod) {
        out.push(cur_mod);
    }
    out
}

/// cfg 분기 합집합 후보를 모듈 기준으로 중복 제거한다. 같은 모듈이 확정 경로로도
/// 닿으면 확정으로 승격하고, 서로 다른 모듈이 둘 이상이면 전부 불확실로 표시한다
/// (어느 분기가 실제 빌드에 포함되는지 알 수 없으므로 확정 근거로 쓰지 않는다).
fn dedup_mod_candidates(mut cands: Vec<(usize, bool)>) -> Vec<(usize, bool)> {
    let mut out: Vec<(usize, bool)> = Vec::new();
    for (m, uncertain) in cands.drain(..) {
        if let Some(existing) = out.iter_mut().find(|(em, _)| *em == m) {
            existing.1 &= uncertain;
        } else {
            out.push((m, uncertain));
        }
    }
    if out.len() > 1 {
        for (_, uncertain) in &mut out {
            *uncertain = true;
        }
    }
    out
}

/// 인라인 모듈 경로를 해소한다. 반환값은 ((모듈 여는 중괄호 인덱스, 불확실 여부) 목록,
/// 상한 절단 여부)다. cfg 분기 인라인 mod 정의가 여럿이면 첫 분기만 고르지 않고
/// 전부 합집합으로 반환한다 — 한쪽만 보면 다른 분기의 실제 피호출 변경을
/// 놓치는 과소무효화가 된다(#1135 재검증 B BLK-1). 후보가 여럿이거나
/// cfg 게이트 분기·별칭·글로브를 경유하면 불확실로 표시해 확정·억제
/// 근거로 쓰지 않는다(fail-closed). 선행 `::` 별칭·글로브는 외부 크레이트
/// 모듈이라 동명 로컬 모듈로 해소하지 않는다(nb1, leading_colon 전파).
/// 상한은 깊이와 너비를 구분한다(#1128 재검증 A validNB-1): 별칭·모듈 조회
/// 재귀 깊이(`active_alias_ptrs`·`active_mod_lookups`)는 스택 안전을 위해
/// 256으로 두고, 글로브 BFS 방문 상태(`visited_scopes`) 너비는
/// `resolve_item_in_inline_mod`와 같은 `MAX_REEXPORT_VISIT_STATES`(4096)를
/// 쓴다. 어느 상한이든 절단되면 둘째 값을 참으로 돌려 호출자가
/// 과잉무효화로 떨어뜨리게 한다(fail-closed, #1125 재검증 A NB-1).
/// 절단 뒤에는 결과가 확정으로 승격될 수 없으므로 남은 별칭·글로브·큐
/// 스캔을 단락한다(#1128 재검증 A validNB-2).
#[allow(clippy::too_many_arguments)]
fn resolve_child_mod_in_scope(
    scopes: &RustBlockScopes,
    use_index: &RustUseIndex,
    start_scope: usize,
    viewer_mod: usize,
    seg: &str,
    active_alias_ptrs: &mut std::collections::BTreeSet<usize>,
    active_mod_lookups: &mut std::collections::BTreeSet<(usize, String)>,
    active_extern_fallbacks: &mut std::collections::BTreeSet<String>,
) -> (Vec<(usize, bool)>, bool) {
    let guard_key = (start_scope, seg.to_string());
    if !active_mod_lookups.insert(guard_key.clone()) {
        return (Vec::new(), false);
    }
    if active_alias_ptrs.len() >= 256 || active_mod_lookups.len() >= 256 {
        active_mod_lookups.remove(&guard_key);
        return (Vec::new(), true);
    }
    // 글로브 재수출 체인 중간 모듈까지 포함한 누적 뷰어 LCA 를 추적해,
    // `pub(in path)` 등 비확정 가시성이나 외부 브리지 경유 `pub(super)` 후보가
    // 확정 후보로 오인되어 바깥 스코프 탐색을 조기 중단하지 않게 한다(INV-06).
    let mut queue: std::collections::VecDeque<(usize, ViewerLca, bool)> =
        std::collections::VecDeque::new();
    let mut visited_scopes: std::collections::BTreeMap<(usize, ViewerLca), bool> =
        std::collections::BTreeMap::new();
    visited_scopes.insert((start_scope, viewer_mod), false);
    queue.push_back((start_scope, viewer_mod, false));

    let mut found: Vec<(usize, bool)> = Vec::new();
    let mut truncated = false;
    while let Some((cur, cur_viewers, cur_uncertain)) = queue.pop_front() {
        // 절단(fail-closed)이 확정된 뒤의 추가 스캔은 결과를 확정으로
        // 승격시킬 수 없어 단락한다. 후보를 덜 모아도 호출자는 절단
        // 신호로 과잉무효화하므로 과소무효화가 되지 않는다.
        if truncated {
            break;
        }
        let cur_decl_mod = scope_mod(scopes, cur);
        let mut children: Vec<(usize, bool)> = Vec::new();
        for (open_i, name) in scopes.mod_block_name.iter().enumerate() {
            if name.as_deref() == Some(seg) && scopes.enclosing_block[open_i] == cur {
                match vis_access_for_viewers(
                    scopes.mod_block_vis[open_i],
                    scopes,
                    cur_decl_mod,
                    cur_viewers,
                ) {
                    VisAccess::None => {}
                    VisAccess::Definite => children.push((open_i, false)),
                    VisAccess::Uncertain => children.push((open_i, true)),
                }
            }
        }
        let multi_child = children.len() > 1;
        for (child, vis_uncertain) in children {
            found.push((
                child,
                cur_uncertain
                    || multi_child
                    || vis_uncertain
                    || scopes.mod_block_cfg_gated[child],
            ));
        }
        if let Some(cands) = use_index.aliases.get(seg) {
            for ut in cands.iter().filter(|cand| cand.scope == cur) {
                if truncated {
                    break;
                }
                let ut_access =
                    vis_access_for_viewers(ut.vis, scopes, cur_decl_mod, cur_viewers);
                if matches!(ut_access, VisAccess::None) {
                    continue;
                }
                let ut_vis_uncertain = matches!(ut_access, VisAccess::Uncertain);
                let mut end = ut.roots.len();
                while end > 0 && ut.roots[end - 1] == "self" {
                    end -= 1;
                }
                let eff = &ut.roots[..end];
                // 선행 `::` 별칭은 외부 crate 모듈이라 로컬 모듈로 따라가지 않는다.
                // 단 `extern crate self as name;` 재결박 별칭은 `crate` 루트로 리베이스해
                // 로컬 모듈 후보로 해소한다(#1143 BLK-1, #1151 BLK-1).
                let rebased =
                    rebase_extern_self_path(scopes, use_index, ut.scope, ut.leading_colon, eff);
                if ut.leading_colon && rebased.is_none() {
                    continue;
                }
                let ut_ptr = std::ptr::from_ref(ut) as usize;
                if end == 0 {
                    // `use self as me;` 처럼 말미 `self` 제거 뒤 경로가 비는 별칭도 현재
                    // 스코프 모듈을 가리키므로 버리지 않는다(#1087 ADV-A1~A3).
                    found.push((
                        cur_decl_mod,
                        cur_uncertain || ut.cfg_gated || ut_vis_uncertain,
                    ));
                } else if active_alias_ptrs.len() < 256 && active_alias_ptrs.insert(ut_ptr) {
                    let (res, res_truncated) = resolve_inline_mod_path_inner(
                        scopes,
                        use_index,
                        ut.scope,
                        rebased.as_deref().unwrap_or(eff),
                        active_alias_ptrs,
                        active_mod_lookups,
                        active_extern_fallbacks,
                    );
                    active_alias_ptrs.remove(&ut_ptr);
                    truncated |= res_truncated;
                    for (m, uncertain) in res {
                        found.push((
                            m,
                            cur_uncertain || ut.cfg_gated || ut_vis_uncertain || uncertain,
                        ));
                    }
                } else if active_alias_ptrs.len() >= 256 {
                    truncated = true;
                }
            }
        }
        // `extern crate self as name;` 바인딩은 선언 스코프에서 크레이트 루트(`usize::MAX`)를
        // 가리키는 명시 모듈 후보이며, 글로브 재수출(`pub use a::*;`, `pub use crate::*;`)로
        // 도달한 스코프에서도 동일하게 해소된다(#1151 BLK-1).
        for (binding_scope, vis, binding_name, rebind_cfg_gated) in
            &use_index.extern_crate_self_rebindings
        {
            if *binding_scope == cur && binding_name == seg {
                match vis_access_for_viewers(*vis, scopes, cur_decl_mod, cur_viewers) {
                    VisAccess::None => {}
                    VisAccess::Definite => {
                        found.push((usize::MAX, cur_uncertain || *rebind_cfg_gated));
                    }
                    VisAccess::Uncertain => {
                        found.push((usize::MAX, true));
                    }
                }
            }
        }
        // 명시 후보가 확정적이면 글로브 재수출은 가려지므로 더 펼치지 않는다.
        // 명시 후보가 없거나 cfg·가시성이 불확실하면 글로브 쪽 후보도 합집합에 넣는다.
        if found.iter().any(|(_, uncertain)| !uncertain) {
            continue;
        }
        let next_viewers = mod_lca(scopes, cur_viewers, cur_decl_mod);
        for g in &use_index.scoped_globs {
            if truncated {
                break;
            }
            if g.scope != cur {
                continue;
            }
            // 선행 `::` 글로브는 외부 크레이트 모듈이라 동명 로컬 모듈로 따라가지 않는다.
            // 단 `extern crate self as name;` 재결박 글로브는 리베이스해 해소한다(#1151 BLK-1).
            let rebased =
                rebase_extern_self_path(scopes, use_index, g.scope, g.leading_colon, &g.path);
            if g.leading_colon && rebased.is_none() {
                continue;
            }
            let g_access = vis_access_for_viewers(g.vis, scopes, cur_decl_mod, cur_viewers);
            if matches!(g_access, VisAccess::None) {
                continue;
            }
            let g_vis_uncertain = matches!(g_access, VisAccess::Uncertain);
            let (gms, g_truncated) = resolve_inline_mod_path_inner(
                scopes,
                use_index,
                g.scope,
                rebased.as_deref().unwrap_or(&g.path),
                active_alias_ptrs,
                active_mod_lookups,
                active_extern_fallbacks,
            );
            truncated |= g_truncated;
            for (gm, gm_uncertain) in gms {
                let uncertain =
                    cur_uncertain || g.cfg_gated || g_vis_uncertain || gm_uncertain;
                match visited_scopes.get(&(gm, next_viewers)) {
                    Some(&prev_uncertain) if !prev_uncertain || uncertain => {}
                    _ => {
                        if visited_scopes.len() >= MAX_REEXPORT_VISIT_STATES {
                            truncated = true;
                            break;
                        }
                        visited_scopes.insert((gm, next_viewers), uncertain);
                        queue.push_back((gm, next_viewers, uncertain));
                    }
                }
            }
        }
    }

    active_mod_lookups.remove(&guard_key);
    (dedup_mod_candidates(found), truncated)
}

#[allow(clippy::too_many_arguments)]
fn resolve_inline_mod_path_inner(
    scopes: &RustBlockScopes,
    use_index: &RustUseIndex,
    origin_scope: usize,
    segs: &[String],
    active_alias_ptrs: &mut std::collections::BTreeSet<usize>,
    active_mod_lookups: &mut std::collections::BTreeSet<(usize, String)>,
    active_extern_fallbacks: &mut std::collections::BTreeSet<String>,
) -> (Vec<(usize, bool)>, bool) {
    let viewer_mod = scope_mod(scopes, origin_scope);
    if segs.is_empty() {
        return (vec![(viewer_mod, false)], false);
    }
    let mut cur_mods: Vec<(usize, bool)> = vec![(viewer_mod, false)];
    let mut start_idx = 0usize;
    let mut at_origin_scope = true;
    if segs[0] == "crate" {
        cur_mods = vec![(usize::MAX, false)];
        start_idx = 1;
        at_origin_scope = false;
    } else if segs[0] == "self" {
        start_idx = 1;
        at_origin_scope = false;
    }
    let mut truncated = false;
    for seg in &segs[start_idx..] {
        if seg == "self" {
            at_origin_scope = false;
            continue;
        } else if seg == "super" {
            let mut next = Vec::new();
            for (cur_mod, uncertain) in cur_mods {
                if cur_mod == usize::MAX {
                    return (Vec::new(), truncated);
                }
                next.push((scopes.enclosing_mod[cur_mod], uncertain));
            }
            cur_mods = dedup_mod_candidates(next);
            at_origin_scope = false;
        } else {
            let mut resolved: Vec<(usize, bool)> = Vec::new();
            if at_origin_scope {
                // 가장 안쪽 렉시컬 스코프부터 찾되, cfg 불확실 후보만 있으면
                // 바깥 스코프 후보도 합집합에 넣어 cfg 꺼짐 빌드를 놓치지 않는다.
                let mut s = origin_scope;
                while s != viewer_mod && s != usize::MAX && scopes.mod_block_name[s].is_none() {
                    let (res, res_truncated) = resolve_child_mod_in_scope(
                        scopes,
                        use_index,
                        s,
                        viewer_mod,
                        seg,
                        active_alias_ptrs,
                        active_mod_lookups,
                        active_extern_fallbacks,
                    );
                    truncated |= res_truncated;
                    let certain = res.iter().any(|(_, uncertain)| !uncertain);
                    resolved.extend(res);
                    if certain {
                        break;
                    }
                    s = scopes.enclosing_block[s];
                }
            }
            if !resolved.iter().any(|(_, uncertain)| !uncertain) {
                for (cur_mod, cur_uncertain) in &cur_mods {
                    let (res, res_truncated) = resolve_child_mod_in_scope(
                        scopes,
                        use_index,
                        *cur_mod,
                        viewer_mod,
                        seg,
                        active_alias_ptrs,
                        active_mod_lookups,
                        active_extern_fallbacks,
                    );
                    truncated |= res_truncated;
                    for (m, uncertain) in res {
                        resolved.push((m, *cur_uncertain || uncertain));
                    }
                }
            }
            // 하위 모듈(`viewer_mod != usize::MAX`)의 상대 경로 첫 세그먼트가 로컬 렉시컬 스코프 및
            // 현재 모듈 글로브에서 확정적으로 가려지지 않았으면 크레이트 루트 extern prelude 의
            // `extern crate self as name;` 재결박으로 폴백한다(#1151 BLK-1).
            if at_origin_scope
                && viewer_mod != usize::MAX
                && !resolved.iter().any(|(_, uncertain)| !uncertain)
            {
                if let Some(&root_self_cfg) = use_index.extern_crate_self_bindings.get(seg) {
                    // 차폐 검사가 가시 스코프 글로브 경로를 재해소하므로, 글로브 첫
                    // 세그먼트가 해소 중인 재결박 이름 자체이거나(`use myroot::sub::*;`
                    // 소비자) 서로 다른 재결박 글로브가 순환하면 같은 폴백으로
                    // 재진입해 무한 재귀(스택 오버플로 abort)가 된다(#1151 신규
                    // BLK-1). `active_mod_lookups` 가드는 폴백 진입 전에 해제되므로
                    // 폴백 전용 재진입 가드(`active_extern_fallbacks`)를 차폐 검사
                    // 동안 유지하고, 재진입·깊이 상한·자기 세그먼트 글로브는
                    // 해소하지 않고 불확실 후보로 떨어뜨린다(fail-closed,
                    // 과소무효화 0). 불확실 후보는 호출자의 차폐 판정과 후보
                    // 보존을 모두 강제하므로 절단 신호 없이도 안전하다.
                    let mut may_be_shadowed = !resolved.is_empty();
                    if active_extern_fallbacks.len() >= 256
                        || !active_extern_fallbacks.insert(seg.to_string())
                    {
                        may_be_shadowed = true;
                    } else {
                        let vis_scopes = collect_visible_lexical_scopes(scopes, origin_scope);
                        for sc in vis_scopes {
                            let sc_mod = scope_mod(scopes, sc);
                            if macro_scope_may_bind(use_index, sc, seg)
                                || use_index.non_value_bindings.iter().any(|(bs, bvis, bname)| {
                                    *bs == sc
                                        && *bs != usize::MAX
                                        && bname == seg
                                        && vis_may_expose(*bvis, scopes, sc_mod, viewer_mod)
                                })
                                || use_index.aliases.get(seg).is_some_and(|cands| {
                                    cands.iter().any(|cand| {
                                        cand.scope == sc
                                            && vis_may_expose(cand.vis, scopes, sc_mod, viewer_mod)
                                    })
                                })
                            {
                                may_be_shadowed = true;
                                break;
                            }
                            for g in &use_index.scoped_globs {
                                if g.scope == sc
                                    && vis_may_expose(g.vis, scopes, sc_mod, viewer_mod)
                                {
                                    let rebased = rebase_extern_self_path(
                                        scopes,
                                        use_index,
                                        g.scope,
                                        g.leading_colon,
                                        &g.path,
                                    );
                                    if g.leading_colon && rebased.is_none() {
                                        may_be_shadowed = true;
                                        break;
                                    }
                                    let eff_path = rebased.as_deref().unwrap_or(&g.path);
                                    // 글로브가 해소 중인 재결박 이름으로 시작하면
                                    // 재해소가 같은 폴백으로 재진입한다. 해소하지
                                    // 않고 차폐 가능성을 불확실로 보존한다(BLK-1).
                                    if eff_path.first().is_some_and(|p0| p0 == seg) {
                                        may_be_shadowed = true;
                                        break;
                                    }
                                    let (gms, g_trunc) = resolve_inline_mod_path_inner(
                                        scopes,
                                        use_index,
                                        g.scope,
                                        eff_path,
                                        active_alias_ptrs,
                                        active_mod_lookups,
                                        active_extern_fallbacks,
                                    );
                                    truncated |= g_trunc;
                                    if gms.is_empty() || gms.iter().any(|(_, u)| *u) {
                                        may_be_shadowed = true;
                                        break;
                                    }
                                }
                            }
                            if may_be_shadowed {
                                break;
                            }
                        }
                        active_extern_fallbacks.remove(seg);
                    }
                    resolved.push((usize::MAX, root_self_cfg || may_be_shadowed));
                }
            }
            if resolved.is_empty() {
                return (Vec::new(), truncated);
            }
            cur_mods = dedup_mod_candidates(resolved);
            at_origin_scope = false;
        }
    }
    (cur_mods, truncated)
}

fn resolve_inline_mod_path(
    scopes: &RustBlockScopes,
    use_index: &RustUseIndex,
    origin_scope: usize,
    segs: &[String],
) -> (Vec<(usize, bool)>, bool) {
    let mut active_alias_ptrs = std::collections::BTreeSet::new();
    let mut active_mod_lookups = std::collections::BTreeSet::new();
    let mut active_extern_fallbacks = std::collections::BTreeSet::new();
    resolve_inline_mod_path_inner(
        scopes,
        use_index,
        origin_scope,
        segs,
        &mut active_alias_ptrs,
        &mut active_mod_lookups,
        &mut active_extern_fallbacks,
    )
}

fn first_seg_may_be_locally_shadowed(
    seg: &str,
    origin_scope: usize,
    scopes: &RustBlockScopes,
    use_index: &RustUseIndex,
    defs: &[RustDef],
) -> bool {
    let (seg_mods, seg_truncated) =
        resolve_inline_mod_path(scopes, use_index, origin_scope, &[seg.to_string()]);
    if seg_truncated
        || seg_mods
            .iter()
            .any(|&(m, _)| !scopes.mod_block_cfg_empty_any.get(m).copied().unwrap_or(false))
    {
        return true;
    }
    let viewer_mod = scope_mod(scopes, origin_scope);
    let vis_scopes = collect_visible_lexical_scopes(scopes, origin_scope);
    let mut visited: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut queue: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for s in vis_scopes {
        if visited.insert(s) {
            queue.push_back(s);
        }
    }
    while let Some(cur) = queue.pop_front() {
        let cur_decl_mod = scope_mod(scopes, cur);
        // 매크로 호출이 있는 모듈은 동명 모듈·별칭·글로브 재수출을 생성할 수 있어
        // 첫 세그먼트가 로컬로 차폐될 가능성을 배제할 수 없다(INV-06 fail-closed).
        if macro_scope_may_bind(use_index, cur, seg) {
            return true;
        }
        if scopes
            .mod_block_name
            .iter()
            .enumerate()
            .any(|(open_i, mname)| {
                mname.as_deref() == Some(seg)
                    && scopes.enclosing_block[open_i] == cur
                    && !scopes.mod_block_cfg_empty_any[open_i]
                    && vis_may_expose(scopes.mod_block_vis[open_i], scopes, cur_decl_mod, viewer_mod)
            })
        {
            return true;
        }
        if use_index.non_value_bindings.iter().any(|(bs, bvis, bname)| {
            *bs == cur && bname == seg && vis_may_expose(*bvis, scopes, cur_decl_mod, viewer_mod)
        }) {
            return true;
        }
        if defs.iter().any(|d| {
            d.owner_types.is_empty()
                && d.owner_traits.is_empty()
                && scopes.enclosing_block[d.start] == cur
                && d.name == seg
                && vis_may_expose(d.vis, scopes, cur_decl_mod, viewer_mod)
        }) {
            return true;
        }
        if let Some(cands) = use_index.aliases.get(seg) {
            for cand in cands {
                if cand.scope == cur
                    && vis_may_expose(cand.vis, scopes, cur_decl_mod, viewer_mod)
                    && !(cand.leading_colon && cand.roots.len() == 1 && cand.roots[0] == seg)
                    && !(cand.roots.len() == 2 && cand.roots[0] == seg && cand.roots[1] == "self")
                {
                    return true;
                }
            }
        }
        for g in &use_index.scoped_globs {
            if g.scope == cur
                && !g.leading_colon
                && vis_may_expose(g.vis, scopes, cur_decl_mod, viewer_mod)
            {
                let (gms, g_truncated) =
                    resolve_inline_mod_path(scopes, use_index, g.scope, &g.path);
                if g_truncated {
                    return true;
                }
                if !gms.is_empty() {
                    for (gm, _) in gms {
                        if visited.insert(gm) {
                            queue.push_back(gm);
                        }
                    }
                } else if g.path.first().is_some_and(|p0| {
                    matches!(p0.as_str(), "Self" | "self" | "super" | "crate")
                        || scopes
                            .mod_block_name
                            .iter()
                            .any(|m| m.as_deref() == Some(p0.as_str()))
                }) {
                    return true;
                }
            }
        }
    }
    false
}

/// 선행 `::` 경로의 첫 세그먼트가 크레이트 루트 `extern crate self as name;` 재결박이면
/// `crate` 기준 경로로 리베이스한다(#1143 BLK-1, #1151 validNB-1).
/// 비선행 `::` 경로의 `extern crate self` 재결박(글로브 재수출·글로브 임포트·중첩 모듈 포함)은
/// `resolve_child_mod_in_scope` 와 `resolve_inline_mod_path_inner` 가 스코프·가시성·글로브 차폐를
/// 보존하며 직접 `usize::MAX` 로 해소한다(#1151 BLK-1).
fn rebase_extern_self_path(
    _scopes: &RustBlockScopes,
    use_index: &RustUseIndex,
    _origin_scope: usize,
    leading_colon: bool,
    segs: &[String],
) -> Option<Vec<String>> {
    if !leading_colon || segs.is_empty() {
        return None;
    }
    if !use_index.extern_crate_self_bindings.contains_key(&segs[0]) {
        return None;
    }
    let mut out = Vec::with_capacity(segs.len());
    out.push("crate".to_string());
    out.extend(segs[1..].iter().cloned());
    Some(out)
}

/// 선행 `::` 경로의 첫 세그먼트가 `extern crate` 바인딩(`self` 재결박 포함)인지 판정한다.
/// 이 경우 외부 크레이트로 확정·억제하지 않고 로컬 후보를 넓힌다(#1143 BLK-1).
fn leading_colon_extern_crate_rebound(use_index: &RustUseIndex, segs: &[String]) -> bool {
    segs.first()
        .is_some_and(|s| use_index.extern_crate_bindings.contains(s))
}

fn is_known_external_value_path(eff: &[String]) -> bool {
    let path: Vec<&str> = eff.iter().map(String::as_str).collect();
    matches!(
        path.as_slice(),
        ["std" | "core", "mem", "size_of" | "size_of_val" | "align_of" | "align_of_val"
            | "drop" | "forget" | "replace" | "swap" | "take" | "transmute"
            | "transmute_copy" | "needs_drop" | "discriminant" | "zeroed"]
            | ["std" | "core", "ptr", "read" | "read_unaligned" | "read_volatile"
                | "write" | "write_unaligned" | "write_volatile" | "copy"
                | "copy_nonoverlapping" | "null" | "null_mut" | "eq"
                | "slice_from_raw_parts" | "slice_from_raw_parts_mut" | "drop_in_place"
                | "replace"]
            | ["std" | "core", "hint", "black_box" | "spin_loop" | "unreachable_unchecked"]
            | ["std" | "core", "cmp", "min" | "max" | "min_by" | "max_by" | "min_by_key"
                | "max_by_key"]
            | ["std" | "core", "iter", "empty" | "once" | "repeat" | "repeat_with"
                | "from_fn" | "successors" | "zip"]
            | ["std" | "core", "str", "from_utf8" | "from_utf8_unchecked"]
            | ["std" | "core", "char", "from_digit" | "from_u32" | "decode_utf16"]
            | ["std" | "core", "any", "type_name" | "type_name_of_val"]
            | ["std" | "core", "future", "ready" | "pending" | "poll_fn"]
            | ["std" | "core", "sync", "atomic", "fence" | "compiler_fence"]
            | ["std", "thread", "sleep" | "spawn" | "current" | "available_parallelism"
                | "panicking" | "park" | "park_timeout" | "yield_now" | "scope"]
            | ["std", "process", "exit" | "abort" | "id"]
            | ["std", "env", "args" | "args_os" | "var" | "vars" | "var_os" | "vars_os"
                | "current_dir" | "current_exe" | "temp_dir"]
            | ["std", "fs", "read" | "read_to_string" | "write" | "copy" | "rename"
                | "remove_file" | "remove_dir" | "remove_dir_all" | "create_dir"
                | "create_dir_all" | "canonicalize" | "metadata" | "symlink_metadata"
                | "read_link" | "read_dir" | "set_permissions" | "hard_link"]
            | ["std", "io", "stdin" | "stdout" | "stderr" | "copy" | "empty" | "repeat"
                | "sink"]
            | ["std", "panic", "catch_unwind" | "resume_unwind" | "panic_any" | "set_hook"
                | "take_hook" | "update_hook"]
    )
}

/// 별칭이 값 이름공간을 확실히 바인딩하는지 판정한다(#1125 BLK-1, BLK-1a, #1087 ADV).
/// 증명되지 않은 별칭은 타입 전용(타입 별칭·중괄호 구조체·모듈)이거나 모호한 것으로 보고
/// 호출자가 글로브·바깥 스코프 탐색을 계속한다(fail-closed, 과잉무효화 감수).
/// develop 축: 누적 뷰어 LCA 전체에서 확실히 보이는 값 정의(`val_vis` 포함)와
/// 모듈 별칭 체인 선행 `::` 전파(nb1). 이 브랜치 축: 선행 `::` 외부 강제,
/// 다단 경로의 직속 정의 전수 검사(타 모듈 폴스루 금지), 단일 세그먼트 별칭의
/// 렉시컬 가시 스코프 한정과 extern prelude 차폐. 어느 한쪽이라도 확정하지
/// 못하면 확정하지 않는다.
fn alias_definitely_binds_value(
    ut: &UseAliasTarget,
    viewer_lca: ViewerLca,
    scopes: &RustBlockScopes,
    use_index: &RustUseIndex,
    defs: &[RustDef],
) -> bool {
    if ut.cfg_gated {
        // cfg 가 꺼진 빌드에서는 별칭 자체가 없으므로 값 바인딩을 확정하지 않는다.
        return false;
    }
    if ut.roots.last().map(String::as_str) == Some("self") {
        // 모듈 별칭(`use ...::{self as x}`)은 값 이름공간을 바인딩하지 않는다.
        return false;
    }
    if ut.roots.is_empty() {
        return false;
    }
    let rebased_owned = rebase_extern_self_path(scopes, use_index, ut.scope, ut.leading_colon, &ut.roots);
    let eff: &[String] = rebased_owned.as_deref().unwrap_or(&ut.roots[..]);
    // 선행 `::`(`use ::std::...`, `use ::core as ...`)는 Rust 2018/2021에서 항상 외부 크레이트
    // 루트를 가리키므로 동명 로컬 `mod`/정의와 절대 매칭하지 않는다(#1087 ADV-C2, ADV-D1).
    // 단 `extern crate self as name;` 재결박은 `crate` 루트로 리베이스해 로컬 값을 판정하고,
    // 그 밖의 `extern crate` 바인딩도 로컬을 가릴 수 있어 외부 값으로 확정하지 않는다(#1143 BLK-1).
    if ut.leading_colon {
        if rebased_owned.is_none() {
            if leading_colon_extern_crate_rebound(use_index, &ut.roots) {
                return false;
            }
            return is_known_external_value_path(eff);
        }
        if use_index.extern_crate_self_bindings.get(&ut.roots[0]) == Some(&true) {
            return false;
        }
    }
    let viewer_mod = scope_mod(scopes, ut.scope);
    let all_viewers = mod_lca(scopes, viewer_lca, viewer_mod);
    if eff.len() >= 2 {
        // 다단 경로: 앞 구간이 로컬 인라인 모듈로 해석되면 해당 모듈 직속 정의만
        // 검사하고, 직속 정의가 없을 때 타 모듈 `defs`나 허용목록으로 폴스루하지
        // 않는다(#1087 ADV-B1, ADV-C3, ADV-C4). cfg 분기 모듈이 여럿이면 모든
        // 분기에 누적 뷰어 전체에서 확실히 보이는 값 정의가 있을 때만 확정이다.
        let (target_mods, path_truncated) =
            resolve_inline_mod_path(scopes, use_index, ut.scope, &eff[..eff.len() - 1]);
        if !target_mods.is_empty() {
            if path_truncated || target_mods.iter().any(|(_, uncertain)| *uncertain) {
                return false;
            }
            return target_mods.iter().all(|&(target_mod, _)| {
                if scope_has_visible_child_inline_mod(
                    scopes,
                    target_mod,
                    viewer_mod,
                    ut.target.as_str(),
                ) {
                    return false;
                }
                let mut saw_def = false;
                let mut saw_val_vis = false;
                let all_val = defs
                    .iter()
                    .filter(|d| {
                        d.owner_types.is_empty()
                            && d.owner_traits.is_empty()
                            && scopes.enclosing_block[d.start] == target_mod
                            && d.name == ut.target
                            && vis_may_expose(d.vis, scopes, target_mod, all_viewers)
                    })
                    .all(|d| {
                        saw_def = true;
                        if d.val_vis.is_some_and(|val_vis| {
                            vis_access_for_viewers(val_vis, scopes, target_mod, all_viewers)
                                == VisAccess::Definite
                        }) {
                            saw_val_vis = true;
                        }
                        vis_definitely_exposes(d.vis, scopes, target_mod, all_viewers)
                            && def_binds_value_ns(d)
                    });
                saw_def && all_val && saw_val_vis
            });
        }
        if path_truncated {
            return false;
        }
        // 모듈 별칭 체인 확장(nb1): `use ::std::mem as a; use a::size_of as helper;`
        // 처럼 첫 세그먼트(또는 `crate::` 뒤 세그먼트)가 모듈 별칭이면 그 별칭의
        // 경로와 선행 `::` 여부를 전파해 허용목록을 판정한다. 후보가 여럿이거나
        // cfg 게이트면 모호하므로 확장하지 않고 아래 차폐 판정으로 degrade 한다.
        let mut expanded: Vec<String> = eff.to_vec();
        let mut expanded_leading = ut.leading_colon && rebased_owned.is_none();
        let mut expanded_changed = false;
        for _ in 0..16 {
            if expanded_leading {
                break;
            }
            let seg_idx = usize::from(expanded.first().map(String::as_str) == Some("crate"));
            let Some(seg) = expanded.get(seg_idx).cloned() else {
                break;
            };
            if matches!(seg.as_str(), "crate" | "self" | "super" | "Self") {
                break;
            }
            let Some(cands) = use_index.aliases.get(seg.as_str()) else {
                break;
            };
            let visible: Vec<&UseAliasTarget> = cands
                .iter()
                .filter(|cand| {
                    if seg_idx == 1 {
                        // `crate::a::...` 의 `a` 는 크레이트 루트 별칭이다.
                        cand.scope == usize::MAX
                    } else {
                        scope_mod(scopes, cand.scope) == scope_mod(scopes, ut.scope)
                            || scope_chain_contains(scopes, ut.scope, cand.scope)
                    }
                })
                .collect();
            if visible.len() != 1 || visible[0].cfg_gated {
                break;
            }
            let cand = visible[0];
            let mut base: Vec<String> = cand.roots.clone();
            if base.last().map(String::as_str) == Some("self") {
                base.pop();
            }
            if base.is_empty() {
                break;
            }
            expanded_leading = cand.leading_colon;
            expanded_changed = true;
            let tail: Vec<String> = expanded[seg_idx + 1..].to_vec();
            expanded = base;
            expanded.extend(tail);
        }
        if expanded_leading {
            // 선행 `::` 로 확장된 경로는 동명 로컬 모듈·별칭에 가려지지 않는다.
            return is_known_external_value_path(&expanded);
        }
        if expanded_changed {
            // 확장된 경로의 첫 세그먼트가 로컬로 차폐될 수 있으면 확정하지 않는다.
            if matches!(expanded[0].as_str(), "Self" | "self" | "super" | "crate")
                || first_seg_may_be_locally_shadowed(
                    expanded[0].as_str(),
                    ut.scope,
                    scopes,
                    use_index,
                    defs,
                )
            {
                return false;
            }
            return is_known_external_value_path(&expanded);
        }
        if matches!(eff[0].as_str(), "Self" | "self" | "super" | "crate")
            || first_seg_may_be_locally_shadowed(eff[0].as_str(), ut.scope, scopes, use_index, defs)
        {
            return false;
        }
        return is_known_external_value_path(eff);
    }

    // 단일 세그먼트 별칭(`eff.len() == 1`, 예: `use std as helper;`, `use local_fn as helper;`):
    // 파일 전체 `defs`를 스코프 무관 검색하면 타 하위 모듈의 동명 `fn std()` 등에 오염된다(#1087 ADV-C1).
    // Rust 2021 단일 세그먼트 `use` 가시 범위인 `ut.scope ..= scope_mod(ut.scope)` 직속으로만 한정하고,
    // extern prelude 이름(`std|core|alloc|proc_macro|test`)은 루트/직속 로컬 정의가 없으면 즉시 `false`로 닫는다.
    let vis_scopes = collect_visible_lexical_scopes(scopes, ut.scope);
    if vis_scopes
        .iter()
        .any(|&s| scope_has_visible_child_inline_mod(scopes, s, viewer_mod, ut.target.as_str()))
    {
        return false;
    }
    if is_extern_prelude_crate(ut.target.as_str())
        && !defs.iter().any(|d| {
            d.owner_types.is_empty()
                && d.owner_traits.is_empty()
                && d.name == ut.target
                && (scopes.enclosing_block[d.start] == usize::MAX
                    || vis_scopes.contains(&scopes.enclosing_block[d.start]))
        })
    {
        return false;
    }
    let mut saw_def = false;
    let mut saw_val_vis = false;
    let all_val = defs
        .iter()
        .filter(|d| {
            d.owner_types.is_empty()
                && d.owner_traits.is_empty()
                && d.name == ut.target
                && vis_scopes.contains(&scopes.enclosing_block[d.start])
        })
        .all(|d| {
            saw_def = true;
            let decl_mod = scope_mod(scopes, scopes.enclosing_block[d.start]);
            if d.val_vis.is_some_and(|val_vis| {
                vis_access_for_viewers(val_vis, scopes, decl_mod, all_viewers)
                    == VisAccess::Definite
            }) {
                saw_val_vis = true;
            }
            def_binds_value_ns(d)
        });
    saw_def && all_val && saw_val_vis
}

fn alias_is_type_only_or_uncertain(
    ut: &UseAliasTarget,
    viewer_lca: ViewerLca,
    scopes: &RustBlockScopes,
    use_index: &RustUseIndex,
    defs: &[RustDef],
) -> bool {
    ut.cfg_gated || !alias_definitely_binds_value(ut, viewer_lca, scopes, use_index, defs)
}

/// 별칭 타깃 히트 목록. 원소는 `(별칭, plain 후보 억제 허용, cfg 불확실 여부, 누적 뷰어 LCA)`.
type AliasTargetList<'a> = Vec<ResolvedAliasHit<'a>>;

/// 재수출 탐색 메모. 키는 `(별칭 포인터, 억제 허용, 누적 뷰어 LCA, cfg 불확실)`로
/// develop 의 뷰어·cfg 축을 포함하고, 값은 `(타깃 목록, 해석 불가, 값 바인딩 확정,
/// 매크로 가능성, cfg 불확실, 상한 절단)`이다. 키가 뷰어를 포함하므로 다른 뷰어
/// 문맥의 확정 히트를 그대로 재생하지 않는다.
type AliasMemoMap<'a> = BTreeMap<
    (usize, bool, ViewerLca, bool),
    (AliasTargetList<'a>, bool, bool, bool, bool, bool),
>;

fn push_unique_alias_target<'a>(
    scopes: &RustBlockScopes,
    out: &mut AliasTargetList<'a>,
    ut: &'a UseAliasTarget,
    allow_sup: bool,
    cfg_uncertain: bool,
    viewer_lca: ViewerLca,
) {
    let ptr = std::ptr::from_ref(ut) as usize;
    if let Some(existing) = out
        .iter_mut()
        .find(|(cand, _, _, _)| std::ptr::from_ref(*cand) as usize == ptr)
    {
        existing.1 &= allow_sup;
        existing.2 |= cfg_uncertain;
        existing.3 = mod_lca(scopes, existing.3, viewer_lca);
    } else {
        out.push((ut, allow_sup, cfg_uncertain, viewer_lca));
    }
}

/// 인라인 모듈 `start_mod` 가(직접 또는 `pub use ...::*;` 글로브 재수출 체인을 거쳐)
/// 누적 뷰어 LCA `viewer_lca` 에 이름 `item_name` 으로 노출하는 별칭·자유 정의를
/// 탐색한다. `cfg_uncertain` 은 cfg 분기 모듈·글로브 경유라 이 경로 자체가 빌드에
/// 없을 수 있음을 뜻한다.
/// 반환값: `(매칭 존재, 자유 정의 존재, 값 바인딩 확정, 해석 불가 존재,
/// 매크로 가능성, cfg 불확실, 상한 절단)`.
#[allow(clippy::too_many_arguments)]
fn resolve_item_in_inline_mod<'a>(
    start_mod: usize,
    viewer_lca: ViewerLca,
    cfg_uncertain: bool,
    item_name: &str,
    allow_suppress: bool,
    scopes: &RustBlockScopes,
    use_index: &'a RustUseIndex,
    defs: &[RustDef],
    out: &mut AliasTargetList<'a>,
    in_stack: &mut std::collections::BTreeSet<usize>,
    done: &mut AliasMemoMap<'a>,
) -> (bool, bool, bool, bool, bool, bool, bool) {
    // (탐색 대상 모듈, 누적 뷰어 LCA, 경로상 가시성 불확실 여부, 경로상 cfg 불확실 여부).
    // cfg 축과 가시성 축을 분리해 어느 한쪽이 불확실하면 확정·억제 근거로 쓰지 않는다.
    let mut queue: std::collections::VecDeque<(usize, ViewerLca, bool, bool)> =
        std::collections::VecDeque::new();
    let mut visited_mods: std::collections::BTreeSet<(usize, ViewerLca, bool, bool)> =
        std::collections::BTreeSet::new();
    visited_mods.insert((start_mod, viewer_lca, false, cfg_uncertain));
    queue.push_back((start_mod, viewer_lca, false, cfg_uncertain));

    let mut matched_any = false;
    let mut found_local_free = false;
    let mut found_val_bound = false;
    let mut found_unresolvable_glob = false;
    let mut found_macro_may_bind = false;
    let mut found_cfg_uncertain = false;
    let mut found_truncated = false;
    let mut branch_targets: AliasTargetList<'a> = Vec::new();

    'bfs: while let Some((m, viewers_at_m, path_uncertain, path_cfg)) = queue.pop_front() {
        // 매크로 호출이 있는 모듈은 글로브 재수출·별칭·정의를 생성할 수 있어,
        // 문자 그대로의 항목이 없어도 이 이름이 그 모듈에서 바인딩될 가능성을
        // 배제할 수 없다(INV-06). 매칭으로 취급해 후보 확장을 강제한다.
        if macro_scope_may_bind(use_index, m, item_name) {
            matched_any = true;
            found_unresolvable_glob = true;
            found_macro_may_bind = true;
            if path_cfg {
                found_cfg_uncertain = true;
            }
        }
        let mut m_has_any_free = false;
        let mut m_has_val_free = false;
        let mut m_uncertain_free = false;
        for d in defs.iter().filter(|d| {
            d.owner_types.is_empty()
                && d.owner_traits.is_empty()
                && d.name == item_name
                && scopes.enclosing_block[d.start] == m
        }) {
            match vis_access_for_viewers(d.vis, scopes, m, viewers_at_m) {
                VisAccess::None => {}
                VisAccess::Definite => {
                    m_has_any_free = true;
                    if matches!(d.kind, "fn" | "const" | "static") {
                        if path_uncertain || path_cfg {
                            m_uncertain_free = true;
                        } else {
                            m_has_val_free = true;
                        }
                    }
                }
                VisAccess::Uncertain => {
                    m_has_any_free = true;
                    m_uncertain_free = true;
                }
            }
        }
        // 자식 인라인 모듈·`extern crate`·아웃오브라인 `mod` 의 비-값 바인딩도
        // 이름 존재로 센다(타입 이름공간이라 값 확정은 아니다).
        for (open_i, mname) in scopes.mod_block_name.iter().enumerate() {
            if mname.as_deref() == Some(item_name) && scopes.enclosing_block[open_i] == m {
                match vis_access_for_viewers(scopes.mod_block_vis[open_i], scopes, m, viewers_at_m)
                {
                    VisAccess::Definite => m_has_any_free = true,
                    VisAccess::Uncertain => {
                        m_has_any_free = true;
                        m_uncertain_free = true;
                    }
                    VisAccess::None => {}
                }
            }
        }
        for (bs, bvis, bname) in &use_index.non_value_bindings {
            if *bs == m && bname == item_name {
                match vis_access_for_viewers(*bvis, scopes, m, viewers_at_m) {
                    VisAccess::Definite => m_has_any_free = true,
                    VisAccess::Uncertain => {
                        m_has_any_free = true;
                        m_uncertain_free = true;
                    }
                    VisAccess::None => {}
                }
            }
        }
        if (path_uncertain || path_cfg) && m_has_any_free {
            m_uncertain_free = true;
        }
        // 값 생성자(단위·튜플 구조체)는 누적 뷰어 전체에서 확실히 보일 때만
        // 값 이름공간 바인딩으로 확정한다(#1087 BLK-1, #1125 BLK-1a).
        // 가시성이 불확실하면 단락 근거로 쓰지 않고 해석 불가 신호로 떨어뜨려
        // 바깥 스코프 탐색을 계속한다(fail-closed). 보이지 않는 생성자는 무시한다.
        let mut ctor_uncertain = false;
        let ctor_definite = defs.iter().any(|d| {
            if !(d.owner_types.is_empty()
                && d.owner_traits.is_empty()
                && d.name == item_name
                && scopes.enclosing_block[d.start] == m
                && d.kind == "struct"
                && !d.has_body)
            {
                return false;
            }
            match d
                .val_vis
                .map(|val_vis| vis_access_for_viewers(val_vis, scopes, m, viewers_at_m))
            {
                Some(VisAccess::Definite) if !path_uncertain && !path_cfg => true,
                Some(VisAccess::Definite | VisAccess::Uncertain) => {
                    ctor_uncertain = true;
                    false
                }
                _ => false,
            }
        });
        let mut m_val_bound = m_has_val_free || ctor_definite;
        if m_has_any_free {
            matched_any = true;
            found_local_free = true;
            if path_cfg {
                found_cfg_uncertain = true;
            }
        }
        if ctor_definite || ctor_uncertain {
            matched_any = true;
            found_local_free = true;
            if path_cfg {
                found_cfg_uncertain = true;
            }
        }
        if ctor_uncertain {
            found_unresolvable_glob = true;
        }
        if m_val_bound {
            found_val_bound = true;
        }
        let mod_aliases: Vec<(&'a UseAliasTarget, VisAccess)> = use_index
            .aliases
            .get(item_name)
            .map(|v| {
                v.iter()
                    .filter(|cand| cand.scope == m)
                    .map(|cand| (cand, vis_access_for_viewers(cand.vis, scopes, m, viewers_at_m)))
                    .filter(|(_, access)| !matches!(access, VisAccess::None))
                    .collect()
            })
            .unwrap_or_default();
        let definite_aliases: Vec<&'a UseAliasTarget> = mod_aliases
            .iter()
            .filter(|(ut, access)| {
                !path_uncertain
                    && !path_cfg
                    && !ut.cfg_gated
                    && matches!(access, VisAccess::Definite)
            })
            .map(|(ut, _)| *ut)
            .collect();
        let uncertain_aliases: Vec<&'a UseAliasTarget> = mod_aliases
            .iter()
            .filter(|(ut, access)| {
                path_uncertain
                    || path_cfg
                    || ut.cfg_gated
                    || matches!(access, VisAccess::Uncertain)
            })
            .map(|(ut, _)| *ut)
            .collect();

        if !definite_aliases.is_empty() || !uncertain_aliases.is_empty() {
            matched_any = true;
            if path_cfg {
                found_cfg_uncertain = true;
            }
            let aliases_type_only = mod_aliases
                .iter()
                .all(|(ut, _)| alias_is_type_only_or_uncertain(ut, viewers_at_m, scopes, use_index, defs));
            if m_has_val_free {
                found_local_free = true;
                found_val_bound = true;
            } else if m_has_any_free && !aliases_type_only {
                found_local_free = true;
            }
            for next_ut in definite_aliases {
                let (sub_unres, sub_binds, sub_macro, sub_cfg, sub_trunc) =
                    follow_reexported_alias(
                        next_ut,
                        allow_suppress && !m_has_any_free,
                        viewers_at_m,
                        path_cfg,
                        scopes,
                        use_index,
                        defs,
                        &mut branch_targets,
                        in_stack,
                        done,
                    );
                if sub_unres {
                    found_unresolvable_glob = true;
                }
                if sub_macro {
                    found_macro_may_bind = true;
                }
                if sub_cfg || next_ut.cfg_gated || path_cfg {
                    found_cfg_uncertain = true;
                }
                if sub_trunc {
                    found_truncated = true;
                }
                if sub_binds && !sub_cfg {
                    m_val_bound = true;
                    found_val_bound = true;
                }
            }
            for next_ut in uncertain_aliases {
                // 가시성·cfg 불확실: 후보로는 남기되 단락·억제는 하지 않는다.
                found_unresolvable_glob = true;
                let (sub_unres, _sub_binds, sub_macro, sub_cfg, sub_trunc) =
                    follow_reexported_alias(
                        next_ut,
                        false,
                        viewers_at_m,
                        path_cfg,
                        scopes,
                        use_index,
                        defs,
                        &mut branch_targets,
                        in_stack,
                        done,
                    );
                if sub_unres {
                    found_unresolvable_glob = true;
                }
                if sub_macro {
                    found_macro_may_bind = true;
                }
                if sub_cfg || next_ut.cfg_gated || path_cfg {
                    found_cfg_uncertain = true;
                }
                if sub_trunc {
                    found_truncated = true;
                }
            }
            // 명시 별칭이 타입 이름공간 전용일 수 있어(타입 별칭·모듈 별칭 등)
            // 값 이름공간 글로브 재수출을 가리지 않는다. 값 바인딩이 확정된
            // 경우에만 아래 `continue` 로 글로브 확장을 멈추고, 그 외에는
            // 글로브까지 병합한다(fail-closed, 과잉무효화 감수, #1125 BLK-1, #1087 BLK-1).
        }
        if m_uncertain_free {
            matched_any = true;
            found_local_free = true;
            found_unresolvable_glob = true;
        }
        if m_val_bound {
            continue;
        }
        for g in &use_index.scoped_globs {
            if g.scope != m {
                continue;
            }
            // 글로브 재수출(`pub use ...::*;`)의 `use` 아이템 자체도 누적 뷰어 전체에
            // 보여야 한다. 비공개/제한 `use ...::*;` 는 가시성 상한 밖으로 이름을 재수출하지 않는다.
            let g_access = vis_access_for_viewers(g.vis, scopes, m, viewers_at_m);
            if matches!(g_access, VisAccess::None) {
                continue;
            }
            let rebased = rebase_extern_self_path(scopes, use_index, g.scope, g.leading_colon, &g.path);
            if g.leading_colon && rebased.is_none() {
                // 선행 `::` 글로브는 외부 크레이트 모듈이라 로컬로 해소할 수 없다.
                // 동명 로컬 모듈로 따라가면 실제 피호출을 놓치므로 해석 불가로
                // 떨어뜨린다(nb1: 글로브 체인 leading_colon 전파, fail-closed).
                // `extern crate self as name;` 재결박 글로브만 리베이스해 해소한다(#1143 BLK-1).
                found_unresolvable_glob = true;
                continue;
            }
            let next_uncertain = path_uncertain || matches!(g_access, VisAccess::Uncertain);
            let next_cfg = path_cfg || g.cfg_gated;
            // cfg 분기 모듈이 여럿이면 전부 합집합으로 탐색한다(#1135).
            let eff_g_path = rebased.as_deref().unwrap_or(&g.path);
            let (next_mods, cap_truncated) =
                resolve_inline_mod_path(scopes, use_index, m, eff_g_path);
            if cap_truncated {
                // 확정 후보가 일부 수집된 뒤 후속 분기에서 깊이/상태 상한에 걸려 단락된 경우에도
                // 수집되지 않은 후보가 있을 수 있으므로 억제 근거(`mask_sup`)를 끈다(#1153 validNB).
                found_truncated = true;
                found_unresolvable_glob = true;
            }
            if next_mods.is_empty() {
                found_unresolvable_glob = true;
                // 글로브 대상 모듈 자체가 상위 인라인 모듈(루트·self 재결박 포함) 매크로로 생성됐을 가능성.
                for k in (1..eff_g_path.len()).rev() {
                    let (anc_mods, _) =
                        resolve_inline_mod_path(scopes, use_index, m, &eff_g_path[..k]);
                    if !anc_mods.is_empty() {
                        if anc_mods.iter().any(|(anc_mod, _)| {
                            macro_scope_may_bind(use_index, *anc_mod, item_name)
                                || macro_scope_may_bind(use_index, *anc_mod, &eff_g_path[k])
                        }) {
                            found_macro_may_bind = true;
                        }
                        break;
                    }
                }
                if eff_g_path.first().is_some_and(|p0| p0 == "crate")
                    && macro_scope_may_bind(use_index, usize::MAX, item_name)
                {
                    found_macro_may_bind = true;
                }
            }
            for (nm, nm_uncertain) in next_mods {
                let next_viewers = mod_lca(scopes, viewers_at_m, m);
                let nm_cfg = next_cfg || nm_uncertain;
                if visited_mods.insert((nm, next_viewers, next_uncertain, nm_cfg)) {
                    if visited_mods.len() > MAX_REEXPORT_VISIT_STATES {
                        found_unresolvable_glob = true;
                        found_truncated = true;
                        queue.clear();
                        break 'bfs;
                    }
                    queue.push_back((nm, next_viewers, next_uncertain, nm_cfg));
                }
            }
        }
    }

    if matched_any {
        let mask_sup = allow_suppress
            && !found_local_free
            && !found_unresolvable_glob
            && !found_cfg_uncertain
            && !found_truncated;
        for (bt, sup, cfg_u, bt_viewers) in branch_targets {
            // cfg 분기·cfg 글로브 경유 매칭이 섞이면 타깃 전체를 불확실로 표시해
            // 확정·억제 근거로 쓰지 않는다(후보 추적은 유지).
            push_unique_alias_target(
                scopes,
                out,
                bt,
                sup && mask_sup && !cfg_u,
                cfg_u || found_cfg_uncertain,
                bt_viewers,
            );
        }
    }

    (
        matched_any,
        found_local_free,
        found_val_bound,
        found_unresolvable_glob,
        found_macro_may_bind,
        found_cfg_uncertain,
        found_truncated,
    )
}

/// 별칭 재수출 체인을 따라간다. 반환값은 `(해석 불가, 값 바인딩 확정,
/// 매크로 가능성, cfg 불확실, 상한 절단)`이다. 선행 `::` 별칭은 외부 크레이트
/// 경로라 동명 로컬 모듈로 따라가지 않는다(nb1, leading_colon 전파).
#[allow(clippy::too_many_arguments)]
fn follow_reexported_alias<'a>(
    ut: &'a UseAliasTarget,
    allow_suppress: bool,
    viewer_lca: ViewerLca,
    cfg_uncertain: bool,
    scopes: &RustBlockScopes,
    use_index: &'a RustUseIndex,
    defs: &[RustDef],
    out: &mut AliasTargetList<'a>,
    in_stack: &mut std::collections::BTreeSet<usize>,
    done: &mut AliasMemoMap<'a>,
) -> (bool, bool, bool, bool, bool) {
    let ut_ptr = std::ptr::from_ref(ut) as usize;
    let from_mod = scope_mod(scopes, ut.scope);
    let next_viewers = mod_lca(scopes, viewer_lca, from_mod);
    // cfg 문맥(경유 글로브·모듈 분기)과 이 별칭 자체의 cfg 게이트를 합친다.
    let effective_cfg = cfg_uncertain || ut.cfg_gated;
    if in_stack.len() >= 256 || done.len() >= MAX_REEXPORT_VISIT_STATES {
        // 재귀·방문 상태 상한 초과: 스택 오버플로 없이 fail-closed로 종료하고
        // 절단 신호를 올려 호출자가 로컬 후보 전량을 보존하게 한다(#1125 NB-1).
        push_unique_alias_target(scopes, out, ut, false, effective_cfg, next_viewers);
        return (true, false, false, effective_cfg, true);
    }
    if in_stack.contains(&ut_ptr) {
        // 순환 재수출이 있으면 침묵 과소무효화 대신 경로상의 모든 중간 별칭을
        // 억제 불가(`false`) 후보로 남긴다(fail-closed, #1076 BLK-3).
        push_unique_alias_target(scopes, out, ut, false, effective_cfg, next_viewers);
        return (true, false, false, effective_cfg, true);
    }
    let key = (ut_ptr, allow_suppress, next_viewers, effective_cfg);
    if let Some((cached_targets, cached_unres, cached_binds, cached_macro, cached_cfg, cached_trunc)) =
        done.get(&key)
    {
        for &(ct, csup, ccfg, cvw) in cached_targets {
            push_unique_alias_target(
                scopes,
                out,
                ct,
                csup,
                ccfg || effective_cfg,
                mod_lca(scopes, cvw, next_viewers),
            );
        }
        return (
            *cached_unres,
            *cached_binds,
            *cached_macro,
            *cached_cfg || effective_cfg,
            *cached_trunc,
        );
    }
    in_stack.insert(ut_ptr);

    let mut local_out: AliasTargetList<'a> = Vec::new();
    let effective_roots = if ut.roots.last().map(String::as_str) == Some("self") {
        &ut.roots[..ut.roots.len() - 1]
    } else {
        &ut.roots[..]
    };
    // 선행 `::` 별칭은 외부 크레이트 경로라 로컬 모듈로 따라가지 않는다(nb1, leading_colon 전파).
    // 단 `extern crate self as name;` 재결박 별칭은 `crate` 루트 기준 경로로 리베이스해
    // 로컬 모듈·재수출을 추적한다(#1143 BLK-1). 진짜 외부 crate 바인딩은 리베이스하지 않는다.
    let rebound_roots = rebase_extern_self_path(scopes, use_index, ut.scope, ut.leading_colon, effective_roots);
    let local_mod_path_owned: Option<Vec<String>> = if let Some(rebased) = &rebound_roots {
        if rebased.len() >= 2 {
            Some(rebased[..rebased.len() - 1].to_vec())
        } else {
            None
        }
    } else if !ut.leading_colon && effective_roots.len() >= 2 {
        Some(effective_roots[..effective_roots.len() - 1].to_vec())
    } else {
        None
    };
    if let Some(mod_path) = &local_mod_path_owned {
        let (target_mods, path_truncated) =
            resolve_inline_mod_path(scopes, use_index, ut.scope, mod_path);
        if !target_mods.is_empty() {
            let item_name = effective_roots[effective_roots.len() - 1].as_str();
            let mut matched_any = false;
            let mut matched_all = true;
            let mut found_local_free = false;
            let mut val_bound_all = true;
            let mut found_unres_glob = false;
            let mut found_macro = false;
            let mut found_cfg = effective_cfg;
            let mut found_truncated = path_truncated;
            for (target_mod, target_uncertain) in target_mods {
                let mut branch_targets: AliasTargetList<'a> = Vec::new();
                let (matched, m_free, m_val, m_unres, m_macro, m_cfg, m_trunc) =
                    resolve_item_in_inline_mod(
                        target_mod,
                        next_viewers,
                        effective_cfg || target_uncertain,
                        item_name,
                        allow_suppress && !effective_cfg,
                        scopes,
                        use_index,
                        defs,
                        &mut branch_targets,
                        in_stack,
                        done,
                    );
                matched_any |= matched;
                matched_all &= matched;
                found_local_free |= m_free;
                val_bound_all &= m_val;
                found_unres_glob |= m_unres;
                found_macro |= m_macro;
                found_cfg |= m_cfg || target_uncertain;
                found_truncated |= m_trunc;
                // 이 별칭 자체가 cfg 게이트거나 cfg 분기 모듈 경유면
                // 경유해 얻은 대상도 전부 불확실하다.
                for (bt, sup, cfg_u, vw) in branch_targets {
                    push_unique_alias_target(
                        scopes,
                        &mut local_out,
                        bt,
                        sup && !cfg_u && !effective_cfg && !target_uncertain,
                        cfg_u || effective_cfg || target_uncertain,
                        vw,
                    );
                }
            }
            // 값 바인딩 확정은 모든 cfg 분기가 값으로 확정될 때만 성립한다.
            let found_val_bound =
                matched_all && val_bound_all && !found_cfg && !found_truncated;
            if matched_any {
                if found_local_free || found_unres_glob || found_cfg || found_truncated {
                    // 확정 로컬 자유 정의 매칭이면 `allow_suppress` 를 보존한다. 불확실/절단
                    // (`found_unres_glob`/`found_cfg`/`found_truncated`)일 때만 억제를 끈다
                    // (#1143 BLK-2: 불확실 글로브에서 내려온 `allow_suppress=false` 가 보존돼야
                    // 이름 기반 후보 확장이 유지된다).
                    push_unique_alias_target(
                        scopes,
                        &mut local_out,
                        ut,
                        allow_suppress
                            && !found_unres_glob
                            && !found_cfg
                            && !found_truncated,
                        found_cfg,
                        next_viewers,
                    );
                }
                in_stack.remove(&ut_ptr);
                for &(ct, csup, ccfg, cvw) in &local_out {
                    push_unique_alias_target(scopes, out, ct, csup, ccfg, cvw);
                }
                if !found_unres_glob && !found_truncated {
                    done.insert(
                        key,
                        (
                            local_out,
                            false,
                            found_val_bound,
                            found_macro,
                            found_cfg,
                            false,
                        ),
                    );
                }
                return (
                    found_unres_glob,
                    found_val_bound,
                    found_macro,
                    found_cfg,
                    found_truncated,
                );
            }
            let term_binds_val = !found_unres_glob
                && !found_cfg
                && !found_truncated
                && alias_definitely_binds_value(ut, next_viewers, scopes, use_index, defs);
            push_unique_alias_target(
                scopes,
                &mut local_out,
                ut,
                allow_suppress && term_binds_val,
                found_cfg,
                next_viewers,
            );
            in_stack.remove(&ut_ptr);
            for &(ct, csup, ccfg, cvw) in &local_out {
                push_unique_alias_target(scopes, out, ct, csup, ccfg, cvw);
            }
            if !found_unres_glob && !found_truncated {
                done.insert(
                    key,
                    (local_out, false, term_binds_val, found_macro, found_cfg, false),
                );
            }
            return (
                found_unres_glob,
                term_binds_val,
                found_macro,
                found_cfg,
                found_truncated,
            );
        }
        if path_truncated {
            push_unique_alias_target(scopes, &mut local_out, ut, false, effective_cfg, next_viewers);
            in_stack.remove(&ut_ptr);
            for &(ct, csup, ccfg, cvw) in &local_out {
                push_unique_alias_target(scopes, out, ct, csup, ccfg, cvw);
            }
            return (true, false, false, effective_cfg, true);
        }
    }

    // 대상 모듈·단일 세그먼트 대상이 매크로로 생성됐을 가능성: 별칭이 선언된 모듈이나
    // (crate 경로인 경우) 루트에 매크로 호출이 있으면 외부 값으로 확정하지 않는다.
    // `extern crate self as name;` 재결박 리베이스 경로는 크레이트 루트 매크로까지 확인한다.
    let rebound = rebound_roots.is_some();
    let macro_may_bind = (!ut.leading_colon || rebound)
        && (macro_scope_may_bind(use_index, from_mod, &ut.target)
            || effective_roots
                .first()
                .is_some_and(|r| macro_scope_may_bind(use_index, from_mod, r))
            || (rebound
                && (macro_scope_may_bind(use_index, usize::MAX, &ut.target)
                    || effective_roots
                        .get(1)
                        .is_some_and(|r| macro_scope_may_bind(use_index, usize::MAX, r))))
            || (effective_roots.first().is_some_and(|r| r == "crate")
                && (macro_scope_may_bind(use_index, usize::MAX, &ut.target)
                    || effective_roots
                        .get(1)
                        .is_some_and(|r| macro_scope_may_bind(use_index, usize::MAX, r)))));
    let term_binds_val = !macro_may_bind
        && !effective_cfg
        && alias_definitely_binds_value(ut, next_viewers, scopes, use_index, defs);
    push_unique_alias_target(
        scopes,
        &mut local_out,
        ut,
        allow_suppress && term_binds_val,
        effective_cfg,
        next_viewers,
    );
    in_stack.remove(&ut_ptr);
    for &(ct, csup, ccfg, cvw) in &local_out {
        push_unique_alias_target(scopes, out, ct, csup, ccfg, cvw);
    }
    done.insert(
        key,
        (
            local_out,
            macro_may_bind,
            term_binds_val,
            macro_may_bind,
            effective_cfg,
            false,
        ),
    );
    (
        macro_may_bind,
        term_binds_val,
        macro_may_bind,
        effective_cfg,
        false,
    )
}

/// 참조 지점 `idx` 에서 이름 `ident` 에 닿는 `use` 별칭 타깃을 렉시컬 스코프
/// 안쪽부터 수집한다. 반환값은 `(타깃 목록, 매크로 바인딩 가능성, 상한 절단)`이다.
/// 값 바인딩이 확정되지 않은 매칭(타입 전용·cfg·가시성 불확실·해석 불가 글로브)은
/// 바깥 스코프 탐색을 계속한다(fail-closed, 과소무효화 0).
fn collect_active_use_targets<'a>(
    ident: &str,
    idx: usize,
    scopes: &RustBlockScopes,
    use_index: &'a RustUseIndex,
    defs: &[RustDef],
) -> (AliasTargetList<'a>, bool, bool) {
    let mut out: AliasTargetList<'a> = Vec::new();
    let mut macro_may_bind = false;
    // 상한/순환 절단이 한 번이라도 일어나면 실제 피호출 이름을 알 수 없으므로
    // 호출자가 로컬 정의 전량을 후보로 남긴다(과잉무효화, #1125 재검증 A NB-1).
    let mut truncated = false;
    let mut in_stack: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut outer_allow_suppress = true;
    let mut cur_scope = scopes.enclosing_block[idx];

    loop {
        // 불확실한 직접 별칭의 억제 마스킹은 같은 스코프 글로브 탐색이 끝난 뒤
        // 바깥 스코프부터 적용한다. 같은 스코프 글로브가 들여온 확정 외부 값
        // 별칭(허용목록)까지 마스킹하면 음성 대조(죽은 동명 fn 억제)가 깨진다.
        let mut mask_outer_after_scope = false;
        let caller_viewers: ViewerLca = scope_mod(scopes, cur_scope);
        // 이 스코프(모듈/루트)의 매크로 호출이 글로브 재수출·별칭·정의를 생성해
        // `ident` 를 바인딩할 수 있다(INV-06 fail-closed).
        if macro_scope_may_bind(use_index, cur_scope, ident) {
            macro_may_bind = true;
            outer_allow_suppress = false;
        }
        let scope_any_free = scope_has_child_inline_mod(scopes, cur_scope, ident)
            || use_index
                .non_value_bindings
                .iter()
                .any(|(bs, _, bname)| *bs == cur_scope && bname == ident)
            || defs.iter().any(|d| {
                d.owner_types.is_empty()
                    && d.owner_traits.is_empty()
                    && d.name == ident
                    && scopes.enclosing_block[d.start] == cur_scope
            });
        let scope_val_free = defs.iter().any(|d| {
            d.owner_types.is_empty()
                && d.owner_traits.is_empty()
                && d.name == ident
                && scopes.enclosing_block[d.start] == cur_scope
                && def_binds_value_ns(d)
        });
        let direct_aliases: Vec<&'a UseAliasTarget> = use_index
            .aliases
            .get(ident)
            .map(|v| v.iter().filter(|ut| ut.scope == cur_scope).collect())
            .unwrap_or_default();

        if !direct_aliases.is_empty() {
            let allow_sup = outer_allow_suppress && !scope_any_free;
            let mut scope_targets: AliasTargetList<'a> = Vec::new();
            let mut direct_val_bound = scope_val_free;
            let mut direct_unres = false;
            let mut direct_cfg = false;
            let mut direct_truncated = false;
            let mut sub_done: AliasMemoMap<'a> = BTreeMap::new();
            for ut in direct_aliases {
                // `pub(in ...)` 불확실 가시성·해석 불가 글로브 경유 신호를 버리면
                // 명시 `use` 별칭이 실제로 확실한 값 바인딩인 것처럼 단락되어
                // 바깥 스코프 후보를 잃는다(fail-closed, #1125 blk1 재검증 BLK-1).
                let (sub_unres, sub_binds, sub_macro, sub_cfg, sub_trunc) =
                    follow_reexported_alias(
                        ut,
                        allow_sup,
                        caller_viewers,
                        false,
                        scopes,
                        use_index,
                        defs,
                        &mut scope_targets,
                        &mut in_stack,
                        &mut sub_done,
                    );
                direct_unres |= sub_unres;
                if sub_macro {
                    macro_may_bind = true;
                }
                direct_cfg |= sub_cfg || ut.cfg_gated;
                direct_truncated |= sub_trunc;
                if sub_binds && !ut.cfg_gated {
                    direct_val_bound = true;
                }
            }
            truncated |= direct_truncated;
            let all_targets_definite = !scope_targets.is_empty()
                && scope_targets.iter().all(|(ut, _, cfg_u, ut_viewers)| {
                    !cfg_u
                        && alias_definitely_binds_value(ut, *ut_viewers, scopes, use_index, defs)
                });
            if (direct_val_bound || all_targets_definite) && !direct_cfg && !direct_truncated {
                for (bt, sup, cfg_u, vw) in scope_targets {
                    push_unique_alias_target(
                        scopes,
                        &mut out,
                        bt,
                        sup && !direct_unres,
                        cfg_u,
                        vw,
                    );
                }
                return (out, macro_may_bind, truncated);
            }
            // cfg·가시성 불확실·값 바인딩 미증명 직접 별칭은 확정으로 보지 않고
            // 같은 스코프 글로브와 바깥 스코프 탐색을 계속한다(fail-closed).
            // 순수 타입 전용 별칭도 값 이름공간을 가리지 않는다.
            for (bt, _, cfg_u, vw) in scope_targets {
                push_unique_alias_target(scopes, &mut out, bt, false, cfg_u, vw);
            }
            mask_outer_after_scope = true;
        } else if scope_val_free {
            return (out, macro_may_bind, truncated);
        } else if scope_any_free {
            outer_allow_suppress = false;
        }

        let mut glob_matched = false;
        let mut glob_local_free = false;
        let mut glob_val_bound = false;
        let mut glob_unresolvable = false;
        let mut glob_cfg = false;
        let mut glob_truncated = false;
        let mut glob_targets: AliasTargetList<'a> = Vec::new();
        let mut glob_done: AliasMemoMap<'a> = BTreeMap::new();
        // 직접 글로브 수입은 이 스코프 안으로 들여오는 것이라 `use` 가시성은
        // 재수출 판정(resolve_item_in_inline_mod)에서만 쓴다.
        for g in &use_index.scoped_globs {
            if g.scope != cur_scope {
                continue;
            }
            let rebased = rebase_extern_self_path(scopes, use_index, g.scope, g.leading_colon, &g.path);
            if g.leading_colon && rebased.is_none() {
                // 선행 `::` 글로브는 외부 크레이트 모듈이라 해석 불가다.
                // 동명 로컬 모듈로 따라가지 않는다(leading_colon 전파).
                // `extern crate self as name;` 재결박 글로브만 리베이스해 해소한다(#1143 BLK-1).
                glob_unresolvable = true;
                continue;
            }
            // cfg 분기 모듈이 여럿이면 전부 탐색해 합집합으로 모은다.
            let eff_g_path = rebased.as_deref().unwrap_or(&g.path);
            let (target_mods, g_truncated) = resolve_inline_mod_path(
                scopes,
                use_index,
                g.scope,
                eff_g_path,
            );
            if g_truncated {
                glob_truncated = true;
                glob_unresolvable = true;
            }
            if target_mods.is_empty() {
                if !g_truncated {
                    glob_unresolvable = true;
                }
                // 글로브 대상 모듈 자체가 매크로로 생성됐을 가능성.
                for k in (1..eff_g_path.len()).rev() {
                    let (anc_mods, _) =
                        resolve_inline_mod_path(scopes, use_index, g.scope, &eff_g_path[..k]);
                    if !anc_mods.is_empty() {
                        if anc_mods.iter().any(|(anc_mod, _)| {
                            macro_scope_may_bind(use_index, *anc_mod, ident)
                                || macro_scope_may_bind(use_index, *anc_mod, &eff_g_path[k])
                        }) {
                            macro_may_bind = true;
                        }
                        break;
                    }
                }
                if macro_scope_may_bind(use_index, scope_mod(scopes, cur_scope), ident)
                    || (eff_g_path.first().is_some_and(|p0| p0 == "crate")
                        && macro_scope_may_bind(use_index, usize::MAX, ident))
                {
                    macro_may_bind = true;
                }
            }
            for (tm, tm_uncertain) in target_mods {
                let mut branch_targets: AliasTargetList<'a> = Vec::new();
                let (m_hit, m_free, m_val_bound, m_unres, m_macro, m_cfg, m_trunc) =
                    resolve_item_in_inline_mod(
                        tm,
                        caller_viewers,
                        g.cfg_gated || tm_uncertain,
                        ident,
                        outer_allow_suppress && !g.cfg_gated,
                        scopes,
                        use_index,
                        defs,
                        &mut branch_targets,
                        &mut in_stack,
                        &mut glob_done,
                    );
                if m_hit {
                    glob_matched = true;
                    glob_cfg |= g.cfg_gated || m_cfg;
                    for (bt, sup, cfg_u, vw) in branch_targets {
                        push_unique_alias_target(
                            scopes,
                            &mut glob_targets,
                            bt,
                            sup,
                            cfg_u || g.cfg_gated,
                            vw,
                        );
                    }
                }
                glob_local_free |= m_free;
                if m_val_bound && !g.cfg_gated && !m_cfg {
                    glob_val_bound = true;
                }
                glob_unresolvable |= m_unres;
                glob_truncated |= m_trunc;
                if m_macro {
                    macro_may_bind = true;
                }
            }
        }
        truncated |= glob_truncated;
        if glob_matched {
            let all_targets_definite = !glob_targets.is_empty()
                && glob_targets.iter().all(|(ut, _, cfg_u, ut_viewers)| {
                    !cfg_u
                        && alias_definitely_binds_value(ut, *ut_viewers, scopes, use_index, defs)
                });
            if (glob_val_bound || all_targets_definite) && !glob_cfg && !glob_truncated {
                let mask_sup = outer_allow_suppress
                    && !glob_local_free
                    && !glob_unresolvable
                    && !glob_cfg
                    && !glob_truncated;
                for (bt, sup, cfg_u, vw) in glob_targets {
                    push_unique_alias_target(scopes, &mut out, bt, sup && mask_sup, cfg_u, vw);
                }
                return (out, macro_may_bind, truncated);
            }
            // 값 바인딩이 증명되지 않은 글로브 매칭(타입 전용·cfg·불확실)은
            // 바깥 스코프 탐색을 계속한다(#1125 재검증 B BLK-1). 확정 히트의
            // 억제 허용은 히트 단위 cfg 로만 거른다(develop 축).
            let mask_sup = outer_allow_suppress && !glob_local_free && !glob_unresolvable;
            for (bt, sup, cfg_u, vw) in glob_targets {
                push_unique_alias_target(
                    scopes,
                    &mut out,
                    bt,
                    sup && mask_sup && !cfg_u && !glob_truncated,
                    cfg_u,
                    vw,
                );
            }
            if glob_local_free || glob_unresolvable || glob_cfg || glob_truncated {
                outer_allow_suppress = false;
            }
        }
        if glob_unresolvable || glob_truncated {
            outer_allow_suppress = false;
        }
        if mask_outer_after_scope {
            outer_allow_suppress = false;
        }
        if cur_scope == usize::MAX || scopes.mod_block_name[cur_scope].is_some() {
            break;
        }
        cur_scope = scopes.enclosing_block[cur_scope];
    }

    (out, macro_may_bind, truncated)
}

/// 패턴 구간 `toks[pat_start..pat_end]` 에서 새로 도입되는 지역 변수 바인딩 이름과 그 선언 토큰
/// 인덱스를 수집한다. 상수 패턴(`if let MAGIC = x`)이나 열거형 단위 변형을 지역 변수로 오인하지
/// 않도록 `non_fn_def_names` 에 속한 이름은 제외한다(#1060 BLK-2b, BLK-2c).
fn collect_pattern_bindings(
    toks: &[RustTok<'_>],
    pat_start: usize,
    pat_end: usize,
    non_fn_def_names: &std::collections::BTreeSet<&str>,
    names_out: &mut std::collections::BTreeSet<String>,
    positions_out: &mut std::collections::BTreeSet<usize>,
) {
    let mut brace = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut angle = 0i32;
    let mut idx = pat_start;
    while idx < pat_end {
        let t = &toks[idx];
        if t.is_punct("<") {
            angle += 1;
            idx += 1;
            continue;
        } else if angle > 0 {
            if t.is_punct("<<") {
                angle += 2;
            } else if t.is_punct(">") || t.is_punct(">=") {
                angle -= 1;
            } else if t.is_punct(">>") || t.is_punct(">>=") {
                angle = (angle - 2).max(0);
            }
            idx += 1;
            continue;
        }
        if t.is_punct("(") {
            paren += 1;
            idx += 1;
            continue;
        } else if t.is_punct(")") {
            paren = (paren - 1).max(0);
            idx += 1;
            continue;
        } else if t.is_punct("[") {
            bracket += 1;
            idx += 1;
            continue;
        } else if t.is_punct("]") {
            bracket = (bracket - 1).max(0);
            idx += 1;
            continue;
        } else if t.is_punct("{") {
            brace += 1;
            idx += 1;
            continue;
        } else if t.is_punct("}") {
            brace = (brace - 1).max(0);
            idx += 1;
            continue;
        }
        // 최상위 `:` 뒤는 타입 주석이므로 패턴 스캔을 종료한다.
        if brace == 0 && paren == 0 && bracket == 0 && t.is_punct(":") {
            break;
        }
        if t.kind == RustTokKind::Ident
            && t.text != "_"
            && !is_rust_keyword(t.text)
            && !non_fn_def_names.contains(t.name())
            && !t.name().chars().next().is_some_and(|c| c.is_uppercase())
        {
            let prev_colons = idx > 0 && toks[idx - 1].is_punct("::");
            let next_colons = toks.get(idx + 1).is_some_and(|n| n.is_punct("::"));
            let next_ctor = toks
                .get(idx + 1)
                .is_some_and(|n| n.is_punct("(") || n.is_punct("{"));
            let is_struct_pat_label = brace > 0
                && toks.get(idx + 1).is_some_and(|n| n.is_punct(":"))
                && idx > 0
                && (toks[idx - 1].is_punct("{") || toks[idx - 1].is_punct(","));
            if !prev_colons && !next_colons && !next_ctor && !is_struct_pat_label {
                names_out.insert(t.name().to_string());
                positions_out.insert(idx);
            }
        }
        idx += 1;
    }
}

/// 함수 본체 안에서 새로 도입되는 지역 바인딩 하나와, 그 바인딩이 참조를 가리는 토큰 구간
/// `[from, to)` (함수 정의 `start..end` 기준의 절대 토큰 인덱스).
/// #1060 B-2: 함수 전체를 평탄 집합으로 취급하면 블록 밖·선언 이전의 동명 plain `fn` 참조까지
/// 섀도로 오인해 누락하므로, 렉시컬 스코프로 가시 구간을 한정한다.
#[derive(Debug, Clone)]
struct LocalBinding {
    name: String,
    from: usize,
    to: usize,
}

/// 패턴 `toks[pat_start..pat_end]` 의 바인딩을 가시 구간 `[from, to)` 으로 기록한다.
/// 선언 위치는 가시 구간과 무관하게 `positions` 에 남겨 참조 스캔에서 선언 식별자를 건너뛴다.
#[allow(clippy::too_many_arguments)]
fn push_scoped_pattern_bindings(
    toks: &[RustTok<'_>],
    pat_start: usize,
    pat_end: usize,
    non_fn_def_names: &std::collections::BTreeSet<&str>,
    from: usize,
    to: usize,
    bindings: &mut Vec<LocalBinding>,
    positions: &mut std::collections::BTreeSet<usize>,
) {
    let mut names = std::collections::BTreeSet::new();
    let mut pos = std::collections::BTreeSet::new();
    collect_pattern_bindings(
        toks,
        pat_start,
        pat_end,
        non_fn_def_names,
        &mut names,
        &mut pos,
    );
    positions.extend(pos);
    if from < to {
        for name in names {
            bindings.push(LocalBinding { name, from, to });
        }
    }
}

/// 함수 시그니처 닫힘 `)` 뒤에서 본문 여는 `{` 를 찾는다.
/// 각괄호 `<...>` 안 const 식 `{ ... }` 와 괄호·대괄호 안의 중괄호는 본문이 아니다.
fn find_fn_body_brace(toks: &[RustTok<'_>], from: usize, end: usize) -> Option<usize> {
    let mut k = from;
    let mut angle = 0i32;
    let mut brace_in_angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    while k < end {
        let t = &toks[k];
        if brace_in_angle > 0 {
            if t.is_punct("{") {
                brace_in_angle += 1;
            } else if t.is_punct("}") {
                brace_in_angle -= 1;
            }
        } else if paren > 0 || bracket > 0 {
            if t.is_punct("(") {
                paren += 1;
            } else if t.is_punct(")") {
                paren = (paren - 1).max(0);
            } else if t.is_punct("[") {
                bracket += 1;
            } else if t.is_punct("]") {
                bracket = (bracket - 1).max(0);
            }
        } else if angle > 0 {
            if t.is_punct("{") {
                brace_in_angle = 1;
            } else if t.is_punct("<") {
                angle += 1;
            } else if t.is_punct("<<") {
                angle += 2;
            } else if t.is_punct(">") || t.is_punct(">=") {
                angle -= 1;
            } else if t.is_punct(">>") || t.is_punct(">>=") {
                angle = (angle - 2).max(0);
            }
        } else if t.is_punct("<") {
            angle += 1;
        } else if t.is_punct("<<") {
            angle += 2;
        } else if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("{") {
            return Some(k);
        } else if t.is_punct(";") {
            return None;
        }
        k += 1;
    }
    None
}

/// `prev` 토큰이 식(피연산자)을 끝내는지 판정한다. 바로 뒤의 `{` 가 블록 식이 아니라
/// 본문·구조체 블록임을 뜻하는 자리인지 가르는 데 쓴다.
fn tok_ends_operand(t: &RustTok<'_>) -> bool {
    match t.kind {
        RustTokKind::Ident => !matches!(
            t.text,
            "if" | "while"
                | "for"
                | "match"
                | "in"
                | "let"
                | "mut"
                | "ref"
                | "loop"
                | "unsafe"
                | "move"
                | "return"
                | "break"
                | "continue"
                | "async"
                | "const"
                | "static"
                | "else"
                | "dyn"
                | "impl"
                | "yield"
                | "where"
        ),
        RustTokKind::Literal => true,
        RustTokKind::Lifetime => false,
        // `..` 는 범위 식(`for x in 0.. { ... }`, `if let x = .. { ... }`)을,
        // `>>` 는 중첩 제네릭 터보피시(`None::<Option<u32>> { ... }`)를 끝낸다.
        // 빠뜨리면 뒤의 본문 `{` 를 식 위치 블록으로 건너뛰어 과소무효화가 된다.
        RustTokKind::Punct => matches!(t.text, ")" | "]" | "}" | "?" | ">" | ">>" | ".."),
    }
}

/// `>`/`>>` 토큰 `i` 가 `[from, i)` 구간의 `<`/`<<` 와 짝을 이뤄 제네릭 인자 목록을
/// 닫는지 역방향으로 맞춰 본다(#1120 BLK-1). 반환값은 `(여는 괄호 위치, 불확실 여부)`.
///
/// - 균형 잡힌 `()`/`[]`/`{}` 그룹 내부(fn 포인터 괄호·배열 대괄호·상수 제네릭 중괄호·
///   `Fn(..)` 인자 목록)는 통째로 건너뛰고, 각괄호 깊이가 양수인 동안의 토큰(associated-type
///   바인딩 `Item = u32` 의 `=`, 참조-참조 타입 `&&u32` 의 `&&`, `Fn(..) -> ..` 의 화살표,
///   `+ Send` 의 `+` 등)은 경계로 보지 않는다. 이들을 경계로 오인하면 여는 `<` 에 도달하지
///   못해 제네릭 닫힘을 연산자로 잘못 판정하고 실제 본문을 건너뛴다(과소무효화 회귀).
/// - 짝을 찾으면 `(Some(위치), false)`.
/// - 구간 안에서 짝을 못 찾으면 `(None, false)` — 이항 연산자 `>`/`>>` 쪽이다.
/// - 짝 없는 닫힘 괄호가 남거나 각괄호 깊이가 음수가 되면 `(None, true)` — 판정 불가.
fn match_generic_close(toks: &[RustTok<'_>], i: usize, from: usize) -> (Option<usize>, bool) {
    let Some(t) = toks.get(i) else { return (None, false) };
    let mut angle = if t.is_punct(">>") {
        2i32
    } else if t.is_punct(">") {
        1i32
    } else {
        return (None, false);
    };
    let mut group = 0i32;
    let mut j = i;
    while j > from {
        j -= 1;
        let n = &toks[j];
        if group > 0 {
            if n.is_punct(")") || n.is_punct("]") || n.is_punct("}") {
                group += 1;
            } else if n.is_punct("(") || n.is_punct("[") || n.is_punct("{") {
                group -= 1;
            }
            continue;
        }
        if n.is_punct(")") || n.is_punct("]") || n.is_punct("}") {
            group += 1;
            continue;
        }
        if n.is_punct("(") || n.is_punct("[") || n.is_punct("{") {
            // 구간 안에서 짝을 이루지 못하는 여는 괄호: 식 경계를 넘었다.
            return (None, false);
        }
        if n.is_punct("<") {
            angle -= 1;
        } else if n.is_punct("<<") {
            angle -= 2;
        } else if n.is_punct(">") {
            angle += 1;
        } else if n.is_punct(">>") {
            angle += 2;
        }
        if angle == 0 {
            return (Some(j), false);
        }
        if angle < 0 {
            return (None, true);
        }
    }
    (None, group > 0)
}

/// `>`/`>>` 토큰 `i` 가 확신 가능한 터보피시(`::<...>`)를 닫아 뒤 `{` 가 제어문 본문임을
/// 판정한다. 확신 못 하는 제네릭 닫힘(`as Option<..>`)이나 이항 연산자는 `false` 를
/// 돌려주고, 호출부가 `angle_before_block_is_ambiguous` 로 모호 여부를 가른다.
fn tok_ends_operand_before_block(toks: &[RustTok<'_>], i: usize, from: usize) -> bool {
    let Some(t) = toks.get(i) else { return false };
    if !t.is_punct(">") && !t.is_punct(">>") {
        return tok_ends_operand(t);
    }
    match match_generic_close(toks, i, from) {
        (Some(opener), _) => opener > 0 && toks[opener - 1].is_punct("::"),
        (None, _) => false,
    }
}

/// 확신 못 하는 `>`/`>>` 뒤 `{` 가 모호한지 판정한다(#1120 BLK-1).
///
/// `>`/`>>` 가 구간(`from`..`i`) 안에서 제네릭 인자 목록을 닫는 짝(`<`/`<<`)을 이루거나,
/// 짝 없는 닫힘 괄호로 판정이 불확실하면 모호하다고 본다. 이때 뒤 `{` 를 이항 연산자 RHS
/// 블록으로 건너뛰고 계속 찾으면 세미콜론 없는 후속 독립 블록을 본문으로 캡처해 패턴
/// 바인딩이 새어 나가므로(과소무효화), 호출부는 `None`(바인딩 미등록, 과잉무효화
/// degrade)으로 접어야 한다. 짝이 없으면 `>`/`>>` 는 이항 연산자임이 확정되며 뒤 블록은
/// RHS 블록으로 건너뛰어도 안전하다. 균형 그룹 안의 `<` 와 제네릭 인자 내부의
/// `=`·`&&` 등은 `match_generic_close` 가 짝 판정에서 제외한다.
fn angle_before_block_is_ambiguous(toks: &[RustTok<'_>], i: usize, from: usize) -> bool {
    let (opener, uncertain) = match_generic_close(toks, i, from);
    opener.is_some() || uncertain
}

/// 제어식(`if`/`while`/`for`/`match`) 뒤에서 본문(또는 match 갈래) 여는 `{` 를 찾는다.
///
/// #1060 B-2 BLK-1: 스크루티니/iter/조건 식 자체의 블록 식 `{ ... }` 는 본문이 아니다.
/// - 식 위치(피연산자가 와야 할 자리)의 `{` 는 대응 `}` 까지 건너뛴다.
/// - `if let`/`while let` 의 패턴(구조체 패턴 중괄호 포함)은 최상위 `=` 까지 건너뛴 뒤 식을 스캔한다.
///   이 `let` 건너뜀은 조건 `let` 이 올 수 있는 `if`/`while` 호출(`allow_let`)에서만 허용한다.
///   `for`/`match` 스캔에서 최상위 `let` 을 만나면 본문을 이미 놓친 것이므로 후속 문장의
///   `let ... = Out { ... }` 블록을 본문으로 오인하지 않도록 `None` 으로 degrade 한다.
/// - 스크루티니 최상위 반환형 명시 클로저(`|| -> T { ... }`, `|x| -> T { ... }`)의 본문
///   블록은 제어문 본문이 아니므로 반환형과 함께 건너뛴다(반환형 끝 식별자가 피연산자
///   종료로 보여 본문으로 오인되는 것을 막는다).
/// - 최상위 중첩 제어식(`if`/`while`/`for`/`match`/`loop`)과 제어식 본문을 가진
///   scrutinee 클로저는 그 제어식 전체(`control_expr_end`)를 건너뛴 뒤 계속 찾는다
///   (#1120 합당 NB-2). 제어식 끝을 확정할 수 없으면 `None`(호출부는 바인딩을
///   등록하지 않아 과잉무효화 방향으로 degrade).
/// - 확신 못 하는 `>`/`>>` 뒤 `{` 중 모호한 경우(제네릭 닫힘일 수 있음)는 그 블록을
///   건너뛰고 계속 찾지 않고 `None` 으로 degrade 한다. 건너뛴 뒤의 `} {` 형태는
///   RHS 블록 뒤 실제 본문과 본문 뒤 후속 독립 블록이 토큰만으로 구분되지 않는다
///   (#1120 BLK-1). `<` 계열이 구간에 없어 연산자로 확정된 경우만 RHS 블록을
///   건너뛴다.
/// - `break`/`continue`(레이블 포함) 바로 뒤 `{` 는 break 값 블록이 아니라 제어문
///   본문이다(#1124 BLK-1, `NO_STRUCT_LITERAL` 헤더). 뒤 형제 블록을 본문으로
///   오등록하면 패턴 바인딩이 새어 과소무효화가 된다.
/// - 블록이 뒤따르지 않는 `unsafe`/`try` 와, 블록·클로저가 뒤따르지 않는
///   `async`/`move` 는 경계 확정 불가로 `None` degrade 한다(#1124 NB-1).
///   `async move { ... }`/`move |..|` 처럼 경계가 확정되는 형태는 그대로 스캔한다.
/// - 최상위 `else`/`}`/`=>` 와 짝 없는 닫힘 괄호는 본문 경계를 이미 놓친
///   신호라 `None`(fail-closed)으로 접는다(#1124).
/// - `..` 뒤 본문, 확신 가능한 터보피시 뒤 본문, 반환형 명시 클로저와 중첩
///   제어식 scrutinee 는 위 규칙으로 경계가 확정되므로 degrade 하지 않는다.
///   (#1124 의 일괄 degrade 보다 #1120 의 정밀 판정이 우선하며, 모호한
///   `>`/`>>` 구간은 여전히 `None` 으로 접어 과소무효화 0 을 유지한다.)
fn find_control_block_open(
    toks: &[RustTok<'_>],
    from: usize,
    limit: usize,
    allow_let: bool,
) -> Option<usize> {
    find_control_block_open_depth(toks, from, limit, allow_let, 0)
}

fn find_control_block_open_depth(
    toks: &[RustTok<'_>],
    from: usize,
    limit: usize,
    allow_let: bool,
    depth: usize,
) -> Option<usize> {
    if depth > 64 {
        return None;
    }
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut k = from;
    while k < limit {
        let t = &toks[k];
        if t.is_punct("(") {
            paren += 1;
            k += 1;
            continue;
        }
        if t.is_punct(")") {
            if paren == 0 {
                return None;
            }
            paren -= 1;
            k += 1;
            continue;
        }
        if t.is_punct("[") {
            bracket += 1;
            k += 1;
            continue;
        }
        if t.is_punct("]") {
            if bracket == 0 {
                return None;
            }
            bracket -= 1;
            k += 1;
            continue;
        }
        if paren > 0 || bracket > 0 {
            k += 1;
            continue;
        }
        if t.is_punct("}") || t.is_punct("=>") || t.is_ident("else") {
            return None;
        }
        if (t.is_ident("unsafe") || t.is_ident("try"))
            && !toks.get(k + 1).is_some_and(|n| n.is_punct("{"))
        {
            return None;
        }
        if t.is_ident("async") {
            let next_ok = toks
                .get(k + 1)
                .is_some_and(|n| n.is_punct("{") || n.is_punct("|") || n.is_punct("||"))
                || (toks.get(k + 1).is_some_and(|n| n.is_ident("move"))
                    && toks
                        .get(k + 2)
                        .is_some_and(|n| n.is_punct("{") || n.is_punct("|") || n.is_punct("||")));
            if !next_ok {
                return None;
            }
        }
        if t.is_ident("move")
            && !toks
                .get(k + 1)
                .is_some_and(|n| n.is_punct("{") || n.is_punct("|") || n.is_punct("||"))
        {
            return None;
        }
        if t.is_ident("let") {
            if !allow_let {
                return None;
            }
            // 패턴을 최상위 `=` 까지 건너뛴다(구조체 패턴 중괄호·튜플/슬라이스 패턴 포함).
            let mut d = 0i32;
            let mut m = k + 1;
            let mut eq = None;
            while m < limit {
                let tm = &toks[m];
                if tm.is_punct("(") || tm.is_punct("[") || tm.is_punct("{") {
                    d += 1;
                } else if tm.is_punct(")") || tm.is_punct("]") || tm.is_punct("}") {
                    if d == 0 {
                        break;
                    }
                    d -= 1;
                } else if d == 0 && tm.is_punct("=") {
                    eq = Some(m);
                    break;
                } else if d == 0 && (tm.is_punct(";") || tm.is_punct("{")) {
                    break;
                }
                m += 1;
            }
            let Some(e) = eq else { return None };
            k = e + 1;
            continue;
        }
        if t.is_ident("if")
            || t.is_ident("while")
            || t.is_ident("match")
            || t.is_ident("loop")
            || (t.is_ident("for") && !toks.get(k + 1).is_some_and(|n| n.is_punct("<")))
        {
            // 중첩 제어식(scrutinee/조건 안 if-else·match 등)은 그 전체를
            // 건너뛴다. 끝을 확정 못 하면 degrade 한다(#1120 합당 NB-2).
            match control_expr_end(toks, k, limit, depth + 1) {
                Some(end) if end > k => {
                    k = end;
                    continue;
                }
                _ => return None,
            }
        }
        if t.kind == RustTokKind::Lifetime
            && toks.get(k + 1).is_some_and(|n| n.is_punct(":"))
            && toks.get(k + 2).is_some_and(|n| {
                n.is_ident("if")
                    || n.is_ident("while")
                    || n.is_ident("match")
                    || n.is_ident("loop")
                    || (n.is_ident("for")
                        && !toks.get(k + 3).is_some_and(|m| m.is_punct("<")))
                    || n.is_punct("{")
            })
        {
            match control_expr_end(toks, k, limit, depth + 1) {
                Some(end) if end > k => {
                    k = end;
                    continue;
                }
                _ => return None,
            }
        }
        if (t.is_punct("||") || t.is_punct("|"))
            && k > 0
            && (!tok_ends_operand(&toks[k - 1]) || toks[k - 1].is_punct(".."))
        {
            // 식 위치의 클로저다(피연산자 뒤 `||`/`|` 는 논리합·비트 OR 라 여기 오지 않는다.
            // 단 `..` 는 `{` 앞에서는 RangeFrom/RangeFull 종료지만 `||`/`|` 앞에서는 우변
            // 클로저를 받는 전위 RangeTo 연산자이므로 식 위치로 인정한다).
            // 매개변수 닫는 `|` 를 찾고, 반환형(`-> T`)이 명시됐으면 반환형과 본문 블록을
            // 건너뛴다. 반환형이 없으면 본문 `{` 앞 토큰이 `|` 라 아래 식 위치 블록
            // 건너뜀이 그대로 처리한다.
            let params_close = if t.is_punct("||") {
                Some(k)
            } else {
                let mut d = 0i32;
                let mut m = k + 1;
                let mut close = None;
                while m < limit {
                    let tm = &toks[m];
                    if tm.is_punct("(") || tm.is_punct("[") || tm.is_punct("{") {
                        d += 1;
                    } else if tm.is_punct(")") || tm.is_punct("]") || tm.is_punct("}") {
                        if d == 0 {
                            break;
                        }
                        d -= 1;
                    } else if d == 0 && tm.is_punct("|") {
                        close = Some(m);
                        break;
                    } else if d == 0 && tm.is_punct(";") {
                        break;
                    }
                    m += 1;
                }
                close
            };
            if let Some(cb) = params_close {
                if toks.get(cb + 1).is_some_and(|n| n.is_punct("->")) {
                    // 반환형을 건너뛰어 본문 여는 `{` 를 찾는다. 상수 제네릭 `{ ... }` 블록
                    // 안의 `<`/`>`/`>>` 가 바깥 제네릭 각괄호 깊이를 깨지 않도록 중괄호 내부를
                    // 먼저 격리하고, `<<` 토큰(`d_angle += 2`)도 함께 추적한다.
                    let mut d_paren = 0i32;
                    let mut d_bracket = 0i32;
                    let mut d_angle = 0i32;
                    let mut d_brace = 0i32;
                    let mut m = cb + 2;
                    let mut body_open = None;
                    while m < limit {
                        let tm = &toks[m];
                        if d_brace > 0 {
                            if tm.is_punct("{") {
                                d_brace += 1;
                            } else if tm.is_punct("}") {
                                d_brace -= 1;
                            }
                            m += 1;
                            continue;
                        }
                        if tm.is_punct("(") {
                            d_paren += 1;
                        } else if tm.is_punct(")") {
                            if d_paren == 0 {
                                break;
                            }
                            d_paren -= 1;
                        } else if tm.is_punct("[") {
                            d_bracket += 1;
                        } else if tm.is_punct("]") {
                            if d_bracket == 0 {
                                break;
                            }
                            d_bracket -= 1;
                        } else if tm.is_punct("{") {
                            if d_paren == 0 && d_bracket == 0 && d_angle == 0 {
                                body_open = Some(m);
                                break;
                            }
                            d_brace = 1;
                        } else if tm.is_punct("}") {
                            break;
                        } else if d_paren == 0 && d_bracket == 0 {
                            if tm.is_punct("<") {
                                d_angle += 1;
                            } else if tm.is_punct("<<") {
                                d_angle += 2;
                            } else if d_angle > 0 && (tm.is_punct(">") || tm.is_punct(">=")) {
                                d_angle -= 1;
                            } else if d_angle > 0 && (tm.is_punct(">>") || tm.is_punct(">>=")) {
                                d_angle = (d_angle - 2).max(0);
                            } else if d_angle == 0 && tm.is_punct(";") {
                                break;
                            }
                        }
                        m += 1;
                    }
                    let Some(open) = body_open else { return None };
                    // 클로저 본문 블록을 대응 `}` 까지 건너뛴다.
                    let mut d = 0i32;
                    let mut m = open;
                    let mut close = None;
                    while m < limit {
                        if toks[m].is_punct("{") {
                            d += 1;
                        } else if toks[m].is_punct("}") {
                            d -= 1;
                            if d == 0 {
                                close = Some(m);
                                break;
                            }
                        }
                        m += 1;
                    }
                    let Some(c) = close else { return None };
                    k = c + 1;
                    continue;
                }
                // 반환형이 없어도 매개변수 목록 자체는 건너뛴다. 구조체 패턴
                // 매개변수(`|S { v }: S|`)의 `{` 를 본문으로 오인하면 안 된다.
                k = cb + 1;
                continue;
            }
        }
        if t.is_punct("{") {
            // `break`/`continue` 뒤 맨 `{ ... }` 는 break 값 블록으로 소비되지 않고
            // 제어문 본문으로 파싱된다(#1124 BLK-1). 레이블 형태도 같다.
            if k > 0
                && (toks[k - 1].is_ident("break")
                    || toks[k - 1].is_ident("continue")
                    || (toks[k - 1].kind == RustTokKind::Lifetime
                        && k >= 2
                        && (toks[k - 2].is_ident("break")
                            || toks[k - 2].is_ident("continue"))))
            {
                return Some(k);
            }
            if k > 0 && tok_ends_operand_before_block(toks, k - 1, from) {
                return Some(k);
            }
            if k > 0
                && (toks[k - 1].is_punct(">") || toks[k - 1].is_punct(">>"))
                && angle_before_block_is_ambiguous(toks, k - 1, from)
            {
                return None;
            }
            // 식 위치의 블록 식(`if { ... }`, `x && { ... }`, `for x in { ... }`, `m! { ... }`,
            // `unsafe { ... }` 등)은 대응 `}` 까지 건너뛴다.
            let mut d = 0i32;
            let mut m = k;
            let mut close = None;
            while m < limit {
                if toks[m].is_punct("{") {
                    d += 1;
                } else if toks[m].is_punct("}") {
                    d -= 1;
                    if d == 0 {
                        close = Some(m);
                        break;
                    }
                }
                m += 1;
            }
            let Some(c) = close else { return None };
            k = c + 1;
            continue;
        }
        if t.is_punct(";") {
            return None;
        }
        k += 1;
    }
    None
}

/// 여는 `{`(`open`)에 대응하는 `}` 다음 위치. 못 찾으면 `None`.
fn skip_brace_block(toks: &[RustTok<'_>], open: usize, limit: usize) -> Option<usize> {
    let mut d = 0i32;
    let mut m = open;
    while m < limit {
        if toks[m].is_punct("{") {
            d += 1;
        } else if toks[m].is_punct("}") {
            d -= 1;
            if d == 0 {
                return Some(m + 1);
            }
        }
        m += 1;
    }
    None
}

/// `k` 에서 시작하는 제어식(`if`/`while`/`for`/`match`/`loop`, 레이블 접두
/// 포함)이 끝나는 토큰 위치(배타). 본문 블록(과 `else` 갈래)까지만 포함하고
/// 후위 연산·이항 연산은 포함하지 않는다. 경계를 확정할 수 없으면 `None`
/// 이라 호출부는 과잉무효화 방향으로 degrade 한다(#1120 합당 NB-2).
fn control_expr_end(
    toks: &[RustTok<'_>],
    k: usize,
    limit: usize,
    depth: usize,
) -> Option<usize> {
    if depth > 64 || k >= limit {
        return None;
    }
    let t = &toks[k];
    if t.kind == RustTokKind::Lifetime
        && toks.get(k + 1).is_some_and(|n| n.is_punct(":"))
    {
        let inner = k + 2;
        if inner < limit && toks[inner].is_punct("{") {
            return skip_brace_block(toks, inner, limit);
        }
        return control_expr_end(toks, inner, limit, depth + 1);
    }
    if t.is_ident("loop") {
        let open = k + 1;
        if open < limit && toks[open].is_punct("{") {
            return skip_brace_block(toks, open, limit);
        }
        return None;
    }
    if t.is_ident("for") {
        if toks.get(k + 1).is_some_and(|n| n.is_punct("<")) {
            return None;
        }
        let in_idx = find_for_in(toks, k + 1, limit)?;
        let open = find_control_block_open_depth(toks, in_idx + 1, limit, false, depth + 1)?;
        return skip_brace_block(toks, open, limit);
    }
    if t.is_ident("match") {
        let open = find_control_block_open_depth(toks, k + 1, limit, false, depth + 1)?;
        return skip_brace_block(toks, open, limit);
    }
    if t.is_ident("while") {
        let open = find_control_block_open_depth(toks, k + 1, limit, true, depth + 1)?;
        return skip_brace_block(toks, open, limit);
    }
    if t.is_ident("if") {
        let open = find_control_block_open_depth(toks, k + 1, limit, true, depth + 1)?;
        let after_then = skip_brace_block(toks, open, limit)?;
        if after_then < limit && toks[after_then].is_ident("else") {
            let else_body = after_then + 1;
            if else_body < limit && toks[else_body].is_ident("if") {
                return control_expr_end(toks, else_body, limit, depth + 1);
            }
            if else_body < limit && toks[else_body].is_punct("{") {
                return skip_brace_block(toks, else_body, limit);
            }
            return None;
        }
        return Some(after_then);
    }
    None
}

/// `for` 패턴 시작 뒤 최상위 `in` 키워드 위치를 찾는다.
fn find_for_in(toks: &[RustTok<'_>], from: usize, limit: usize) -> Option<usize> {
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut k = from;
    while k < limit {
        let t = &toks[k];
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren = (paren - 1).max(0);
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket = (bracket - 1).max(0);
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            if brace == 0 {
                break;
            }
            brace -= 1;
        }
        if paren == 0 && bracket == 0 && brace == 0 {
            if t.is_ident("in") {
                return Some(k);
            }
            if t.is_punct(";") {
                break;
            }
        }
        k += 1;
    }
    None
}

/// `let` 문 초기화 식(`from` 은 `=` 또는 `;`)을 지나 최상위 종료 `;` 를 찾는다.
/// 같은 블록의 닫힘 `}` 까지 못 찾으면 `None`.
fn find_stmt_semicolon(
    toks: &[RustTok<'_>],
    from: usize,
    block_end: usize,
    limit: usize,
) -> Option<usize> {
    let mut d = 0i32;
    let mut k = from;
    let stop = block_end.min(limit);
    while k < stop {
        let t = &toks[k];
        if t.is_punct("(") || t.is_punct("[") || t.is_punct("{") {
            d += 1;
        } else if t.is_punct(")") || t.is_punct("]") || t.is_punct("}") {
            if d == 0 {
                return None;
            }
            d -= 1;
        } else if d == 0 && t.is_punct(";") {
            return Some(k);
        }
        k += 1;
    }
    None
}

/// 대응하는 닫힘 `}` 위치를 찾는다(중첩 `{}` 깊이 추적). 못 찾으면 `None`.
fn match_brace_close_index(toks: &[RustTok<'_>], open: usize, limit: usize) -> Option<usize> {
    let mut d = 0i32;
    let mut k = open;
    while k < limit {
        if toks[k].is_punct("{") {
            d += 1;
        } else if toks[k].is_punct("}") {
            d -= 1;
            if d == 0 {
                return Some(k);
            }
        }
        k += 1;
    }
    None
}

/// 경계 미확정(degraded) 제어문(`if`/`while`/`for`/`match`/`loop`)의 본문 여는 `{` 위치를
/// 휴리스틱으로 찾는다(#1124 BLK-2/NB-1/NB-2). `kw` 는 제어 키워드 토큰 인덱스다.
/// 헤더 식 안의 괄호·대괄호·중괄호와 클로저 본문·내포 제어 흐름 식을 건너뛰며,
/// 피연산자가 끝난 뒤(또는 `..`/`..=` 뒤)의 최상위 `{` 를 제어문 본문으로 본다.
/// `>`/`>>` 바로 뒤 `{` 는 비교 피연산자 블록과 제네릭·const-generic 경로 뒤 제어문 본문이
/// 토큰만으로 모호하므로(`find_control_block_open` 과 같은 판정) 건너뛰지 않고 즉시 `None`
/// (fail-closed)을 반환한다 — 바깥 제어문에서는 degrade 를 유지하고, 내포 제어식 경계 스캔
/// (`closure_body_end -> degraded_control_expr_end`)에서는 바깥 제어문 본문을 삼키지 않게 한다
/// (#1124 BLK-2/BLK-3). 또한 무인자 클로저(`|| ...`)를 건너뛰고, 미소비 최상위 `->` 역시
/// 반환형 뒤 클로저 본문 `{` 와 제어문 본문 경계가 모호하므로 `None`(fail-closed)으로 둔다(#1124 BLK-4).
/// 확정할 수 없으면 `None`(fail-closed: 호출자는 degrade 를 유지한 채 과잉무효화 방향으로 둔다).
fn degraded_control_body_open(toks: &[RustTok<'_>], kw: usize, limit: usize) -> Option<usize> {
    let kw_text = toks.get(kw)?.text;
    if kw_text == "loop" {
        return toks
            .get(kw + 1)
            .filter(|t| t.is_punct("{"))
            .map(|_| kw + 1);
    }
    let from = if kw_text == "for" {
        find_for_in(toks, kw + 1, limit)? + 1
    } else {
        kw + 1
    };
    let mut k = from;
    let mut d = 0i32;
    let mut expect_op = true;
    let mut in_pat = false;
    while k < limit {
        let t = &toks[k];
        if t.is_punct("(") || t.is_punct("[") {
            d += 1;
            k += 1;
            continue;
        }
        if t.is_punct(")") || t.is_punct("]") {
            if d == 0 {
                return None;
            }
            d -= 1;
            if d == 0 {
                expect_op = false;
            }
            k += 1;
            continue;
        }
        if t.is_punct("{") {
            if d == 0 && !in_pat && k > from && matches!(toks[k - 1].text, ">" | ">>") {
                return None;
            }
            if d == 0
                && !in_pat
                && (!expect_op
                    || (k > from && matches!(toks[k - 1].text, ".." | "..=")))
            {
                return Some(k);
            }
            let close = match_brace_close_index(toks, k, limit)?;
            k = close + 1;
            if d == 0 {
                expect_op = false;
            }
            continue;
        }
        if t.is_punct("}") {
            // 중괄호는 위 `{` 분기에서 통째로 건너뛰므로 최상위 `}` 는 예상 밖이다.
            return None;
        }
        if d == 0 {
            if t.is_punct(";") || t.is_punct("=>") || t.is_punct("->") {
                return None;
            }
            if t.is_punct(",") {
                // 범용 인자(`foo::<A, B>`)의 쉼표는 헤더 종료가 아니다(BLK-2).
                expect_op = true;
                k += 1;
                continue;
            }
            if t.is_punct("||") && !in_pat && expect_op {
                let empty = std::collections::BTreeSet::new();
                let body_to = closure_body_end(toks, k + 1, limit, &empty, true);
                if body_to <= k + 1 || body_to >= limit {
                    return None;
                }
                k = body_to;
                expect_op = false;
                continue;
            }
            if t.is_punct("|") && is_closure_param_open_basic(toks, k) {
                let mut m = k + 1;
                let mut cd = 0i32;
                let mut close_bar = None;
                while m < limit {
                    let tm = &toks[m];
                    if tm.is_punct("(") || tm.is_punct("[") || tm.is_punct("{") {
                        cd += 1;
                    } else if tm.is_punct(")") || tm.is_punct("]") || tm.is_punct("}") {
                        if cd == 0 {
                            break;
                        }
                        cd -= 1;
                    } else if cd == 0 && tm.is_punct("|") {
                        close_bar = Some(m);
                        break;
                    } else if cd == 0 && tm.is_punct(";") {
                        break;
                    }
                    m += 1;
                }
                let cb = close_bar?;
                let empty = std::collections::BTreeSet::new();
                let body_to = closure_body_end(toks, cb + 1, limit, &empty, true);
                if body_to <= cb + 1 || body_to >= limit {
                    return None;
                }
                k = body_to;
                expect_op = false;
                continue;
            }
            if t.kind == RustTokKind::Ident {
                if t.is_ident("let") {
                    // `let` 패턴 구간의 구조체 패턴 중괄호(`Foo { x }`)는 본문이 아니다.
                    in_pat = true;
                    expect_op = true;
                    k += 1;
                    continue;
                }
                if matches!(t.text, "if" | "match" | "loop" | "while" | "for") {
                    let end = degraded_control_expr_end(toks, k, limit)?;
                    k = end;
                    expect_op = false;
                    continue;
                }
                if t.is_ident("else") {
                    return None;
                }
                expect_op = matches!(
                    t.text,
                    "return"
                        | "as"
                        | "mut"
                        | "ref"
                        | "in"
                        | "const"
                        | "static"
                        | "yield"
                        | "unsafe"
                        | "try"
                        | "async"
                        | "move"
                );
            } else if t.kind == RustTokKind::Literal || t.is_punct("?") {
                expect_op = false;
            } else if t.kind == RustTokKind::Punct {
                if t.is_punct("=") {
                    in_pat = false;
                }
                expect_op = true;
            }
        }
        k += 1;
    }
    None
}

/// 경계 미확정 헤더 안의 제어 흐름 식(`if`/`match`/`loop`/`while`/`for`)이 끝나는
/// 다음 토큰 위치(배타)를 구한다(#1124 NB-1). 경계를 확정할 수 없으면 `None`.
fn degraded_control_expr_end(toks: &[RustTok<'_>], kw: usize, limit: usize) -> Option<usize> {
    let kw_text = toks.get(kw)?.text;
    match kw_text {
        "loop" => {
            let open = degraded_control_body_open(toks, kw, limit)?;
            let close = match_brace_close_index(toks, open, limit)?;
            Some(close + 1)
        }
        "if" => {
            let then_open = find_control_block_open(toks, kw + 1, limit, true)
                .or_else(|| degraded_control_body_open(toks, kw, limit))?;
            let then_close = match_brace_close_index(toks, then_open, limit)?;
            let mut end = then_close + 1;
            if toks.get(end).is_some_and(|t| t.is_ident("else")) {
                let e = end + 1;
                if toks.get(e).is_some_and(|t| t.is_punct("{")) {
                    end = match_brace_close_index(toks, e, limit)? + 1;
                } else if toks.get(e).is_some_and(|t| t.is_ident("if")) {
                    end = degraded_control_expr_end(toks, e, limit)?;
                } else {
                    return None;
                }
            }
            Some(end)
        }
        "for" => {
            let open = degraded_control_body_open(toks, kw, limit)?;
            let close = match_brace_close_index(toks, open, limit)?;
            Some(close + 1)
        }
        "match" | "while" => {
            let open = find_control_block_open(toks, kw + 1, limit, kw_text == "while")
                .or_else(|| degraded_control_body_open(toks, kw, limit))?;
            let close = match_brace_close_index(toks, open, limit)?;
            Some(close + 1)
        }
        _ => None,
    }
}

/// 경계 미확정(degraded) 제어문 헤더 상태(#1124 BLK-2/NB-2).
/// degrade 당시의 중괄호·괄호·대괄호 깊이와, 휴리스틱으로 찾은 제어문 본문 `{` 위치를 함께
/// 기억해 헤더 최상위 경계에서만 해제하고 제어문 본문 뒤 다음 클로저로 전염되지 않게 한다.
#[derive(Clone, Copy)]
struct DegradedCtrl {
    block_depth: usize,
    paren_depth: i32,
    bracket_depth: i32,
    body_open: Option<usize>,
}

impl DegradedCtrl {
    fn new(
        toks: &[RustTok<'_>],
        kw: usize,
        block_depth: usize,
        paren_depth: i32,
        bracket_depth: i32,
        limit: usize,
    ) -> Self {
        Self {
            block_depth,
            paren_depth,
            bracket_depth,
            body_open: degraded_control_body_open(toks, kw, limit),
        }
    }

    /// 헤더 최상위(degrade 시작과 같은 중괄호·괄호·대괄호 깊이)인지.
    fn at_header_level(&self, block_depth: usize, paren_depth: i32, bracket_depth: i32) -> bool {
        self.block_depth == block_depth
            && self.paren_depth == paren_depth
            && self.bracket_depth == bracket_depth
    }
}

/// 본문 스캔 루프 한 토큰에서 degraded 제어문 상태를 갱신한다(#1124 BLK-2/NB-2).
/// `block_depth` 는 `}` 를 pop 한 뒤의 현재 중괄호 깊이, `paren_depth`/`bracket_depth` 는
/// `)`/`]` 를 반영한 뒤의 현재 깊이다.
fn update_degraded_ctrl(
    degraded: &mut Option<DegradedCtrl>,
    tok: &RustTok<'_>,
    idx: usize,
    block_depth: usize,
    paren_depth: i32,
    bracket_depth: i32,
) {
    let Some(d) = *degraded else { return };
    if d.body_open == Some(idx) {
        *degraded = None;
        return;
    }
    if tok.is_punct("}") && block_depth < d.block_depth {
        *degraded = None;
        return;
    }
    if (tok.is_punct(";") || tok.is_punct("=>"))
        && d.at_header_level(block_depth, paren_depth, bracket_depth)
    {
        *degraded = None;
    }
}

/// 클로저 매개변수 닫힘 `|` 뒤 본문 식이 끝나는 토큰 위치(배타)를 구한다.
///
/// 합집합 판정(#1120 + #1124):
/// - 반환형 명시 클로저(`|..| -> Ret { body }`): Rust 문법상 본문은 반드시 단일
///   블록 식이므로 반환형 뒤 첫 최상위 `{ ... }` 의 닫힘 다음 위치까지만 가시
///   구간으로 본다(못 찾으면 `from`). 확정된 제어문 본문 여는 중괄호
///   (`resolved_ctrl_opens`)와 겹치면 빈 구간으로 접는다.
/// - 본문 블록 `{ ... }`·`match`/`if` 블록은 중괄호 깊이로, 식 본문은 최상위
///   `,`/`;`/`=>`/닫힘 구분자로 끝낸다. 본문 안 최상위 `if` 가 기대하는
///   `else` 가 아닌 `else`(let-else·바깥 if-else 의 else)와, 완료된 블록 그룹
///   바로 뒤의 `{`(then/else/갈래 본문 블록)는 클로저 본문 밖이다. 단 본문
///   최상위 제어 헤더가 기대하는 본문 블록 `{` 는 완료 블록 뒤에 와도 본문
///   안이다(#1120 합당 NB-1).
/// - 제어 헤더 안의 비블록 클로저는 확정된 제어문 본문 여는 중괄호를 넘지
///   못하며, 경계 미확정(`in_degraded_ctrl`) 헤더에서도 피연산자 종료 뒤
///   깊이 0 의 `{` 를 만나면 제어문 본문 경계로 보고 즉시 멈춰 매개변수가
///   제어문 본문으로 누수되지 않게 한다(#1124 BLK-2). degraded 헤더에서
///   본문이 제어 흐름 식으로 시작·계속되면 그 식 끝까지 포함하되, 끝을
///   확정할 수 없으면 그 자리에서 멈춘다(fail-closed, #1124 NB-1).
fn closure_body_end(
    toks: &[RustTok<'_>],
    from: usize,
    limit: usize,
    resolved_ctrl_opens: &std::collections::BTreeSet<usize>,
    in_degraded_ctrl: bool,
) -> usize {
    if toks.get(from).is_some_and(|t| t.is_punct("->")) {
        let mut tparen = 0i32;
        let mut tbracket = 0i32;
        let mut tbrace = 0i32;
        let mut tangle = 0i32;
        let mut k = from + 1;
        while k < limit {
            let t = &toks[k];
            if t.is_punct("(") {
                tparen += 1;
            } else if t.is_punct(")") {
                if tparen == 0 {
                    return from;
                }
                tparen -= 1;
            } else if t.is_punct("[") {
                tbracket += 1;
            } else if t.is_punct("]") {
                if tbracket == 0 {
                    return from;
                }
                tbracket -= 1;
            } else if tparen == 0 && tbracket == 0 && tbrace == 0 && t.is_punct("<") {
                tangle += 1;
            } else if tparen == 0 && tbracket == 0 && tbrace == 0 && t.is_punct("<<") {
                tangle += 2;
            } else if tparen == 0 && tbracket == 0 && tbrace == 0 && tangle > 0 && t.is_punct(">")
            {
                tangle -= 1;
            } else if tparen == 0 && tbracket == 0 && tbrace == 0 && tangle > 0 && t.is_punct(">>")
            {
                tangle = (tangle - 2).max(0);
            } else if t.is_punct("{") {
                if tparen == 0 && tbracket == 0 && tbrace == 0 && tangle == 0 {
                    if resolved_ctrl_opens.contains(&k) {
                        return from;
                    }
                    let mut bd = 0i32;
                    let mut m = k;
                    while m < limit {
                        if toks[m].is_punct("{") {
                            bd += 1;
                        } else if toks[m].is_punct("}") {
                            bd -= 1;
                            if bd == 0 {
                                return m + 1;
                            }
                        }
                        m += 1;
                    }
                    return limit;
                }
                tbrace += 1;
            } else if t.is_punct("}") {
                if tbrace == 0 {
                    return from;
                }
                tbrace -= 1;
            } else if tparen == 0
                && tbracket == 0
                && tbrace == 0
                && tangle == 0
                && (t.is_punct(";") || t.is_punct(","))
            {
                return from;
            }
            k += 1;
        }
        return from;
    }

    let mut d = 0i32;
    let mut expect_op = true;
    // 본문 최상위에서 `else` 를 기대하는 `if` 수(#1120).
    let mut pending_if_else = 0i32;
    // 본문 최상위 제어 헤더가 기대하는 본문 블록 여는 `{` 위치들(#1120 NB-1).
    let mut header_body_opens: Vec<usize> = Vec::new();
    let mut k = from;
    while k < limit {
        let t = &toks[k];
        if d == 0 && resolved_ctrl_opens.contains(&k) {
            return k;
        }
        if d == 0 {
            if t.is_punct(",") || t.is_punct(";") || t.is_punct("=>") {
                return k;
            }
            if in_degraded_ctrl
                && t.kind == RustTokKind::Ident
                && matches!(t.text, "if" | "match" | "loop" | "while" | "for")
            {
                if !expect_op {
                    return k;
                }
                // 비블록 클로저 본문이 제어 흐름 식으로 시작·계속되는 경우
                // (`|helper| if helper > 0 { … } else { … }` 등)는 식 끝까지
                // 매개변수 가시 구간에 포함한다(#1124 NB-1).
                match degraded_control_expr_end(toks, k, limit) {
                    Some(end) if end > k => {
                        k = end;
                        expect_op = false;
                        continue;
                    }
                    _ => return k,
                }
            }
            if t.is_ident("else") {
                if in_degraded_ctrl || pending_if_else == 0 {
                    return k;
                }
                pending_if_else -= 1;
            } else if !in_degraded_ctrl {
                if t.is_ident("if") {
                    pending_if_else += 1;
                    if let Some(open) = find_control_block_open(toks, k + 1, limit, true) {
                        header_body_opens.push(open);
                    }
                } else if t.is_ident("while") {
                    if let Some(open) = find_control_block_open(toks, k + 1, limit, true) {
                        header_body_opens.push(open);
                    }
                } else if t.is_ident("match") {
                    if let Some(open) = find_control_block_open(toks, k + 1, limit, false) {
                        header_body_opens.push(open);
                    }
                } else if t.is_ident("for")
                    && !toks.get(k + 1).is_some_and(|n| n.is_punct("<"))
                {
                    if let Some(in_idx) = find_for_in(toks, k + 1, limit) {
                        if let Some(open) =
                            find_control_block_open(toks, in_idx + 1, limit, false)
                        {
                            header_body_opens.push(open);
                        }
                    }
                }
            }
            if t.is_punct("{") {
                if in_degraded_ctrl
                    && (!expect_op
                        || (k > from
                            && matches!(toks[k - 1].text, ".." | "..=" | ">" | ">>")))
                {
                    return k;
                }
                if k > from
                    && toks[k - 1].is_punct("}")
                    && !header_body_opens.contains(&k)
                {
                    // 완료된 블록 뒤 `{` 는 본문을 이어가는 연산자가 아니다.
                    // 헤더가 기대하는 본문 블록만 예외다(#1120 NB-1).
                    return k;
                }
            }
        }
        if t.is_punct("(") || t.is_punct("[") || t.is_punct("{") {
            d += 1;
            k += 1;
            continue;
        }
        if t.is_punct(")") || t.is_punct("]") || t.is_punct("}") {
            if d == 0 {
                return k;
            }
            d -= 1;
            if d == 0 {
                expect_op = false;
            }
            k += 1;
            continue;
        }
        if d == 0 {
            if t.kind == RustTokKind::Ident {
                expect_op = matches!(
                    t.text,
                    "return"
                        | "as"
                        | "mut"
                        | "ref"
                        | "in"
                        | "const"
                        | "static"
                        | "yield"
                        | "unsafe"
                        | "try"
                        | "async"
                        | "move"
                );
            } else if t.kind == RustTokKind::Literal || t.is_punct("?") {
                expect_op = false;
            } else if t.kind == RustTokKind::Punct {
                expect_op = true;
            }
        }
        k += 1;
    }
    limit
}

/// `let` 토큰이 `if let`/`while let`/조건 체인(`&& let`)의 일부인지 판정한다.
fn is_condition_let_token(toks: &[RustTok<'_>], i: usize) -> bool {
    i > 0 && matches!(toks[i - 1].text, "if" | "while" | "&&")
}

/// 클로저 매개변수 구간 하나(`이름[: 타입]`·튜플/슬라이스/참조 패턴 등)의 모양인지 판정한다.
fn closure_param_segment_shape_ok(toks: &[RustTok<'_>], s0: usize, s1: usize) -> bool {
    let mut s = s0;
    // 바인딩 모드(`mut`·`ref`·`ref mut`)를 벗긴다.
    while s < s1 && (toks[s].is_ident("mut") || toks[s].is_ident("ref")) {
        s += 1;
    }
    // 참조 패턴 `&pat`·`&mut pat`.
    if s < s1 && toks[s].is_punct("&") {
        s += 1;
        if s < s1 && toks[s].is_ident("mut") {
            s += 1;
        }
    }
    if s >= s1 {
        return false;
    }
    let first = &toks[s];
    let first_ok = (first.kind == RustTokKind::Ident && !is_rust_keyword(first.text))
        || first.is_punct("(")
        || first.is_punct("[");
    if !first_ok {
        return false;
    }
    // 최상위 `:` 가 패턴부와 타입부를 가른다. 타입부가 비면 매개변수가 아니다.
    let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
    let mut pattern_end = s1;
    for k in s..s1 {
        let t = &toks[k];
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren -= 1;
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket -= 1;
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace -= 1;
        } else if paren == 0 && bracket == 0 && brace == 0 {
            if t.is_punct("=>") || t.is_punct(";") {
                return false;
            }
            if t.is_punct(":") {
                pattern_end = k;
                break;
            }
        }
        if paren < 0 || bracket < 0 || brace < 0 {
            return false;
        }
    }
    if pattern_end < s1 && pattern_end + 1 >= s1 {
        return false;
    }
    // 패턴부 최상위 연산자·필드 접근은 매개변수 패턴이 아니다
    // (or-패턴 구간에 섞인 갈래 본문 `t.helper` 등을 거른다).
    let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
    for k in s..pattern_end {
        let t = &toks[k];
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren -= 1;
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket -= 1;
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace -= 1;
        } else if paren == 0
            && bracket == 0
            && brace == 0
            && matches!(
                t.text,
                "." | "+" | "-" | "*" | "/" | "%" | "==" | "!=" | "&&" | "||" | "="
            )
        {
            return false;
        }
    }
    // 식별자 패턴 뒤에는 경로·생성자·구조체·`@`·매크로만 올 수 있다
    // (`e String` 같은 두 식별자 나열은 매개변수가 아니다).
    if first.kind == RustTokKind::Ident && s + 1 < pattern_end {
        let second = &toks[s + 1];
        if !(second.is_punct("::")
            || second.is_punct("(")
            || second.is_punct("{")
            || second.is_punct("@")
            || second.is_punct("!"))
        {
            return false;
        }
    }
    true
}

/// `..` 뒤 `|` 가 범위식 우변 클로저(`..|e: String| e.len()`)인지, RangeFrom
/// or-패턴(`5.. | 0 => ...`)인지 매개변수 목록 모양으로 가른다(#1120 BLK-1).
/// 앞 토큰 `..` 만으로는 두 경우가 토큰 모양이 같아, or-패턴을 클로저로 오인하면
/// 다음 or-패턴 `|` 까지 구간에서 수집한 이름이 가짜 바인딩으로 등록돼 후속
/// 갈래의 plain 참조를 가리는 과소무효화가 된다. 모양이 성립하지 않으면
/// 클로저가 아닌 쪽(과잉무효화 방향)으로 접는다.
fn closure_param_list_shape_ok(toks: &[RustTok<'_>], i: usize) -> bool {
    // 닫힘 `|` 를 찾는다. 그 전에 최상위 `=>`·`;` 가 나오면 갈래 본문이 섞인
    // or-패턴 구간이므로 클로저가 아니다.
    let mut depth = 0i32;
    let mut close = None;
    for m in i + 1..toks.len() {
        let t = &toks[m];
        if t.is_punct("(") || t.is_punct("[") || t.is_punct("{") {
            depth += 1;
        } else if t.is_punct(")") || t.is_punct("]") || t.is_punct("}") {
            if depth == 0 {
                return false;
            }
            depth -= 1;
        } else if depth == 0 && t.is_punct("|") {
            close = Some(m);
            break;
        } else if depth == 0 && (t.is_punct("=>") || t.is_punct(";")) {
            return false;
        }
    }
    let Some(cb) = close else { return false };
    if cb == i + 1 {
        return false;
    }
    // 최상위 쉼표로 매개변수를 나눈다(타입 제네릭 안 쉼표는 각괄호 깊이로 제외).
    let mut segs: Vec<(usize, usize)> = Vec::new();
    let mut seg_start = i + 1;
    let (mut paren, mut bracket, mut brace, mut angle) = (0i32, 0i32, 0i32, 0i32);
    for k in i + 1..cb {
        let t = &toks[k];
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren -= 1;
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket -= 1;
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace -= 1;
        } else if paren == 0 && bracket == 0 && brace == 0 {
            if t.is_punct("<") {
                angle += 1;
            } else if t.is_punct("<<") {
                angle += 2;
            } else if t.is_punct(">") {
                angle = (angle - 1).max(0);
            } else if t.is_punct(">>") {
                angle = (angle - 2).max(0);
            } else if angle == 0 && t.is_punct(",") {
                segs.push((seg_start, k));
                seg_start = k + 1;
            }
        }
    }
    segs.push((seg_start, cb));
    for (idx, &(s0, s1)) in segs.iter().enumerate() {
        if s0 == s1 {
            // 후행 쉼표(`|e,|`)만 빈 구간을 허용한다.
            if idx + 1 == segs.len() && segs.len() > 1 {
                continue;
            }
            return false;
        }
        if !closure_param_segment_shape_ok(toks, s0, s1) {
            return false;
        }
    }
    // 닫힘 `|` 뒤를 본다. 최상위 `=>` 가 쉼표·세미콜론·짝 없는 닫힘보다 먼저
    // 나오면 or-패턴 연속(`| 0 | 1 => ...`)이지 클로저 본문이 아니다. 단,
    // 균형 잡힌 블록 그룹을 지난 뒤 패턴 토큰을 거쳐 나오는 `=>` 는 블록 본문
    // 클로저 뒤 다음 갈래의 화살표이므로 클로저로 인정한다.
    let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
    let mut completed_brace = false;
    for k in cb + 1..toks.len() {
        let t = &toks[k];
        if paren == 0 && bracket == 0 && brace == 0 {
            // 패턴에는 최상위 `else` 가 없고, 완료된 블록 뒤 `{` 도 패턴
            // 연속이 아니다. 가드 안쪽 if-let scrutinee 범위식 클로저
            // (`..|e| { e } { true } else { false } =>`)처럼 본문 블록 뒤
            // then/else 블록을 거쳐 `=>` 가 와도 클로저로 인정한다
            // (#1120 합당 NB-1, 과잉 회전 해소).
            if t.is_ident("else") {
                return true;
            }
            if t.is_punct("{") && completed_brace && toks[k - 1].is_punct("}") {
                return true;
            }
            if t.is_punct("=>") {
                return completed_brace && !toks[k - 1].is_punct("}");
            }
            if t.is_punct(",") || t.is_punct(";") {
                return true;
            }
            if t.is_punct(")") || t.is_punct("]") || t.is_punct("}") {
                return true;
            }
        }
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren -= 1;
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket -= 1;
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace -= 1;
            if brace == 0 && paren == 0 && bracket == 0 {
                completed_brace = true;
            }
        }
        if paren < 0 || bracket < 0 || brace < 0 {
            return true;
        }
    }
    true
}

/// `open` 의 `{` 에 대응하는 `}` 토큰 위치를 `limit` 전까지 전진 스캔으로 찾는다.
fn matching_brace(toks: &[RustTok<'_>], open: usize, limit: usize) -> Option<usize> {
    let mut d = 0i32;
    let mut k = open;
    while k < limit {
        if toks[k].is_punct("{") {
            d += 1;
        } else if toks[k].is_punct("}") {
            d -= 1;
            if d == 0 {
                return Some(k);
            }
        }
        k += 1;
    }
    None
}

/// `match` 스크루티니 클로저(`match |e| BODY { arms }`)에서 클로저 본문 식 BODY 를
/// 건너뛰고 갈래 여는 `{` 위치를 돌려준다(#1120 NB-1).
///
/// BODY 가 최상위 제어식(`if`/`while`/`for`/`match`/`loop`)이면 `find_control_block_open`
/// 이 최상위 제어식에서 `None` 을 돌려주므로(스크루티니 스캔에서는 본문 경계를 확정할 수
/// 없어 의도된 degrade), 여기서는 그 제어식의 본문 블록(과 `else` 사슬)을 명시적으로
/// 건너뛴 뒤 갈래 `{` 를 찾는다. 경계를 확정하지 못하면 `None`(호출부는 빈 가시 구간으로
/// degrade 해 과잉무효화 방향으로 접는다).
/// `match` 스크루티니 시작(`from`)이 클로저(`|e| ...`, `move |e| ...`, `|| ...`)면
/// 매개변수 목록을 건너뛴 본문 시작 위치를 돌려준다. 클로저가 아니면 `None`.
fn scrutinee_closure_body_start(toks: &[RustTok<'_>], from: usize, limit: usize) -> Option<usize> {
    let mut j = from;
    while j < limit && matches!(toks[j].text, "move" | "async" | "&" | "mut" | ".." | "..=") {
        j += 1;
    }
    if j >= limit {
        return None;
    }
    if toks[j].is_punct("||") {
        return Some(j + 1);
    }
    if !toks[j].is_punct("|") {
        return None;
    }
    let mut d = 0i32;
    let mut m = j + 1;
    while m < limit {
        let tm = &toks[m];
        if tm.is_punct("(") || tm.is_punct("[") || tm.is_punct("{") {
            d += 1;
        } else if tm.is_punct(")") || tm.is_punct("]") || tm.is_punct("}") {
            if d == 0 {
                return None;
            }
            d -= 1;
        } else if d == 0 && tm.is_punct("|") {
            return Some(m + 1);
        } else if d == 0 && tm.is_punct(";") {
            return None;
        }
        m += 1;
    }
    None
}

fn find_match_arms_open(toks: &[RustTok<'_>], body_from: usize, limit: usize) -> Option<usize> {
    let first = toks.get(body_from)?;
    if !(first.is_ident("if")
        || first.is_ident("while")
        || first.is_ident("for")
        || first.is_ident("match")
        || first.is_ident("loop"))
    {
        // 일반 본문(블록 식·단순 식)은 기존 스캔이 갈래 여는 `{` 를 찾는다.
        return find_control_block_open(toks, body_from, limit, false);
    }
    if first.is_ident("loop") {
        // `loop` 뒤 본문 블록을 건너뛰면 다음 `{` 가 갈래 여는 `{` 다.
        return find_control_block_open(toks, body_from + 1, limit, false);
    }
    if first.is_ident("match") {
        // 내부 `match` 의 갈래 블록을 건너뛴 직후의 `{` 가 바깥 match 갈래다.
        let inner_open = find_control_block_open(toks, body_from + 1, limit, false)?;
        let inner_close = matching_brace(toks, inner_open, limit)?;
        let after = inner_close + 1;
        return toks.get(after).filter(|t| t.is_punct("{")).map(|_| after);
    }
    if first.is_ident("for") {
        let in_idx = find_for_in(toks, body_from + 1, limit)?;
        let body_open = find_control_block_open(toks, in_idx + 1, limit, false)?;
        let body_close = matching_brace(toks, body_open, limit)?;
        let after = body_close + 1;
        return toks.get(after).filter(|t| t.is_punct("{")).map(|_| after);
    }
    // `if`/`while` 와 `else if` 사슬.
    let mut k = body_from;
    loop {
        let is_if = toks[k].is_ident("if");
        let body_open = find_control_block_open(toks, k + 1, limit, true)?;
        let body_close = matching_brace(toks, body_open, limit)?;
        k = body_close + 1;
        if !is_if {
            break;
        }
        match toks.get(k) {
            Some(t) if t.is_ident("else") => {
                k += 1;
                if toks.get(k).is_some_and(|t| t.is_ident("if")) {
                    continue;
                }
                if !toks.get(k).is_some_and(|t| t.is_punct("{")) {
                    return None;
                }
                let else_close = matching_brace(toks, k, limit)?;
                k = else_close + 1;
                break;
            }
            _ => break,
        }
    }
    toks.get(k).filter(|t| t.is_punct("{")).map(|_| k)
}

/// 클로저 판정에 필요한 렉시컬 구간 맥락(#1120 BLK-1 잔여·BLK-2).
///
/// 변형 하나씩 막는 모양 검사 대신 구간으로 일반화한다.
/// - 패턴 구간(match 갈래·`let`/`for` 패턴·클로저/함수 매개변수 목록) 안의
///   `|` 는 or-패턴 구분자라 클로저 매개변수 시작으로 인정하지 않는다.
///   `@` 바인딩 or-패턴 구간이 매개변수 모양을 통과해 가짜 바인딩으로
///   등록되는 과소무효화를 구간 자체로 차단한다.
/// - 제어 헤더 구간(match scrutinee·if/while 조건과 scrutinee·for iterator·
///   match 가드·let-else 초기화 식) 안 클로저의 가시 구간은 헤더 뒤 본문
///   블록(가드는 `=>`, let-else 는 `else`) 앞에서 캡한다. 헤더 경계를
///   확정할 수 없으면 빈 구간으로 degrade 해 과잉무효화 방향으로
///   접는다(과소무효화 0 우선). 헤더 밖에서는 클로저 본문 끝이 기본
///   캡이라, 열거되지 않은 헤더에서도 본문을 넘는 누수는 없다.
#[derive(Default)]
struct ClosureLexicalContext {
    pattern_regions: Vec<(usize, usize)>,
    guard_regions: Vec<(usize, usize)>,
    /// (헤더 시작, 헤더 끝, 캡 위치). 캡이 `None` 이면 경계 미확정 degrade.
    header_caps: Vec<(usize, usize, Option<usize>)>,
}

impl ClosureLexicalContext {
    fn in_pattern(&self, i: usize) -> bool {
        self.pattern_regions
            .iter()
            .any(|&(s, e)| s <= i && i < e)
    }

    /// `open` 을 포함하는 가장 안쪽(시작이 가장 늦은) 헤더의 캡.
    fn header_cap(&self, open: usize) -> Option<Option<usize>> {
        self.header_caps
            .iter()
            .filter(|&&(s, e, _)| s <= open && open < e)
            .max_by_key(|&&(s, e, _)| (s, std::cmp::Reverse(e - s)))
            .map(|&(_, _, cap)| cap)
    }
}

/// 클로저 매개변수 닫힘 `|` 위치. 최상위 `;`·짝 없는 닫힘에서는 `None`.
fn closure_param_close_bar(toks: &[RustTok<'_>], open: usize, limit: usize) -> Option<usize> {
    let mut d = 0i32;
    let mut m = open + 1;
    while m < limit {
        let tm = &toks[m];
        if tm.is_punct("(") || tm.is_punct("[") || tm.is_punct("{") {
            d += 1;
        } else if tm.is_punct(")") || tm.is_punct("]") || tm.is_punct("}") {
            if d == 0 {
                return None;
            }
            d -= 1;
        } else if d == 0 && tm.is_punct("|") {
            return Some(m);
        } else if d == 0 && tm.is_punct(";") {
            return None;
        }
        m += 1;
    }
    None
}

/// 경계 미확정 헤더의 degrade 구간 끝. 완성된 블록 뒤 최상위 `;`/`,` 나
/// 짝 없는 닫힘에서 끊고, 없으면 둘러싼 블록 끝까지로 한정한다.
fn unresolved_header_bound(
    toks: &[RustTok<'_>],
    from: usize,
    limit: usize,
    enclosing_close: usize,
) -> usize {
    let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
    let mut completed_brace = false;
    let mut k = from;
    while k < limit {
        let t = &toks[k];
        if paren == 0 && bracket == 0 && brace == 0 {
            if t.is_punct("}") || t.is_punct(")") || t.is_punct("]") {
                return k;
            }
            if completed_brace
                && (t.is_punct(";")
                    || t.is_punct(",")
                    || (t.is_ident("let") && !is_condition_let_token(toks, k)))
            {
                return k;
            }
        }
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren -= 1;
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket -= 1;
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace -= 1;
            if brace == 0 && paren == 0 && bracket == 0 {
                completed_brace = true;
            }
        }
        k += 1;
    }
    enclosing_close.min(limit)
}

/// 헤더 구간 안에 최상위 `let` 이 있는지 판정한다(조건 let 체인 포함).
fn header_has_top_level_let(toks: &[RustTok<'_>], from: usize, limit: usize) -> bool {
    let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
    let mut k = from;
    while k < limit {
        let t = &toks[k];
        if paren == 0 && bracket == 0 && brace == 0 {
            if t.is_ident("let") {
                return is_condition_let_token(toks, k);
            }
            if t.is_punct(";") || t.is_punct("=>") || t.is_punct("}") {
                return false;
            }
        }
        if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct(")") {
            paren = (paren - 1).max(0);
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("]") {
            bracket = (bracket - 1).max(0);
        } else if t.is_punct("{") {
            brace += 1;
        } else if t.is_punct("}") {
            brace = (brace - 1).max(0);
        }
        k += 1;
    }
    false
}

/// 함수 정의 구간 `start..end` 의 패턴 구간과 제어 헤더 캡을 수집한다.
/// 앵커(match/if/while/for/let/fn/클로저 여는 `|`)가 구간 내용보다 먼저
/// 나타나므로 한 번의 전진 스캔으로 중첩 구간까지 등록된다.
fn closure_lexical_context(
    toks: &[RustTok<'_>],
    start: usize,
    end: usize,
) -> ClosureLexicalContext {
    let mut close_of = vec![usize::MAX; end.saturating_sub(start)];
    let mut close_stack: Vec<usize> = Vec::new();
    for k in start..end {
        if toks[k].is_punct("{") {
            close_stack.push(k);
        } else if toks[k].is_punct("}") {
            if let Some(o) = close_stack.pop() {
                close_of[o - start] = k;
            }
        }
    }
    let close_brace = |open: usize| -> Option<usize> {
        if open >= start && open < end {
            let c = close_of[open - start];
            if c != usize::MAX {
                return Some(c);
            }
        }
        None
    };

    let mut ctx = ClosureLexicalContext::default();
    let mut block_stack: Vec<usize> = Vec::new();
    let mut i = start;
    while i < end {
        let t = &toks[i];
        if t.is_punct("{") {
            block_stack.push(i);
            i += 1;
            continue;
        }
        if t.is_punct("}") {
            block_stack.pop();
            i += 1;
            continue;
        }
        let enclosing_close = block_stack
            .last()
            .and_then(|&o| close_brace(o))
            .unwrap_or(end);

        if t.is_ident("match") {
            // 스크루티니 클로저 본문이 최상위 제어식이면 `find_control_block_open`
            // 이 `None` 을 돌려준다(의도된 degrade). 이때만 제어식 본문을 건너뛰어
            // 갈래 여는 `{` 를 찾는 `find_match_arms_open` 으로 보완한다(#1120 NB-1).
            let arms_open = match find_control_block_open(toks, i + 1, end, false) {
                Some(open) => Some(open),
                None => scrutinee_closure_body_start(toks, i + 1, end)
                    .and_then(|body| find_match_arms_open(toks, body, end)),
            };
            match arms_open {
                Some(open) => {
                    ctx.header_caps.push((i, open, Some(open)));
                    if let Some(close) = close_brace(open) {
                        // 갈래 패턴 구간과 가드 구간(캡은 `=>`)을 등록한다.
                        let mut j = open + 1;
                        while j < close {
                            if toks[j].is_punct(",") {
                                j += 1;
                                continue;
                            }
                            let arm_start = j;
                            let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
                            let mut guard_start = None;
                            let mut arrow = None;
                            let mut k = j;
                            while k < close {
                                let tk = &toks[k];
                                if tk.is_punct("(") {
                                    paren += 1;
                                } else if tk.is_punct(")") {
                                    paren = (paren - 1).max(0);
                                } else if tk.is_punct("[") {
                                    bracket += 1;
                                } else if tk.is_punct("]") {
                                    bracket = (bracket - 1).max(0);
                                } else if tk.is_punct("{") {
                                    brace += 1;
                                } else if tk.is_punct("}") {
                                    if brace == 0 {
                                        break;
                                    }
                                    brace -= 1;
                                }
                                if paren == 0 && bracket == 0 && brace == 0 {
                                    if tk.is_punct("=>") {
                                        arrow = Some(k);
                                        break;
                                    }
                                    if tk.is_ident("if") && guard_start.is_none() {
                                        guard_start = Some(k);
                                    }
                                }
                                k += 1;
                            }
                            let Some(arrow_idx) = arrow else { break };
                            let pat_end = guard_start.unwrap_or(arrow_idx);
                            ctx.pattern_regions.push((arm_start, pat_end));
                            if let Some(g) = guard_start {
                                ctx.guard_regions.push((g, arrow_idx));
                                ctx.header_caps.push((g, arrow_idx, Some(arrow_idx)));
                            }
                            let body_start = arrow_idx + 1;
                            if body_start >= close {
                                break;
                            }
                            let body_end = if toks[body_start].is_punct("{") {
                                close_brace(body_start)
                                    .map(|c| (c + 1).min(close))
                                    .unwrap_or(close)
                            } else {
                                let mut d = 0i32;
                                let mut m = body_start;
                                while m < close {
                                    let tm = &toks[m];
                                    if tm.is_punct("(") || tm.is_punct("[") || tm.is_punct("{") {
                                        d += 1;
                                    } else if tm.is_punct(")")
                                        || tm.is_punct("]")
                                        || tm.is_punct("}")
                                    {
                                        if d == 0 {
                                            break;
                                        }
                                        d -= 1;
                                    } else if d == 0 && tm.is_punct(",") {
                                        break;
                                    }
                                    m += 1;
                                }
                                m
                            };
                            j = body_end;
                            if j < close && toks[j].is_punct(",") {
                                j += 1;
                            }
                        }
                    }
                }
                None => {
                    let bound = unresolved_header_bound(toks, i + 1, end, enclosing_close);
                    ctx.header_caps.push((i, bound, None));
                }
            }
        } else if (t.is_ident("if") || t.is_ident("while"))
            && !ctx.guard_regions.iter().any(|&(g, _)| g == i)
        {
            // 가드 `if` 토큰 자체는 가드 캡(`=>`)이 담당하므로 헤더로
            // 등록하지 않는다. 단 가드 식 안쪽의 진짜 `if let`/`while let`
            // 헤더까지 막으면 scrutinee 클로저 캡이 가드 캡으로만 잡혀
            // then 블록까지 새므로(#1120 BLK-1), 제외는 가드 시작 토큰
            // 하나로 한정하고 안쪽 헤더는 본문 블록 앞에서 캡한다.
            match find_control_block_open(toks, i + 1, end, true) {
                Some(open) => ctx.header_caps.push((i, open, Some(open))),
                None => {
                    if header_has_top_level_let(toks, i + 1, end) {
                        let bound =
                            unresolved_header_bound(toks, i + 1, end, enclosing_close);
                        ctx.header_caps.push((i, bound, None));
                    }
                }
            }
        } else if t.is_ident("for")
            && !toks.get(i + 1).is_some_and(|n| n.is_punct("<"))
            && (i == start
                || matches!(
                    toks[i - 1].text,
                    "{" | ";" | "}" | "=>" | "," | "(" | "=" | "return" | "else" | ":"
                )
                || toks[i - 1].kind == RustTokKind::Lifetime)
        {
            // `impl Trait for T` 의 `for` 와 구분해 식/문 위치에서만 본다.
            if let Some(in_idx) = find_for_in(toks, i + 1, end) {
                ctx.pattern_regions.push((i + 1, in_idx));
                match find_control_block_open(toks, in_idx + 1, end, false) {
                    Some(open) => ctx.header_caps.push((i, open, Some(open))),
                    None => {
                        let bound =
                            unresolved_header_bound(toks, i + 1, end, enclosing_close);
                        ctx.header_caps.push((i, bound, None));
                    }
                }
            }
        } else if t.is_ident("let") {
            // 패턴은 최상위 `=`/`;` 앞까지다(if/while-let 패턴 포함).
            let mut d = 0i32;
            let mut m = i + 1;
            while m < end {
                let tm = &toks[m];
                if tm.is_punct("(") || tm.is_punct("[") || tm.is_punct("{") {
                    d += 1;
                } else if tm.is_punct(")") || tm.is_punct("]") || tm.is_punct("}") {
                    if d == 0 {
                        break;
                    }
                    d -= 1;
                } else if d == 0 && (tm.is_punct("=") || tm.is_punct(";")) {
                    break;
                }
                m += 1;
            }
            ctx.pattern_regions.push((i + 1, m));
            // let-else: 초기화 식은 제어 헤더이고 else 블록이 본문이다.
            // 초기화 식 클로저 바인딩이 else 블록까지 새지 않도록 else
            // 앞에서 캡한다(#1120 BLK-2). 초기화 식 최상위 `if` 가
            // 기대하는 else 는 let-else 가 아니므로 건너뛰고, 경계를
            // 확정할 수 없으면 캡을 걸지 않는다(본문 끝 기본 캡이
            // else 에서 끊는 과잉무효화 방향으로 접힌다).
            if m < end && toks[m].is_punct("=") && !is_condition_let_token(toks, i) {
                let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
                let mut pending_if_else = 0i32;
                let mut k = m + 1;
                while k < end {
                    let tk = &toks[k];
                    if paren == 0 && bracket == 0 && brace == 0 {
                        if tk.is_ident("if") {
                            pending_if_else += 1;
                        } else if tk.is_ident("else") {
                            if pending_if_else > 0 {
                                pending_if_else -= 1;
                            } else if toks.get(k + 1).is_some_and(|n| n.is_punct("{")) {
                                ctx.header_caps.push((i, k + 1, Some(k)));
                                break;
                            } else {
                                break;
                            }
                        } else if tk.is_punct(";") || tk.is_punct("=>") || tk.is_punct("}") {
                            break;
                        }
                    }
                    if tk.is_punct("(") {
                        paren += 1;
                    } else if tk.is_punct(")") {
                        if paren == 0 {
                            break;
                        }
                        paren -= 1;
                    } else if tk.is_punct("[") {
                        bracket += 1;
                    } else if tk.is_punct("]") {
                        if bracket == 0 {
                            break;
                        }
                        bracket -= 1;
                    } else if tk.is_punct("{") {
                        brace += 1;
                    } else if tk.is_punct("}") {
                        if brace == 0 {
                            break;
                        }
                        brace -= 1;
                    }
                    k += 1;
                }
            }
        } else if t.is_ident("fn") {
            // 매개변수 목록은 패턴 구간이다(제네릭 안 `Fn(...)` 괄호 제외).
            let (mut angle, mut brace_in_angle) = (0i32, 0i32);
            let mut param_open = None;
            let mut k = i + 1;
            while k < end {
                let tk = &toks[k];
                if brace_in_angle > 0 {
                    if tk.is_punct("{") {
                        brace_in_angle += 1;
                    } else if tk.is_punct("}") {
                        brace_in_angle -= 1;
                    }
                } else if angle > 0 {
                    if tk.is_punct("{") {
                        brace_in_angle = 1;
                    } else if tk.is_punct("<") {
                        angle += 1;
                    } else if tk.is_punct("<<") {
                        angle += 2;
                    } else if tk.is_punct(">") || tk.is_punct(">=") {
                        angle -= 1;
                    } else if tk.is_punct(">>") || tk.is_punct(">>=") {
                        angle = (angle - 2).max(0);
                    }
                } else if tk.is_punct("<") {
                    angle += 1;
                } else if tk.is_punct("<<") {
                    angle += 2;
                } else if tk.is_punct("(") {
                    param_open = Some(k);
                    break;
                } else if tk.is_punct("{") || tk.is_punct(";") {
                    break;
                }
                k += 1;
            }
            if let Some(open) = param_open {
                let mut d = 0i32;
                let mut m = open;
                while m < end {
                    if toks[m].is_punct("(") {
                        d += 1;
                    } else if toks[m].is_punct(")") {
                        d -= 1;
                        if d == 0 {
                            ctx.pattern_regions.push((open + 1, m));
                            break;
                        }
                    }
                    m += 1;
                }
            }
        }

        // 클로저 매개변수 목록 자체도 패턴 구간이라, 안쪽 or-패턴 `|` 가
        // 중첩 클로저로 오인되지 않는다.
        if t.is_punct("|")
            && !ctx.in_pattern(i)
            && is_closure_param_open_basic(toks, i)
        {
            if let Some(cb) = closure_param_close_bar(toks, i, end) {
                ctx.pattern_regions.push((i + 1, cb));
            }
        }
        i += 1;
    }
    ctx
}

/// 클로저 매개변수 바인딩의 가시 구간 끝. 제어 헤더 안 클로저(match
/// scrutinee, if/while-let scrutinee, for iterator, match 가드)는 헤더 뒤
/// 본문 블록 앞에서 캡해 바인딩이 본문까지 새지 않게 한다. 경계를 확정할
/// 수 없으면 빈 구간으로 degrade 해 과잉무효화 방향으로 접는다.
fn closure_visible_body_end(
    toks: &[RustTok<'_>],
    open: usize,
    body_from: usize,
    cur_block_end: usize,
    scan_limit: usize,
    ctx: &ClosureLexicalContext,
    resolved_ctrl_opens: &std::collections::BTreeSet<usize>,
    in_degraded_ctrl: bool,
) -> usize {
    let default = closure_body_end(
        toks,
        body_from,
        cur_block_end,
        resolved_ctrl_opens,
        in_degraded_ctrl,
    );
    // 제어 헤더(scrutinee·조건·iterator·가드) 안 클로저는 본문 블록 앞에서
    // 캡한다. 경계 미확정 헤더는 빈 구간으로 degrade 한다.
    if let Some(cap) = ctx.header_cap(open) {
        return match cap {
            Some(cap) if cap >= body_from => default.min(cap),
            // 경계 미확정 헤더라도 #1124 degraded 판정이 본문 경계에서
            // fail-closed 로 멈춘 구간은 클로저 자기 매개변수 가시 구간으로
            // 유지한다. 그 판정이 없으면 빈 구간으로 degrade 한다.
            _ if in_degraded_ctrl => default.max(body_from),
            _ => body_from,
        };
    }
    let mut j = open;
    while j > 0 && matches!(toks[j - 1].text, "move" | "async" | "&" | "mut" | ".." | "..=") {
        j -= 1;
    }
    if j > 0 && toks[j - 1].is_ident("match") {
        // 기존 스캔(클로저 매개변수·반환형 명시 `-> T { .. }`·블록 본문 처리)을 먼저 쓴다.
        // 본문이 최상위 제어식이면 이 스캔이 `None` 을 돌려주므로(의도된 degrade),
        // 그때만 제어식 본문을 건너뛰는 경로로 갈래 `{` 를 찾는다(#1120 NB-1).
        let arms = match find_control_block_open(toks, open, scan_limit, false) {
            Some(a) if a >= body_from => Some(a),
            _ => find_match_arms_open(toks, body_from, scan_limit),
        };
        return match arms {
            Some(arms) if arms >= body_from => default.min(arms),
            _ => body_from,
        };
    }
    default
}

/// `|` 토큰이 클로저 매개변수 목록의 시작인지 판정한다(이항 비트 OR `a | b` 와 구분).
/// 패턴 구간 안 `|` 는 or-패턴 구분자라 클로저 시작으로 인정하지 않는다.
fn is_closure_param_open(toks: &[RustTok<'_>], i: usize, ctx: &ClosureLexicalContext) -> bool {
    !ctx.in_pattern(i) && is_closure_param_open_basic(toks, i)
}

fn is_closure_param_open_basic(toks: &[RustTok<'_>], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    // break 레이블(lifetime) 뒤 클로저도 매개변수 목록이다.
    // 앞 토큰만 보면 lifetime 이라 break 추가만으로는 잡히지 않는다.
    if toks[i - 1].kind == RustTokKind::Lifetime && i >= 2 && toks[i - 2].is_ident("break") {
        return true;
    }
    // `..` 뒤 `|` 는 RangeFrom or-패턴과 토큰 모양이 같아 매개변수 목록
    // 모양이 성립할 때만 클로저로 인정한다(#1120 BLK-1). `..=` 뒤 `|` 는
    // 패턴에서 성립하지 않으므로(종료값 필수) 그대로 클로저다.
    if toks[i - 1].is_punct("..") {
        return closure_param_list_shape_ok(toks, i);
    }
    // 단일 `|` 는 바깥 클로저의 닫힘 `|`(curried closure `|x| |e: String| ...`)이거나
    // 비트 OR 연산자 뒤의 클로저 시작이다. 어느 쪽이든 뒤 `|...|` 는 매개변수 목록이다
    // (#1120 NB-2). or-패턴 `A | B` 의 `|` 는 앞이 피연산자라 여기 오지 않는다.
    matches!(
        toks[i - 1].text,
        "(" | "," | "=" | "{" | ";" | "=>" | "move" | "async" | "return" | "break" | "[" | ":" | "&&" | "||" | "|" | "&" | "..=" | "mut" | "match" | "==" | "!="
    )
}

/// `match` 갈래(`arms_start..arms_end`)의 패턴 바인딩을 갈래 본문 구간으로 기록한다.
fn collect_match_arm_bindings(
    toks: &[RustTok<'_>],
    arms_start: usize,
    arms_end: usize,
    non_fn_def_names: &std::collections::BTreeSet<&str>,
    close_brace: &dyn Fn(usize) -> Option<usize>,
    bindings: &mut Vec<LocalBinding>,
    positions: &mut std::collections::BTreeSet<usize>,
) {
    let mut j = arms_start;
    while j < arms_end {
        if toks[j].is_punct(",") {
            j += 1;
            continue;
        }
        let arm_start = j;
        let mut paren = 0i32;
        let mut bracket = 0i32;
        let mut brace = 0i32;
        let mut guard_start = None;
        let mut arrow = None;
        let mut k = j;
        while k < arms_end {
            let t = &toks[k];
            if t.is_punct("(") {
                paren += 1;
            } else if t.is_punct(")") {
                paren = (paren - 1).max(0);
            } else if t.is_punct("[") {
                bracket += 1;
            } else if t.is_punct("]") {
                bracket = (bracket - 1).max(0);
            } else if t.is_punct("{") {
                brace += 1;
            } else if t.is_punct("}") {
                if brace == 0 {
                    break;
                }
                brace -= 1;
            }
            if paren == 0 && bracket == 0 && brace == 0 {
                if t.is_punct("=>") {
                    arrow = Some(k);
                    break;
                }
                if t.is_ident("if") && guard_start.is_none() {
                    guard_start = Some(k);
                }
            }
            k += 1;
        }
        let Some(arrow_idx) = arrow else {
            break;
        };
        let pat_end = guard_start.unwrap_or(arrow_idx);
        let body_start = arrow_idx + 1;
        if body_start >= arms_end {
            break;
        }
        let body_end = if toks[body_start].is_punct("{") {
            close_brace(body_start)
                .map(|c| (c + 1).min(arms_end))
                .unwrap_or(arms_end)
        } else {
            let mut d = 0i32;
            let mut m = body_start;
            while m < arms_end {
                let tm = &toks[m];
                if tm.is_punct("(") || tm.is_punct("[") || tm.is_punct("{") {
                    d += 1;
                } else if tm.is_punct(")") || tm.is_punct("]") || tm.is_punct("}") {
                    if d == 0 {
                        break;
                    }
                    d -= 1;
                } else if d == 0 && tm.is_punct(",") {
                    break;
                }
                m += 1;
            }
            m
        };
        push_scoped_pattern_bindings(
            toks,
            arm_start,
            pat_end,
            non_fn_def_names,
            body_start,
            body_end,
            bindings,
            positions,
        );
        j = body_end;
        if j < arms_end && toks[j].is_punct(",") {
            j += 1;
        }
    }
}

/// 함수 정의 토큰 구간 `start..end` 안에서 선언되는 매개변수·`let`·`for`·`if let`·`while let`·
/// `match` 갈래·클로저 바인딩을 렉시컬 스코프와 함께 수집한다(#1060 B-2).
///
/// 반환값:
/// - 첫째: 각 지역 바인딩의 이름과 가시 토큰 구간 `[from, to)`.
/// - 둘째: 바인딩 선언 위치 토큰 인덱스(선언 식별자 자신을 참조로 오인하지 않기 위한 스킵 집합).
fn collect_fn_local_bindings(
    toks: &[RustTok<'_>],
    start: usize,
    end: usize,
    non_fn_def_names: &std::collections::BTreeSet<&str>,
) -> (
    Vec<LocalBinding>,
    std::collections::BTreeSet<usize>,
) {
    let mut bindings: Vec<LocalBinding> = Vec::new();
    let mut positions: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();

    // 구간 안 여는 `{` 에 대응하는 닫는 `}` 인덱스.
    let mut close_of = vec![usize::MAX; end.saturating_sub(start)];
    let mut close_stack: Vec<usize> = Vec::new();
    for k in start..end {
        if toks[k].is_punct("{") {
            close_stack.push(k);
        } else if toks[k].is_punct("}") {
            if let Some(o) = close_stack.pop() {
                close_of[o - start] = k;
            }
        }
    }
    let close_brace = |open: usize| -> Option<usize> {
        if open >= start && open < end {
            let c = close_of[open - start];
            if c != usize::MAX {
                return Some(c);
            }
        }
        None
    };

    // 1. 시그니처 `fn name<...>( params )` 매개변수 수집.
    let mut fn_kw = None;
    for k in start..end {
        if toks[k].is_ident("fn") {
            fn_kw = Some(k);
            break;
        }
    }
    let mut body_braces: Option<(usize, usize)> = None;
    if let Some(fk) = fn_kw {
        let mut k = fk + 2;
        let mut angle = 0i32;
        let mut brace_in_angle = 0i32;
        let mut param_open = None;
        let mut param_close = None;
        while k < end {
            let t = &toks[k];
            if brace_in_angle > 0 {
                if t.is_punct("{") {
                    brace_in_angle += 1;
                } else if t.is_punct("}") {
                    brace_in_angle -= 1;
                }
            } else if angle > 0 {
                if t.is_punct("{") {
                    brace_in_angle = 1;
                } else if t.is_punct("<") {
                    angle += 1;
                } else if t.is_punct("<<") {
                    angle += 2;
                } else if t.is_punct(">") || t.is_punct(">=") {
                    angle -= 1;
                } else if t.is_punct(">>") || t.is_punct(">>=") {
                    angle = (angle - 2).max(0);
                }
            } else if t.is_punct("<") {
                angle += 1;
            } else if t.is_punct("<<") {
                angle += 2;
            } else if t.is_punct("(") {
                param_open = Some(k);
                let mut d = 0i32;
                for m in k..end {
                    if toks[m].is_punct("(") {
                        d += 1;
                    } else if toks[m].is_punct(")") {
                        d -= 1;
                        if d == 0 {
                            param_close = Some(m);
                            break;
                        }
                    }
                }
                break;
            }
            k += 1;
        }
        if let (Some(po), Some(pc)) = (param_open, param_close) {
            let body_open = find_fn_body_brace(toks, pc + 1, end);
            let body_close = body_open.and_then(close_brace);
            if let (Some(o), Some(c)) = (body_open, body_close) {
                body_braces = Some((o, c));
            }
            // 매개변수는 함수 본문에만 가시다(시그니처·반환형에서는 비가시).
            let (p_from, p_to) = match body_braces {
                Some((o, c)) => (o + 1, c),
                None => (end, end),
            };
            let mut paren = 0i32;
            let mut bracket = 0i32;
            let mut brace = 0i32;
            let mut ang = 0i32;
            let mut seg = po + 1;
            for m in (po + 1)..pc {
                let t = &toks[m];
                if t.is_punct("(") {
                    paren += 1;
                } else if t.is_punct(")") {
                    paren = (paren - 1).max(0);
                } else if t.is_punct("[") {
                    bracket += 1;
                } else if t.is_punct("]") {
                    bracket = (bracket - 1).max(0);
                } else if t.is_punct("{") {
                    brace += 1;
                } else if t.is_punct("}") {
                    brace = (brace - 1).max(0);
                } else if paren == 0 && bracket == 0 && brace == 0 {
                    if t.is_punct("<") {
                        ang += 1;
                    } else if t.is_punct("<<") {
                        ang += 2;
                    } else if ang > 0 && (t.is_punct(">") || t.is_punct(">=")) {
                        ang -= 1;
                    } else if ang > 0 && (t.is_punct(">>") || t.is_punct(">>=")) {
                        ang = (ang - 2).max(0);
                    } else if ang == 0 && t.is_punct(",") {
                        push_scoped_pattern_bindings(
                            toks,
                            seg,
                            m,
                            non_fn_def_names,
                            p_from,
                            p_to,
                            &mut bindings,
                            &mut positions,
                        );
                        seg = m + 1;
                    }
                }
            }
            if seg < pc {
                push_scoped_pattern_bindings(
                    toks,
                    seg,
                    pc,
                    non_fn_def_names,
                    p_from,
                    p_to,
                    &mut bindings,
                    &mut positions,
                );
            }
        }
    }

    let (body_open, body_close) = match body_braces {
        Some((o, c)) => (o, c),
        None => return (bindings, positions),
    };
    let closure_ctx = closure_lexical_context(toks, start, end);

    // 2. 본문 스캔: 블록 중첩을 추적하며 각 바인딩의 렉시컬 스코프를 정한다.
    let mut block_stack: Vec<usize> = vec![body_open];
    let mut resolved_ctrl_opens: std::collections::BTreeSet<usize> =
        std::collections::BTreeSet::new();
    let mut degraded_ctrl: Option<DegradedCtrl> = None;
    let mut paren_depth = 0i32;
    let mut bracket_depth = 0i32;
    let mut i = body_open + 1;
    while i < body_close {
        let t = &toks[i];
        if t.is_punct("(") {
            paren_depth += 1;
        } else if t.is_punct(")") {
            paren_depth = (paren_depth - 1).max(0);
        } else if t.is_punct("[") {
            bracket_depth += 1;
        } else if t.is_punct("]") {
            bracket_depth = (bracket_depth - 1).max(0);
        }
        if t.is_punct("{") {
            update_degraded_ctrl(
                &mut degraded_ctrl,
                t,
                i,
                block_stack.len(),
                paren_depth,
                bracket_depth,
            );
            block_stack.push(i);
            i += 1;
            continue;
        }
        if t.is_punct("}") {
            block_stack.pop();
            update_degraded_ctrl(
                &mut degraded_ctrl,
                t,
                i,
                block_stack.len(),
                paren_depth,
                bracket_depth,
            );
            i += 1;
            continue;
        }
        update_degraded_ctrl(
            &mut degraded_ctrl,
            t,
            i,
            block_stack.len(),
            paren_depth,
            bracket_depth,
        );
        let cur_block_end = block_stack
            .last()
            .and_then(|&o| close_brace(o))
            .unwrap_or(body_close);

        // `let pat ...;` — 바인딩은 초기화 식 이후(`;` 다음)부터 둘러싼 블록 끝까지 가시.
        if t.is_ident("let") && !is_condition_let_token(toks, i) {
            if degraded_ctrl.is_some_and(|d| {
                d.at_header_level(block_stack.len(), paren_depth, bracket_depth)
            }) {
                degraded_ctrl = None;
            }
            let pat_s = i + 1;
            let mut m = pat_s;
            let mut d = 0i32;
            while m < body_close {
                if toks[m].is_punct("(") || toks[m].is_punct("[") || toks[m].is_punct("{") {
                    d += 1;
                } else if toks[m].is_punct(")") || toks[m].is_punct("]") || toks[m].is_punct("}") {
                    if d == 0 {
                        break;
                    }
                    d -= 1;
                } else if d == 0 && (toks[m].is_punct("=") || toks[m].is_punct(";")) {
                    break;
                }
                m += 1;
            }
            let stmt_end = if m < body_close {
                find_stmt_semicolon(toks, m, cur_block_end, body_close)
            } else {
                None
            };
            let from = stmt_end.map(|s| s + 1).unwrap_or(cur_block_end);
            push_scoped_pattern_bindings(
                toks,
                pat_s,
                m,
                non_fn_def_names,
                from,
                cur_block_end,
                &mut bindings,
                &mut positions,
            );
            i = m.saturating_add(1);
            continue;
        }

        // `for pat in iter { ... }` — pat 는 루프 본문에만 가시(iter 식에는 비가시).
        if t.is_ident("for") && !toks.get(i + 1).is_some_and(|n| n.is_punct("<")) {
            if let Some(in_idx) = find_for_in(toks, i + 1, body_close) {
                if let Some(loop_open) =
                    find_control_block_open(toks, in_idx + 1, body_close, false)
                {
                    resolved_ctrl_opens.insert(loop_open);
                    if let Some(loop_close) = close_brace(loop_open) {
                        push_scoped_pattern_bindings(
                            toks,
                            i + 1,
                            in_idx,
                            non_fn_def_names,
                            loop_open + 1,
                            loop_close,
                            &mut bindings,
                            &mut positions,
                        );
                    }
                } else {
                    degraded_ctrl = Some(DegradedCtrl::new(
                        toks,
                        i,
                        block_stack.len(),
                        paren_depth,
                        bracket_depth,
                        cur_block_end,
                    ));
                }
                i += 1;
                continue;
            }
        }

        // `if let`/`while let`(및 `&& let` 체인) — 바인딩은 then/루프 본문에만 가시.
        if t.is_ident("if") || t.is_ident("while") {
            if let Some(then_open) = find_control_block_open(toks, i + 1, body_close, true) {
                resolved_ctrl_opens.insert(then_open);
                if let Some(then_close) = close_brace(then_open) {
                    // #1060 B-2 BLK-2: 조건 `let` 스캔은 괄호·대괄호·중괄호 깊이 0 의 `let` 만
                    // 조건 바인딩으로 본다. 조건 식 안 클로저/블록의 `let` 은 then/루프 본문에
                    // 비가시이므로 여기서 후보로 삼으면 안 된다.
                    let mut j = i + 1;
                    let mut c_paren = 0i32;
                    let mut c_bracket = 0i32;
                    let mut c_brace = 0i32;
                    while j < then_open {
                        let tj = &toks[j];
                        if tj.is_punct("(") {
                            c_paren += 1;
                            j += 1;
                            continue;
                        }
                        if tj.is_punct(")") {
                            c_paren = (c_paren - 1).max(0);
                            j += 1;
                            continue;
                        }
                        if tj.is_punct("[") {
                            c_bracket += 1;
                            j += 1;
                            continue;
                        }
                        if tj.is_punct("]") {
                            c_bracket = (c_bracket - 1).max(0);
                            j += 1;
                            continue;
                        }
                        if tj.is_punct("{") {
                            c_brace += 1;
                            j += 1;
                            continue;
                        }
                        if tj.is_punct("}") {
                            c_brace = (c_brace - 1).max(0);
                            j += 1;
                            continue;
                        }
                        if c_paren > 0 || c_bracket > 0 || c_brace > 0 {
                            j += 1;
                            continue;
                        }
                        // 중첩 제어식·제어식 본문 클로저 안쪽 조건 `let` 은
                        // 그 안쪽 본문에만 가시하고 바깥 then/루프 본문에는
                        // 비가시다. 통째로 건너뛰지 않으면 scrutinee 제어식
                        // 경계 확정(#1120 합당 NB-2)으로 새로 열린 구간에서
                        // 안쪽 바인딩이 바깥으로 새어 과소무효화가 된다.
                        // 끝을 확정 못 하면 스캔을 멈춘다(과잉무효화 방향).
                        if tj.is_ident("if")
                            || tj.is_ident("while")
                            || tj.is_ident("match")
                            || tj.is_ident("loop")
                            || (tj.is_ident("for")
                                && !toks.get(j + 1).is_some_and(|n| n.is_punct("<")))
                            || (tj.kind == RustTokKind::Lifetime
                                && toks.get(j + 1).is_some_and(|n| n.is_punct(":")))
                        {
                            match control_expr_end(toks, j, then_open, 0) {
                                Some(end) if end > j && end <= then_open => {
                                    j = end;
                                    continue;
                                }
                                _ => break,
                            }
                        }
                        if tj.is_ident("let") {
                            let pat_s = j + 1;
                            let mut m = pat_s;
                            let mut d = 0i32;
                            while m < then_open {
                                if toks[m].is_punct("(")
                                    || toks[m].is_punct("[")
                                    || toks[m].is_punct("{")
                                {
                                    d += 1;
                                } else if toks[m].is_punct(")")
                                    || toks[m].is_punct("]")
                                    || toks[m].is_punct("}")
                                {
                                    if d == 0 {
                                        break;
                                    }
                                    d -= 1;
                                } else if d == 0 && toks[m].is_punct("=") {
                                    break;
                                }
                                m += 1;
                            }
                            push_scoped_pattern_bindings(
                                toks,
                                pat_s,
                                m,
                                non_fn_def_names,
                                then_open + 1,
                                then_close,
                                &mut bindings,
                                &mut positions,
                            );
                            j = m + 1;
                            continue;
                        }
                        j += 1;
                    }
                }
            } else {
                degraded_ctrl = Some(DegradedCtrl::new(
                    toks,
                    i,
                    block_stack.len(),
                    paren_depth,
                    bracket_depth,
                    cur_block_end,
                ));
            }
            i += 1;
            continue;
        }

        // 클로저 `|pat1, pat2| body` — 매개변수는 클로저 본문에만 가시.
        if t.is_punct("|") && is_closure_param_open(toks, i, &closure_ctx) {
            let pat_s = i + 1;
            let mut m = pat_s;
            let mut d = 0i32;
            let mut close_bar = None;
            while m < body_close {
                if toks[m].is_punct("(") || toks[m].is_punct("[") || toks[m].is_punct("{") {
                    d += 1;
                } else if toks[m].is_punct(")") || toks[m].is_punct("]") || toks[m].is_punct("}") {
                    if d == 0 {
                        break;
                    }
                    d -= 1;
                } else if d == 0 && toks[m].is_punct("|") {
                    close_bar = Some(m);
                    break;
                } else if d == 0 && toks[m].is_punct(";") {
                    break;
                }
                m += 1;
            }
            if let Some(cb) = close_bar {
                let body_from = cb + 1;
                let in_degraded_ctrl = degraded_ctrl
                    .is_some_and(|d| d.block_depth == block_stack.len());
                let body_to = closure_visible_body_end(
                    toks,
                    i,
                    body_from,
                    cur_block_end,
                    body_close,
                    &closure_ctx,
                    &resolved_ctrl_opens,
                    in_degraded_ctrl,
                );
                let mut seg = pat_s;
                let mut pd = 0i32;
                for p in pat_s..cb {
                    if toks[p].is_punct("(") || toks[p].is_punct("[") || toks[p].is_punct("{") {
                        pd += 1;
                    } else if toks[p].is_punct(")")
                        || toks[p].is_punct("]")
                        || toks[p].is_punct("}")
                    {
                        pd = (pd - 1).max(0);
                    } else if pd == 0 && toks[p].is_punct(",") {
                        push_scoped_pattern_bindings(
                            toks,
                            seg,
                            p,
                            non_fn_def_names,
                            body_from,
                            body_to,
                            &mut bindings,
                            &mut positions,
                        );
                        seg = p + 1;
                    }
                }
                if seg < cb {
                    push_scoped_pattern_bindings(
                        toks,
                        seg,
                        cb,
                        non_fn_def_names,
                        body_from,
                        body_to,
                        &mut bindings,
                        &mut positions,
                    );
                }
                i += 1;
                continue;
            }
        }

        // `match scrutinee { Pat => body, ... }` — 갈래 패턴 바인딩은 해당 갈래 본문에만 가시.
        if t.is_ident("match") {
            if let Some(m_open) = find_control_block_open(toks, i + 1, body_close, false) {
                resolved_ctrl_opens.insert(m_open);
                if let Some(m_close) = close_brace(m_open) {
                    collect_match_arm_bindings(
                        toks,
                        m_open + 1,
                        m_close,
                        non_fn_def_names,
                        &close_brace,
                        &mut bindings,
                        &mut positions,
                    );
                }
            } else {
                degraded_ctrl = Some(DegradedCtrl::new(
                    toks,
                    i,
                    block_stack.len(),
                    paren_depth,
                    bracket_depth,
                    cur_block_end,
                ));
            }
            i += 1;
            continue;
        }

        i += 1;
    }
    (bindings, positions)
}

/// `::` 직전 토큰 인덱스 `before_colons_idx` 가 같은 파일 로컬 모듈·타입·`Self`/`self`/`super`/`crate`
/// 자격자인지 판정한다. `S::<Option<u32>>::helper()`(`>>`)와 UFCS `<S as Tr>::helper()`까지 처리한다.
/// 자격 경로 참조(`crate::a::helper`, `m::helper`, `::std::mem::size_of`)에서
/// 마지막 세그먼트 앞의 경로 접두사를 추출한다(#1143 R1 BLK-2 이식).
/// 반환값은 `(선행 :: 여부, 접두사 세그먼트 목록)`이며, 접두사가 식별자 경로가
/// 아니거나(`Type::<T>::item`, `expr.method::item`) 추출할 수 없으면 `None`이다.
fn extract_qualified_path_prefix(
    toks: &[RustTok<'_>],
    item_idx: usize,
) -> Option<(bool, Vec<String>)> {
    if item_idx < 2 || !toks[item_idx - 1].is_punct("::") {
        return None;
    }
    let is_path_seg = |t: &RustTok<'_>| -> bool {
        t.kind == RustTokKind::Ident
            && (!is_rust_keyword(t.text)
                || matches!(t.text, "self" | "super" | "crate" | "Self"))
    };
    if !is_path_seg(&toks[item_idx - 2]) {
        return None;
    }
    let mut p = item_idx - 2;
    while p >= 2 && toks[p - 1].is_punct("::") && is_path_seg(&toks[p - 2]) {
        p -= 2;
    }
    let leading_colon = if p >= 1 && toks[p - 1].is_punct("::") {
        if p >= 2
            && (toks[p - 2].is_punct(">")
                || toks[p - 2].is_punct(">>")
                || toks[p - 2].is_punct(")")
                || toks[p - 2].is_punct("]"))
        {
            return None;
        }
        true
    } else if p >= 1 && toks[p - 1].is_punct(".") {
        return None;
    } else {
        false
    };
    let mut segs = Vec::new();
    let mut k = p;
    while k <= item_idx - 2 {
        segs.push(toks[k].name().to_string());
        k += 2;
    }
    Some((leading_colon, segs))
}

fn is_local_path_qualifier(
    toks: &[RustTok<'_>],
    before_colons_idx: usize,
    is_local_qual_ident: &dyn Fn(&str) -> bool,
) -> bool {
    let q = &toks[before_colons_idx];
    if q.kind == RustTokKind::Ident {
        return is_local_qual_ident(q.name());
    }
    if q.is_punct(">") || q.is_punct(">>") {
        let mut angle = 0i32;
        let mut paren = 0i32;
        let mut bracket = 0i32;
        let mut brace_in_angle = 0i32;
        let mut k = before_colons_idx;
        let mut open_angle = None;
        loop {
            let t = &toks[k];
            if brace_in_angle > 0 {
                if t.is_punct("}") {
                    brace_in_angle += 1;
                } else if t.is_punct("{") {
                    brace_in_angle -= 1;
                }
            } else if t.is_punct(")") {
                paren += 1;
            } else if t.is_punct("(") {
                paren = (paren - 1).max(0);
            } else if t.is_punct("]") {
                bracket += 1;
            } else if t.is_punct("[") {
                bracket = (bracket - 1).max(0);
            } else if paren == 0 && bracket == 0 {
                if angle > 0 && t.is_punct("}") {
                    brace_in_angle = 1;
                } else if t.is_punct(">") {
                    angle += 1;
                } else if t.is_punct(">>") {
                    angle += 2;
                } else if t.is_punct("<") {
                    angle -= 1;
                    if angle <= 0 {
                        open_angle = Some(k);
                        break;
                    }
                } else if t.is_punct("<<") {
                    angle -= 2;
                    if angle <= 0 {
                        open_angle = Some(k);
                        break;
                    }
                }
            }
            if k == 0 {
                break;
            }
            k -= 1;
        }
        if let Some(oa) = open_angle {
            // `Type::<...>::item` 또는 `Type<...>::item`
            if oa >= 2 && toks[oa - 1].is_punct("::") && toks[oa - 2].kind == RustTokKind::Ident {
                return is_local_qual_ident(toks[oa - 2].name());
            }
            if oa >= 1 && toks[oa - 1].kind == RustTokKind::Ident {
                return is_local_qual_ident(toks[oa - 1].name());
            }
            // UFCS `<Type as Trait>::item` / `<<T as B>::C as D>::item`: 각괄호 내부에 로컬 타입/모듈이 있으면 로컬 자격.
            for t in &toks[oa..=before_colons_idx] {
                if t.kind == RustTokKind::Ident && is_local_qual_ident(t.name()) {
                    return true;
                }
            }
        }
    }
    false
}

/// 점 호출(`recv.name(...)`) 수신자의 타입 범주 추정(#1116 nb-1). 수신 타입을 알 수 없으면
/// `Unknown` 으로 두어 기존 이름 기반 추적(과잉무효화 허용)을 유지한다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DotRecvClass {
    Local,
    External,
    Unknown,
}

/// 제네릭 매개변수 하나와 그 정의 스코프 토큰 구간 `[from, to)`(#1120 nb-1).
/// 파일 전체 이름 집합으로 접으면 다른 함수의 제네릭 매개변수 이름(`fn other<String>`)이
/// 이 함수의 명시 외부 타입 주석(`e: String`)을 로컬로 오분류해 표식이 소실된다.
struct ScopedGenericParam {
    name: String,
    from: usize,
    to: usize,
}

/// 제네릭 헤더 뒤 정의 스코프가 끝나는 토큰 위치(배타)를 구한다.
/// 본문/블록 `{ ... }` 가 있으면 그 닫힘 다음, 선언 `;` 로 끝나면 그 위치다.
/// `type` 별칭은 RHS 중괄호와 무관하게 최상위 `;` 까지가 스코프다.
fn generic_header_scope_end(
    toks: &[RustTok<'_>],
    generics_close: usize,
    is_type_alias: bool,
) -> usize {
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut k = generics_close;
    while k < toks.len() {
        let t = &toks[k];
        if brace > 0 {
            if t.is_punct("{") {
                brace += 1;
            } else if t.is_punct("}") {
                brace -= 1;
                if brace == 0 && !is_type_alias {
                    return k + 1;
                }
            }
            k += 1;
            continue;
        }
        if paren > 0 || bracket > 0 {
            if t.is_punct("(") {
                paren += 1;
            } else if t.is_punct(")") {
                paren = (paren - 1).max(0);
            } else if t.is_punct("[") {
                bracket += 1;
            } else if t.is_punct("]") {
                bracket = (bracket - 1).max(0);
            }
            k += 1;
            continue;
        }
        if angle > 0 {
            if t.is_punct("{") {
                brace = 1;
            } else if t.is_punct("<") {
                angle += 1;
            } else if t.is_punct("<<") {
                angle += 2;
            } else if t.is_punct(">") || t.is_punct(">=") {
                angle -= 1;
            } else if t.is_punct(">>") || t.is_punct(">>=") {
                angle = (angle - 2).max(0);
            }
            k += 1;
            continue;
        }
        if t.is_punct("<") {
            angle += 1;
        } else if t.is_punct("<<") {
            angle += 2;
        } else if t.is_punct("(") {
            paren += 1;
        } else if t.is_punct("[") {
            bracket += 1;
        } else if t.is_punct("{") {
            brace = 1;
        } else if t.is_punct(";") {
            return k;
        }
        k += 1;
    }
    toks.len()
}

/// 정의 헤더(`fn f<T>`, `impl<T>`, `struct S<T>`, `enum E<T>`, `trait T<U>`, `type A<T>`)의
/// 제네릭 매개변수 이름을 정의 스코프 구간과 함께 모은다. 수신자 타입 주석 `T` 를 외부
/// 타입으로 오분류하지 않기 위함이며, 스코프 밖 동명 제네릭은 적용하지 않는다(#1120 nb-1).
fn index_rust_generic_params(toks: &[RustTok<'_>]) -> Vec<ScopedGenericParam> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < toks.len() {
        let t = &toks[i];
        let is_header_kw = t.kind == RustTokKind::Ident
            && matches!(
                t.text,
                "fn" | "impl" | "trait" | "struct" | "enum" | "type"
            );
        // `fn` 함수 포인터 타입(`fn(u32)`)과 반환 위치 `-> impl Trait<..>` 는 헤더가 아니다.
        let is_fn_ptr = t.is_ident("fn")
            && !toks
                .get(i + 1)
                .is_some_and(|n| n.kind == RustTokKind::Ident);
        let is_ret_impl = t.is_ident("impl")
            && i > 0
            && (toks[i - 1].is_punct("->") || toks[i - 1].is_punct(":"));
        if !is_header_kw || is_fn_ptr || is_ret_impl {
            i += 1;
            continue;
        }
        // 키워드 뒤 첫 `<` 를 찾는다(여는 괄호·중괄호·세미콜론·`=`·`where` 전까지).
        let mut j = i + 1;
        let mut found = None;
        while j < toks.len() {
            let n = &toks[j];
            if n.is_punct("<") || n.is_punct("<<") {
                found = Some(j);
                break;
            }
            if n.is_punct("(")
                || n.is_punct("{")
                || n.is_punct(";")
                || n.is_punct("=")
                || n.is_ident("where")
            {
                break;
            }
            j += 1;
        }
        let Some(open) = found else {
            i += 1;
            continue;
        };
        let mut names: Vec<String> = Vec::new();
        let mut depth = if toks[open].is_punct("<<") { 2 } else { 1 };
        let mut paren = 0i32;
        let mut bracket = 0i32;
        let mut brace = 0i32;
        j = open + 1;
        let mut expect_name = true;
        while j < toks.len() && depth > 0 {
            let n = &toks[j];
            if n.is_punct("(") {
                paren += 1;
            } else if n.is_punct(")") {
                paren = (paren - 1).max(0);
            } else if n.is_punct("[") {
                bracket += 1;
            } else if n.is_punct("]") {
                bracket = (bracket - 1).max(0);
            } else if n.is_punct("{") {
                brace += 1;
            } else if n.is_punct("}") {
                brace = (brace - 1).max(0);
            }
            if brace == 0 && n.is_punct("<") {
                depth += 1;
            } else if brace == 0 && n.is_punct("<<") {
                depth += 2;
            } else if brace == 0 && n.is_punct(">") {
                depth -= 1;
            } else if brace == 0 && n.is_punct(">>") {
                depth -= 2;
            } else if depth == 1 && paren == 0 && bracket == 0 && brace == 0 {
                if n.is_punct(",") {
                    expect_name = true;
                } else if n.is_punct(":") || n.is_punct("=") || n.is_punct("+") {
                    expect_name = false;
                } else if n.is_ident("const") {
                    expect_name = true;
                } else if n.kind == RustTokKind::Ident && expect_name && !is_rust_keyword(n.text) {
                    names.push(n.text.to_string());
                    expect_name = false;
                } else if n.kind == RustTokKind::Lifetime {
                    expect_name = false;
                }
            }
            j += 1;
        }
        let scope_end = generic_header_scope_end(toks, j, t.is_ident("type"));
        for name in names {
            out.push(ScopedGenericParam {
                name,
                from: i,
                to: scope_end,
            });
        }
        i = j.max(open + 1);
    }
    out
}

/// 타입 주석 토큰 열의 루트 타입 이름을 로컬/외부로 가른다. `dyn`·`impl`·배열·튜플처럼
/// 루트를 단정할 수 없는 형태는 `Unknown` 이다. 제네릭 매개변수는 주석 위치(`pos`)를
/// 포함하는 정의 스코프의 것만 로컬로 인정한다(#1120 nb-1).
fn classify_rust_type_root(
    ty: &[RustTok<'_>],
    pos: usize,
    type_names: &std::collections::BTreeSet<&str>,
    generic_params: &[ScopedGenericParam],
    is_local_qual_ident: &dyn Fn(&str) -> bool,
) -> DotRecvClass {
    for t in ty {
        if t.is_punct("&") || t.kind == RustTokKind::Lifetime || t.is_ident("mut") {
            continue;
        }
        if t.is_ident("dyn") || t.is_ident("impl") {
            return DotRecvClass::Unknown;
        }
        if t.is_ident("Self") || t.is_ident("self") || t.is_ident("super") || t.is_ident("crate") {
            return DotRecvClass::Local;
        }
        if t.kind == RustTokKind::Ident && !is_rust_keyword(t.text) {
            let root = t.text;
            let is_scoped_generic = generic_params
                .iter()
                .any(|g| g.name == root && pos >= g.from && pos < g.to);
            if type_names.contains(root) || is_scoped_generic || is_local_qual_ident(root) {
                return DotRecvClass::Local;
            }
            return DotRecvClass::External;
        }
        return DotRecvClass::Unknown;
    }
    DotRecvClass::Unknown
}

/// 명시 타입 주석이 있는 바인딩 하나와 그 가시 토큰 구간 `[from, to)`(#1120 nb-1).
/// 함수 전체를 이름 하나로 접으면 섀도 충돌·분리 스코프에서 명시 외부 타입 표식이
/// 소실되므로, `LocalBinding` 과 같은 렉시컬 스코프 단위로 기록한다.
struct ReceiverBinding {
    name: String,
    class: DotRecvClass,
    from: usize,
    to: usize,
}

/// 함수 하나의 수신자 타입 분류 자료: 스코프 바인딩과 중첩 `fn` 본문 구간.
/// 중첩 `fn` 아이템은 바깥 지역 바인딩을 캡처할 수 없으므로, 그 안의 수신자는
/// 바깥 바인딩으로 분류하지 않는다.
#[derive(Default)]
struct ReceiverClasses {
    bindings: Vec<ReceiverBinding>,
    fn_bodies: Vec<(usize, usize)>,
}

/// 매개변수 목록 구간 `toks[content_start..content_end]` 의 단순 식별자 `name: Type`
/// 주석을 가시 구간 `[from, to)` 바인딩으로 기록한다(함수·클로저 매개변수 공용).
#[allow(clippy::too_many_arguments)]
fn record_param_receiver_bindings(
    toks: &[RustTok<'_>],
    content_start: usize,
    content_end: usize,
    from: usize,
    to: usize,
    type_names: &std::collections::BTreeSet<&str>,
    generic_params: &[ScopedGenericParam],
    is_local_qual_ident: &dyn Fn(&str) -> bool,
    bindings: &mut Vec<ReceiverBinding>,
) {
    // 최상위 쉼표로 매개변수 구간을 나눈다.
    let mut segs: Vec<(usize, usize)> = Vec::new();
    let mut seg_start = content_start;
    let (mut p_d, mut b_d, mut c_d, mut a_d) = (0i32, 0i32, 0i32, 0i32);
    let mut k = content_start;
    while k <= content_end {
        if k == content_end {
            segs.push((seg_start, k));
            break;
        }
        let t = &toks[k];
        if t.is_punct("(") {
            p_d += 1;
        } else if t.is_punct(")") {
            p_d -= 1;
        } else if t.is_punct("[") {
            b_d += 1;
        } else if t.is_punct("]") {
            b_d -= 1;
        } else if t.is_punct("{") {
            c_d += 1;
        } else if t.is_punct("}") {
            c_d -= 1;
        } else if t.is_punct("<") {
            a_d += 1;
        } else if t.is_punct("<<") {
            a_d += 2;
        } else if t.is_punct(">") {
            a_d = (a_d - 1).max(0);
        } else if t.is_punct(">>") {
            a_d = (a_d - 2).max(0);
        } else if t.is_punct(",") && p_d == 0 && b_d == 0 && c_d == 0 && a_d == 0 {
            segs.push((seg_start, k));
            seg_start = k + 1;
        }
        k += 1;
    }
    for (s0, s1) in segs {
        let mut colon = None;
        let (mut p_d, mut b_d, mut c_d, mut a_d) = (0i32, 0i32, 0i32, 0i32);
        for k in s0..s1 {
            let t = &toks[k];
            if t.is_punct("(") {
                p_d += 1;
            } else if t.is_punct(")") {
                p_d -= 1;
            } else if t.is_punct("[") {
                b_d += 1;
            } else if t.is_punct("]") {
                b_d -= 1;
            } else if t.is_punct("{") {
                c_d += 1;
            } else if t.is_punct("}") {
                c_d -= 1;
            } else if t.is_punct("<") {
                a_d += 1;
            } else if t.is_punct("<<") {
                a_d += 2;
            } else if t.is_punct(">") {
                a_d = (a_d - 1).max(0);
            } else if t.is_punct(">>") {
                a_d = (a_d - 2).max(0);
            } else if t.is_punct(":") && p_d == 0 && b_d == 0 && c_d == 0 && a_d == 0 {
                colon = Some(k);
                break;
            }
        }
        let Some(cidx) = colon else { continue };
        let mut name: Option<&str> = None;
        let mut simple = true;
        for t in &toks[s0..cidx] {
            if t.is_ident("mut") || t.is_ident("ref") || t.is_punct("&") {
                continue;
            }
            if t.kind == RustTokKind::Ident && !is_rust_keyword(t.text) && name.is_none() {
                name = Some(t.text);
            } else {
                simple = false;
                break;
            }
        }
        if simple {
            if let Some(nm) = name {
                let class = classify_rust_type_root(
                    &toks[cidx + 1..s1],
                    cidx + 1,
                    type_names,
                    generic_params,
                    is_local_qual_ident,
                );
                if class != DotRecvClass::Unknown && from < to {
                    bindings.push(ReceiverBinding {
                        name: nm.to_string(),
                        class,
                        from,
                        to,
                    });
                }
            }
        }
    }
}

/// 함수 정의 구간 `start..end` 안의 매개변수(중첩 `fn`·클로저 포함)·`let` 명시 타입
/// 주석을 렉시컬 가시 구간과 함께 모은다(#1120 nb-1).
fn collect_receiver_type_classes(
    toks: &[RustTok<'_>],
    start: usize,
    end: usize,
    type_names: &std::collections::BTreeSet<&str>,
    generic_params: &[ScopedGenericParam],
    is_local_qual_ident: &dyn Fn(&str) -> bool,
) -> ReceiverClasses {
    let mut out = ReceiverClasses::default();

    // 구간 안 여는 `{` 에 대응하는 닫는 `}` 인덱스.
    let mut close_of = vec![usize::MAX; end.saturating_sub(start)];
    let mut close_stack: Vec<usize> = Vec::new();
    for k in start..end {
        if toks[k].is_punct("{") {
            close_stack.push(k);
        } else if toks[k].is_punct("}") {
            if let Some(o) = close_stack.pop() {
                close_of[o - start] = k;
            }
        }
    }
    let close_brace = |open: usize| -> Option<usize> {
        if open >= start && open < end {
            let c = close_of[open - start];
            if c != usize::MAX {
                return Some(c);
            }
        }
        None
    };

    let closure_ctx = closure_lexical_context(toks, start, end);
    let mut block_stack: Vec<usize> = Vec::new();
    let mut resolved_ctrl_opens: std::collections::BTreeSet<usize> =
        std::collections::BTreeSet::new();
    let mut degraded_ctrl: Option<DegradedCtrl> = None;
    let mut paren_depth = 0i32;
    let mut bracket_depth = 0i32;
    let mut i = start;
    while i < end {
        let t = &toks[i];
        if t.is_punct("(") {
            paren_depth += 1;
        } else if t.is_punct(")") {
            paren_depth = (paren_depth - 1).max(0);
        } else if t.is_punct("[") {
            bracket_depth += 1;
        } else if t.is_punct("]") {
            bracket_depth = (bracket_depth - 1).max(0);
        }
        if t.is_punct("{") {
            update_degraded_ctrl(
                &mut degraded_ctrl,
                t,
                i,
                block_stack.len(),
                paren_depth,
                bracket_depth,
            );
            block_stack.push(i);
            i += 1;
            continue;
        }
        if t.is_punct("}") {
            block_stack.pop();
            update_degraded_ctrl(
                &mut degraded_ctrl,
                t,
                i,
                block_stack.len(),
                paren_depth,
                bracket_depth,
            );
            i += 1;
            continue;
        }
        update_degraded_ctrl(
            &mut degraded_ctrl,
            t,
            i,
            block_stack.len(),
            paren_depth,
            bracket_depth,
        );
        let cur_block_end = block_stack
            .last()
            .and_then(|&o| close_brace(o))
            .unwrap_or(end);

        if t.is_ident("for") && !toks.get(i + 1).is_some_and(|n| n.is_punct("<")) {
            if let Some(in_idx) = find_for_in(toks, i + 1, cur_block_end) {
                if let Some(loop_open) = find_control_block_open(toks, in_idx + 1, cur_block_end, false) {
                    resolved_ctrl_opens.insert(loop_open);
                } else {
                    degraded_ctrl = Some(DegradedCtrl::new(
                        toks,
                        i,
                        block_stack.len(),
                        paren_depth,
                        bracket_depth,
                        cur_block_end,
                    ));
                }
            }
        } else if t.is_ident("if") || t.is_ident("while") || t.is_ident("match") {
            if let Some(ctrl_open) =
                find_control_block_open(toks, i + 1, cur_block_end, !t.is_ident("match"))
            {
                resolved_ctrl_opens.insert(ctrl_open);
            } else {
                degraded_ctrl = Some(DegradedCtrl::new(
                    toks,
                    i,
                    block_stack.len(),
                    paren_depth,
                    bracket_depth,
                    cur_block_end,
                ));
            }
        }

        // 함수 아이템 `fn name<...>( params ) { body }` — 매개변수는 본문에만 가시다.
        // 함수 포인터 타입(`fn(u32)`)은 이름이 없어 제외된다.
        if t.is_ident("fn")
            && toks.get(i + 1).is_some_and(|n| n.kind == RustTokKind::Ident)
            && toks.get(i + 2).is_some_and(|n| {
                n.is_punct("(") || n.is_punct("<") || n.is_punct("<<") || n.is_punct("::")
            })
        {
            let mut j = i + 2;
            let mut skip_generics = true;
            let mut param_open = None;
            while j < end {
                let tj = &toks[j];
                if skip_generics && (tj.is_punct("<") || tj.is_punct("<<")) {
                    let mut depth = if tj.is_punct("<<") { 2 } else { 1 };
                    j += 1;
                    while j < end && depth > 0 {
                        if toks[j].is_punct("<") {
                            depth += 1;
                        } else if toks[j].is_punct("<<") {
                            depth += 2;
                        } else if toks[j].is_punct(">") {
                            depth -= 1;
                        } else if toks[j].is_punct(">>") {
                            depth -= 2;
                        }
                        j += 1;
                    }
                    skip_generics = false;
                    continue;
                }
                if tj.is_punct("(") {
                    param_open = Some(j);
                    break;
                }
                if tj.is_punct("{") || tj.is_punct(";") {
                    break;
                }
                if tj.is_punct("::") {
                    skip_generics = false;
                }
                j += 1;
            }
            if let Some(open) = param_open {
                let mut depth = 0i32;
                let mut param_close = None;
                let mut k = open;
                while k < end {
                    if toks[k].is_punct("(") {
                        depth += 1;
                    } else if toks[k].is_punct(")") {
                        depth -= 1;
                        if depth == 0 {
                            param_close = Some(k);
                            break;
                        }
                    }
                    k += 1;
                }
                if let Some(cl) = param_close {
                    if let Some(body_open) = find_fn_body_brace(toks, cl + 1, end) {
                        if let Some(body_close) = close_brace(body_open) {
                            out.fn_bodies.push((body_open, body_close));
                            record_param_receiver_bindings(
                                toks,
                                open + 1,
                                cl,
                                body_open + 1,
                                body_close,
                                type_names,
                                generic_params,
                                is_local_qual_ident,
                                &mut out.bindings,
                            );
                        }
                    }
                }
            }
            i += 1;
            continue;
        }

        // `let name: Type = ...;` — 바인딩은 문장 종료 뒤부터 둘러싼 블록 끝까지 가시다.
        if t.is_ident("let") && !is_condition_let_token(toks, i) {
            if degraded_ctrl.is_some_and(|d| {
                d.at_header_level(block_stack.len(), paren_depth, bracket_depth)
            }) {
                degraded_ctrl = None;
            }
            let mut j = i + 1;
            if j < end && (toks[j].is_ident("mut") || toks[j].is_ident("ref")) {
                j += 1;
            }
            if j < end && toks[j].kind == RustTokKind::Ident && !is_rust_keyword(toks[j].text) {
                let nm = toks[j].text;
                if j + 1 < end && toks[j + 1].is_punct(":") {
                    let mut k = j + 2;
                    let (mut p_d, mut b_d, mut c_d, mut a_d) = (0i32, 0i32, 0i32, 0i32);
                    while k < end {
                        let tk = &toks[k];
                        if tk.is_punct("(") {
                            p_d += 1;
                        } else if tk.is_punct(")") {
                            p_d -= 1;
                        } else if tk.is_punct("[") {
                            b_d += 1;
                        } else if tk.is_punct("]") {
                            b_d -= 1;
                        } else if tk.is_punct("{") {
                            c_d += 1;
                        } else if tk.is_punct("}") {
                            c_d -= 1;
                        } else if tk.is_punct("<") {
                            a_d += 1;
                        } else if tk.is_punct("<<") {
                            a_d += 2;
                        } else if tk.is_punct(">") {
                            a_d = (a_d - 1).max(0);
                        } else if tk.is_punct(">>") {
                            a_d = (a_d - 2).max(0);
                        } else if p_d == 0
                            && b_d == 0
                            && c_d == 0
                            && a_d == 0
                            && (tk.is_punct("=") || tk.is_punct(";"))
                        {
                            break;
                        }
                        k += 1;
                    }
                    let class = classify_rust_type_root(
                        &toks[j + 2..k],
                        j + 2,
                        type_names,
                        generic_params,
                        is_local_qual_ident,
                    );
                    let stmt_end = find_stmt_semicolon(toks, k, cur_block_end, end);
                    let from = stmt_end.map(|s| s + 1).unwrap_or(cur_block_end);
                    if class != DotRecvClass::Unknown && from < cur_block_end {
                        out.bindings.push(ReceiverBinding {
                            name: nm.to_string(),
                            class,
                            from,
                            to: cur_block_end,
                        });
                    }
                }
            }
            i += 1;
            continue;
        }

        // 클로저 `|name: Type| body` — 매개변수는 클로저 본문에만 가시다(#1120 nb-1).
        if t.is_punct("|") && is_closure_param_open(toks, i, &closure_ctx) {
            let pat_s = i + 1;
            let mut m = pat_s;
            let mut d = 0i32;
            let mut close_bar = None;
            while m < end {
                if toks[m].is_punct("(") || toks[m].is_punct("[") || toks[m].is_punct("{") {
                    d += 1;
                } else if toks[m].is_punct(")") || toks[m].is_punct("]") || toks[m].is_punct("}") {
                    if d == 0 {
                        break;
                    }
                    d -= 1;
                } else if d == 0 && toks[m].is_punct("|") {
                    close_bar = Some(m);
                    break;
                } else if d == 0 && toks[m].is_punct(";") {
                    break;
                }
                m += 1;
            }
            if let Some(cb) = close_bar {
                let body_from = cb + 1;
                let in_degraded_ctrl = degraded_ctrl
                    .is_some_and(|d| d.block_depth == block_stack.len());
                let body_to = closure_visible_body_end(
                    toks,
                    i,
                    body_from,
                    cur_block_end,
                    end,
                    &closure_ctx,
                    &resolved_ctrl_opens,
                    in_degraded_ctrl,
                );
                record_param_receiver_bindings(
                    toks,
                    pat_s,
                    cb,
                    body_from,
                    body_to,
                    type_names,
                    generic_params,
                    is_local_qual_ident,
                    &mut out.bindings,
                );
            }
            i += 1;
            continue;
        }

        i += 1;
    }
    out
}

/// 점 호출 메서드 이름 `method_idx` 바로 앞 수신자를 단순 식별자(`self`/`name`, 괄호로
/// 감싼 `(name)` 포함)일 때만, 수신 위치에서 가시한 가장 안쪽 바인딩으로 분류한다.
/// 필드 체인·호출 결과·인덱스 수신자는 수신 식 타입을 모르므로 `Unknown` 이다.
fn dot_receiver_class(
    toks: &[RustTok<'_>],
    method_idx: usize,
    classes: &ReceiverClasses,
) -> DotRecvClass {
    if method_idx < 2 || !toks[method_idx - 1].is_punct(".") {
        return DotRecvClass::Unknown;
    }
    let recv_idx = if toks[method_idx - 2].is_punct(")") {
        // 괄호 수신자 `(e).len()`·`((e)).len()`(#1120 nb-1): 바깥 여는 괄호 앞이 호출·
        // 매크로·인덱스 결과가 아니고, 중첩 괄호 쌍을 모두 벗긴 내부가 단순 식별자 하나일
        // 때만 그 식별자를 수신자로 본다.
        let find_matching_open = |close_idx: usize| -> Option<usize> {
            let mut depth = 0i32;
            let mut k = close_idx;
            loop {
                if toks[k].is_punct(")") {
                    depth += 1;
                } else if toks[k].is_punct("(") {
                    depth -= 1;
                    if depth == 0 {
                        return Some(k);
                    }
                }
                if k == 0 {
                    break;
                }
                k -= 1;
            }
            None
        };
        let mut hi = method_idx - 2;
        let Some(mut lo) = find_matching_open(hi) else {
            return DotRecvClass::Unknown;
        };
        if lo > 0 {
            let prev = &toks[lo - 1];
            let prev_is_callable = (prev.kind == RustTokKind::Ident
                && !is_rust_keyword(prev.text))
                || prev.kind == RustTokKind::Literal
                || matches!(prev.text, ")" | "]" | "?" | "!" | "." | "::");
            if prev_is_callable {
                return DotRecvClass::Unknown;
            }
        }
        while lo + 2 < hi && toks[hi - 1].is_punct(")") {
            match find_matching_open(hi - 1) {
                Some(inner_lo) if inner_lo == lo + 1 => {
                    lo = inner_lo;
                    hi -= 1;
                }
                _ => return DotRecvClass::Unknown,
            }
        }
        if lo + 2 != hi {
            return DotRecvClass::Unknown;
        }
        lo + 1
    } else {
        if method_idx >= 3
            && (toks[method_idx - 3].is_punct(".") || toks[method_idx - 3].is_punct("::"))
        {
            return DotRecvClass::Unknown;
        }
        method_idx - 2
    };
    let recv = &toks[recv_idx];
    if recv.is_ident("self") {
        return DotRecvClass::Local;
    }
    if recv.kind != RustTokKind::Ident || is_rust_keyword(recv.text) {
        return DotRecvClass::Unknown;
    }
    // 중첩 `fn` 아이템 안에서는 바깥 바인딩이 캡처되지 않는다.
    let innermost_fn_open = classes
        .fn_bodies
        .iter()
        .filter(|(o, c)| *o < recv_idx && recv_idx < *c)
        .map(|(o, _)| *o)
        .max();
    classes
        .bindings
        .iter()
        .filter(|b| {
            b.name == recv.text
                && recv_idx >= b.from
                && recv_idx < b.to
                && innermost_fn_open.is_none_or(|o| b.from > o)
        })
        // 가장 늦게 시작하는(가장 안쪽) 바인딩이 이긴다. 동률이면 표식을 남기는
        // External 을 우선해 과소무효화 방향으로 접지 않는다.
        .max_by_key(|b| (b.from, b.class == DotRecvClass::External))
        .map(|b| b.class)
        .unwrap_or(DotRecvClass::Unknown)
}

/// 지정 함수들의 정규화 토큰에, 같은 파일 안에서 그 함수들이 (전이적으로) 호출·참조하는
/// 헬퍼 정의(fn·macro_rules·const·static·type·struct·enum·union·trait)를 전부 포함한다
/// (#1055 B3-3, #1060 BLK-2). 헬퍼만 바뀌고 지정 함수가 그대로인 변경이 서명을 회전시키지 못하면
/// 과소 무효화이기 때문이다. 같은 이름의 정의는 cfg 변형·impl 메서드를 가리지 않고 전부
/// 포함한다(영향 범위 한정 과잉 무효화 허용, 과소 무효화 금지).
///
/// 같은 파일에서 찾지 못했거나 수신·자격 타입을 알 수 없는 피호출자
/// (외부 크레이트·다른 파일의 헬퍼·표준 메서드·외부 타입 자격 호출)는
/// 침묵 폴백으로 버리지 않고 `unresolved:<name>` 표식으로 남긴다.
/// 지정 함수를 찾지 못하거나 본문 있는 정의가 없으면 오류다(fail-closed).
pub fn extract_fn_normalized(src: &str, names: &[&str]) -> Result<String, String> {
    extract_fn_normalized_with_parent(src, names, None)
}

pub fn extract_fn_normalized_with_parent(
    src: &str,
    names: &[&str],
    parent_mod: Option<(&str, &str)>,
) -> Result<String, String> {
    extract_fn_normalized_with_parent_and_siblings(src, names, parent_mod, &[])
}

pub fn extract_fn_normalized_with_parent_and_siblings(
    src: &str,
    names: &[&str],
    parent_mod: Option<(&str, &str)>,
    known_siblings: &[(&str, &str)],
) -> Result<String, String> {
    let parent_env = match parent_mod {
        Some((parent_src, submod_name)) => {
            extract_parent_crate_env(parent_src, submod_name, known_siblings)?
        }
        None => ParentCrateEnv::default(),
    };
    let raw_toks = tokenize_rust(src).map_err(|m| format!("Rust 토큰화 실패: {m}"))?;
    let toks = strip_cfg_test_items(&raw_toks);
    let defs = index_rust_defs(&toks);
    let use_index = index_rust_uses_with_env(&toks, &parent_env);
    let enclosing_block = compute_enclosing_blocks(&toks);

    let mut requested: Vec<usize> = Vec::new();
    for name in names {
        let matches: Vec<usize> = defs
            .iter()
            .enumerate()
            .filter(|(_, d)| d.kind == "fn" && d.name == *name)
            .map(|(idx, _)| idx)
            .collect();
        if matches.is_empty() {
            return Err(format!("함수 {name} 를 소스에서 찾지 못했습니다"));
        }
        if !matches.iter().any(|&idx| defs[idx].has_body) {
            return Err(format!("함수 {name} 의 본문 여는 중괄호를 찾지 못했습니다"));
        }
        requested.extend(matches);
    }

    let mod_names = index_rust_mod_names(&toks);
    let generic_params = index_rust_generic_params(&toks);
    let type_names: std::collections::BTreeSet<&str> = defs
        .iter()
        .filter(|d| matches!(d.kind, "struct" | "enum" | "union" | "trait" | "type"))
        .map(|d| d.name.as_str())
        .collect();
    let local_trait_names: std::collections::BTreeSet<&str> = defs
        .iter()
        .filter(|d| d.kind == "trait")
        .map(|d| d.name.as_str())
        .collect();
    let mut non_fn_def_names: std::collections::BTreeSet<&str> = defs
        .iter()
        .filter(|d| d.kind != "fn")
        .map(|d| d.name.as_str())
        .collect();

    // `use Enum::*;` 또는 `use Enum::Variant [as Alias];` 로 노출된 로컬 열거형 변형 매핑.
    let mut imported_enum_variants: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (d_idx, d) in defs.iter().enumerate() {
        if d.kind != "enum" {
            continue;
        }
        if use_index.scoped_globs.iter().any(|g| {
            (!g.leading_colon
                || rebase_extern_self_path(&enclosing_block, &use_index, g.scope, true, &g.path)
                    .is_some())
                && g.path.last().map(String::as_str) == Some(d.name.as_str())
        }) {
            for v in &d.variants {
                imported_enum_variants
                    .entry(v.clone())
                    .or_default()
                    .push(d_idx);
            }
        }
    }
    // 모듈 별칭 체인이 선행 `::` 외부 경로로만 이어지면 동명 로컬 정의와 무관하다(nb1).
    // 단 `extern crate self as name;` 재결박 별칭은 `crate` 로 리베이스되는 로컬 경로다(#1143 BLK-1).
    let name_is_leading_alias = |n: &str| -> bool {
        use_index.aliases.get(n).is_some_and(|ts| {
            !ts.is_empty()
                && ts.iter().all(|t| {
                    t.leading_colon
                        && !leading_colon_extern_crate_rebound(&use_index, &t.roots)
                })
        })
    };
    for (bound, targets) in &use_index.aliases {
        for ut in targets {
            let self_rebased = rebase_extern_self_path(
                &enclosing_block,
                &use_index,
                ut.scope,
                ut.leading_colon,
                &ut.roots,
            )
            .is_some();
            if (ut.leading_colon && !self_rebased)
                || ut.qualifier.as_deref().is_some_and(&name_is_leading_alias)
                || ut.roots.first().is_some_and(|r| name_is_leading_alias(r))
            {
                continue;
            }
            if let Some(q) = &ut.qualifier {
                for (d_idx, d) in defs.iter().enumerate() {
                    if d.kind == "enum" && d.name == *q && d.variants.contains(&ut.target) {
                        imported_enum_variants
                            .entry(bound.clone())
                            .or_default()
                            .push(d_idx);
                    }
                }
            }
            if defs
                .iter()
                .any(|d| d.kind != "fn" && d.name == ut.target)
            {
                non_fn_def_names.insert(bound.as_str());
            }
        }
    }
    for k in imported_enum_variants.keys() {
        non_fn_def_names.insert(k.as_str());
    }

    let is_local_root = |s: &str| -> bool {
        matches!(s, "Self" | "self" | "super" | "crate")
            || mod_names.contains(s)
            || type_names.contains(s)
            || use_index
                .extern_crate_self_rebindings
                .iter()
                .any(|(_, _, name, _)| name == s)
    };
    let is_local_qual_ident = |s: &str| -> bool {
        if is_local_root(s) {
            return true;
        }
        // 모듈 별칭 체인을 따라가되 선행 `::` 별칭에서는 멈춘다(nb1):
        // `use ::std::mem as a;` 의 `a` 는 동명 로컬 `std` 모듈이 아니다.
        let mut stack: Vec<String> = vec![s.to_string()];
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        while let Some(name) = stack.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(targets) = use_index.aliases.get(name.as_str()) {
                for ut in targets.iter().filter(|ut| {
                    // `extern crate self as name;` 재결박 별칭은 로컬 경로로 추적한다(#1143 BLK-1).
                    !ut.leading_colon
                        || rebase_extern_self_path(
                            &enclosing_block,
                            &use_index,
                            ut.scope,
                            true,
                            &ut.roots,
                        )
                        .is_some()
                }) {
                    if is_local_root(&ut.target)
                        || ut.roots.first().is_some_and(|r| is_local_root(r))
                    {
                        return true;
                    }
                    stack.push(ut.target.clone());
                    if let Some(r) = ut.roots.first() {
                        stack.push(r.clone());
                    }
                }
            }
        }
        false
    };

    let mut included: std::collections::BTreeSet<usize> = requested.iter().copied().collect();
    let mut included_types: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut queue: Vec<usize> = requested.clone();
    for &idx in &requested {
        if matches!(
            defs[idx].kind,
            "struct" | "enum" | "union" | "trait" | "type"
        ) {
            included_types.insert(defs[idx].name.clone());
        }
        for ot in defs[idx]
            .owner_types
            .iter()
            .chain(defs[idx].owner_traits.iter())
        {
            if type_names.contains(ot.as_str()) {
                included_types.insert(ot.clone());
                for (td_idx, td) in defs.iter().enumerate() {
                    if td.kind != "fn" && td.name == *ot && included.insert(td_idx) {
                        queue.push(td_idx);
                    }
                }
            }
        }
    }
    let mut dot_callees_seen: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut pending_dot_unresolved: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut unresolved: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    let include_def = |cand_idx: usize,
                       defs: &[RustDef],
                       type_names: &std::collections::BTreeSet<&str>,
                       included: &mut std::collections::BTreeSet<usize>,
                       included_types: &mut std::collections::BTreeSet<String>,
                       queue: &mut Vec<usize>| {
        if included.insert(cand_idx) {
            queue.push(cand_idx);
        }
        if matches!(
            defs[cand_idx].kind,
            "struct" | "enum" | "union" | "trait" | "type"
        ) {
            included_types.insert(defs[cand_idx].name.clone());
        }
        for ot in defs[cand_idx]
            .owner_types
            .iter()
            .chain(defs[cand_idx].owner_traits.iter())
        {
            if type_names.contains(ot.as_str()) {
                included_types.insert(ot.clone());
                for (td_idx, td) in defs.iter().enumerate() {
                    if td.kind != "fn" && td.name == *ot && included.insert(td_idx) {
                        queue.push(td_idx);
                    }
                }
            }
        }
    };

    loop {
        while let Some(def_idx) = queue.pop() {
            let (start, end, def_kind) =
                (defs[def_idx].start, defs[def_idx].end, defs[def_idx].kind);
            let (local_bindings, local_binding_positions, receiver_classes) = if def_kind == "fn" {
                let (lb, lp) = collect_fn_local_bindings(&toks, start, end, &non_fn_def_names);
                let rc = collect_receiver_type_classes(
                    &toks,
                    start,
                    end,
                    &type_names,
                    &generic_params,
                    &is_local_qual_ident,
                );
                (lb, lp, rc)
            } else {
                (
                    Vec::new(),
                    std::collections::BTreeSet::new(),
                    ReceiverClasses::default(),
                )
            };
            let mut brace_depth = 0i32;
            let mut paren_depth = 0i32;
            let mut bracket_depth = 0i32;
            let mut angle_depth = 0i32;
            let mut brace_in_angle = 0i32;
            let mut in_where_clause = false;
            let mut enum_expect_variant = false;
            let mut idx = start;
            while idx < end {
                let t = &toks[idx];
                // 속성 구간(`#[derive(..)]`, `#[cfg(..)]`)의 식별자는 참조가 아니다.
                if t.is_punct("#") && toks.get(idx + 1).is_some_and(|n| n.is_punct("[")) {
                    let mut depth = 0i32;
                    idx += 1;
                    while idx < end {
                        if toks[idx].is_punct("[") {
                            depth += 1;
                        } else if toks[idx].is_punct("]") {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        idx += 1;
                    }
                    idx += 1;
                    continue;
                }
                // 함수 본문 안의 `use ...;` 는 별칭 색인(use_index)에서 이미 수집했고,
                // `use Mode::*;` 의 로컬 타입 `Mode` 자체만 직접 포함시킨 뒤 건너뛴다.
                if t.is_ident("use")
                    && (idx == start
                        || toks[idx - 1].is_punct(";")
                        || toks[idx - 1].is_punct("{")
                        || toks[idx - 1].is_punct("}")
                        || toks[idx - 1].is_ident("pub")
                        || toks[idx - 1].is_punct(")")
                        || toks[idx - 1].is_punct("]"))
                {
                    let mut depth = 0i32;
                    while idx < end {
                        if toks[idx].is_punct("{") {
                            depth += 1;
                        } else if toks[idx].is_punct("}") {
                            depth -= 1;
                        } else if depth == 0 && toks[idx].is_punct(";") {
                            break;
                        } else if toks[idx].kind == RustTokKind::Ident
                            && !is_rust_keyword(toks[idx].text)
                            && !(idx > 0 && toks[idx - 1].is_ident("as"))
                            && (def_kind == "macro"
                                || type_names.contains(toks[idx].name()))
                        {
                            // 매크로 정의 본문의 `use crate::deep_h as $dst;` 처럼
                            // 별칭 이름이 메타변수로 가려진 재수출은 별칭 색인에
                            // 잡히지 않으므로, 매크로 본문 `use` 경로의 이름은
                            // fn 정의까지 포함한다(#1143 이식, fail-closed).
                            for (cand_idx, cand) in defs.iter().enumerate() {
                                if (def_kind == "macro" || cand.kind != "fn")
                                    && cand.name == toks[idx].name()
                                {
                                    include_def(
                                        cand_idx,
                                        &defs,
                                        &type_names,
                                        &mut included,
                                        &mut included_types,
                                        &mut queue,
                                    );
                                }
                            }
                        }
                        idx += 1;
                    }
                    idx += 1;
                    continue;
                }

                // 구분자·where 절 깊이 갱신.
                if brace_in_angle > 0 {
                    if t.is_punct("{") {
                        brace_in_angle += 1;
                    } else if t.is_punct("}") {
                        brace_in_angle -= 1;
                    }
                } else if t.is_punct("(") {
                    paren_depth += 1;
                } else if t.is_punct(")") {
                    paren_depth = (paren_depth - 1).max(0);
                } else if t.is_punct("[") {
                    bracket_depth += 1;
                } else if t.is_punct("]") {
                    bracket_depth = (bracket_depth - 1).max(0);
                } else if angle_depth > 0 && paren_depth == 0 && bracket_depth == 0 {
                    if t.is_punct("{") {
                        brace_in_angle = 1;
                    } else if t.is_punct("<") {
                        angle_depth += 1;
                    } else if t.is_punct("<<") {
                        angle_depth += 2;
                    } else if t.is_punct(">") || t.is_punct(">=") {
                        angle_depth -= 1;
                    } else if t.is_punct(">>") || t.is_punct(">>=") {
                        angle_depth = (angle_depth - 2).max(0);
                    }
                } else if t.is_punct("{") {
                    brace_depth += 1;
                    in_where_clause = false;
                    if def_kind == "enum" && brace_depth == 1 {
                        enum_expect_variant = true;
                    }
                } else if t.is_punct("}") {
                    brace_depth = (brace_depth - 1).max(0);
                } else if paren_depth == 0 && bracket_depth == 0 {
                    if brace_depth == 0 && t.is_punct("<") {
                        angle_depth += 1;
                    } else if brace_depth == 0 && t.is_punct("<<") {
                        angle_depth += 2;
                    } else if t.is_ident("where") {
                        in_where_clause = true;
                    } else if t.is_punct(";") {
                        in_where_clause = false;
                    } else if def_kind == "enum" && brace_depth == 1 && t.is_punct(",") {
                        enum_expect_variant = true;
                    }
                }

                if t.kind != RustTokKind::Ident || is_rust_keyword(t.text) {
                    idx += 1;
                    continue;
                }
                // 정의 헤더 자신의 이름은 건너뛴다(재귀 호출은 본문 안에서 다시 잡힌다).
                if idx > start
                    && matches!(
                        toks[idx - 1].text,
                        "fn" | "struct" | "enum" | "union" | "trait" | "type" | "const" | "static"
                    )
                    && idx <= start + 6
                {
                    idx += 1;
                    continue;
                }

                let prev = if idx > 0 { Some(&toks[idx - 1]) } else { None };
                let prev2 = if idx > 1 { Some(&toks[idx - 2]) } else { None };
                let next = toks.get(idx + 1);
                let next2 = toks.get(idx + 2);
                let is_call = next.is_some_and(|n| n.is_punct("("));
                let is_macro = next.is_some_and(|n| n.is_punct("!"))
                    && next2
                        .is_some_and(|n| n.is_punct("(") || n.is_punct("[") || n.is_punct("{"));
                let is_turbofish = next.is_some_and(|n| n.is_punct("::"))
                    && next2.is_some_and(|n| n.is_punct("<") || n.is_punct("<<"));
                let prev_is_dot = prev.is_some_and(|p| p.is_punct("."));
                let prev_is_colons = prev.is_some_and(|p| p.is_punct("::"));

                // 1) 중괄호 struct/union 필드 선언 이름(`struct S { a: A }`)과 enum 변형/변형 필드 선언 이름만 스킵한다.
                //    튜플 구조체 `struct Tup(A, B, C)` 나 튜플 변형 `enum E { V(A, B, C) }` 의 타입(`paren_depth > 0`)은 절대 스킵하지 않는다(#1060 BLK-2c).
                let is_struct_field_decl = matches!(def_kind, "struct" | "union")
                    && brace_depth == 1
                    && paren_depth == 0
                    && bracket_depth == 0
                    && angle_depth == 0
                    && next.is_some_and(|n| n.is_punct(":"));
                let is_enum_member_decl = if def_kind == "enum"
                    && paren_depth == 0
                    && bracket_depth == 0
                    && angle_depth == 0
                {
                    if brace_depth == 1 && enum_expect_variant {
                        enum_expect_variant = false;
                        true
                    } else {
                        brace_depth == 2 && next.is_some_and(|n| n.is_punct(":"))
                    }
                } else {
                    false
                };
                // 2) 식 내부 구조체 리터럴·패턴 필드 라벨(`Ops { f: helper, a: 1 }`): 반드시 중괄호 본문 안(`brace_depth >= 1`)이고
                //    `where` 절 밖일 때만 해당한다(`where T: Copy, Alias: Clone` 의 `Alias` 보호).
                let is_struct_lit_field = !matches!(def_kind, "struct" | "union" | "enum")
                    && brace_depth >= 1
                    && !in_where_clause
                    && next.is_some_and(|n| n.is_punct(":"))
                    && prev.is_some_and(|p| p.is_punct("{") || p.is_punct(",") || p.is_punct("]"));
                // 3) 지역 바인딩 선언 위치(`let x`, `for x`, 매개변수, 클로저 인자): 상수 패턴(`if let MAGIC = x`)과
                //    `&raw mut BUF` 는 `local_binding_positions` 에 들어가지 않으므로 스킵되지 않는다.
                let is_local_binding_decl = local_binding_positions.contains(&idx);
                if is_struct_field_decl
                    || is_enum_member_decl
                    || is_struct_lit_field
                    || is_local_binding_decl
                {
                    idx += 1;
                    continue;
                }

                let mut qualifier_is_local = if prev_is_colons && idx >= 2 {
                    is_local_path_qualifier(&toks, idx - 2, &is_local_qual_ident)
                } else {
                    false
                };
                let is_callee = is_call || is_macro || is_turbofish;

                // `use` 별칭 해석: `use inner::helper as h;` 등 로컬 경로를 가리키는 별칭이면 원본 이름들도 후보에 넣는다.
                // 참조 이름도 raw 접두사를 정규화해 정의·별칭 키와 같은 이름으로 비교한다(INV-06).
                let ident = t.name();
                let mut candidate_names: Vec<&str> = Vec::new();
                let mut has_external_use_alias = false;
                let mut has_definite_value_alias = false;
                let mut has_definite_suppress_alias = false;
                let mut has_uncertain_alias = false;
                if !prev_is_dot && prev_is_colons {
                    // 자격 경로 모듈 재수출·글로브 추적(#1143 R1 BLK-2 이식):
                    // `crate::a::helper()`·`m::helper` 처럼 로컬 인라인 모듈을
                    // 가리키는 경로는 대상 모듈의 재수출·명시/매크로 글로브를
                    // 거쳐 원본 정의 이름을 후보에 합류시킨다. 선행 `::` 경로는
                    // `extern crate` 재결박이 없는 한 외부 크레이트로 확정해
                    // 동명 로컬 모듈·정의를 끌어오지 않는다.
                    let mut qual_expand_macro = false;
                    let mut qual_expand_all = false;
                    match extract_qualified_path_prefix(&toks, idx) {
                        None => candidate_names.push(ident),
                        Some((true, segs))
                            if !use_index.extern_crate_self_bindings.contains_key(&segs[0]) =>
                        {
                            qualifier_is_local = false;
                        }
                        Some((leading_colon, segs)) => {
                            let origin_scope = enclosing_block.enclosing_block[idx];
                            let viewer_mod = scope_mod(&enclosing_block, origin_scope);
                            let eff_segs = rebase_extern_self_path(
                                &enclosing_block,
                                &use_index,
                                origin_scope,
                                leading_colon,
                                &segs,
                            )
                            .unwrap_or_else(|| {
                                let mut s = segs;
                                if leading_colon {
                                    s[0] = "crate".to_string();
                                }
                                s
                            });
                            let (target_mods, path_truncated) = resolve_inline_mod_path(
                                &enclosing_block,
                                &use_index,
                                origin_scope,
                                &eff_segs,
                            );
                            if path_truncated {
                                qualifier_is_local = true;
                                qual_expand_all = true;
                                candidate_names.push(ident);
                            } else if !target_mods.is_empty() {
                                qualifier_is_local = true;
                                let mut qual_val_bound = false;
                                let mut qual_unres = false;
                                let mut qual_cfg = false;
                                let mut qual_definite_external = false;
                                for (target_mod, target_uncertain) in target_mods {
                                    let mut hits: AliasTargetList<'_> = Vec::new();
                                    let mut in_stack: std::collections::BTreeSet<usize> =
                                        std::collections::BTreeSet::new();
                                    let mut done: AliasMemoMap<'_> = BTreeMap::new();
                                    let (
                                        _matched,
                                        _free,
                                        m_val,
                                        m_unres,
                                        m_macro,
                                        m_cfg,
                                        m_trunc,
                                    ) = resolve_item_in_inline_mod(
                                        target_mod,
                                        viewer_mod,
                                        target_uncertain,
                                        ident,
                                        true,
                                        &enclosing_block,
                                        &use_index,
                                        &defs,
                                        &mut hits,
                                        &mut in_stack,
                                        &mut done,
                                    );
                                    qual_val_bound |= m_val;
                                    qual_unres |= m_unres;
                                    qual_cfg |= m_cfg;
                                    if m_macro {
                                        qual_expand_macro = true;
                                    }
                                    if m_trunc {
                                        qual_expand_all = true;
                                    }
                                    for (ut, sup, cfg_u, vw) in hits {
                                        let ut_rebased = ut.leading_colon
                                            && rebase_extern_self_path(
                                                &enclosing_block,
                                                &use_index,
                                                ut.scope,
                                                true,
                                                &ut.roots,
                                            )
                                            .is_some();
                                        if ut.leading_colon && !ut_rebased {
                                            if sup
                                                && !cfg_u
                                                && alias_definitely_binds_value(
                                                    ut,
                                                    vw,
                                                    &enclosing_block,
                                                    &use_index,
                                                    &defs,
                                                )
                                            {
                                                qual_definite_external = true;
                                            }
                                        } else if !candidate_names
                                            .contains(&ut.target.as_str())
                                        {
                                            candidate_names.push(ut.target.as_str());
                                        }
                                    }
                                }
                                if qual_definite_external
                                    && qual_val_bound
                                    && !qual_unres
                                    && !qual_cfg
                                    && !qual_expand_macro
                                    && !qual_expand_all
                                {
                                    // 확정 외부 값 재수출만 있으면 동명 로컬
                                    // 정의를 후보에 넣지 않는다(억제 유지).
                                    has_external_use_alias = true;
                                } else if !candidate_names.contains(&ident) {
                                    candidate_names.push(ident);
                                }
                            } else {
                                // 매크로가 하위 모듈을 생성한 자격 경로
                                // (`crate::a::sub::helper()`)도 조상 인라인
                                // 모듈의 바인딩 가능 매크로 호출을 만나면
                                // fail-closed 로 후보 확장을 수행한다.
                                for k in (1..eff_segs.len()).rev() {
                                    let (anc_mods, anc_truncated) = resolve_inline_mod_path(
                                        &enclosing_block,
                                        &use_index,
                                        origin_scope,
                                        &eff_segs[..k],
                                    );
                                    // 방어적 불변식 가드(2차 안전망): 현행 결정론적 `resolve_inline_mod_path`는
                                    // 접두사 단조성(`anc_truncated ==> path_truncated`)을 만족하므로 완전 경로
                                    // 절단은 앞선 `if path_truncated`(`:10622`)에서 이미 포섭된다. 향후 접두사/완전
                                    // 경로 탐색이 분리되더라도 절단 신호가 버려지지 않도록 동일하게 확장한다.
                                    if anc_truncated {
                                        qualifier_is_local = true;
                                        qual_expand_all = true;
                                        break;
                                    }
                                    if !anc_mods.is_empty() {
                                        let missing_seg = eff_segs[k].as_str();
                                        if anc_mods.iter().any(|(anc_mod, _)| {
                                            macro_scope_may_bind(&use_index, *anc_mod, ident)
                                                || macro_scope_may_bind(
                                                    &use_index,
                                                    *anc_mod,
                                                    missing_seg,
                                                )
                                        }) {
                                            qualifier_is_local = true;
                                            qual_expand_macro = true;
                                        }
                                        break;
                                    }
                                }
                                candidate_names.push(ident);
                            }
                        }
                    }
                    if qual_expand_macro {
                        // 매크로 글로브·재수출 불확실성 후보 확장: 비자격 참조의
                        // `macro_may_bind` 확장과 같은 집합으로 넓힌다(fail-closed).
                        has_external_use_alias = false;
                        {
                            // 이름 큐 확장: 참조 이름에서 시작해 별칭 말단
                            // 이름을 다시 씨앗으로 넣어 재별칭 체인
                            // (`my_h -> helper -> deep_h`)까지 따라간다.
                            let mut seed_queue: Vec<String> = vec![ident.to_string()];
                            let mut seen_seeds: std::collections::BTreeSet<String> =
                                std::collections::BTreeSet::new();
                            while let Some(seed) = seed_queue.pop() {
                                if !seen_seeds.insert(seed.clone()) {
                                    continue;
                                }
                                if let Some(targets) =
                                    use_index.aliases.get(seed.as_str())
                                {
                                    for ut in targets {
                                        let ut_self_rebased = !ut.leading_colon
                                            || rebase_extern_self_path(
                                                &enclosing_block,
                                                &use_index,
                                                ut.scope,
                                                true,
                                                &ut.roots,
                                            )
                                            .is_some();
                                        if ut_self_rebased {
                                            if !candidate_names
                                                .contains(&ut.target.as_str())
                                            {
                                                candidate_names.push(ut.target.as_str());
                                            }
                                            if !seen_seeds.contains(&ut.target) {
                                                seed_queue.push(ut.target.clone());
                                            }
                                        }
                                        let mut hits: AliasTargetList<'_> = Vec::new();
                                        let mut in_stack: std::collections::BTreeSet<usize> =
                                            std::collections::BTreeSet::new();
                                        let mut done: AliasMemoMap<'_> = BTreeMap::new();
                                        follow_reexported_alias(
                                            ut,
                                            false,
                                            scope_mod(
                                                &enclosing_block,
                                                enclosing_block.enclosing_block[idx],
                                            ),
                                            false,
                                            &enclosing_block,
                                            &use_index,
                                            &defs,
                                            &mut hits,
                                            &mut in_stack,
                                            &mut done,
                                        );
                                        for (hut, _, _, _) in hits {
                                            let hut_self_rebased = !hut.leading_colon
                                                || rebase_extern_self_path(
                                                    &enclosing_block,
                                                    &use_index,
                                                    hut.scope,
                                                    true,
                                                    &hut.roots,
                                                )
                                                .is_some();
                                            if hut_self_rebased {
                                                if !candidate_names
                                                    .contains(&hut.target.as_str())
                                                {
                                                    candidate_names
                                                        .push(hut.target.as_str());
                                                }
                                                if !seen_seeds.contains(&hut.target) {
                                                    seed_queue.push(hut.target.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        for d in &defs {
                            if d.kind == "macro"
                                && !candidate_names.contains(&d.name.as_str())
                            {
                                candidate_names.push(d.name.as_str());
                            }
                        }
                        let mut saw_relevant_call = false;
                        for mc in &use_index.item_macro_calls {
                            if macro_call_may_bind(&use_index, mc, ident) {
                                saw_relevant_call = true;
                                for arg in &mc.arg_idents {
                                    if !candidate_names.contains(&arg.as_str()) {
                                        candidate_names.push(arg.as_str());
                                    }
                                }
                            }
                        }
                        if !saw_relevant_call {
                            for arg in &use_index.macro_arg_idents {
                                if !candidate_names.contains(&arg.as_str()) {
                                    candidate_names.push(arg.as_str());
                                }
                            }
                        }
                        if use_index.has_unbounded_macro_use {
                            for d in &defs {
                                if !candidate_names.contains(&d.name.as_str()) {
                                    candidate_names.push(d.name.as_str());
                                }
                            }
                        }
                    }
                    if qual_expand_all {
                        has_external_use_alias = false;
                        for d in &defs {
                            if !candidate_names.contains(&d.name.as_str()) {
                                candidate_names.push(d.name.as_str());
                            }
                        }
                    }
                } else if !prev_is_dot {
                    let (active_targets, macro_may_bind, chain_truncated) =
                        collect_active_use_targets(
                            ident,
                            idx,
                            &enclosing_block,
                            &use_index,
                            &defs,
                        );
                    for (ut, allow_suppress, cfg_uncertain, ut_viewers) in active_targets {
                        let mut end = ut.roots.len();
                        while end > 0 && ut.roots[end - 1] == "self" {
                            end -= 1;
                        }
                        let raw_eff_ut = &ut.roots[..end];
                        let rebased_eff_ut = rebase_extern_self_path(
                            &enclosing_block,
                            &use_index,
                            ut.scope,
                            ut.leading_colon,
                            raw_eff_ut,
                        );
                        let eff_ut: &[String] = rebased_eff_ut.as_deref().unwrap_or(raw_eff_ut);
                        // 모듈 별칭 체인이 선행 `::` 외부 경로로만 이어지면
                        // 동명 로컬 정의가 있어도 로컬 별칭이 아니다(nb1, leading_colon 전파).
                        let chain_leading = rebased_eff_ut.is_none()
                            && (ut
                                .qualifier
                                .as_deref()
                                .is_some_and(&name_is_leading_alias)
                                || ut.roots.first().is_some_and(|r| name_is_leading_alias(r)));
                        let ut_local = !chain_leading
                            && (rebased_eff_ut.is_some()
                                || if ut.leading_colon {
                                    // `extern crate self as name;` 재결박(및 extern crate 바인딩)은
                                    // 외부 확정 없이 로컬 후보를 넓힌다(#1143 BLK-1).
                                    leading_colon_extern_crate_rebound(&use_index, &ut.roots)
                                } else if eff_ut.is_empty() {
                                    ut.roots.first().is_some_and(|r| is_local_qual_ident(r))
                                } else if eff_ut.len() >= 2 {
                                    let (mods, trunc) = resolve_inline_mod_path(
                                        &enclosing_block,
                                        &use_index,
                                        ut.scope,
                                        &eff_ut[..eff_ut.len() - 1],
                                    );
                                    // 절단 시 지역성 분류가 `false`로 떨어지지 않게 유지한다
                                    // (#1153 validNB, fail-closed). 첫 세그먼트 해소도 함께 본다(#1151).
                                    trunc
                                        || !mods.is_empty()
                                        || !resolve_inline_mod_path(
                                            &enclosing_block,
                                            &use_index,
                                            ut.scope,
                                            &eff_ut[..1],
                                        )
                                        .0
                                        .is_empty()
                                        || matches!(
                                            eff_ut[0].as_str(),
                                            "Self" | "self" | "super" | "crate"
                                        )
                                        || type_names.contains(eff_ut[eff_ut.len() - 2].as_str())
                                } else {
                                    let vis_scopes =
                                        collect_visible_lexical_scopes(&enclosing_block, ut.scope);
                                    let viewer_mod = scope_mod(&enclosing_block, ut.scope);
                                    vis_scopes.iter().any(|&s| {
                                        scope_has_visible_child_inline_mod(
                                            &enclosing_block,
                                            s,
                                            viewer_mod,
                                            ut.target.as_str(),
                                        )
                                    }) || defs.iter().any(|d| {
                                        d.name == ut.target
                                            && vis_scopes
                                                .contains(&enclosing_block.enclosing_block[d.start])
                                    }) || (!is_extern_prelude_crate(ut.target.as_str())
                                        && type_names.contains(ut.target.as_str()))
                                });
                        // 값 바인딩이 증명된 별칭(로컬 이름 변경 재수출 포함, #1128 정밀도)이
                        // 이 이름을 바인딩하면 동명 자유 정의는 피호출자가 될 수 없으므로
                        // plain 후보를 넣지 않는다. 단 불확실 글로브에서 내려온
                        // `allow_suppress=false` 를 `ut_local` 로 덮어쓰면 확실한 로컬 `use`
                        // 별칭이 불확실 글로브의 실제 대상 이름 후보를 억제해 과소무효화된다
                        // (#1143 BLK-2). 억제 판정은 `allow_suppress` 일 때만 한다.
                        // 매크로 생성 바인딩 가능성이 있으면 아래 확장이 우선한다.
                        let definite = !ut.cfg_gated
                            && !cfg_uncertain
                            && alias_definitely_binds_value(
                                ut,
                                ut_viewers,
                                &enclosing_block,
                                &use_index,
                                &defs,
                            );
                        if definite {
                            if allow_suppress {
                                has_definite_suppress_alias = true;
                                has_definite_value_alias = true;
                            }
                        } else {
                            // 값 바인딩이 증명되지 않은 별칭(타입 전용·미등록 외부)이 함께
                            // 있으면 그 별칭이 값 이름공간을 바인딩할 가능성을 배제할 수
                            // 없어 plain 후보를 억제하지 않는다(fail-closed). 단, 억제 허용
                            // 확정 별칭(허용목록 값 경로 등)이 있으면 그쪽 확정이 우선한다.
                            has_uncertain_alias = true;
                        }
                        if ut_local {
                            if !candidate_names.contains(&ut.target.as_str()) {
                                candidate_names.push(ut.target.as_str());
                            }
                        } else if allow_suppress && definite {
                            // 확정 외부 값 별칭은 plain 후보 억제 근거이며,
                            // plain 참조에서는 unresolved 표식으로 명시한다.
                            // 불확실한 외부 별칭(허용목록 밖)은 억제하지
                            // 않는다(fail-closed). 이 분기는 위 definite
                            // 판정과 별도 if 체인이라 도달 가능하다.
                            has_external_use_alias = true;
                        }
                    }
                    if chain_truncated {
                        // 재귀 상한 절단: 실제 피호출이 체인 끝 이름 변경 대상일 수
                        // 있어 로컬 정의 전량과 별칭 말단 이름을 후보로 보존하고
                        // 외부 별칭 억제를 끈다(#1125 NB-1, 과잉무효화 허용).
                        has_external_use_alias = false;
                        has_definite_suppress_alias = false;
                        for targets in use_index.aliases.values() {
                            for ut in targets {
                                if !candidate_names.contains(&ut.target.as_str()) {
                                    candidate_names.push(ut.target.as_str());
                                }
                            }
                        }
                        for d in &defs {
                            if !candidate_names.contains(&d.name.as_str()) {
                                candidate_names.push(d.name.as_str());
                            }
                        }
                    }
                    if macro_may_bind {
                        // 매크로가 글로브 재수출·별칭을 생성할 수 있는 모듈을 거치는 이름은
                        // 문자 그대로의 별칭만으로 후보를 확정할 수 없다. 실제 피호출은
                        // 같은 이름 정의, 파일 안 별칭 체인의 말단 이름, 매크로 정의
                        // 본문이 참조하는 이름, 또는 매크로 호출 인자 이름 중 하나이므로
                        // 그 집합으로 후보를 확장하고
                        // 외부 별칭 억제를 끈다(INV-06 fail-closed, 과잉 무효화 허용).
                        has_external_use_alias = false;
                        // 이 이름으로 바인딩된 별칭 체인의 말단 이름만 확장한다
                        // (#1143 이름 민감 확장). 파일 전체 별칭 말단을 넣으면
                        // 무관한 참조(터보피시 `u8` 등)가 동명 재수출 피호출자를
                        // 끌어와 음성 대조가 깨진다.
                        {
                            // 이름 큐 확장: 참조 이름에서 시작해 별칭 말단
                            // 이름을 다시 씨앗으로 넣어 재별칭 체인
                            // (`my_h -> helper -> deep_h`)까지 따라간다.
                            let mut seed_queue: Vec<String> = vec![ident.to_string()];
                            let mut seen_seeds: std::collections::BTreeSet<String> =
                                std::collections::BTreeSet::new();
                            while let Some(seed) = seed_queue.pop() {
                                if !seen_seeds.insert(seed.clone()) {
                                    continue;
                                }
                                if let Some(targets) =
                                    use_index.aliases.get(seed.as_str())
                                {
                                    for ut in targets {
                                        let ut_self_rebased = !ut.leading_colon
                                            || rebase_extern_self_path(
                                                &enclosing_block,
                                                &use_index,
                                                ut.scope,
                                                true,
                                                &ut.roots,
                                            )
                                            .is_some();
                                        if ut_self_rebased {
                                            if !candidate_names
                                                .contains(&ut.target.as_str())
                                            {
                                                candidate_names.push(ut.target.as_str());
                                            }
                                            if !seen_seeds.contains(&ut.target) {
                                                seed_queue.push(ut.target.clone());
                                            }
                                        }
                                        let mut hits: AliasTargetList<'_> = Vec::new();
                                        let mut in_stack: std::collections::BTreeSet<usize> =
                                            std::collections::BTreeSet::new();
                                        let mut done: AliasMemoMap<'_> = BTreeMap::new();
                                        follow_reexported_alias(
                                            ut,
                                            false,
                                            scope_mod(
                                                &enclosing_block,
                                                enclosing_block.enclosing_block[idx],
                                            ),
                                            false,
                                            &enclosing_block,
                                            &use_index,
                                            &defs,
                                            &mut hits,
                                            &mut in_stack,
                                            &mut done,
                                        );
                                        for (hut, _, _, _) in hits {
                                            let hut_self_rebased = !hut.leading_colon
                                                || rebase_extern_self_path(
                                                    &enclosing_block,
                                                    &use_index,
                                                    hut.scope,
                                                    true,
                                                    &hut.roots,
                                                )
                                                .is_some();
                                            if hut_self_rebased {
                                                if !candidate_names
                                                    .contains(&hut.target.as_str())
                                                {
                                                    candidate_names
                                                        .push(hut.target.as_str());
                                                }
                                                if !seen_seeds.contains(&hut.target) {
                                                    seed_queue.push(hut.target.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        for d in &defs {
                            if d.kind == "macro" && !candidate_names.contains(&d.name.as_str()) {
                                candidate_names.push(d.name.as_str());
                            }
                        }
                        // 이 이름을 바인딩할 수 있는 매크로 호출 인자로만 등장하는
                        // 원본 이름도 후보에 포함한다(`mk_reexport!(deep_h, helper)`
                        // 의 `deep_h`, #1140 BLK-1). 관련 호출 기록이 없으면
                        // (상위 환경 유입 등) 전체 인자 이름으로 fail-closed 한다.
                        let mut saw_relevant_call = false;
                        for mc in &use_index.item_macro_calls {
                            if macro_call_may_bind(&use_index, mc, ident) {
                                saw_relevant_call = true;
                                for arg in &mc.arg_idents {
                                    if !candidate_names.contains(&arg.as_str()) {
                                        candidate_names.push(arg.as_str());
                                    }
                                }
                            }
                        }
                        if !saw_relevant_call {
                            for arg in &use_index.macro_arg_idents {
                                if !candidate_names.contains(&arg.as_str()) {
                                    candidate_names.push(arg.as_str());
                                }
                            }
                        }
                        if use_index.has_unbounded_macro_use {
                            for d in &defs {
                                if !candidate_names.contains(&d.name.as_str()) {
                                    candidate_names.push(d.name.as_str());
                                }
                            }
                        }
                    }
                    // 억제 판정은 확정적 값 바인딩이 있고 함께 해석된 불확실 별칭이
                    // 없을 때만 성립한다(#1143 BLK-2). 불확실 별칭이 섞여 있으면 그 별칭이
                    // 값 이름공간을 바인딩할 가능성을 배제할 수 없어 plain 후보를 보존한다.
                    let definite_suppress_ok = !has_uncertain_alias
                        && (has_definite_suppress_alias || has_definite_value_alias);
                    if !has_external_use_alias
                        && !(!macro_may_bind && !chain_truncated && definite_suppress_ok)
                        && !candidate_names.contains(&ident)
                    {
                        candidate_names.push(ident);
                    }
                } else {
                    candidate_names.push(ident);
                }

                let mut found = false;
                if !prev_is_dot && !prev_is_colons {
                    if let Some(enum_idxs) = imported_enum_variants.get(ident) {
                        for &e_idx in enum_idxs {
                            found = true;
                            include_def(
                                e_idx,
                                &defs,
                                &type_names,
                                &mut included,
                                &mut included_types,
                                &mut queue,
                            );
                        }
                    }
                }

                if is_macro && use_index.non_std_macro_call_toks.contains(&idx) {
                    for (cand_idx, cand) in defs.iter().enumerate() {
                        let macro_reachable = cand.kind == "macro"
                            || use_index.has_unbounded_macro_use
                            || use_index.macro_arg_idents.contains(&cand.name)
                            || use_index
                                .aliases
                                .values()
                                .any(|uts| uts.iter().any(|ut| ut.target == cand.name));
                        if macro_reachable {
                            found = true;
                            include_def(
                                cand_idx,
                                &defs,
                                &type_names,
                                &mut included,
                                &mut included_types,
                                &mut queue,
                            );
                        }
                    }
                }

                if prev_is_colons {
                    if qualifier_is_local {
                        // 로컬 자격 경로(`inner::helper()`, `crate::a::helper()`, `S::<Option<u32>>::helper()`, `x.map(Self::helper)` 등):
                        // 호출 여부와 무관하게 후보 이름(모듈 재수출·매크로 글로브
                        // 확장 포함, #1143 BLK-2) 정의(fn 및 비-fn)를 전부 포함한다(#1060 BLK-2a, BLK-2b).
                        for (cand_idx, cand) in defs.iter().enumerate() {
                            if candidate_names.contains(&cand.name.as_str()) {
                                found = true;
                                include_def(
                                    cand_idx,
                                    &defs,
                                    &type_names,
                                    &mut included,
                                    &mut included_types,
                                    &mut queue,
                                );
                            }
                        }
                    }
                    if !found && !matches!(ident, "Some" | "None" | "Ok" | "Err") {
                        unresolved.insert(ident.to_string());
                    }
                } else if prev_is_dot && (is_call || is_turbofish) {
                    dot_callees_seen.insert(ident.to_string());
                    let recv_is_self = prev2.is_some_and(|p| p.is_ident("self"));
                    for (cand_idx, cand) in defs.iter().enumerate() {
                        if cand.kind != "fn" || cand.name != ident {
                            continue;
                        }
                        let owner_matched = recv_is_self
                            || cand
                                .owner_types
                                .iter()
                                .any(|ot| included_types.contains(ot))
                            || cand
                                .owner_traits
                                .iter()
                                .any(|tr| local_trait_names.contains(tr.as_str()));
                        if owner_matched {
                            found = true;
                            include_def(
                                cand_idx,
                                &defs,
                                &type_names,
                                &mut included,
                                &mut included_types,
                                &mut queue,
                            );
                        }
                    }
                    if !found {
                        pending_dot_unresolved.insert(ident.to_string());
                    } else {
                        pending_dot_unresolved.remove(ident);
                    }
                    // #1116 nb-1: 수신 타입이 파일 밖 타입으로 명시된(`e: External`) 점 호출은
                    // 같은 이름 로컬 메서드가 있어도 침묵 해소하지 않고 `unresolved:<name>` 표식을
                    // 남긴다(로컬 메서드는 과잉무효화 방향으로 계속 포함하되 표식은 지우지 않는다).
                    if dot_receiver_class(&toks, idx, &receiver_classes) == DotRecvClass::External {
                        unresolved.insert(t.text.to_string());
                    }
                } else if is_callee && !prev_is_dot {
                    for (cand_idx, cand) in defs.iter().enumerate() {
                        if candidate_names.contains(&cand.name.as_str()) {
                            found = true;
                            include_def(
                                cand_idx,
                                &defs,
                                &type_names,
                                &mut included,
                                &mut included_types,
                                &mut queue,
                            );
                        }
                    }
                    if !found && !matches!(ident, "Some" | "None" | "Ok" | "Err") {
                        unresolved.insert(ident.to_string());
                    }
                } else if !is_callee && !prev_is_dot {
                    // plain 참조: 비-fn 정의 전부 + 지역 변수로 가려지지 않은 같은 파일 fn 정의
                    // (`Cb { f: helper }`, `if b { helper } else { other }`, `match { _ => helper }`, `helper as fn()` 등).
                    // 섀도 판정은 함수 전체 평탄 집합이 아니라 렉시컬 스코프(선언 이후~블록 끝)로 한정한다(#1060 B-2).
                    let shadowed_by_local = local_bindings
                        .iter()
                        .any(|b| b.name == ident && idx >= b.from && idx < b.to);
                    for (cand_idx, cand) in defs.iter().enumerate() {
                        if candidate_names.contains(&cand.name.as_str())
                            && (cand.kind != "fn" || !shadowed_by_local)
                        {
                            found = true;
                            include_def(
                                cand_idx,
                                &defs,
                                &type_names,
                                &mut included,
                                &mut included_types,
                                &mut queue,
                            );
                        }
                    }
                    if !found && has_external_use_alias && !shadowed_by_local {
                        unresolved.insert(ident.to_string());
                    }
                }
                idx += 1;
            }
        }

        // 고정점 결합: 뒤늦게 `included_types` 에 합류한 로컬 타입(예: `make_helper().compute()`)의
        // `impl` 메서드가 이미 관측된 `.method(` 목록(`dot_callees_seen`)에 있으면 추가로 큐에 넣는다.
        let mut progressed = false;
        for (cand_idx, cand) in defs.iter().enumerate() {
            if included.contains(&cand_idx) || cand.kind != "fn" {
                continue;
            }
            if dot_callees_seen.contains(&cand.name)
                && (cand
                    .owner_types
                    .iter()
                    .any(|ot| included_types.contains(ot))
                    || cand
                        .owner_traits
                        .iter()
                        .any(|tr| local_trait_names.contains(tr.as_str())))
            {
                include_def(
                    cand_idx,
                    &defs,
                    &type_names,
                    &mut included,
                    &mut included_types,
                    &mut queue,
                );
                pending_dot_unresolved.remove(&cand.name);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    for m in pending_dot_unresolved {
        if !matches!(m.as_str(), "Some" | "None" | "Ok" | "Err") {
            unresolved.insert(m);
        }
    }

    let mut joined = String::new();
    for name in names {
        joined.push_str(name);
        joined.push(':');
        let mut first = true;
        for &idx in &requested {
            if defs[idx].name != *name {
                continue;
            }
            if !first {
                joined.push('\n');
            }
            first = false;
            joined.push_str(&join_tokens(&toks[defs[idx].start..defs[idx].end]));
        }
        joined.push('\n');
    }
    let requested_set: std::collections::BTreeSet<usize> = requested.iter().copied().collect();
    let mut helpers: Vec<usize> = included
        .iter()
        .copied()
        .filter(|idx| !requested_set.contains(idx))
        .collect();
    helpers.sort_by(|&a, &b| {
        defs[a]
            .name
            .cmp(&defs[b].name)
            .then_with(|| defs[a].kind.cmp(defs[b].kind))
            .then_with(|| defs[a].start.cmp(&defs[b].start))
    });
    for idx in helpers {
        joined.push_str(&format!(
            "helper:{}:{}:{}\n",
            defs[idx].kind,
            defs[idx].name,
            join_tokens(&toks[defs[idx].start..defs[idx].end])
        ));
    }
    for name in &unresolved {
        joined.push_str(&format!("unresolved:{name}\n"));
    }
    Ok(joined)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TomlStmt {
    Header { segments: Vec<String>, array: bool },
    Assign { key: Vec<String>, value: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TomlStrState {
    Outside,
    Basic,
    Literal,
    MlBasic,
    MlLiteral,
}

fn toml_unquote_key(seg: &str) -> Result<String, String> {
    let t = seg.trim();
    if t.is_empty() {
        return Err("TOML 키 경로에 빈 세그먼트가 있습니다".to_string());
    }
    let bytes = t.as_bytes();
    if bytes.first() == Some(&b'"') {
        if bytes.len() < 2 || bytes.last() != Some(&b'"') {
            return Err(format!("TOML 큰따옴표 키가 닫히지 않았습니다: {t}"));
        }
        let inner = &t[1..t.len() - 1];
        let mut out = String::new();
        let mut it = inner.chars();
        while let Some(c) = it.next() {
            if c == '\\' {
                match it.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => return Err(format!("TOML 키 끝의 빈 이스케이프: {t}")),
                }
            } else {
                out.push(c);
            }
        }
        Ok(out)
    } else if bytes.first() == Some(&b'\'') {
        if bytes.len() < 2 || bytes.last() != Some(&b'\'') {
            return Err(format!("TOML 작은따옴표 키가 닫히지 않았습니다: {t}"));
        }
        Ok(t[1..t.len() - 1].to_string())
    } else {
        Ok(t.to_string())
    }
}

fn split_toml_key_path(s: &str) -> Result<Vec<String>, String> {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escape = false;
    for ch in s.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if escape {
                escape = false;
                continue;
            }
            if q == '"' && ch == '\\' {
                escape = true;
                continue;
            }
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                cur.push(ch);
            }
            '.' => {
                parts.push(toml_unquote_key(&cur)?);
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if quote.is_some() {
        return Err(format!("TOML 키 경로의 따옴표가 닫히지 않았습니다: {s}"));
    }
    parts.push(toml_unquote_key(&cur)?);
    Ok(parts)
}

fn normalize_toml_value(v: &str) -> String {
    let chars: Vec<char> = v.chars().collect();
    let mut out = String::new();
    let mut state = TomlStrState::Outside;
    let mut escaped = false;
    let mut pending_space = false;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        match state {
            TomlStrState::Outside => {
                if ch.is_whitespace() {
                    if !out.is_empty() {
                        pending_space = true;
                    }
                    i += 1;
                    continue;
                }
                if pending_space {
                    out.push(' ');
                    pending_space = false;
                }
                if ch == '"' || ch == '\'' {
                    let triple: &[char] = if ch == '"' { &['"', '"', '"'] } else { &['\'', '\'', '\''] };
                    if chars.get(i..i + 3).is_some_and(|x| x == triple) {
                        out.push(ch);
                        out.push(ch);
                        out.push(ch);
                        state = if ch == '"' { TomlStrState::MlBasic } else { TomlStrState::MlLiteral };
                        i += 3;
                        continue;
                    }
                    out.push(ch);
                    state = if ch == '"' { TomlStrState::Basic } else { TomlStrState::Literal };
                    i += 1;
                    continue;
                }
                out.push(ch);
                i += 1;
            }
            TomlStrState::Basic => {
                out.push(ch);
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    state = TomlStrState::Outside;
                }
                i += 1;
            }
            TomlStrState::Literal => {
                out.push(ch);
                if ch == '\'' {
                    state = TomlStrState::Outside;
                }
                i += 1;
            }
            TomlStrState::MlBasic => {
                if ch == '"' && chars.get(i..i + 3).is_some_and(|x| x == ['"', '"', '"']) {
                    out.push_str("\"\"\"");
                    state = TomlStrState::Outside;
                    i += 3;
                    continue;
                }
                out.push(ch);
                if ch == '\\' {
                    if let Some(&next) = chars.get(i + 1) {
                        out.push(next);
                        i += 2;
                        continue;
                    }
                }
                i += 1;
            }
            TomlStrState::MlLiteral => {
                if ch == '\'' && chars.get(i..i + 3).is_some_and(|x| x == ['\'', '\'', '\'']) {
                    out.push_str("'''");
                    state = TomlStrState::Outside;
                    i += 3;
                    continue;
                }
                out.push(ch);
                i += 1;
            }
        }
    }
    out.trim().to_string()
}

fn parse_toml_statements(toml_text: &str) -> Result<Vec<TomlStmt>, String> {
    let bytes = toml_text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len()
            && (bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b'\r' || bytes[i] == b'\n')
        {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'[' {
            let start = i;
            let mut j = i;
            let mut quote: Option<u8> = None;
            let mut escaped = false;
            let mut end = None;
            while j < bytes.len() && bytes[j] != b'\n' {
                let b = bytes[j];
                if let Some(q) = quote {
                    if escaped {
                        escaped = false;
                    } else if q == b'"' && b == b'\\' {
                        escaped = true;
                    } else if b == q {
                        quote = None;
                    }
                    j += 1;
                    continue;
                }
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                    j += 1;
                    continue;
                }
                if b == b'#' {
                    break;
                }
                if b == b']' {
                    if bytes.get(j + 1) == Some(&b']') {
                        end = Some(j + 2);
                    } else {
                        end = Some(j + 1);
                    }
                    break;
                }
                j += 1;
            }
            let Some(endpos) = end else {
                return Err(format!(
                    "TOML 섹션 헤더가 닫히지 않았습니다: {}",
                    toml_text[start..].lines().next().unwrap_or("")
                ));
            };
            let raw = toml_text[start..endpos].trim();
            let is_array = raw.starts_with("[[");
            let inner = if is_array { &raw[2..raw.len() - 2] } else { &raw[1..raw.len() - 1] };
            // 헤더 뒤 같은 줄에 주석이 아닌 내용이 있으면 조용히 버리지 않고 오류로 거부한다(fail-closed).
            let mut rest = endpos;
            let mut bad_trailing = false;
            while rest < bytes.len() && bytes[rest] != b'\n' {
                let b = bytes[rest];
                if b == b'#' {
                    break;
                }
                if b != b' ' && b != b'\t' && b != b'\r' {
                    bad_trailing = true;
                    break;
                }
                rest += 1;
            }
            if bad_trailing {
                return Err(format!(
                    "TOML 섹션 헤더 뒤 같은 줄에 해석하지 않는 내용이 있습니다: {}",
                    toml_text[start..].lines().next().unwrap_or("")
                ));
            }
            out.push(TomlStmt::Header { segments: split_toml_key_path(inner)?, array: is_array });
            i = endpos;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let mut buf = String::new();
        let mut state = TomlStrState::Outside;
        let mut escaped = false;
        let mut depth = 0i32;
        let mut j = i;
        while j < bytes.len() {
            let ch = toml_text[j..].chars().next().unwrap();
            match state {
                TomlStrState::Outside => {
                    if ch == '#' {
                        while j < bytes.len() && bytes[j] != b'\n' {
                            j += 1;
                        }
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    if ch == '\n' {
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                        buf.push(' ');
                        j += 1;
                        continue;
                    }
                    if ch == '\r' {
                        j += 1;
                        continue;
                    }
                    if ch == '"' || ch == '\'' {
                        let triple: &[char] =
                            if ch == '"' { &['"', '"', '"'] } else { &['\'', '\'', '\''] };
                        let slice: Vec<char> = toml_text[j..].chars().take(3).collect();
                        if slice.as_slice() == triple {
                            buf.push(ch);
                            buf.push(ch);
                            buf.push(ch);
                            state = if ch == '"' { TomlStrState::MlBasic } else { TomlStrState::MlLiteral };
                            j += 3;
                            continue;
                        }
                        buf.push(ch);
                        state = if ch == '"' { TomlStrState::Basic } else { TomlStrState::Literal };
                        j += 1;
                        continue;
                    }
                    if ch == '[' || ch == '{' {
                        depth += 1;
                    } else if (ch == ']' || ch == '}') && depth > 0 {
                        depth -= 1;
                    }
                    buf.push(ch);
                    j += ch.len_utf8();
                }
                TomlStrState::Basic => {
                    if ch == '\n' {
                        return Err("TOML 기본 문자열이 닫히지 않았습니다".to_string());
                    }
                    buf.push(ch);
                    if escaped {
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        state = TomlStrState::Outside;
                    }
                    j += ch.len_utf8();
                }
                TomlStrState::Literal => {
                    if ch == '\n' {
                        return Err("TOML 리터럴 문자열이 닫히지 않았습니다".to_string());
                    }
                    buf.push(ch);
                    if ch == '\'' {
                        state = TomlStrState::Outside;
                    }
                    j += ch.len_utf8();
                }
                TomlStrState::MlBasic => {
                    if ch == '"' {
                        let slice: Vec<char> = toml_text[j..].chars().take(3).collect();
                        if slice.as_slice() == ['"', '"', '"'] {
                            buf.push_str("\"\"\"");
                            state = TomlStrState::Outside;
                            j += 3;
                            continue;
                        }
                    }
                    buf.push(ch);
                    if ch == '\\' {
                        if let Some(next) = toml_text[j + 1..].chars().next() {
                            buf.push(next);
                            j += 1 + next.len_utf8();
                            continue;
                        }
                    }
                    j += ch.len_utf8();
                }
                TomlStrState::MlLiteral => {
                    if ch == '\'' {
                        let slice: Vec<char> = toml_text[j..].chars().take(3).collect();
                        if slice.as_slice() == ['\'', '\'', '\''] {
                            buf.push_str("'''");
                            state = TomlStrState::Outside;
                            j += 3;
                            continue;
                        }
                    }
                    buf.push(ch);
                    j += ch.len_utf8();
                }
            }
        }
        if state != TomlStrState::Outside {
            return Err("TOML 문자열이 닫히지 않았습니다".to_string());
        }
        if depth != 0 {
            return Err("TOML 값의 괄호·중괄호가 닫히지 않았습니다".to_string());
        }
        let stmt = buf.trim();
        if !stmt.is_empty() {
            let mut eq_pos = None;
            let mut quote: Option<char> = None;
            let mut esc = false;
            for (idx, ch) in stmt.char_indices() {
                if let Some(q) = quote {
                    if esc {
                        esc = false;
                        continue;
                    }
                    if q == '"' && ch == '\\' {
                        esc = true;
                        continue;
                    }
                    if ch == q {
                        quote = None;
                    }
                    continue;
                }
                match ch {
                    '"' | '\'' => quote = Some(ch),
                    '=' => {
                        eq_pos = Some(idx);
                        break;
                    }
                    _ => {}
                }
            }
            let Some(eq) = eq_pos else {
                return Err(format!("TOML 문에서 '=' 를 찾지 못했습니다: {stmt}"));
            };
            let key = split_toml_key_path(&stmt[..eq])?;
            let value = normalize_toml_value(&stmt[eq + 1..]);
            if value.is_empty() {
                return Err(format!("TOML 키 {} 의 값이 비어 있습니다", stmt[..eq].trim()));
            }
            out.push(TomlStmt::Assign { key, value });
        }
        i = j;
    }
    Ok(out)
}

fn toml_plain_string_value(v: &str) -> String {
    let t = v.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        let inner = &t[1..t.len() - 1];
        let mut out = String::new();
        let mut it = inner.chars();
        while let Some(c) = it.next() {
            if c == '\\' {
                match it.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some(o) => {
                        out.push('\\');
                        out.push(o);
                    }
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
        out
    } else if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

/// 매니페스트(TOML)에서 `dep_keys` 관련 의존성 스펙을 구조적으로 추출한다 (#1016 2차 검증).
/// - 다중행 인라인 테이블, `[workspace.dependencies.<dep>]` 섹션, `[dependencies]` 의 `dep.workspace`,
///   이름을 바꾼 `package = "<dep>"` 항목을 모두 잡는다.
/// - `[features]`·`[patch*]`·`[replace]` 전체와 Cargo.lock 의 해당 패키지 확정 버전·source 도
///   별도 지문으로 함께 섞어, 인식하지 못한 형태로 과소 무효화가 생기지 않게 한다.
/// - 문법이 닫히지 않으면 빈 지문으로 폴백하지 않고 오류를 돌려준다(fail-closed).
pub fn extract_toml_dep_specs(toml_text: &str, dep_keys: &[&str]) -> Result<String, String> {
    if dep_keys.is_empty() {
        return Ok(String::new());
    }
    let mut dep_lines: Vec<String> = Vec::new();
    let mut common_lines: Vec<String> = Vec::new();
    let mut section: Vec<String> = Vec::new();
    for st in parse_toml_statements(toml_text)? {
        match st {
            TomlStmt::Header { segments, .. } => {
                section = segments;
            }
            TomlStmt::Assign { key, value } => {
                let mut parts: Vec<&str> = section.iter().map(String::as_str).collect();
                parts.extend(key.iter().map(String::as_str));
                let full = parts.join(".");
                let first_sec = section.first().map(String::as_str).unwrap_or("");
                if matches!(first_sec, "features" | "patch" | "replace" | "profile") {
                    common_lines.push(format!("{full} = {value}"));
                }
                let compact: String = value.chars().filter(|c| !c.is_whitespace()).collect();
                for dep in dep_keys {
                    let seg_match =
                        section.iter().any(|s| s == dep) || key.iter().any(|s| s == dep);
                    let pkg_match = compact.contains(&format!("package=\"{dep}\""))
                        || compact.contains(&format!("package='{dep}'"));
                    if seg_match || pkg_match {
                        dep_lines.push(format!("{dep}:{full} = {value}"));
                    }
                }
            }
        }
    }
    dep_lines.sort();
    common_lines.sort();
    let mut out = String::new();
    for l in dep_lines.iter().chain(common_lines.iter()) {
        out.push_str(l);
        out.push('\n');
    }
    Ok(out)
}

/// TOML 문자열 배열 값(`[ "a", "b" ]`)에서 원소 문자열을 결정적으로 꺼낸다.
fn parse_toml_string_array(value: &str) -> Result<Vec<String>, String> {
    let t = value.trim();
    let Some(inner) = t.strip_prefix('[').and_then(|x| x.strip_suffix(']')) else {
        return Err(format!("문자열 배열 형식이 아닙니다: {value:?}"));
    };
    let chars: Vec<char> = inner.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() || ch == ',' {
            i += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            let q = ch;
            i += 1;
            let mut s = String::new();
            while i < chars.len() {
                let c = chars[i];
                if q == '"' && c == '\\' && i + 1 < chars.len() {
                    s.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if c == q {
                    i += 1;
                    break;
                }
                s.push(c);
                i += 1;
            }
            out.push(s);
        } else {
            // 주석·비인용 토큰을 만나면 조용히 전이 의존성을 버리지 않고 거부한다.
            return Err(format!("문자열 배열에 비인용 토큰이 있습니다: {value:?}"));
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
struct LockDepRef {
    name: String,
    version: Option<String>,
}

fn parse_lock_dep_ref(s: &str) -> LockDepRef {
    // Cargo.lock dependencies 원소: "name", "name version", "name version (source)"
    let mut toks = s.split_whitespace();
    let name = toks.next().unwrap_or("").to_string();
    let version = toks.next().and_then(|t| (!t.starts_with('(')).then(|| t.to_string()));
    LockDepRef { name, version }
}

#[derive(Default, Clone)]
struct LockPkgInfo {
    fields: Vec<(String, String)>,
    name: String,
    version: String,
    deps: Vec<LockDepRef>,
}

impl LockPkgInfo {
    fn from_fields(fields: Vec<(String, String)>) -> Result<Option<Self>, String> {
        let get = |k: &str| {
            fields
                .iter()
                .find(|(f, _)| f == k)
                .map(|(_, v)| toml_plain_string_value(v))
                .unwrap_or_default()
        };
        let name = get("name");
        if name.is_empty() {
            return Ok(None);
        }
        let version = get("version");
        let deps = match fields.iter().find(|(k, _)| k == "dependencies") {
            Some((_, v)) => parse_toml_string_array(v)?
                .into_iter()
                .map(|s| parse_lock_dep_ref(&s))
                .collect(),
            None => Vec::new(),
        };
        Ok(Some(Self { fields, name, version, deps }))
    }
}

/// Rust 소스에서 `const NAME: &str = "값";` 문자열 상수를 읽는다(없으면 Err, fail-closed).
/// 줄 스캔이 아니라 토큰 기반이라 주석·문자열 안의 가짜 선언에 속지 않는다.
pub fn extract_const_str(src: &str, name: &str) -> Result<String, String> {
    let raw_toks = tokenize_rust(src).map_err(|m| format!("Rust 토큰화 실패: {m}"))?;
    let toks = strip_cfg_test_items(&raw_toks);
    for i in 0..toks.len() {
        if !(toks[i].is_ident("const")
            && toks.get(i + 1).is_some_and(|t| t.kind == RustTokKind::Ident && t.name() == name)
            && toks.get(i + 2).is_some_and(|t| t.is_punct(":")))
        {
            continue;
        }
        // `&str` / `&'static str` 뒤 `=` 다음 문자열 리터럴만 인정한다.
        let mut j = i + 3;
        if toks.get(j).is_some_and(|t| t.is_punct("&")) { j += 1; }
        if toks.get(j).is_some_and(|t| t.kind == RustTokKind::Lifetime) { j += 1; }
        if !toks.get(j).is_some_and(|t| t.is_ident("str")) {
            return Err(format!("상수 {name} 은 &str 타입이어야 합니다"));
        }
        j += 1;
        if !toks.get(j).is_some_and(|t| t.is_punct("=")) {
            return Err(format!("상수 {name} 에 '=' 가 없습니다"));
        }
        j += 1;
        let Some(lit) = toks.get(j) else {
            return Err(format!("상수 {name} 값이 없습니다"));
        };
        if lit.kind != RustTokKind::Literal || !lit.text.starts_with('"') {
            return Err(format!("상수 {name} 은 문자열 리터럴이어야 합니다"));
        }
        let inner = lit.text.strip_prefix('"').and_then(|x| x.strip_suffix('"'))
            .ok_or_else(|| format!("상수 {name} 문자열이 닫히지 않았습니다"))?;
        if inner.contains('\\') {
            return Err(format!("상수 {name} 문자열 이스케이프는 지원하지 않습니다"));
        }
        return Ok(inner.to_string());
    }
    Err(format!("상수 {name} 를 찾지 못했습니다"))
}

/// Cargo.lock 의 `[[package]]` 그래프에서 `dep_keys` 패키지와 그 전이 의존성 폐쇄의 확정
/// version·source·dependencies 를 추출한다. 직접 의존성 항목이 그대로여도 전이 의존성(예:
/// zstd-sys, miniz_oxide) 버전이 바뀌면 지문이 회전한다(#1016 1차 B4, 2차 검증 차단 3).
/// 태그 문자열과 repos.lock.json 이 그대로인 채 락파일의 확정 rev 만 바뀌는 경우도 잡는다.
pub fn extract_cargolock_dep_specs(lock_text: &str, dep_keys: &[&str]) -> Result<String, String> {
    if lock_text.trim().is_empty() {
        return Err("Cargo.lock 이 비어 있어 확정 버전을 지문화할 수 없습니다".to_string());
    }
    let stmts = parse_toml_statements(lock_text)?;
    let mut pkgs: Vec<LockPkgInfo> = Vec::new();
    let mut in_pkg = false;
    let mut fields: Vec<(String, String)> = Vec::new();
    let flush = |fields: &mut Vec<(String, String)>, pkgs: &mut Vec<LockPkgInfo>| -> Result<(), String> {
        let taken = std::mem::take(fields);
        if let Some(p) = LockPkgInfo::from_fields(taken)? {
            pkgs.push(p);
        }
        Ok(())
    };
    for st in stmts {
        match st {
            TomlStmt::Header { segments, array } => {
                if in_pkg {
                    flush(&mut fields, &mut pkgs)?;
                }
                in_pkg = array && segments.len() == 1 && segments[0] == "package";
            }
            TomlStmt::Assign { key, value } => {
                if in_pkg && key.len() == 1 {
                    fields.push((key[0].clone(), value));
                }
            }
        }
    }
    if in_pkg {
        flush(&mut fields, &mut pkgs)?;
    }
    if pkgs.is_empty() {
        return Err("Cargo.lock 에 [[package]] 블록이 없습니다".to_string());
    }
    for key in dep_keys {
        if !pkgs.iter().any(|p| p.name == *key) {
            return Err(format!("Cargo.lock 에 지정 패키지가 없습니다: {key}"));
        }
    }
    // 직접 의존성에서 의존성 그래프를 따라 전이 폐쇄를 모은다.
    let mut seen = std::collections::BTreeSet::new();
    let mut queue = std::collections::VecDeque::new();
    for key in dep_keys {
        for (i, p) in pkgs.iter().enumerate() {
            if p.name == *key && seen.insert(i) {
                queue.push_back(i);
            }
        }
    }
    while let Some(i) = queue.pop_front() {
        for d in &pkgs[i].deps {
            for (j, p) in pkgs.iter().enumerate() {
                if p.name != d.name {
                    continue;
                }
                if let Some(v) = &d.version {
                    if &p.version != v {
                        continue;
                    }
                }
                if seen.insert(j) {
                    queue.push_back(j);
                }
            }
        }
    }
    let mut lines: Vec<String> = Vec::new();
    for i in seen {
        let p = &pkgs[i];
        let mut body_fields = p.fields.clone();
        body_fields.sort();
        let body: Vec<String> = body_fields.iter().map(|(k, v)| format!("{k}={v}")).collect();
        lines.push(format!("lock:{} {}", p.name, body.join(" ")));
    }
    lines.sort();
    Ok(lines.join("\n"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageBaseSigs {
    pub parse_raw_ver: String,
    pub parse_ctx_ver: String,
    pub sem_base_ver: String,
    pub rec_src_hash: String,
    pub knp_src_hash: String,
    pub pipeline_base_ver: String,
}

/// 크레이트 `Cargo.toml` 의 런타임/빌드 의존성 중 Pack 저장 코덱 전용 크레이트(`zstd`, `flate2`)와
/// 소스를 직접 정규화 해싱하는 워크스페이스 내부 크레이트(`klaw-pack` — `Cargo.lock` 경유 시 `zstd`/`flate2` 가
/// 다시 딸려 들어오는 것을 방지)를 제외한 의미 의존성 패키지 이름을 결정적으로 추출한다(#1052 NB-2, #1064 BLK-1).
pub fn extract_non_codec_crate_dep_keys(crate_toml: &str) -> Result<Vec<String>, String> {
    const CODEC_OR_INTERNAL_PACK_DEPS: &[&str] = &["zstd", "flate2", "klaw-pack"];
    let mut keys = std::collections::BTreeSet::new();
    let mut section: Vec<String> = Vec::new();
    let mut renamed_in_section: BTreeMap<String, String> = BTreeMap::new();
    let mut direct_candidates: Vec<String> = Vec::new();
    for st in parse_toml_statements(crate_toml)? {
        match st {
            TomlStmt::Header { segments, .. } => {
                section = segments;
            }
            TomlStmt::Assign { key, value } => {
                let is_dep_sec = match section.as_slice() {
                    [s] if s == "dependencies" || s == "build-dependencies" => true,
                    [t, _, s] if t == "target" && (s == "dependencies" || s == "build-dependencies") => true,
                    _ => false,
                };
                let sub_dep = match section.as_slice() {
                    [s, dep] if (s == "dependencies" || s == "build-dependencies") => Some(dep.as_str()),
                    [t, _, s, dep] if t == "target" && (s == "dependencies" || s == "build-dependencies") => Some(dep.as_str()),
                    _ => None,
                };
                if let Some(alias) = sub_dep {
                    direct_candidates.push(alias.to_string());
                    if key.len() == 1 && key[0] == "package" {
                        renamed_in_section.insert(alias.to_string(), toml_plain_string_value(&value));
                    }
                } else if is_dep_sec && !key.is_empty() {
                    let alias = &key[0];
                    direct_candidates.push(alias.clone());
                    if key.len() == 2 && key[1] == "package" {
                        renamed_in_section.insert(alias.clone(), toml_plain_string_value(&value));
                    } else if let Some(pkg) = extract_inline_package_rename(&value) {
                        renamed_in_section.insert(alias.clone(), pkg);
                    }
                }
            }
        }
    }
    for alias in direct_candidates {
        let pkg = renamed_in_section.get(&alias).cloned().unwrap_or(alias);
        if !pkg.is_empty() && !CODEC_OR_INTERNAL_PACK_DEPS.contains(&pkg.as_str()) {
            keys.insert(pkg);
        }
    }
    Ok(keys.into_iter().collect())
}

fn extract_inline_package_rename(value: &str) -> Option<String> {
    let t = value.trim();
    let inner = t.strip_prefix('{')?.strip_suffix('}')?;
    for part in inner.split(',') {
        let mut kv = part.splitn(2, '=');
        let k = kv.next()?.trim();
        let v = kv.next()?.trim();
        if k == "package" {
            let plain = toml_plain_string_value(v);
            if !plain.is_empty() {
                return Some(plain);
            }
        }
    }
    None
}

#[derive(Clone, Copy, Debug)]
pub struct KlawPackSources<'a> {
    pub lib_rs: &'a str,
    pub parse_pack_rs: &'a str,
    pub conv_rs: &'a str,
    pub pickle_rs: &'a str,
    pub pyjson_rs: &'a str,
    pub pack_cargo_toml: &'a str,
}

fn normalize_required_rust_module(label: &str, src: &str) -> Result<String, String> {
    let norm = strip_rust_for_hash(src);
    if norm.starts_with("TOKENIZE-FAIL") {
        return Err(format!("{label} 토큰 정규화 실패 (fail-closed): {norm}"));
    }
    if norm.trim().is_empty() {
        return Err(format!("{label} 정규화 토큰이 비어 있습니다 (fail-closed)"));
    }
    Ok(norm)
}

pub fn compute_stage_base_sigs(
    repos_lock_json: &str,
    root_cargo_toml: &str,
    crate_cargo_toml: &str,
    cargo_lock_toml: &str,
    pack: &KlawPackSources<'_>,
    main_rs: &str,
    pipe_files_hash: &str,
) -> Result<StageBaseSigs, String> {
    let revs = parse_repos_lock_revs(repos_lock_json)?;
    let ingest_rev = require_repo_rev(&revs, "klaw-ingest")?;
    let parser_rev = require_repo_rev(&revs, "klaw-parser")?;
    let verify_rev = require_repo_rev(&revs, "klaw-verify")?;

    // BLK-2 + #1064 BLK-1:
    // - Pack 압축 구현·파라미터(zstd 레벨/크레이트 버전 등)는 AST 바이트 의미가 아니므로
    //   `parse_raw_ver` 에서 분리하고, `parse_pack.rs` 는 AST 의미 함수 + `PACK_SEMANTIC_VER` 만 해싱한다.
    // - 반면 `klaw-pack` 으로 분리된 `pyjson.rs`(`std_line` 직렬화 바이트)는 raw/ctx 양쪽 Pack 바이트를 결정하므로
    //   `parse_raw_ver` 에 포함하고, `conv.rs`·`pickle.rs`(레거시 `.pkl` ↔ JSON 변환·스트리밍)는 문맥 캐시와
    //   승격 경로를 결정하므로 `parse_ctx_ver` 에 포함한다(주석·공백·`#[cfg(test)]` 제외, 문법 오류 시 fail-closed).
    let semantic_ver = extract_const_str(pack.parse_pack_rs, "PACK_SEMANTIC_VER")?;
    let parse_pack_semantic = extract_fn_normalized_with_parent_and_siblings(
        pack.parse_pack_rs,
        &[
            "strip_dynamic_fields",
            "inject_file_and_future_flags",
            "remove_key_preserve_order",
            "ascii_decimal_digits",
        ],
        Some((pack.lib_rs, "parse_pack")),
        &[
            ("conv", pack.conv_rs),
            ("pickle", pack.pickle_rs),
            ("pyjson", pack.pyjson_rs),
        ],
    )?;
    let pyjson_norm =
        normalize_required_rust_module("crates/klaw-pack/src/pyjson.rs", pack.pyjson_rs)?;
    let conv_norm =
        normalize_required_rust_module("crates/klaw-pack/src/conv.rs", pack.conv_rs)?;
    let pickle_norm =
        normalize_required_rust_module("crates/klaw-pack/src/pickle.rs", pack.pickle_rs)?;

    let build_deps = |keys: &[&str]| -> Result<String, String> {
        Ok(format!(
            "{}\n{}\n{}\n{}",
            extract_toml_dep_specs(root_cargo_toml, keys)?,
            extract_toml_dep_specs(crate_cargo_toml, keys)?,
            extract_toml_dep_specs(pack.pack_cargo_toml, keys)?,
            extract_cargolock_dep_specs(cargo_lock_toml, keys)?
        ))
    };
    let parse_deps = build_deps(&["klaw-xml", "serde_json"])?;
    let sem_deps = build_deps(&["ksem-front", "klaw-norm", "serde_json"])?;
    let knp_deps = build_deps(&["ksem-front"])?;
    let mut pipe_dep_set: std::collections::BTreeSet<String> =
        extract_non_codec_crate_dep_keys(crate_cargo_toml)?
            .into_iter()
            .collect();
    for dep in extract_non_codec_crate_dep_keys(pack.pack_cargo_toml)? {
        pipe_dep_set.insert(dep);
    }
    for core_dep in ["klaw-xml", "ksem-front", "klaw-norm", "serde_json"] {
        pipe_dep_set.insert(core_dep.to_string());
    }
    let pipe_dep_vec: Vec<String> = pipe_dep_set.into_iter().collect();
    let pipe_dep_refs: Vec<&str> = pipe_dep_vec.iter().map(String::as_str).collect();
    let pipe_deps = build_deps(&pipe_dep_refs)?;

    let parse_raw_ver = hash_parts(&[
        b"parse_raw_v2",
        ingest_rev.as_bytes(),
        semantic_ver.as_bytes(),
        parse_pack_semantic.as_bytes(),
        pyjson_norm.as_bytes(),
        parse_deps.as_bytes(),
    ]);
    let ctx_fns_norm = extract_fn_normalized(main_rs, &["skeleton", "context_view"])?;
    let parse_ctx_ver = hash_parts(&[
        b"parse_ctx_v2",
        parse_raw_ver.as_bytes(),
        ctx_fns_norm.as_bytes(),
        conv_norm.as_bytes(),
        pickle_norm.as_bytes(),
    ]);
    let sem_base_ver = hash_parts(&[
        b"sem_base_v2",
        parser_rev.as_bytes(),
        verify_rev.as_bytes(),
        sem_deps.as_bytes(),
    ]);
    let rec_src_hash = hash_parts(&[
        b"rec_src_v2",
        parser_rev.as_bytes(),
        verify_rev.as_bytes(),
        sem_deps.as_bytes(),
    ]);
    let knp_src_hash = hash_parts(&[
        b"knp_src_v2",
        parser_rev.as_bytes(),
        knp_deps.as_bytes(),
    ]);
    let pipeline_base_ver = hash_parts(&[
        b"pipe_v2",
        pipe_files_hash.as_bytes(),
        ingest_rev.as_bytes(),
        parser_rev.as_bytes(),
        verify_rev.as_bytes(),
        pipe_deps.as_bytes(),
    ]);

    Ok(StageBaseSigs {
        parse_raw_ver,
        parse_ctx_ver,
        sem_base_ver,
        rec_src_hash,
        knp_src_hash,
        pipeline_base_ver,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 합성 스코프/글로브 그래프: `hub`가 팬아웃 글로브(`f{i}`)와 꼬리 글로브
    /// (`hub2::a`)를 거쳐 `target::a`를 찾는 형태를 소스 색인 없이 직접 만든다.
    /// 인덱스 배치: 0=hub, 1=hub2, 2=target, 3=target::a, 4..=f{i}.
    struct SyntheticGraph {
        scopes: RustBlockScopes,
        use_index: RustUseIndex,
        hub: usize,
        target: usize,
        a_mod: usize,
    }

    fn synthetic_fanout(fanout: usize, tail_globs: usize) -> SyntheticGraph {
        let (hub, hub2, target, a_mod) = (0usize, 1usize, 2usize, 3usize);
        let n = 4 + fanout;
        let mut mod_block_name: Vec<Option<String>> = vec![None; n];
        mod_block_name[hub] = Some("hub".to_string());
        mod_block_name[hub2] = Some("hub2".to_string());
        mod_block_name[target] = Some("target".to_string());
        mod_block_name[a_mod] = Some("a".to_string());
        for i in 0..fanout {
            mod_block_name[4 + i] = Some(format!("f{i}"));
        }
        let mut enclosing_block = vec![usize::MAX; n];
        enclosing_block[a_mod] = target;
        let scopes = RustBlockScopes {
            enclosing_block,
            mod_block_name,
            mod_block_vis: vec![RustVis::PubCrate; n],
            mod_block_cfg_gated: vec![false; n],
            mod_block_cfg_empty_any: vec![false; n],
            enclosing_mod: vec![usize::MAX; n],
        };
        let glob = |scope: usize, path: Vec<String>| ScopedGlob {
            scope,
            leading_colon: false,
            vis: RustVis::PubCrate,
            path,
            cfg_gated: false,
        };
        let mut use_index = RustUseIndex::default();
        for i in 0..fanout {
            use_index
                .scoped_globs
                .push(glob(hub, vec!["crate".to_string(), format!("f{i}")]));
        }
        for _ in 0..tail_globs {
            use_index.scoped_globs.push(glob(
                hub,
                vec![
                    "crate".to_string(),
                    "hub2".to_string(),
                    "a".to_string(),
                ],
            ));
        }
        use_index
            .scoped_globs
            .push(glob(hub, vec!["crate".to_string(), "target".to_string()]));
        if tail_globs > 0 {
            for i in 0..fanout {
                use_index
                    .scoped_globs
                    .push(glob(hub2, vec!["crate".to_string(), format!("f{i}")]));
            }
            use_index
                .scoped_globs
                .push(glob(hub2, vec!["crate".to_string(), "target".to_string()]));
        }
        SyntheticGraph {
            scopes,
            use_index,
            hub,
            target,
            a_mod,
        }
    }

    fn resolve_a(graph: &SyntheticGraph) -> (Vec<(usize, bool)>, bool) {
        resolve_child_mod_in_scope(
            &graph.scopes,
            &graph.use_index,
            graph.hub,
            usize::MAX,
            "a",
            &mut std::collections::BTreeSet::new(),
            &mut std::collections::BTreeSet::new(),
            &mut std::collections::BTreeSet::new(),
        )
    }

    #[test]
    fn inv10_1128_child_mod_visit_cap_saturation_and_short_circuit() {
        // #1128 재검증 A validNB-1/2 (INV-10): 방문 상태 너비 상한은
        // `MAX_REEXPORT_VISIT_STATES`(4096)이며, 경계 아래에서는 확정 후보를
        // 정밀하게 찾고 경계 위에서는 truncated fail-closed로 떨어진다.
        // 방문 상태는 hub 1개 + 팬아웃 f{i} + target 1개로 센다.
        let under = synthetic_fanout(MAX_REEXPORT_VISIT_STATES - 2, 0);
        let (found, truncated) = resolve_a(&under);
        assert_eq!(
            found,
            vec![(under.a_mod, false)],
            "at visited cap boundary, target child mod must resolve certain"
        );
        assert!(!truncated, "at visited cap boundary, must not truncate");

        let over = synthetic_fanout(MAX_REEXPORT_VISIT_STATES - 1, 0);
        let (found, truncated) = resolve_a(&over);
        assert!(
            truncated,
            "over visited cap must truncate fail-closed instead of resolving certain"
        );
        assert!(
            !found.iter().any(|&(_, uncertain)| !uncertain),
            "over visited cap must not report a certain candidate: {found:?}"
        );

        // 절단 뒤 단락: 포화 뒤에 비싼 꼬리 글로브(`hub2::a` 팬아웃 재탐색)가
        // 줄지어 있어도 다시 해소하지 않는다. 단락이 없으면 꼬리 글로브마다
        // 4096 상태 BFS와 큐 스캔을 반복한다.
        let tail = synthetic_fanout(MAX_REEXPORT_VISIT_STATES + 104, 8);
        let started = std::time::Instant::now();
        let (found, truncated) = resolve_a(&tail);
        let elapsed = started.elapsed();
        assert!(truncated, "tail saturation must truncate fail-closed");
        assert!(
            !found.iter().any(|&(_, uncertain)| !uncertain),
            "tail saturation must not report a certain candidate: {found:?}"
        );
        assert!(
            elapsed.as_secs_f64() < 3.0,
            "truncated glob scan must short-circuit instead of resolving tail globs, took {elapsed:?}"
        );
    }

    #[test]
    fn inv10_1128_child_mod_alias_depth_guard() {
        // #1128 재검증 A validNB-1 (INV-10): 별칭·모듈 조회 재귀 깊이 상한
        // 256은 너비 상한과 별개로 스택 안전을 지키며, 포화 시 truncated
        // fail-closed로 떨어진다. 깊이 집합은 길이만으로 판정되므로 합성
        // 원소로 경계를 고정하고, 실제 체인 경유 포화는 main.rs의
        // `inv10_1128_alias_depth_cap_and_glob_fanout_precision`가 맡는다.
        let graph = synthetic_fanout(0, 0);
        let resolve_from_target = |alias_depth: usize, lookup_depth: usize| {
            let mut active_alias_ptrs: std::collections::BTreeSet<usize> =
                (0..alias_depth).collect();
            let mut active_mod_lookups: std::collections::BTreeSet<(usize, String)> =
                (0..lookup_depth).map(|i| (1000 + i, "a".to_string())).collect();
            resolve_child_mod_in_scope(
                &graph.scopes,
                &graph.use_index,
                graph.target,
                usize::MAX,
                "a",
                &mut active_alias_ptrs,
                &mut active_mod_lookups,
                &mut std::collections::BTreeSet::new(),
            )
        };
        let (found, truncated) = resolve_from_target(255, 0);
        assert_eq!(
            found,
            vec![(graph.a_mod, false)],
            "below alias depth cap, child mod must resolve certain"
        );
        assert!(!truncated, "below alias depth cap, must not truncate");

        let (found, truncated) = resolve_from_target(256, 0);
        assert!(found.is_empty(), "over alias depth cap must not resolve");
        assert!(truncated, "over alias depth cap must truncate fail-closed");

        let (found, truncated) = resolve_from_target(0, 256);
        assert!(found.is_empty(), "over lookup depth cap must not resolve");
        assert!(truncated, "over lookup depth cap must truncate fail-closed");
    }
}

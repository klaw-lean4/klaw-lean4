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

fn skip_single_rust_item(toks: &[RustTok<'_>], mut i: usize) -> usize {
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut saw_top_eq = false;
    while i < toks.len() {
        let t = &toks[i];
        if t.is_punct("(") { paren += 1; }
        else if t.is_punct(")") { paren = (paren - 1).max(0); }
        else if t.is_punct("[") { bracket += 1; }
        else if t.is_punct("]") { bracket = (bracket - 1).max(0); }
        else if t.is_punct("{") { brace += 1; }
        else if t.is_punct("}") {
            brace -= 1;
            if brace <= 0 && paren == 0 && bracket == 0 && !saw_top_eq { return i + 1; }
            brace = brace.max(0);
        } else if paren == 0 && bracket == 0 && brace == 0 {
            if t.is_punct("=") { saw_top_eq = true; }
            else if t.is_punct(";") { return i + 1; }
        }
        i += 1;
    }
    toks.len()
}

fn strip_cfg_test_items<'a>(toks: &[RustTok<'a>]) -> Vec<RustTok<'a>> {
    let mut out = Vec::with_capacity(toks.len());
    let mut i = 0usize;
    while i < toks.len() {
        if let Some((mut next, mut has_cfg_test)) = parse_outer_attr(toks, i) {
            let attr_group_start = i;
            while let Some((n2, t2)) = parse_outer_attr(toks, next) {
                has_cfg_test |= t2;
                next = n2;
            }
            if has_cfg_test {
                i = skip_single_rust_item(toks, next);
                continue;
            }
            out.extend_from_slice(&toks[attr_group_start..next]);
            i = next;
            continue;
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
        Err(_) => src.to_string(),
    }
}

pub fn extract_fn_normalized(src: &str, names: &[&str]) -> Result<String, String> {
    let raw_toks = tokenize_rust(src).map_err(|m| format!("Rust 토큰화 실패: {m}"))?;
    let toks = strip_cfg_test_items(&raw_toks);
    let mut joined = String::new();
    for name in names {
        let mut found_fn = None;
        for idx in 0..toks.len() {
            if toks[idx].is_ident("fn")
                && toks.get(idx + 1).is_some_and(|t| t.is_ident(name))
                && toks.get(idx + 2).is_some_and(|t| t.is_punct("(") || t.is_punct("<"))
            {
                found_fn = Some(idx);
                break;
            }
        }
        let fn_start = found_fn.ok_or_else(|| format!("함수 {name} 를 소스에서 찾지 못했습니다"))?;
        let mut paren = 0i32;
        let mut bracket = 0i32;
        let mut body_open = None;
        for (idx, t) in toks.iter().enumerate().skip(fn_start + 2) {
            if t.is_punct("(") { paren += 1; }
            else if t.is_punct(")") { paren = (paren - 1).max(0); }
            else if t.is_punct("[") { bracket += 1; }
            else if t.is_punct("]") { bracket = (bracket - 1).max(0); }
            else if paren == 0 && bracket == 0 && t.is_punct("{") { body_open = Some(idx); break; }
            else if paren == 0 && bracket == 0 && t.is_punct(";") { break; }
        }
        let open_idx = body_open.ok_or_else(|| format!("함수 {name} 의 본문 여는 중괄호를 찾지 못했습니다"))?;
        let mut brace = 0i32;
        let mut close_idx = None;
        for (idx, t) in toks.iter().enumerate().skip(open_idx) {
            if t.is_punct("{") { brace += 1; }
            else if t.is_punct("}") {
                brace -= 1;
                if brace == 0 { close_idx = Some(idx); break; }
            }
        }
        let close_idx = close_idx.ok_or_else(|| format!("함수 {name} 의 본문 닫는 중괄호를 찾지 못했습니다"))?;
        joined.push_str(name);
        joined.push(':');
        joined.push_str(&join_tokens(&toks[fn_start..=close_idx]));
        joined.push('\n');
    }
    Ok(joined)
}

pub fn extract_toml_dep_specs(toml_text: &str, dep_keys: &[&str]) -> String {
    let mut matched: BTreeMap<String, String> = BTreeMap::new();
    for raw_line in toml_text.lines() {
        let bytes = raw_line.as_bytes();
        let mut i = 0usize;
        let mut in_dq = false;
        let mut in_sq = false;
        let mut cut = bytes.len();
        while i < bytes.len() {
            let b = bytes[i];
            if in_dq {
                if b == b'\\' {
                    let step = raw_line.get(i + 1..).and_then(|s| s.chars().next()).map(|c| 1 + c.len_utf8()).unwrap_or(1);
                    i += step;
                    continue;
                }
                if b == b'"' { in_dq = false; }
            } else if in_sq {
                if b == b'\'' { in_sq = false; }
            } else if b == b'"' {
                in_dq = true;
            } else if b == b'\'' {
                in_sq = true;
            } else if b == b'#' {
                cut = i;
                break;
            }
            let step = raw_line[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            i += step;
        }
        let clean = raw_line[..cut].trim();
        if clean.is_empty() { continue; }
        if let Some((lhs, rhs)) = clean.split_once('=') {
            let k = lhs.trim().trim_matches('"');
            if dep_keys.contains(&k) {
                let norm_rhs: String = rhs.split_whitespace().collect::<Vec<_>>().join(" ");
                matched.insert(k.to_string(), norm_rhs);
            }
        }
    }
    let mut out = String::new();
    for (k, v) in matched {
        out.push_str(&k);
        out.push('=');
        out.push_str(&v);
        out.push('\n');
    }
    out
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

pub fn compute_stage_base_sigs(
    repos_lock_json: &str,
    root_cargo_toml: &str,
    parse_pack_rs: &str,
    main_rs: &str,
    pipe_files_hash: &str,
) -> Result<StageBaseSigs, String> {
    let revs = parse_repos_lock_revs(repos_lock_json)?;
    let ingest_rev = require_repo_rev(&revs, "klaw-ingest")?;
    let parser_rev = require_repo_rev(&revs, "klaw-parser")?;
    let verify_rev = require_repo_rev(&revs, "klaw-verify")?;

    let parse_pack_norm = strip_rust_for_hash(parse_pack_rs);
    let parse_deps = extract_toml_dep_specs(root_cargo_toml, &["klaw-xml", "flate2", "serde_json"]);
    let sem_deps = extract_toml_dep_specs(root_cargo_toml, &["ksem-front", "klaw-norm", "serde_json"]);
    let knp_deps = extract_toml_dep_specs(root_cargo_toml, &["ksem-front"]);

    let parse_raw_ver = hash_parts(&[
        b"parse_raw_v2",
        ingest_rev.as_bytes(),
        parse_pack_norm.as_bytes(),
        parse_deps.as_bytes(),
    ]);
    let ctx_fns_norm = extract_fn_normalized(main_rs, &["skeleton", "context_view"])?;
    let parse_ctx_ver = hash_parts(&[
        b"parse_ctx_v2",
        parse_raw_ver.as_bytes(),
        ctx_fns_norm.as_bytes(),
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

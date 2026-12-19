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

/// `repos.lock.json`에서 저장소별 `rev` 맵만 경량 파싱한다(외부 JSON 크레이트 무의존).
/// `url`, `tag`, `bins` 등 비실행 메타나 저장소 순서 변경은 각 저장소의 `rev` 값에 영향을 주지 않는다.
pub fn parse_repos_lock_revs(json_text: &str) -> Result<BTreeMap<String, String>, String> {
    let repos_key = "\"repos\"";
    let start = json_text
        .find(repos_key)
        .ok_or_else(|| "repos.lock.json: \"repos\" 키가 없습니다".to_string())?;
    let brace_open = json_text[start..]
        .find('{')
        .map(|i| start + i)
        .ok_or_else(|| "repos.lock.json: \"repos\" 객체가 없습니다".to_string())?;
    let mut depth = 0i32;
    let mut brace_close = None;
    let mut in_str = false;
    let mut esc = false;
    for (off, ch) in json_text[brace_open..].char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    brace_close = Some(brace_open + off);
                    break;
                }
            }
            _ => {}
        }
    }
    let brace_close = brace_close
        .ok_or_else(|| "repos.lock.json: \"repos\" 닫는 중괄호가 없습니다".to_string())?;
    let body = &json_text[brace_open + 1..brace_close];
    let mut out = BTreeMap::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let Some((name, after_name)) = read_json_string(body, i) else { break };
        let mut j = after_name;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b':' {
            i = after_name;
            continue;
        }
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'{' {
            i = j;
            continue;
        }
        let obj_start = j;
        let mut d = 0i32;
        let mut obj_end = None;
        let mut s_in = false;
        let mut s_esc = false;
        for (off, ch) in body[obj_start..].char_indices() {
            if s_in {
                if s_esc {
                    s_esc = false;
                } else if ch == '\\' {
                    s_esc = true;
                } else if ch == '"' {
                    s_in = false;
                }
                continue;
            }
            match ch {
                '"' => s_in = true,
                '{' => d += 1,
                '}' => {
                    d -= 1;
                    if d == 0 {
                        obj_end = Some(obj_start + off);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(obj_end) = obj_end else {
            return Err(format!("repos.lock.json: {name} 객체가 닫히지 않았습니다"));
        };
        let obj_slice = &body[obj_start..=obj_end];
        if let Some(rev) = find_json_string_field(obj_slice, "rev") {
            out.insert(name, rev);
        }
        i = obj_end + 1;
    }
    Ok(out)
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
            if i + 1 >= bytes.len() {
                return None;
            }
            let next = bytes[i + 1];
            out.push(next as char);
            i += 2;
            continue;
        }
        if b == b'"' {
            return Some((out, i + 1));
        }
        let ch = s[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

fn find_json_string_field(obj: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut from = 0usize;
    while let Some(rel) = obj[from..].find(&needle) {
        let pos = from + rel + needle.len();
        let bytes = obj.as_bytes();
        let mut j = pos;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b':' {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if let Some((val, _)) = read_json_string(obj, j) {
                return Some(val);
            }
        }
        from = pos;
    }
    None
}

/// Rust 소스에서 주석(`//`, `/* ... */`)과 비의미 공백을 제거하되 문자열·원시 문자열 리터럴을 보존한다.
pub fn strip_rust_for_hash(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut prev_space = false;
    while i < bytes.len() {
        // 원시 문자열 r#"..."#
        if bytes[i] == b'r' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] == b'#' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let hashes = j - (i + 1);
                let start = i;
                let mut k = j + 1;
                let mut closed = false;
                while k < bytes.len() {
                    if bytes[k] == b'"'
                        && k + 1 + hashes <= bytes.len()
                        && bytes[k + 1..k + 1 + hashes].iter().all(|&b| b == b'#')
                    {
                        k += 1 + hashes;
                        closed = true;
                        break;
                    }
                    k += 1;
                }
                if closed {
                    out.push_str(&src[start..k]);
                    i = k;
                    prev_space = false;
                    continue;
                }
            }
        }
        // 일반 문자열 리터럴
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&src[start..i]);
            prev_space = false;
            continue;
        }
        // 라인 주석
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // 블록 주석(중첩 지원)
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1i32;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            prev_space = true;
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            prev_space = true;
        } else {
            let is_ident = |c: char| c.is_alphanumeric() || c == '_';
            if prev_space
                && out.chars().last().is_some_and(is_ident)
                && is_ident(ch)
            {
                out.push(' ');
            }
            out.push(ch);
            prev_space = false;
        }
        i += ch.len_utf8();
    }
    out.trim().to_string()
}

/// 지정한 `fn <name>(` 본문을 중괄호 균형으로 추출해 정규화 문자열로 이어 붙인다.
pub fn extract_fn_normalized(src: &str, names: &[&str]) -> Result<String, String> {
    let mut joined = String::new();
    for name in names {
        let needle = format!("fn {name}(");
        let Some(start) = src.find(&needle) else {
            return Err(format!("함수 {name} 를 소스에서 찾지 못했습니다"));
        };
        let Some(rel_open) = src[start..].find('{') else {
            return Err(format!("함수 {name} 의 여는 중괄호를 찾지 못했습니다"));
        };
        let open = start + rel_open;
        let bytes = src.as_bytes();
        let mut i = open;
        let mut depth = 0i32;
        let mut in_str = false;
        let mut esc = false;
        let mut close = None;
        while i < bytes.len() {
            let b = bytes[i];
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
                i += 1;
                continue;
            }
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(i);
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        let close = close.ok_or_else(|| format!("함수 {name} 의 닫는 중괄호를 찾지 못했습니다"))?;
        joined.push_str(name);
        joined.push(':');
        joined.push_str(&strip_rust_for_hash(&src[start..=close]));
        joined.push('\n');
    }
    Ok(joined)
}

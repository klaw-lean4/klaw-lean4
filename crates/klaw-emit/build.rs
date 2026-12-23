//! `klaw-emit` 토큰 스트림 정규화 SHA-256 의미 코드 해시 생성기 (#1017, #1157).
//! - `KLAW_EMIT_LAWS_REFS_HASH`: 공용 코어(`src/*.rs` 중 `src/checks.rs` 제외 전체 + `Cargo.toml` + 워크스페이스 `../../Cargo.toml`·`../../Cargo.lock`)
//! - `KLAW_EMIT_CHECKS_SHARDS_HASH`: 공용 코어 해시 + `src/checks.rs` 결합
//! - `KLAW_EMIT_CODE_SEM_HASH`: 크레이트 전 소스(`src/**/*.rs`) + 필수 매니페스트/락 3종 전체 해시

use std::fs;
use std::path::{Path, PathBuf};

const REQUIRED_MANIFESTS: &[&str] = &["Cargo.toml", "../../Cargo.toml", "../../Cargo.lock"];

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let base = Path::new(&manifest_dir);
    println!("cargo:rerun-if-changed=build.rs");

    let all_rs = collect_rs_rel(base, "src", &[]);
    for req in ["src/lib.rs", "src/pyval.rs", "src/checks.rs", "src/main.rs"] {
        if !all_rs.iter().any(|r| r == req) {
            panic!(
                "klaw-emit/build.rs: required source file {req} missing under {}",
                base.display()
            );
        }
    }
    // 워크스페이스 매니페스트·락 부재를 조용히 생략하면 의존성 버전 변화가 서명에서 빠진다(fail-closed, INV-03, #1157).
    for req in REQUIRED_MANIFESTS {
        if !base.join(req).is_file() {
            panic!(
                "klaw-emit/build.rs: required manifest/lock {req} missing under {}",
                base.display()
            );
        }
    }

    let mut lr_rels: Vec<String> = all_rs
        .iter()
        .filter(|r| r.as_str() != "src/checks.rs")
        .cloned()
        .collect();
    for req in REQUIRED_MANIFESTS {
        lr_rels.push((*req).to_string());
    }
    let lr_refs: Vec<&str> = lr_rels.iter().map(String::as_str).collect();
    let lr = hash_files(base, &lr_refs, "KLW_EMIT_LR");

    let raw_cs = hash_files(base, &["src/checks.rs"], "KLW_EMIT_RAW_CS");
    let cs = hash_str(&format!("{lr}|src/checks.rs|{raw_cs}"), "KLW_EMIT_CS");

    let mut all_rels = all_rs;
    for req in REQUIRED_MANIFESTS {
        all_rels.push((*req).to_string());
    }
    let all_refs: Vec<&str> = all_rels.iter().map(String::as_str).collect();
    let combined = hash_files(base, &all_refs, "KLW_EMIT_ALL");

    println!("cargo:rustc-env=KLAW_EMIT_LAWS_REFS_HASH={lr}");
    println!("cargo:rustc-env=KLAW_EMIT_CHECKS_SHARDS_HASH={cs}");
    println!("cargo:rustc-env=KLAW_EMIT_CODE_SEM_HASH={combined}");
}

#[allow(dead_code)]
pub fn hash_str(s: &str, prefix: &str) -> String {
    let mut hasher = Sha256State::new();
    hasher.update(b"klaw-buildsig-str-sha256-v2\0");
    hasher.update(&(s.len() as u64).to_le_bytes());
    hasher.update(s.as_bytes());
    let hex = hasher.finalize_hex();
    format!("{prefix}_{}", &hex[..32])
}

#[allow(dead_code)]
pub fn hash_files(base: &Path, files: &[&str], prefix: &str) -> String {
    if files.is_empty() {
        panic!(
            "buildsig: empty file list for prefix {prefix} under {}",
            base.display()
        );
    }
    let mut hasher = Sha256State::new();
    hasher.update(b"klaw-buildsig-files-sha256-v2\0");
    for rel in files {
        let p = base.join(rel);
        println!("cargo:rerun-if-changed={}", p.display());
        let src = fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("buildsig: failed to read {}: {e}", p.display()));
        let rel_norm = rel_posix(Path::new(rel));
        let norm = if rel_norm.ends_with(".toml") || rel_norm.ends_with(".lock") {
            strip_toml_comments(&src)
        } else {
            normalize_rust_tokens(&src)
        };
        hasher.update(&(rel_norm.len() as u64).to_le_bytes());
        hasher.update(rel_norm.as_bytes());
        hasher.update(&[0u8]);
        hasher.update(&(norm.len() as u64).to_le_bytes());
        hasher.update(norm.as_bytes());
        hasher.update(&[0xffu8]);
    }
    let hex = hasher.finalize_hex();
    format!("{prefix}_{}", &hex[..32])
}

#[allow(dead_code)]
pub fn collect_rs_rel(base: &Path, dir_rel: &str, exclude_rels: &[&str]) -> Vec<String> {
    let root_dir = base.join(dir_rel);
    println!("cargo:rerun-if-changed={}", root_dir.display());
    let mut paths = Vec::new();
    collect_rs_files(&root_dir, &mut paths);
    let mut rels: Vec<String> = paths
        .into_iter()
        .map(|p| {
            let rel = p.strip_prefix(base).unwrap_or_else(|e| {
                panic!(
                    "buildsig: {} is not under {}: {e}",
                    p.display(),
                    base.display()
                )
            });
            rel_posix(rel)
        })
        .filter(|rel| !exclude_rels.contains(&rel.as_str()))
        .collect();
    rels.sort();
    rels.dedup();
    if rels.is_empty() {
        panic!(
            "buildsig: no Rust source files found under {}",
            root_dir.display()
        );
    }
    rels
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let rd = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("buildsig: failed to read directory {}: {e}", dir.display()));
    for ent in rd {
        let ent = ent.unwrap_or_else(|e| {
            panic!("buildsig: directory entry error in {}: {e}", dir.display())
        });
        let p = ent.path();
        if p.is_dir() {
            println!("cargo:rerun-if-changed={}", p.display());
            collect_rs_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

#[allow(dead_code)]
pub fn strip_rust_for_hash(src: &str) -> String {
    normalize_rust_tokens(src)
}

fn rel_posix(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// TOML/Cargo.lock 주석 및 줄 외곽 공백 정규화기 (#1157).
/// 단일·다중 줄 문자열(`"..."`, `'...'`, `"""..."""`, `'''...'''`) 내부의 들여쓰기·공백·개행·`#` 문자는
/// 무손실 보존하고, 문자열 바깥의 `#` 주석(인라인 포함)·`CRLF -> LF`·빈 줄·줄 앞뒤 공백만 제거한다.
/// 미닫힘 따옴표나 구문 오류 문자열은 과소 무효화를 막기 위해 `RAW\0` 원문 해시로 폴백한다.
#[allow(dead_code)]
pub fn strip_toml_comments(src: &str) -> String {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let norm_lf = src.replace("\r\n", "\n");
    let bytes = norm_lf.as_bytes();
    let mut cleaned = String::with_capacity(norm_lf.len());
    let mut line_buf = String::new();
    let mut safe_len = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        // """ ... """ 다중 줄 기본 문자열
        if bytes[i..].starts_with(b"\"\"\"") {
            line_buf.push_str("\"\"\"");
            i += 3;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    line_buf.push('\\');
                    i += 1;
                    if i >= bytes.len() {
                        return format!("RAW\0{norm_lf}");
                    }
                    let next_ch = norm_lf[i..].chars().next().unwrap();
                    i += next_ch.len_utf8();
                    if next_ch == '\n' {
                        cleaned.push_str(&line_buf);
                        cleaned.push('\n');
                        line_buf.clear();
                        safe_len = 0;
                    } else {
                        line_buf.push(next_ch);
                        safe_len = line_buf.len();
                    }
                    continue;
                }
                if bytes[i..].starts_with(b"\"\"\"") {
                    let mut extra = 0usize;
                    while extra < 2 && i + 3 < bytes.len() && bytes[i + 3] == b'"' {
                        line_buf.push('"');
                        i += 1;
                        extra += 1;
                    }
                    if i + 3 < bytes.len() && bytes[i + 3] == b'"' {
                        return format!("RAW\0{norm_lf}");
                    }
                    line_buf.push_str("\"\"\"");
                    i += 3;
                    safe_len = line_buf.len();
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    cleaned.push_str(&line_buf);
                    cleaned.push('\n');
                    line_buf.clear();
                    safe_len = 0;
                    i += 1;
                } else {
                    let ch = norm_lf[i..].chars().next().unwrap();
                    line_buf.push(ch);
                    safe_len = line_buf.len();
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return format!("RAW\0{norm_lf}");
            }
            continue;
        }

        // ''' ... ''' 다중 줄 리터럴 문자열 (역슬래시 이스케이프 없음)
        if bytes[i..].starts_with(b"'''") {
            line_buf.push_str("'''");
            i += 3;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i..].starts_with(b"'''") {
                    let mut extra = 0usize;
                    while extra < 2 && i + 3 < bytes.len() && bytes[i + 3] == b'\'' {
                        line_buf.push('\'');
                        i += 1;
                        extra += 1;
                    }
                    if i + 3 < bytes.len() && bytes[i + 3] == b'\'' {
                        return format!("RAW\0{norm_lf}");
                    }
                    line_buf.push_str("'''");
                    i += 3;
                    safe_len = line_buf.len();
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    cleaned.push_str(&line_buf);
                    cleaned.push('\n');
                    line_buf.clear();
                    safe_len = 0;
                    i += 1;
                } else {
                    let ch = norm_lf[i..].chars().next().unwrap();
                    line_buf.push(ch);
                    safe_len = line_buf.len();
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return format!("RAW\0{norm_lf}");
            }
            continue;
        }

        // "..." 단일 줄 기본 문자열
        if bytes[i] == b'"' {
            line_buf.push('"');
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    line_buf.push('\\');
                    i += 1;
                    if i >= bytes.len() {
                        return format!("RAW\0{norm_lf}");
                    }
                    let ch = norm_lf[i..].chars().next().unwrap();
                    if ch == '\n' {
                        return format!("RAW\0{norm_lf}");
                    }
                    line_buf.push(ch);
                    i += ch.len_utf8();
                } else if bytes[i] == b'"' {
                    line_buf.push('"');
                    i += 1;
                    safe_len = line_buf.len();
                    closed = true;
                    break;
                } else if bytes[i] == b'\n' {
                    return format!("RAW\0{norm_lf}");
                } else {
                    let ch = norm_lf[i..].chars().next().unwrap();
                    line_buf.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return format!("RAW\0{norm_lf}");
            }
            continue;
        }

        // '...' 단일 줄 리터럴 문자열
        if bytes[i] == b'\'' {
            line_buf.push('\'');
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    line_buf.push('\'');
                    i += 1;
                    safe_len = line_buf.len();
                    closed = true;
                    break;
                } else if bytes[i] == b'\n' {
                    return format!("RAW\0{norm_lf}");
                } else {
                    let ch = norm_lf[i..].chars().next().unwrap();
                    line_buf.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return format!("RAW\0{norm_lf}");
            }
            continue;
        }

        // 문자열 바깥 주석(전체 줄·인라인 공통)
        if bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        if bytes[i] == b'\n' {
            line_buf.truncate(safe_len);
            if !line_buf.is_empty() {
                cleaned.push_str(&line_buf);
                cleaned.push('\n');
            }
            line_buf.clear();
            safe_len = 0;
            i += 1;
            continue;
        }

        if bytes[i] == b' ' || bytes[i] == b'\t' {
            if safe_len > 0 {
                line_buf.push(bytes[i] as char);
            }
            i += 1;
            continue;
        }

        let ch = norm_lf[i..].chars().next().unwrap();
        line_buf.push(ch);
        safe_len = line_buf.len();
        i += ch.len_utf8();
    }

    line_buf.truncate(safe_len);
    if !line_buf.is_empty() {
        cleaned.push_str(&line_buf);
        cleaned.push('\n');
    }
    cleaned
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok<'a> {
    Ident(&'a str),
    Punct(&'a str),
    Literal(&'a str),
}

impl<'a> Tok<'a> {
    fn as_str(self) -> &'a str {
        match self {
            Tok::Ident(s) | Tok::Punct(s) | Tok::Literal(s) => s,
        }
    }
}

/// 주석·비의미 공백·`#[cfg(test)]`/`#[cfg(all(test, ...))]` 아이템·필드·열거형 변형을 토큰 단위로 제거하고,
/// 토큰 경계를 단일 공백으로 분리해 직렬화한다. 토큰화 불가 시 원문 바이트로 폴백한다.
#[allow(dead_code)]
pub fn normalize_rust_tokens(src: &str) -> String {
    let Ok(tokens) = lex_rust_tokens(src) else {
        return format!("RAW\0{src}");
    };
    let Ok(filtered) = filter_cfg_test_tokens(&tokens) else {
        return format!("RAW\0{src}");
    };
    let mut out = String::with_capacity(src.len());
    for (idx, tok) in filtered.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push_str(tok.as_str());
    }
    out
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn prev_is_ident_byte(bytes: &[u8], i: usize) -> bool {
    if i == 0 {
        return false;
    }
    let b = bytes[i - 1];
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn lex_rust_tokens(src: &str) -> Result<Vec<Tok<'_>>, ()> {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        // 줄 주석 //
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // 중첩 블록 주석 /* ... */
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
            if depth != 0 {
                return Err(());
            }
            continue;
        }

        // 원시 문자열: r"...", r#"..."#, br#"..."#, cr#"..."#
        if !prev_is_ident_byte(bytes, i) {
            if let Some(end) = match_raw_string(bytes, i)? {
                out.push(Tok::Literal(&src[i..end]));
                i = end;
                continue;
            }
        }

        // 원시 식별자: r#<ident> (예: r#type, r#fn, r#match)
        if !prev_is_ident_byte(bytes, i) && bytes[i..].starts_with(b"r#") {
            if let Some(ch) = src[i + 2..].chars().next() {
                if is_ident_start(ch) {
                    let mut j = i + 2 + ch.len_utf8();
                    while j < bytes.len() {
                        let c = src[j..].chars().next().unwrap();
                        if is_ident_char(c) {
                            j += c.len_utf8();
                        } else {
                            break;
                        }
                    }
                    out.push(Tok::Ident(&src[i..j]));
                    i = j;
                    continue;
                }
            }
        }

        // 바이트 문자 리터럴: b'...'
        if !prev_is_ident_byte(bytes, i)
            && bytes[i] == b'b'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'\''
        {
            let end = match_char_literal(bytes, i + 1).ok_or(())?;
            out.push(Tok::Literal(&src[i..end]));
            i = end;
            continue;
        }

        // 일반 문자열 / 바이트 문자열 / C 문자열: "...", b"...", c"..."
        if bytes[i] == b'"'
            || (!prev_is_ident_byte(bytes, i)
                && (bytes[i] == b'b' || bytes[i] == b'c')
                && i + 1 < bytes.len()
                && bytes[i + 1] == b'"')
        {
            let start = i;
            if bytes[i] != b'"' {
                i += 1;
            }
            i += 1; // 여는 "
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i >= bytes.len() {
                        return Err(());
                    }
                    let ch = src[i..].chars().next().ok_or(())?;
                    i += ch.len_utf8();
                } else if bytes[i] == b'"' {
                    i += 1;
                    closed = true;
                    break;
                } else {
                    let ch = src[i..].chars().next().ok_or(())?;
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return Err(());
            }
            out.push(Tok::Literal(&src[start..i]));
            continue;
        }

        // 문자 리터럴 vs 라이프타임 ('a, 'static, '_)
        if bytes[i] == b'\'' {
            if let Some(end) = match_char_literal(bytes, i) {
                out.push(Tok::Literal(&src[i..end]));
                i = end;
                continue;
            }
            if let Some(ch) = src[i + 1..].chars().next() {
                if is_ident_start(ch) {
                    let mut j = i + 1 + ch.len_utf8();
                    while j < bytes.len() {
                        let c = src[j..].chars().next().unwrap();
                        if is_ident_char(c) {
                            j += c.len_utf8();
                        } else {
                            break;
                        }
                    }
                    out.push(Tok::Literal(&src[i..j]));
                    i = j;
                    continue;
                }
            }
            out.push(Tok::Punct("'"));
            i += 1;
            continue;
        }

        let ch = src[i..].chars().next().ok_or(())?;
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }

        if is_ident_char(ch) {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = src[i..].chars().next().unwrap();
                if is_ident_char(c) {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            out.push(Tok::Ident(&src[start..i]));
            continue;
        }

        // 다중 문자 Rust 연산자 (최장 일치)
        let rem = &src[i..];
        let multi = [
            "<<=", ">>=", "..=", "...", "&&", "||", "<<", ">>", "<=", ">=", "==", "!=", "->", "=>",
            "::", "..", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
        ];
        let mut matched_op = None;
        for op in multi {
            if rem.starts_with(op) {
                matched_op = Some(op);
                break;
            }
        }
        if let Some(op) = matched_op {
            out.push(Tok::Punct(op));
            i += op.len();
        } else {
            let len = ch.len_utf8();
            out.push(Tok::Punct(&src[i..i + len]));
            i += len;
        }
    }
    Ok(out)
}

fn match_raw_string(bytes: &[u8], i: usize) -> Result<Option<usize>, ()> {
    let mut j = i;
    if bytes[j] == b'b' || bytes[j] == b'c' {
        j += 1;
        if j >= bytes.len() {
            return Ok(None);
        }
    }
    if bytes[j] != b'r' {
        return Ok(None);
    }
    j += 1;
    let mut hashes = 0usize;
    while j < bytes.len() && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j >= bytes.len() || bytes[j] != b'"' {
        return Ok(None);
    }
    j += 1;
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut ok = true;
            for k in 0..hashes {
                if j + 1 + k >= bytes.len() || bytes[j + 1 + k] != b'#' {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Ok(Some(j + 1 + hashes));
            }
        }
        j += 1;
    }
    Err(())
}

fn match_char_literal(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 2 >= bytes.len() {
        return None;
    }
    if bytes[i + 1] == b'\\' {
        let mut j = i + 2;
        while j < bytes.len() && j <= i + 16 {
            if bytes[j] == b'\'' {
                return Some(j + 1);
            }
            if bytes[j] == b'\n' || bytes[j] == b'\r' {
                return None;
            }
            j += 1;
        }
        None
    } else {
        let s = std::str::from_utf8(&bytes[i + 1..]).ok()?;
        let ch = s.chars().next()?;
        if ch == '\'' || ch == '\n' || ch == '\r' {
            return None;
        }
        let after = i + 1 + ch.len_utf8();
        if after < bytes.len() && bytes[after] == b'\'' {
            Some(after + 1)
        } else {
            None
        }
    }
}

fn filter_cfg_test_tokens<'a>(tokens: &[Tok<'a>]) -> Result<Vec<Tok<'a>>, ()> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0usize;
    // 아이템 선언(`fn`/`struct`/`enum`/`union`/`trait`/`type`/`impl`)의 제네릭 파라미터 목록 `< ... >`
    // 깊이. 이 안의 `#[cfg(test)]` 는 아이템·필드가 아니라 제네릭 파라미터에 붙은 속성이므로
    // `skip_annotated_item` 대신 `skip_generic_param` 으로 파라미터 하나만 스킵한다(#1168 re-review).
    let mut generic_depth = 0i32;
    let mut gen_paren = 0i32;
    let mut gen_bracket = 0i32;
    let mut gen_brace = 0i32;
    while i < tokens.len() {
        let in_decl_generic_angles =
            generic_depth > 0 && gen_paren == 0 && gen_bracket == 0 && gen_brace == 0;
        if generic_depth == 0 {
            if opens_decl_generic_params(tokens, i) {
                generic_depth = 1;
                gen_paren = 0;
                gen_bracket = 0;
                gen_brace = 0;
            }
        } else {
            match tokens[i] {
                Tok::Punct("(") => gen_paren += 1,
                Tok::Punct(")") => gen_paren = (gen_paren - 1).max(0),
                Tok::Punct("[") => gen_bracket += 1,
                Tok::Punct("]") => gen_bracket = (gen_bracket - 1).max(0),
                Tok::Punct("{") => gen_brace += 1,
                Tok::Punct("}") => gen_brace = (gen_brace - 1).max(0),
                _ => {}
            }
            if gen_paren == 0 && gen_bracket == 0 && gen_brace == 0 {
                match tokens[i] {
                    Tok::Punct("<") => generic_depth += 1,
                    Tok::Punct("<<") => generic_depth += 2,
                    Tok::Punct(">") => generic_depth -= 1,
                    Tok::Punct(">>") => generic_depth -= 2,
                    _ => {}
                }
                if generic_depth < 0 {
                    generic_depth = 0;
                }
            }
        }
        // 연속된 외부 속성 묶음(`#[allow(...)] #[cfg(test)] ...`) 전체를 한 단위로 검사한다.
        if let Some(first_end) = match_outer_attr(tokens, i)? {
            let mut attrs = vec![(i, first_end)];
            let mut j = first_end;
            while let Some(next_end) = match_outer_attr(tokens, j)? {
                attrs.push((j, next_end));
                j = next_end;
            }
            let any_test_cfg = attrs
                .iter()
                .any(|&(s, e)| is_test_only_cfg(&tokens[s + 2..e - 1]));
            if any_test_cfg {
                let end = if generic_depth > 0 {
                    skip_generic_param(tokens, j)?
                } else {
                    skip_annotated_item(tokens, j)?
                };
                // 마지막 필드·변형·제네릭 파라미터를 스킵해 뒤에 구분자가 없으면(닫는 구분자 직전),
                // 앞 항목이 남긴 후행 쉼표도 지워 테스트 전용 항목 유무로 서명이 갈리지 않게 한다.
                if matches!(tokens.get(end), Some(Tok::Punct("}" | ")" | ">" | ">>")))
                    && out.last() == Some(&Tok::Punct(","))
                {
                    out.pop();
                }
                if generic_depth == 1 {
                    let closes_list = matches!(tokens.get(end), Some(Tok::Punct(">" | ">>")));
                    if closes_list && out.last() == Some(&Tok::Punct("<")) {
                        // 테스트 전용 제네릭 파라미터만 남은 빈 목록 `< >` 는 통째로 지워
                        // 제네릭이 없던 형태와 서명이 같아지게 한다(과잉 무효화 방지).
                        out.pop();
                        if tokens.get(end) == Some(&Tok::Punct(">>")) {
                            generic_depth = 0;
                        } else {
                            generic_depth -= 1;
                        }
                        if generic_depth <= 0 {
                            generic_depth = 0;
                            gen_paren = 0;
                            gen_bracket = 0;
                            gen_brace = 0;
                        }
                        i = end + 1;
                        continue;
                    }
                    if tokens.get(end) == Some(&Tok::Punct(">>")) {
                        // `T: Into<u8>>` 처럼 건너뛴 파라미터의 내부 제네릭 닫힘과 목록 닫힘이 `>>` 한
                        // 토큰으로 합쳐져 있으면, 남는 목록 닫힘 `>` 하나로 축약한다.
                        out.push(Tok::Punct(">"));
                        generic_depth = 0;
                        gen_paren = 0;
                        gen_bracket = 0;
                        gen_brace = 0;
                        i = end + 1;
                        continue;
                    }
                }
                i = end;
                continue;
            }
        }
        // 매크로 토큰열(`macro_rules!` 본문·매크로 호출 인자) 안의 `#[cfg(...)]` 는 실제 속성이 아니라
        // 매크로가 해석하는 토큰일 수 있다(`macro_rules!` 패턴의 `$i:item` 등). 안쪽을 `#[cfg(test)]` 스킵
        // 대상으로 삼으면 프로덕션 토큰이 통째로 사라지므로(과소 무효화), 토큰열 전체를 원형 보존한다 (#1168).
        if let Some(stream_end) = match_macro_token_stream(tokens, i)? {
            out.extend_from_slice(&tokens[i..stream_end]);
            i = stream_end;
            continue;
        }
        // 선언 제네릭 파라미터 목록(`< ... >`, 괄호·대괄호·중괄호 바깥) 안에서는 렉서 최장 일치로
        // 합쳐진 `>>` 를 `>` 두 토큰으로 분리해 직렬화한다. 앞 프로덕션 파라미터 바운드가 `>` 로 끝나고
        // 마지막 `#[cfg(test)]` 파라미터와 선행 쉼표가 제거될 때(`A: Into<u8>, #[cfg(test)] T` -> `> >`)
        // 처음부터 단일 파라미터였던 형태(`A: Into<u8>>` -> `>>`)와 토큰 그룹핑이 갈리는 과잉 무효화를 막는다
        // (#1168 validNB-1). `{ 8 >> 2 }`·`[u8; 8 >> 1]` 시프트 연산은 `gen_brace`/`gen_bracket > 0` 이므로 보존된다.
        if in_decl_generic_angles && tokens[i] == Tok::Punct(">>") {
            out.push(Tok::Punct(">"));
            out.push(Tok::Punct(">"));
        } else {
            out.push(tokens[i]);
        }
        i += 1;
    }
    Ok(out)
}

/// `<` 가 아이템 선언(`fn`/`struct`/`enum`/`union`/`trait`/`type` 이름 뒤 또는 `impl` 뒤)의
/// 제네릭 파라미터 목록을 여는지 판정한다.
fn opens_decl_generic_params(tokens: &[Tok<'_>], i: usize) -> bool {
    if tokens.get(i) != Some(&Tok::Punct("<")) {
        return false;
    }
    let Some(prev) = i.checked_sub(1).and_then(|p| tokens.get(p)) else {
        return false;
    };
    if *prev == Tok::Ident("impl") {
        return true;
    }
    if !matches!(prev, Tok::Ident(_)) {
        return false;
    }
    let Some(prev2) = i.checked_sub(2).and_then(|p| tokens.get(p)) else {
        return false;
    };
    matches!(
        prev2,
        Tok::Ident("fn" | "struct" | "enum" | "union" | "trait" | "type")
    )
}

/// `< ... >` 제네릭 파라미터 목록 안의 `#[cfg(test)]` 제네릭 파라미터를 다음 최상위 `,`(함께 소비)
/// 또는 목록을 닫는 `>` 직전까지 스킵한다. `skip_annotated_item` 은 아이템·필드 문맥을 전제하므로
/// 제네릭 파라미터 뒤의 `>` 를 추적하지 못한 채 함수 본문의 닫는 `}` 에서 멈춰 뒤쪽 프로덕션
/// 토큰을 통째로 삼킨다(과소 무효화, #1168 re-review). 구분자 불균형이나 모호한 `<<` 는 원문 폴백(Err).
fn skip_generic_param(tokens: &[Tok<'_>], start: usize) -> Result<usize, ()> {
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut angle = 0i32;
    let mut k = start;
    while k < tokens.len() {
        let top = paren == 0 && bracket == 0 && brace == 0;
        match tokens[k] {
            Tok::Punct("(") => paren += 1,
            Tok::Punct(")") => {
                paren -= 1;
                if paren < 0 {
                    return Err(());
                }
            }
            Tok::Punct("[") => bracket += 1,
            Tok::Punct("]") => {
                bracket -= 1;
                if bracket < 0 {
                    return Err(());
                }
            }
            Tok::Punct("{") => brace += 1,
            Tok::Punct("}") => {
                brace -= 1;
                if brace < 0 {
                    return Err(());
                }
            }
            Tok::Punct("<") if top => angle += 1,
            Tok::Punct("<<") if top => return Err(()),
            Tok::Punct(">") if top => {
                if angle == 0 {
                    return Ok(k);
                }
                angle -= 1;
            }
            Tok::Punct(">>") if top => {
                if angle <= 1 {
                    // `T: Into<u8>>` 처럼 내부 제네릭 닫힘과 파라미터 목록 닫힘이 `>>` 한 토큰으로
                    // 합쳐진 경우: 닫는 토큰은 소비하지 않고 종료한다.
                    return Ok(k);
                }
                angle -= 2;
            }
            Tok::Punct(",") if top && angle == 0 => {
                return Ok(k + 1);
            }
            _ => {}
        }
        k += 1;
    }
    Err(())
}

/// 단항 `!` 연산자 뒤에 올 수 있는 키워드(`if !(c)`, `while !(c)` 등)는 매크로 이름이 아니다.
fn is_bang_operator_keyword(name: &str) -> bool {
    matches!(
        name,
        "if" | "else"
            | "while"
            | "match"
            | "return"
            | "break"
            | "yield"
            | "let"
            | "in"
            | "as"
            | "move"
            | "ref"
            | "mut"
            | "for"
            | "loop"
            | "dyn"
            | "const"
            | "static"
            | "unsafe"
            | "async"
            | "await"
            | "where"
            | "fn"
            | "impl"
            | "trait"
            | "struct"
            | "enum"
            | "union"
            | "type"
            | "use"
            | "mod"
            | "pub"
            | "extern"
            | "crate"
            | "super"
            | "self"
            | "Self"
            | "true"
            | "false"
    )
}

/// `ident! { ... }`·`ident! ( ... )`·`ident! [ ... ]` 또는 `macro_rules! name { ... }` 매크로 토큰열의
/// 끝(닫는 구분자 다음 인덱스)을 반환한다. 해당하지 않으면 `None`, 구분자 불균형이면 `Err`(원문 폴백).
fn match_macro_token_stream(tokens: &[Tok<'_>], i: usize) -> Result<Option<usize>, ()> {
    let Some(Tok::Ident(name)) = tokens.get(i).copied() else {
        return Ok(None);
    };
    if tokens.get(i + 1) != Some(&Tok::Punct("!")) {
        return Ok(None);
    }
    let mut j = i + 2;
    if name == "macro_rules" {
        if matches!(tokens.get(j), Some(Tok::Ident(_))) {
            j += 1;
        }
    } else if is_bang_operator_keyword(name) {
        return Ok(None);
    }
    if !matches!(
        tokens.get(j),
        Some(Tok::Punct("(")) | Some(Tok::Punct("[")) | Some(Tok::Punct("{"))
    ) {
        return Ok(None);
    }
    let mut depth = 0i32;
    let mut k = j;
    while k < tokens.len() {
        match tokens[k] {
            Tok::Punct("(" | "[" | "{") => depth += 1,
            Tok::Punct(")" | "]" | "}") => {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(k + 1));
                }
                if depth < 0 {
                    return Err(());
                }
            }
            _ => {}
        }
        k += 1;
    }
    Err(())
}

/// `#[ ... ]` 외부 속성(단 `#![ ... ]` 크레이트 내부 속성은 제외)의 끝 인덱스를 반환한다.
fn match_outer_attr(tokens: &[Tok<'_>], i: usize) -> Result<Option<usize>, ()> {
    if i + 2 >= tokens.len() {
        return Ok(None);
    }
    if tokens[i] != Tok::Punct("#") || tokens[i + 1] != Tok::Punct("[") {
        return Ok(None);
    }
    let mut depth = 0i32;
    let mut j = i + 1;
    while j < tokens.len() {
        match tokens[j] {
            Tok::Punct("[") => depth += 1,
            Tok::Punct("]") => {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(j + 1));
                }
            }
            _ => {}
        }
        j += 1;
    }
    Err(())
}

/// `cfg(test)` 또는 `cfg(all(..., test, ...))` 처럼 비-test 빌드에서 항상 비활성인 조건만 참을 반환한다.
fn is_test_only_cfg(inner: &[Tok<'_>]) -> bool {
    if inner.len() < 4 {
        return false;
    }
    if inner[0] != Tok::Ident("cfg")
        || inner[1] != Tok::Punct("(")
        || inner[inner.len() - 1] != Tok::Punct(")")
    {
        return false;
    }
    let args = &inner[2..inner.len() - 1];
    if args == [Tok::Ident("test")] {
        return true;
    }
    if args.len() >= 4
        && args[0] == Tok::Ident("all")
        && args[1] == Tok::Punct("(")
        && args[args.len() - 1] == Tok::Punct(")")
    {
        let all_inner = &args[2..args.len() - 1];
        let mut depth = 0i32;
        for slice in all_inner.split(|t| match t {
            Tok::Punct("(") => {
                depth += 1;
                false
            }
            Tok::Punct(")") => {
                depth -= 1;
                false
            }
            Tok::Punct(",") if depth == 0 => true,
            _ => false,
        }) {
            if slice == [Tok::Ident("test")] {
                return true;
            }
        }
    }
    false
}

fn is_top_item_keyword(tok: Tok<'_>) -> bool {
    matches!(
        tok,
        Tok::Ident("fn")
            | Tok::Ident("mod")
            | Tok::Ident("struct")
            | Tok::Ident("enum")
            | Tok::Ident("union")
            | Tok::Ident("trait")
            | Tok::Ident("impl")
            | Tok::Ident("type")
            | Tok::Ident("const")
            | Tok::Ident("static")
            | Tok::Ident("use")
            | Tok::Ident("extern")
            | Tok::Ident("macro_rules")
    )
}

fn skip_annotated_item(tokens: &[Tok<'_>], start: usize) -> Result<usize, ()> {
    let mut j = start;
    // 가시성 수식어 `pub` 또는 `pub(...)` 건너뛰기
    if j < tokens.len() && tokens[j] == Tok::Ident("pub") {
        j += 1;
        if j < tokens.len() && tokens[j] == Tok::Punct("(") {
            let mut d = 0i32;
            while j < tokens.len() {
                match tokens[j] {
                    Tok::Punct("(") => d += 1,
                    Tok::Punct(")") => {
                        d -= 1;
                        if d == 0 {
                            j += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
        }
    }
    // 함수/아이템 수식어 건너뛰기 (`default`, `async`, `unsafe`, `extern "..."`)
    while j < tokens.len() {
        match tokens[j] {
            Tok::Ident("default") | Tok::Ident("async") => j += 1,
            Tok::Ident("unsafe") => j += 1,
            Tok::Ident("extern") => {
                if matches!(tokens.get(j + 1), Some(Tok::Ident("crate"))) {
                    break;
                }
                j += 1;
                if j < tokens.len() && matches!(tokens[j], Tok::Literal(_)) {
                    j += 1;
                }
            }
            _ => break,
        }
    }
    if j >= tokens.len() {
        return Err(());
    }

    let is_const_block =
        tokens[j] == Tok::Ident("const") && tokens.get(j + 1) == Some(&Tok::Punct("{"));
    let is_item_kw = is_top_item_keyword(tokens[j]) && !is_const_block;

    // `let` 구문과 `const` 상수 선언(`const fn`/`const { ... }` 제외) 등은 반드시 최상위 `;` 에서 끝난다.
    let must_end_with_semi = match tokens[j] {
        Tok::Ident("use") | Tok::Ident("type") | Tok::Ident("static") | Tok::Ident("let") => true,
        Tok::Ident("extern") if tokens.get(j + 1) == Some(&Tok::Ident("crate")) => true,
        Tok::Ident("const") => {
            let next = tokens.get(j + 1).copied();
            !matches!(
                next,
                Some(Tok::Ident("fn"))
                    | Some(Tok::Ident("unsafe"))
                    | Some(Tok::Ident("async"))
                    | Some(Tok::Ident("extern"))
                    | Some(Tok::Punct("{"))
            )
        }
        _ => false,
    };
    let is_macro_rules = tokens[j] == Tok::Ident("macro_rules");

    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut angle = 0i32;
    let is_type_alias = tokens[j] == Tok::Ident("type");
    let mut in_expr = false;
    // `else` 연속은 이 스킵 세그먼트가 최상위 `if` 를 포함할 때만 허용한다.
    // `{ ... }` 로 시작하는 세그먼트 뒤의 `else` 는 다른 `if` 의 분기일 수 있다(#1168 re-review, cfg_if!).
    let mut saw_top_if = false;
    let mut k = j;
    while k < tokens.len() {
        match tokens[k] {
            Tok::Punct("(") => paren += 1,
            Tok::Punct(")") => {
                if paren == 0
                    && bracket == 0
                    && brace == 0
                    && angle == 0
                    && !must_end_with_semi
                    && !is_item_kw
                {
                    // 후행 쉼표 없이 닫는 소괄호 직전에 끝나는 튜플 구조체·튜플 열거형 변형 필드:
                    // 바깥 컨테이너의 `)` 는 소비하지 않고 반환한다.
                    return Ok(k);
                }
                paren -= 1;
                if paren < 0 {
                    return Err(());
                }
            }
            Tok::Punct("[") => bracket += 1,
            Tok::Punct("]") => {
                bracket -= 1;
                if bracket < 0 {
                    return Err(());
                }
            }
            Tok::Punct("{") => {
                brace += 1;
            }
            Tok::Punct("}") => {
                if brace == 0
                    && paren == 0
                    && bracket == 0
                    && angle == 0
                    && !must_end_with_semi
                    && !is_item_kw
                {
                    // 후행 쉼표 없이 닫는 중괄호 직전에 끝나는 구조체 필드·열거형 변형·매치 암:
                    // 바깥 컨테이너의 `}` 는 소비하지 않고 반환한다.
                    return Ok(k);
                }
                brace -= 1;
                if brace < 0 {
                    return Err(());
                }
                if !must_end_with_semi && brace == 0 && paren == 0 && bracket == 0 && angle == 0 {
                    if is_macro_rules && tokens.get(k + 1) == Some(&Tok::Punct(";")) {
                        return Ok(k + 2);
                    }
                    if !is_item_kw {
                        let next = tokens.get(k + 1);
                        let else_continuation_ok =
                            !matches!(next, Some(Tok::Ident("else"))) || saw_top_if;
                        if else_continuation_ok
                            && matches!(
                                next,
                                Some(
                                    Tok::Ident("else" | "as")
                                        | Tok::Punct(
                                            "." | "?"
                                                | "=>"
                                                | "+"
                                                | "/"
                                                | "%"
                                                | "^"
                                                | "=="
                                                | "!="
                                                | "<="
                                                | ">="
                                                | ">"
                                                | ">>"
                                                | "+="
                                                | "-="
                                                | "*="
                                                | "/="
                                                | "%="
                                                | "&="
                                                | "|="
                                                | "^="
                                                | "<<="
                                                | ">>="
                                        )
                                )
                            )
                        {
                            in_expr = true;
                            k += 1;
                            continue;
                        }
                        // 쉼표로 끝나는 필드·변형과 세미콜론으로 끝나는 문장(예: `#[cfg(test)] if c {1} else {2};`,
                        // `#[cfg(test)] S { a: 1 };`)의 종료 토큰을 함께 소비해 테스트 전용 종료 기호 유무로
                        // 서명이 갈리지 않게 한다.
                        if next == Some(&Tok::Punct(",")) || next == Some(&Tok::Punct(";")) {
                            return Ok(k + 2);
                        }
                    }
                    return Ok(k + 1);
                }
            }
            Tok::Ident("if")
                if !is_item_kw && paren == 0 && bracket == 0 && brace == 0 && angle == 0 =>
            {
                saw_top_if = true;
                in_expr = true;
            }
            Tok::Ident("while" | "match" | "loop" | "return" | "break")
                if !is_item_kw && paren == 0 && bracket == 0 && brace == 0 && angle == 0 =>
            {
                in_expr = true;
            }
            Tok::Punct("=>") if paren == 0 && bracket == 0 && brace == 0 => {
                angle = 0;
                in_expr = true;
            }
            Tok::Punct("=")
                if !is_type_alias && paren == 0 && bracket == 0 && brace == 0 && angle == 0 =>
            {
                in_expr = true;
            }
            Tok::Punct("<")
                if paren == 0
                    && bracket == 0
                    && brace == 0
                    && (!in_expr
                        || angle > 0
                        || (k > j && tokens.get(k - 1) == Some(&Tok::Punct("::")))) =>
            {
                angle += 1;
            }
            Tok::Punct("<<")
                if paren == 0
                    && bracket == 0
                    && brace == 0
                    && (!in_expr
                        || angle > 0
                        || (k > j && tokens.get(k - 1) == Some(&Tok::Punct("::")))) =>
            {
                angle += 2;
            }
            Tok::Punct(">") if paren == 0 && bracket == 0 && brace == 0 && angle > 0 => {
                angle -= 1;
            }
            Tok::Punct(">>") if paren == 0 && bracket == 0 && brace == 0 && angle > 0 => {
                angle = (angle - 2).max(0);
            }
            Tok::Punct(",")
                if !is_item_kw && paren == 0 && bracket == 0 && brace == 0 && angle == 0 =>
            {
                return Ok(k + 1);
            }
            Tok::Punct(";") if paren == 0 && bracket == 0 && brace == 0 => {
                return Ok(k + 1);
            }
            _ => {}
        }
        k += 1;
    }
    Err(())
}

/// 외부 의존성 없는 표준 FIPS 180-4 SHA-256 구현 (`build.rs` 전용).
struct Sha256State {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256State {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(h: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (dst, chunk) in w[..16].iter_mut().zip(block.as_chunks::<4>().0) {
            *dst = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for (&wi, &ki) in w.iter().zip(Self::K.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if data.len() < need {
                self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buf[self.buf_len..64].copy_from_slice(&data[..need]);
            let block = self.buf;
            Self::compress(&mut self.h, &block);
            self.buf_len = 0;
            data = &data[need..];
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            Self::compress(&mut self.h, &block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            Self::compress(&mut self.h, &block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.h, &block);

        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for word in self.h {
            for byte in word.to_be_bytes() {
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0f) as usize] as char);
            }
        }
        out
    }
}

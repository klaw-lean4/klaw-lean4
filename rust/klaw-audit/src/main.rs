//! `ksem/source_audit.py` 의 Rust 구현 (#180, #366).
//!
//! `klaw-audit --snap DIR --out DIR [--jobs N] [--semantic-scope S]...` 는
//! Python 없이 Rust 스캐너만으로 `source_audit.json` 을 생성한다.
//!
//! `klaw-audit scan FILE...` 은 파일마다 스캐너 판정만 JSONL 로 낸다.

mod json;
mod scan;

use json::J;
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// 파일 하나의 결과: 파이썬 `_scan_xml` 의 (root_tag, elements, text_characters, error).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FileRes {
    root: String,
    elements: u64,
    chars: u64,
    error: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BomKind {
    None,
    Utf8,
    Utf16Be,
    Utf16Le,
}

fn is_xml_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn is_xml_name_start_no_colon(c: char) -> bool {
    let u = c as u32;
    c.is_ascii_alphabetic()
        || c == '_'
        || matches!(
            u,
            0xC0..=0xD6
                | 0xD8..=0xF6
                | 0xF8..=0x2FF
                | 0x370..=0x37D
                | 0x37F..=0x1FFF
                | 0x200C..=0x200D
                | 0x2070..=0x218F
                | 0x2C00..=0x2FEF
                | 0x3001..=0xD7FF
                | 0xF900..=0xFDCF
                | 0xFDF0..=0xFFFD
                | 0x10000..=0xEFFFF
        )
}

fn is_xml_name_char_no_colon(c: char) -> bool {
    let u = c as u32;
    is_xml_name_start_no_colon(c)
        || c.is_ascii_digit()
        || c == '-'
        || c == '.'
        || u == 0xB7
        || (0x0300..=0x036F).contains(&u)
        || (0x203F..=0x2040).contains(&u)
}

fn is_valid_ncname(s: &str) -> bool {
    let mut it = s.chars();
    let Some(first) = it.next() else {
        return false;
    };
    is_xml_name_start_no_colon(first) && it.all(is_xml_name_char_no_colon)
}

fn is_valid_qname(s: &str) -> bool {
    match s.split_once(':') {
        None => is_valid_ncname(s),
        Some((pfx, local)) => !local.contains(':') && is_valid_ncname(pfx) && is_valid_ncname(local),
    }
}

fn is_valid_enc_name(s: &str) -> bool {
    let mut it = s.bytes();
    let Some(first) = it.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && it.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn unescape_ns_uri(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[..semi];
            rest = &rest[semi + 1..];
            match ent {
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "amp" => out.push('&'),
                "apos" => out.push('\''),
                "quot" => out.push('"'),
                _ if ent.starts_with("#x") => {
                    if let Ok(v) = u32::from_str_radix(&ent[2..], 16) {
                        if let Some(c) = char::from_u32(v) {
                            out.push(c);
                        }
                    }
                }
                _ if ent.starts_with('#') => {
                    if let Ok(v) = ent[1..].parse::<u32>() {
                        if let Some(c) = char::from_u32(v) {
                            out.push(c);
                        }
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(ent);
                    out.push(';');
                }
            }
        } else {
            out.push('&');
            break;
        }
    }
    out.push_str(rest);
    out
}

fn validate_xml_decl_and_encoding(text: &str, bom: BomKind) -> Result<usize, String> {
    if !text.starts_with("<?") {
        return Ok(0);
    }
    let after_q = &text[2..];
    let name_len = after_q
        .find(|c: char| !is_xml_name_char_no_colon(c) && c != ':')
        .unwrap_or(after_q.len());
    if name_len == 0 {
        return Err("empty PI target".into());
    }
    let target = &after_q[..name_len];
    if !target.eq_ignore_ascii_case("xml") {
        return Ok(0);
    }
    if target != "xml" {
        return Err(format!("invalid XML declaration target `{target}`"));
    }
    let bytes = text.as_bytes();
    let mut i = 5usize;
    let skip_ws = |idx: &mut usize| -> usize {
        let st = *idx;
        while *idx < bytes.len() && matches!(bytes[*idx], b' ' | b'\t' | b'\r' | b'\n') {
            *idx += 1;
        }
        *idx - st
    };
    if skip_ws(&mut i) == 0 {
        return Err("missing whitespace after <?xml".into());
    }
    let read_eq_quoted = |idx: &mut usize| -> Result<&str, String> {
        skip_ws(idx);
        if bytes.get(*idx) != Some(&b'=') {
            return Err("expected `=` in XML declaration".into());
        }
        *idx += 1;
        skip_ws(idx);
        let q = *bytes.get(*idx).ok_or_else(|| "unclosed XML declaration".to_string())?;
        if q != b'"' && q != b'\'' {
            return Err("expected quote in XML declaration".into());
        }
        *idx += 1;
        let st = *idx;
        while *idx < bytes.len() && bytes[*idx] != q {
            *idx += 1;
        }
        if *idx >= bytes.len() {
            return Err("unclosed quote in XML declaration".into());
        }
        let val = &text[st..*idx];
        *idx += 1;
        Ok(val)
    };
    if !bytes[i..].starts_with(b"version") {
        return Err("missing version in XML declaration".into());
    }
    i += 7;
    let ver = read_eq_quoted(&mut i)?;
    if ver != "1.0" {
        return Err(format!("invalid XML version `{ver}`"));
    }
    let mut seen_enc = false;
    let mut seen_sa = false;
    loop {
        let had_ws = skip_ws(&mut i) > 0;
        if bytes[i..].starts_with(b"?>") {
            i += 2;
            break;
        }
        if !had_ws {
            return Err("missing whitespace between XML declaration attributes".into());
        }
        if !seen_enc && !seen_sa && bytes[i..].starts_with(b"encoding") {
            i += 8;
            let enc = read_eq_quoted(&mut i)?;
            if !is_valid_enc_name(enc) {
                return Err(format!("invalid encoding name `{enc}`"));
            }
            let ok_enc = match bom {
                BomKind::Utf16Be => enc.eq_ignore_ascii_case("UTF-16") || enc.eq_ignore_ascii_case("UTF-16BE"),
                BomKind::Utf16Le => enc.eq_ignore_ascii_case("UTF-16") || enc.eq_ignore_ascii_case("UTF-16LE"),
                BomKind::Utf8 | BomKind::None => enc.eq_ignore_ascii_case("UTF-8"),
            };
            if !ok_enc {
                return Err(format!("encoding mismatch for `{enc}`"));
            }
            seen_enc = true;
        } else if !seen_sa && bytes[i..].starts_with(b"standalone") {
            i += 10;
            let sa = read_eq_quoted(&mut i)?;
            if sa != "yes" && sa != "no" {
                return Err(format!("invalid standalone value `{sa}`"));
            }
            seen_sa = true;
        } else {
            return Err("unexpected attribute in XML declaration".into());
        }
    }
    Ok(i)
}

fn validate_strict_xml_tokens(text: &str, start_offset: usize) -> Result<(), String> {
    let b = text.as_bytes();
    let mut i = start_offset;
    while i < b.len() {
        let Some(rel_lt) = memchr::memchr(b'<', &b[i..]) else {
            break;
        };
        i += rel_lt;
        if b[i..].starts_with(b"<!--") {
            i += 4;
            let Some(end) = memchr::memmem::find(&b[i..], b"-->") else {
                return Err("unclosed comment".into());
            };
            if memchr::memmem::find(&b[i..i + end], b"--").is_some() {
                return Err("`--` inside comment".into());
            }
            i += end + 3;
            continue;
        }
        if b[i..].starts_with(b"<![CDATA[") {
            i += 9;
            let Some(end) = memchr::memmem::find(&b[i..], b"]]>") else {
                return Err("unclosed CDATA".into());
            };
            i += end + 3;
            continue;
        }
        if b[i..].starts_with(b"<?") {
            i += 2;
            let st = i;
            while i < b.len() {
                let ch = text[i..].chars().next().unwrap();
                if is_xml_ws(ch) || b[i..].starts_with(b"?>") {
                    break;
                }
                i += ch.len_utf8();
            }
            let target = &text[st..i];
            if !is_valid_ncname(target) || target.eq_ignore_ascii_case("xml") {
                return Err(format!("invalid PI target `{target}`"));
            }
            let Some(end) = memchr::memmem::find(&b[i..], b"?>") else {
                return Err("unclosed PI".into());
            };
            i += end + 2;
            continue;
        }
        if b[i..].starts_with(b"<!DOCTYPE") {
            i += 9;
            let mut bracket_depth = 0usize;
            while i < b.len() {
                if b[i..].starts_with(b"<!--") {
                    i += 4;
                    let Some(end) = memchr::memmem::find(&b[i..], b"-->") else {
                        return Err("unclosed comment in DOCTYPE".into());
                    };
                    i += end + 3;
                    continue;
                }
                if b[i..].starts_with(b"<?") {
                    i += 2;
                    let st = i;
                    while i < b.len() {
                        let ch = text[i..].chars().next().unwrap();
                        if is_xml_ws(ch) || b[i..].starts_with(b"?>") {
                            break;
                        }
                        i += ch.len_utf8();
                    }
                    let target = &text[st..i];
                    if !is_valid_ncname(target) || target.eq_ignore_ascii_case("xml") {
                        return Err(format!("invalid PI target `{target}` in DOCTYPE"));
                    }
                    let Some(end) = memchr::memmem::find(&b[i..], b"?>") else {
                        return Err("unclosed PI in DOCTYPE".into());
                    };
                    i += end + 2;
                    continue;
                }
                match b[i] {
                    b'"' | b'\'' => {
                        let q = b[i];
                        i += 1;
                        while i < b.len() && b[i] != q {
                            i += 1;
                        }
                        if i >= b.len() {
                            return Err("unclosed quote in DOCTYPE".into());
                        }
                        i += 1;
                    }
                    b'[' => {
                        bracket_depth += 1;
                        i += 1;
                    }
                    b']' => {
                        bracket_depth = bracket_depth.saturating_sub(1);
                        i += 1;
                    }
                    b'>' if bracket_depth == 0 => {
                        i += 1;
                        break;
                    }
                    _ => {
                        let ch = text[i..].chars().next().unwrap();
                        i += ch.len_utf8();
                    }
                }
            }
            continue;
        }
        if b[i..].starts_with(b"<!") {
            return Err("unsupported markup declaration".into());
        }
        if b[i..].starts_with(b"</") {
            i += 2;
            let st = i;
            while i < b.len() {
                let ch = text[i..].chars().next().unwrap();
                if ch == '\u{FEFF}' {
                    return Err("U+FEFF inside end tag".into());
                }
                if is_xml_ws(ch) || ch == '>' {
                    break;
                }
                i += ch.len_utf8();
            }
            let el_name = &text[st..i];
            if !is_valid_qname(el_name) {
                return Err(format!("invalid end-tag QName `{el_name}`"));
            }
            while i < b.len() {
                let ch = text[i..].chars().next().unwrap();
                if ch == '\u{FEFF}' {
                    return Err("U+FEFF inside end tag".into());
                }
                if !is_xml_ws(ch) {
                    break;
                }
                i += ch.len_utf8();
            }
            if b.get(i) != Some(&b'>') {
                return Err("malformed end tag".into());
            }
            i += 1;
            continue;
        }
        // Start tag: `<QName ...>` or `<QName .../>`
        i += 1;
        let st = i;
        while i < b.len() {
            let ch = text[i..].chars().next().unwrap();
            if ch == '\u{FEFF}' {
                return Err("U+FEFF inside start tag".into());
            }
            if is_xml_ws(ch) || ch == '>' || ch == '/' {
                break;
            }
            i += ch.len_utf8();
        }
        let el_name = &text[st..i];
        if !is_valid_qname(el_name) {
            return Err(format!("invalid element QName `{el_name}`"));
        }
        let mut seen_attrs: Vec<&str> = Vec::new();
        loop {
            let mut had_ws = false;
            while i < b.len() {
                let ch = text[i..].chars().next().unwrap();
                if ch == '\u{FEFF}' {
                    return Err("U+FEFF inside start tag".into());
                }
                if !is_xml_ws(ch) {
                    break;
                }
                had_ws = true;
                i += ch.len_utf8();
            }
            if i >= b.len() {
                return Err("unclosed start tag".into());
            }
            if b[i] == b'>' {
                i += 1;
                break;
            }
            if b[i] == b'/' {
                i += 1;
                if b.get(i) != Some(&b'>') {
                    return Err("malformed empty-element tag".into());
                }
                i += 1;
                break;
            }
            if !had_ws {
                return Err("missing whitespace before attribute".into());
            }
            let ast = i;
            while i < b.len() {
                let ch = text[i..].chars().next().unwrap();
                if ch == '\u{FEFF}' {
                    return Err("U+FEFF inside attribute name".into());
                }
                if is_xml_ws(ch) || matches!(ch, '=' | '>' | '/' | '"' | '\'') {
                    break;
                }
                i += ch.len_utf8();
            }
            let attr_name = &text[ast..i];
            if !is_valid_qname(attr_name) {
                return Err(format!("invalid attribute QName `{attr_name}`"));
            }
            if seen_attrs.contains(&attr_name) {
                return Err(format!("duplicate attribute `{attr_name}`"));
            }
            seen_attrs.push(attr_name);
            while i < b.len() {
                let ch = text[i..].chars().next().unwrap();
                if ch == '\u{FEFF}' {
                    return Err("U+FEFF inside start tag".into());
                }
                if !is_xml_ws(ch) {
                    break;
                }
                i += ch.len_utf8();
            }
            if b.get(i) != Some(&b'=') {
                return Err("expected `=` after attribute name".into());
            }
            i += 1;
            while i < b.len() {
                let ch = text[i..].chars().next().unwrap();
                if ch == '\u{FEFF}' {
                    return Err("U+FEFF inside start tag".into());
                }
                if !is_xml_ws(ch) {
                    break;
                }
                i += ch.len_utf8();
            }
            let Some(&q) = b.get(i) else {
                return Err("unclosed attribute".into());
            };
            if q != b'"' && q != b'\'' {
                return Err("expected quote for attribute value".into());
            }
            i += 1;
            let vst = i;
            while i < b.len() && b[i] != q {
                if b[i] == b'<' {
                    return Err("`<` inside attribute value".into());
                }
                i += 1;
            }
            if i >= b.len() {
                return Err("unclosed attribute value".into());
            }
            let raw_val = &text[vst..i];
            i += 1;
            if attr_name == "xmlns" {
                let uri = unescape_ns_uri(raw_val);
                if uri == "http://www.w3.org/2000/xmlns/"
                    || uri == "http://www.w3.org/XML/1998/namespace"
                {
                    return Err(format!("reserved default namespace URI `{uri}`"));
                }
            } else if let Some(prefix) = attr_name.strip_prefix("xmlns:") {
                let uri = unescape_ns_uri(raw_val);
                if prefix == "xmlns" {
                    return Err("illegal `xmlns:xmlns` declaration".into());
                }
                if uri.is_empty() {
                    return Err(format!("prefix undeclaring `xmlns:{prefix}=\"\"` forbidden in XML 1.0"));
                }
                if uri == "http://www.w3.org/2000/xmlns/" {
                    return Err("reserved xmlns namespace URI".into());
                }
                if (prefix == "xml") != (uri == "http://www.w3.org/XML/1998/namespace") {
                    return Err(format!("invalid xml namespace binding for `{prefix}`"));
                }
            }
        }
    }
    Ok(())
}

fn decode_xml_text(data: &[u8]) -> Result<std::borrow::Cow<'_, str>, String> {
    if data.is_empty() {
        return Err("empty input".into());
    }
    let (bom, text) = if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let body = &data[3..];
        let s = std::str::from_utf8(body).map_err(|e| format!("utf8: {e}"))?;
        if s.starts_with('\u{FEFF}')
            || body.starts_with(&[0xFE, 0xFF])
            || body.starts_with(&[0xFF, 0xFE])
        {
            return Err("double BOM".into());
        }
        (BomKind::Utf8, std::borrow::Cow::Borrowed(s))
    } else if data.starts_with(&[0xFE, 0xFF]) || data.starts_with(&[0xFF, 0xFE]) {
        let be = data[0] == 0xFE;
        let body = &data[2..];
        if body.len() % 2 != 0 {
            return Err("utf16: odd byte length".into());
        }
        let u16s = body.chunks_exact(2).map(|c| {
            if be {
                u16::from_be_bytes([c[0], c[1]])
            } else {
                u16::from_le_bytes([c[0], c[1]])
            }
        });
        let mut out = String::with_capacity(body.len());
        for r in char::decode_utf16(u16s) {
            out.push(r.map_err(|e| format!("utf16: {e}"))?);
        }
        if out.starts_with('\u{FEFF}') {
            return Err("double BOM".into());
        }
        (
            if be { BomKind::Utf16Be } else { BomKind::Utf16Le },
            std::borrow::Cow::Owned(out),
        )
    } else {
        if data.len() >= 2 && (data[0] == 0 || data[1] == 0) {
            return Err("utf16 without BOM".into());
        }
        let s = std::str::from_utf8(data).map_err(|e| format!("utf8: {e}"))?;
        (BomKind::None, std::borrow::Cow::Borrowed(s))
    };
    let decl_end = validate_xml_decl_and_encoding(&text, bom)?;
    validate_strict_xml_tokens(&text, decl_end)?;
    Ok(text)
}

fn count_roxml_dom(node: roxmltree::Node<'_, '_>, elements: &mut u64, chars: &mut u64) {
    *elements += 1;
    let mut seg_len = 0u64;
    let mut nonspace = false;
    for ch in node.children() {
        if ch.is_text() {
            if let Some(t) = ch.text() {
                for c in t.chars() {
                    seg_len += 1;
                    if !scan::py_isspace(c) {
                        nonspace = true;
                    }
                }
            }
        } else if ch.is_element() {
            if nonspace {
                *chars += seg_len;
            }
            seg_len = 0;
            nonspace = false;
            count_roxml_dom(ch, elements, chars);
        }
    }
    if nonspace {
        *chars += seg_len;
    }
}

fn audit_xml_bytes(data: &[u8]) -> FileRes {
    match scan::scan_bytes(data) {
        scan::Verdict::Valid { root, elements, chars } => {
            FileRes { root, elements, chars, error: String::new() }
        }
        scan::Verdict::Defer(reason) => {
            let text = match decode_xml_text(data) {
                Ok(t) => t,
                Err(e) => return FileRes { error: format!("xml-invalid: {reason} ({e})"), ..Default::default() },
            };
            let opts = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
            match roxmltree::Document::parse_with_options(&text, opts) {
                Ok(doc) => {
                    let root_el = doc.root_element();
                    let root = match root_el.tag_name().namespace() {
                        Some(ns) if !ns.is_empty() => format!("{{{ns}}}{}", root_el.tag_name().name()),
                        _ => root_el.tag_name().name().to_string(),
                    };
                    let mut elements = 0u64;
                    let mut chars = 0u64;
                    count_roxml_dom(root_el, &mut elements, &mut chars);
                    FileRes { root, elements, chars, error: String::new() }
                }
                Err(e) => FileRes { error: format!("xml-invalid: {reason} ({e})"), ..Default::default() },
            }
        }
    }
}

fn die(msg: &str) -> ! {
    eprintln!("klaw-audit: {msg}");
    std::process::exit(2);
}

fn cpu_count() -> usize {
    // 파이썬 3.12 os.cpu_count() = sysconf(_SC_NPROCESSORS_ONLN)
    let n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    if n < 1 {
        1
    } else {
        n as usize
    }
}

fn is_file(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}
fn is_dir(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

/// 파이썬 `sorted(p for p in d.rglob("*.xml") if p.is_file())` 기반 XML 경로 수집 (#608).
fn xml_files(dir: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let mut out = Vec::new();
    let mut errs = Vec::new();
    let Ok(root_meta) = std::fs::symlink_metadata(dir) else {
        return (out, errs);
    };
    if root_meta.file_type().is_symlink() {
        match std::fs::metadata(dir) {
            Ok(md) if md.is_dir() => {}
            Ok(_) => {
                errs.push(format!("디렉터리가 아닌 심볼릭 링크: {}", dir.display()));
                return (out, errs);
            }
            Err(e) => {
                errs.push(format!("깨진 심볼릭 링크 {}: {e}", dir.display()));
                return (out, errs);
            }
        }
    } else if !root_meta.is_dir() {
        errs.push(format!("디렉터리가 아닌 경로: {}", dir.display()));
        return (out, errs);
    }

    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = match std::fs::read_dir(&d) {
            Ok(rd) => rd,
            Err(e) => {
                errs.push(format!("디렉터리 읽기 실패 {}: {e}", d.display()));
                continue;
            }
        };
        for ent_res in rd {
            let e = match ent_res {
                Ok(e) => e,
                Err(er) => {
                    errs.push(format!("항목 읽기 실패 {}: {er}", d.display()));
                    continue;
                }
            };
            let name = e.file_name();
            if name.to_str().is_none() {
                errs.push(format!("UTF-8 이 아닌 파일명: {}", e.path().display()));
                continue;
            }
            let p = e.path();
            let ft = match e.file_type() {
                Ok(ft) => ft,
                Err(er) => {
                    errs.push(format!("파일 유형 조회 실패 {}: {er}", p.display()));
                    continue;
                }
            };
            if ft.is_dir() {
                stack.push(p);
            } else if name.as_bytes().ends_with(b".xml") {
                out.push(p);
            } else if ft.is_symlink() && std::fs::metadata(&p).is_err() {
                errs.push(format!("깨진 심볼릭 링크: {}", p.display()));
            }
        }
    }
    out.sort_by(|a, b| {
        let ka: Vec<&[u8]> = a.as_os_str().as_bytes().split(|&c| c == b'/').collect();
        let kb: Vec<&[u8]> = b.as_os_str().as_bytes().split(|&c| c == b'/').collect();
        ka.cmp(&kb)
    });
    (out, errs)
}

/// JSONL 레코드 수 집계 및 형식 검증(빈 줄·비UTF-8·비JSON 객체·비일반 파일 거부) (#608).
fn audit_jsonl_records(p: &Path, required: bool) -> Result<u64, String> {
    match std::fs::symlink_metadata(p) {
        Err(_) => {
            if required {
                return Err(format!("필수 파일 없음: {}", file_name(p)));
            }
            return Ok(0);
        }
        Ok(_) => {
            if !is_file(p) {
                return Err(format!("일반 파일이 아님: {}", file_name(p)));
            }
        }
    }
    let f = std::fs::File::open(p).map_err(|e| format!("열기 실패 {}: {e}", file_name(p)))?;
    let mut r = BufReader::with_capacity(1 << 20, f);
    let mut n = 0u64;
    let mut line_no = 0u64;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read_n = r
            .read_until(b'\n', &mut buf)
            .map_err(|e| format!("읽기 실패 {}: {e}", file_name(p)))?;
        if read_n == 0 {
            break;
        }
        let stripped = buf.strip_suffix(b"\n").unwrap_or(&buf);
        let stripped = stripped.strip_suffix(b"\r").unwrap_or(stripped);
        if stripped.is_empty() {
            line_no += 1;
            return Err(format!("{} {line_no}행 빈 줄", file_name(p)));
        }
        for seg in stripped.split(|&b| b == b'\r') {
            line_no += 1;
            let s = std::str::from_utf8(seg)
                .map_err(|e| format!("{} {line_no}행 UTF-8 오류: {e}", file_name(p)))?;
            if s.trim().is_empty() {
                return Err(format!("{} {line_no}행 빈 줄", file_name(p)));
            }
            if !json::is_valid_json_object_line(s) {
                return Err(format!("{} {line_no}행 유효하지 않은 JSON 객체", file_name(p)));
            }
            n += 1;
        }
    }
    if required && n == 0 {
        return Err(format!("필수 파일 레코드 0건: {}", file_name(p)));
    }
    Ok(n)
}

/// 파일들에 미리 읽기(posix_fadvise WILLNEED)를 건다. 결과에는 영향이 없다(커널 페이지 캐시만 채움).
fn advise(paths: &[&Path]) {
    use std::os::unix::io::AsRawFd;
    for p in paths {
        if let Ok(f) = std::fs::File::open(p) {
            unsafe {
                libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_WILLNEED);
            }
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 파일 스캔 집계.
fn summarize(paths: &[PathBuf], res: &[FileRes]) -> J {
    let mut roots: BTreeMap<String, u64> = BTreeMap::new();
    let (mut valid, mut invalid, mut elements, mut chars) = (0u64, 0u64, 0u64, 0u64);
    let mut errors = Vec::new();
    for (p, r) in paths.iter().zip(res) {
        elements += r.elements;
        chars += r.chars;
        if !r.error.is_empty() {
            invalid += 1;
            if errors.len() < 20 {
                errors.push(J::obj(vec![
                    ("file", J::Str(file_name(p))),
                    ("error", J::Str(r.error.clone())),
                ]));
            }
        } else {
            valid += 1;
            *roots.entry(r.root.clone()).or_insert(0) += 1;
        }
    }
    J::obj(vec![
        ("files", J::Int(paths.len() as i64)),
        ("xml_valid", J::Int(valid as i64)),
        ("xml_invalid", J::Int(invalid as i64)),
        (
            "root_tags",
            J::Obj(roots.into_iter().map(|(k, v)| (k, J::Int(v as i64))).collect()),
        ),
        ("elements", J::Int(elements as i64)),
        ("text_characters", J::Int(chars as i64)),
        ("error_examples", J::Arr(errors)),
    ])
}

fn cmd_scan(files: &[String]) -> i32 {
    if files.is_empty() {
        eprintln!("klaw-audit: scan 대상 파일 인자가 필요합니다");
        return 2;
    }
    let out = std::io::stdout();
    let mut out = out.lock();
    let mut exit_code = 0;
    for f in files {
        let p = Path::new(f);
        if !is_file(p) {
            exit_code = 1;
            let msg = match std::fs::metadata(p) {
                Ok(md) if md.is_dir() => "io: Is a directory".to_string(),
                Ok(_) => "io: not a regular file".to_string(),
                Err(e) => format!("io: {e}"),
            };
            let line = J::obj(vec![("file", J::Str(f.clone())), ("defer", J::Str(msg))]);
            writeln!(out, "{}", line.compact()).unwrap();
            continue;
        }
        let line = match std::fs::read(p) {
            Err(e) => {
                exit_code = 1;
                J::obj(vec![("file", J::Str(f.clone())), ("defer", J::Str(format!("io: {e}")))])
            }
            Ok(data) => match scan::scan_bytes(&data) {
                scan::Verdict::Valid { root, elements, chars } => J::obj(vec![
                    ("file", J::Str(f.clone())),
                    ("root", J::Str(root)),
                    ("elements", J::Int(elements as i64)),
                    ("chars", J::Int(chars as i64)),
                ]),
                scan::Verdict::Defer(why) => {
                    J::obj(vec![("file", J::Str(f.clone())), ("defer", J::Str(why.to_string()))])
                }
            },
        };
        writeln!(out, "{}", line.compact()).unwrap();
    }
    exit_code
}

fn run_snapshot_audit(
    snapshot: &Path,
    out: &Path,
    max_workers: usize,
    scope: &[String],
    prefetch: usize,
) -> Result<i32, (i32, String)> {
    for marker in ["catalog.jsonl", "manifest.jsonl", "unavailable.jsonl", "body", "list"] {
        if std::fs::symlink_metadata(snapshot.join(marker)).is_ok() {
            return Err((
                1,
                format!(
                    "스냅샷 루트가 아닌 카테고리 디렉터리가 지정되었습니다 ({marker} 존재): {}",
                    snapshot.display()
                ),
            ));
        }
    }

    let mut categories: Vec<(String, PathBuf)> = Vec::new();
    let mut structural_errors: Vec<String> = Vec::new();
    let rd = std::fs::read_dir(snapshot).map_err(|e| (2, format!("{e}")))?;
    for ent_res in rd {
        let e = ent_res.map_err(|er| (2, format!("{er}")))?;
        let os_name = e.file_name();
        let Some(name_str) = os_name.to_str() else {
            return Err((2, format!("UTF-8 이 아닌 카테고리명: {}", e.path().display())));
        };
        if name_str.starts_with('.') {
            continue;
        }
        let p = e.path();
        if let Ok(ft) = e.file_type() {
            if ft.is_symlink() && std::fs::metadata(&p).is_err() {
                structural_errors.push(format!("깨진 카테고리 심볼릭 링크: {name_str}"));
                continue;
            }
        }
        if is_dir(&p) {
            categories.push((name_str.to_string(), p));
        }
    }
    categories.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    let mut lists: Vec<(Vec<PathBuf>, Vec<PathBuf>)> = Vec::with_capacity(categories.len());
    for (cname, cpath) in &categories {
        let (bf, b_errs) = xml_files(&cpath.join("body"));
        let (lf, l_errs) = xml_files(&cpath.join("list"));
        for er in b_errs.into_iter().chain(l_errs) {
            structural_errors.push(format!("{cname}: {er}"));
        }
        lists.push((bf, lf));
    }

    let all: Vec<&Path> = lists
        .iter()
        .flat_map(|(b, l)| b.iter().chain(l.iter()))
        .map(|p| p.as_path())
        .collect();
    let window = if prefetch > 0 { prefetch } else { all.len().max(1) };
    let mut verdicts: Vec<FileRes> = Vec::with_capacity(all.len());
    let chunks: Vec<&[&Path]> = all.chunks(window).collect();
    let mut pending: Option<std::thread::JoinHandle<()>> = None;
    if prefetch > 0 && !chunks.is_empty() {
        advise(chunks[0]);
    }
    for (ci, chunk) in chunks.iter().enumerate() {
        if let Some(h) = pending.take() {
            h.join().unwrap();
        }
        if prefetch > 0 {
            if let Some(next) = chunks.get(ci + 1) {
                let next: Vec<PathBuf> = next.iter().map(|p| p.to_path_buf()).collect();
                pending = Some(std::thread::spawn(move || {
                    let refs: Vec<&Path> = next.iter().map(|p| p.as_path()).collect();
                    advise(&refs);
                }));
            }
        }
        let part: Vec<FileRes> = chunk
            .par_iter()
            .with_min_len(8)
            .map(|p| match std::fs::metadata(p) {
                Ok(md) if !md.is_file() => FileRes {
                    error: "io: not a regular file".into(),
                    ..Default::default()
                },
                Err(e) => FileRes {
                    error: format!("io: {e}"),
                    ..Default::default()
                },
                Ok(_) => match std::fs::read(p) {
                    Err(e) => FileRes {
                        error: format!("io: {e}"),
                        ..Default::default()
                    },
                    Ok(data) => audit_xml_bytes(&data),
                },
            })
            .collect();
        verdicts.extend(part);
    }
    if let Some(h) = pending.take() {
        h.join().unwrap();
    }
    let results = verdicts;
    let deferred = results.iter().filter(|r| !r.error.is_empty()).count();
    eprintln!("[klaw-audit] files={} invalid={}", all.len(), deferred);

    let mut cats: Vec<(String, J)> = Vec::new();
    let mut invalid_total = 0i64;
    let mut off = 0usize;
    for ((name, c), (bf, lf)) in categories.iter().zip(&lists) {
        let body = summarize(bf, &results[off..off + bf.len()]);
        off += bf.len();
        let listing = summarize(lf, &results[off..off + lf.len()]);
        off += lf.len();

        let catalog = match audit_jsonl_records(&c.join("catalog.jsonl"), true) {
            Ok(n) => n,
            Err(e) => {
                structural_errors.push(format!("{name}: {e}"));
                0
            }
        };
        let unavailable = match audit_jsonl_records(&c.join("unavailable.jsonl"), false) {
            Ok(n) => n,
            Err(e) => {
                structural_errors.push(format!("{name}: {e}"));
                0
            }
        };
        let manifest = match audit_jsonl_records(&c.join("manifest.jsonl"), false) {
            Ok(n) => n,
            Err(e) => {
                structural_errors.push(format!("{name}: {e}"));
                0
            }
        };

        let body_diff = catalog as i64 - bf.len() as i64 - unavailable as i64;
        let body_missing = if name == "licbyl" {
            J::Null
        } else {
            if body_diff != 0 {
                structural_errors.push(format!(
                    "{name}: catalog({catalog}) != body({}) + unavailable({unavailable})",
                    bf.len()
                ));
            }
            J::Int(body_diff)
        };
        invalid_total += body.get_int("xml_invalid") + listing.get_int("xml_invalid");
        let mode = if !bf.is_empty() {
            "body"
        } else if !lf.is_empty() {
            "list-only"
        } else {
            structural_errors.push(format!("{name}: XML 파일 없음(no-xml)"));
            "no-xml"
        };
        cats.push((
            name.clone(),
            J::obj(vec![
                ("catalog_records", J::Int(catalog as i64)),
                ("manifest_records", J::Int(manifest as i64)),
                ("unavailable_records", J::Int(unavailable as i64)),
                ("body", body),
                ("list", listing),
                ("body_missing_records", body_missing),
                ("mode", J::Str(mode.to_string())),
            ]),
        ));
    }
    let ncat = cats.len();
    if ncat == 0 {
        structural_errors.push("스냅샷 내 유효한 카테고리 디렉터리가 0개입니다".to_string());
    }
    let snap_str = snapshot
        .to_str()
        .ok_or_else(|| (2, format!("UTF-8 이 아닌 경로: {}", snapshot.display())))?
        .to_string();
    let result = J::obj(vec![
        ("snapshot", J::Str(snap_str)),
        ("jobs", J::Int(max_workers as i64)),
        ("semantic_scope", J::Arr(scope.iter().map(|s| J::Str(s.clone())).collect())),
        ("category_count", J::Int(ncat as i64)),
        ("invalid_xml_files", J::Int(invalid_total)),
        ("categories", J::Obj(cats)),
    ]);

    std::fs::create_dir_all(out).map_err(|e| (2, format!("{e}")))?;
    let output = out.join("source_audit.json");
    let tmp = out.join("source_audit.json.tmp");
    let mut text = result.pretty();
    text.push('\n');
    std::fs::write(&tmp, text.as_bytes()).map_err(|e| (2, format!("{e}")))?;
    std::fs::rename(&tmp, &output).map_err(|e| (2, format!("{e}")))?;

    let stdout = std::io::stdout();
    let mut so = stdout.lock();
    if let J::Obj(cs) = &result.get("categories") {
        for (name, m) in cs {
            let body = m.get("body");
            let listing = m.get("list");
            writeln!(
                so,
                "[source-audit] {}: catalog={}, body XML={}/{}, list XML={}/{}, invalid={}",
                name,
                m.get_int("catalog_records"),
                body.get_int("xml_valid"),
                body.get_int("files"),
                listing.get_int("xml_valid"),
                listing.get_int("files"),
                body.get_int("xml_invalid") + listing.get_int("xml_invalid")
            )
            .unwrap();
            for coll in [body, listing] {
                if let J::Arr(errs) = coll.get("error_examples") {
                    for e in errs {
                        let (J::Str(f), J::Str(er)) = (e.get("file"), e.get("error")) else {
                            unreachable!()
                        };
                        writeln!(so, "[source-audit] XML 오류 {name}/{f}: {er}").unwrap();
                    }
                }
            }
            so.flush().unwrap();
        }
    }
    for se in &structural_errors {
        writeln!(so, "[source-audit] 구조 오류: {se}").unwrap();
    }
    writeln!(
        so,
        "[source-audit] 유형 {ncat}개, 유효하지 않은 XML {invalid_total}개, 구조 오류 {}건",
        structural_errors.len()
    )
    .unwrap();
    so.flush().unwrap();
    drop(so);
    Ok(if invalid_total != 0 || !structural_errors.is_empty() {
        1
    } else {
        0
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|s| s.as_str()) == Some("scan") {
        std::process::exit(cmd_scan(&args[1..]));
    }
    let mut snap: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut jobs: i64 = cpu_count() as i64;
    let mut scope: Vec<String> = Vec::new();
    let mut prefetch: usize = 512;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let (k, inline) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_string(), Some(v.to_string())),
            _ => (a.clone(), None),
        };
        let mut val = || inline.clone().or_else(|| it.next()).unwrap_or_else(|| die(&format!("{k} 값이 없습니다")));
        match k.as_str() {
            "--snap" => snap = Some(PathBuf::from(val())),
            "--out" => out = Some(PathBuf::from(val())),
            "--jobs" => jobs = val().trim().parse().unwrap_or_else(|_| die("--jobs 는 정수")),
            "--semantic-scope" => scope.push(val()),
            "--python" | "--ksem" => { let _ = val(); }
            "--prefetch" => prefetch = val().trim().parse().unwrap_or_else(|_| die("--prefetch 는 정수")),
            _ => die(&format!("알 수 없는 인자: {a}")),
        }
    }
    let snap = snap.unwrap_or_else(|| die("--snap 이 필요합니다"));
    let out = out.unwrap_or_else(|| die("--out 이 필요합니다"));

    let snapshot = match std::fs::canonicalize(&snap) {
        Ok(p) if p.is_dir() => p,
        _ => {
            eprintln!("FileNotFoundError: 스냅샷 디렉터리가 없습니다: {}", snap.display());
            std::process::exit(1);
        }
    };
    if jobs < 1 {
        eprintln!("ValueError: jobs는 1 이상이어야 합니다");
        std::process::exit(1);
    }
    let max_workers = (jobs as usize).min(cpu_count());
    let _ = rayon::ThreadPoolBuilder::new().num_threads(max_workers).build_global();
    match run_snapshot_audit(&snapshot, &out, max_workers, &scope, prefetch) {
        Ok(code) => std::process::exit(code),
        Err((code, msg)) => {
            eprintln!("klaw-audit: {msg}");
            std::process::exit(code);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_accepts_valid_pi_doctype_namespace_and_rejects_broken_xml() {
        // 1) PI + DOCTYPE + namespace 가 있는 적법한 XML 은 Defer 되더라도 표준 파서 폴백으로 Valid 판정되어야 한다 (#497).
        let valid_pi_ns = r#"<?xml version="1.0" encoding="UTF-8"?>
<?xml-stylesheet type="text/xsl" href="law.xsl"?>
<!DOCTYPE 법령>
<ns:법령 xmlns:ns="https://law.go.kr/ns">
  <ns:기본정보><ns:법령명>시험법</ns:법령명></ns:기본정보>
</ns:법령>"#.as_bytes();
        assert!(matches!(scan::scan_bytes(valid_pi_ns), scan::Verdict::Defer(_)));
        let r = audit_xml_bytes(valid_pi_ns);
        assert!(r.error.is_empty(), "유효 XML 이 실패 처리됨: {:?}", r);
        assert_eq!(r.root, "{https://law.go.kr/ns}법령");
        assert_eq!(r.elements, 3);
        assert_eq!(r.chars, 3);

        // 2) 일반 부분집합 XML 과 폴백 집계(elements, chars) 동치 확인
        let simple = "<법령><조문>제1조<!--주석--> 본문</조문></법령>".as_bytes();
        let fast = audit_xml_bytes(simple);
        let with_pi = "<?mso-application progid=\"Word.Document\"?><법령><조문>제1조<!--주석--> 본문</조문></법령>".as_bytes();
        let fb = audit_xml_bytes(with_pi);
        assert!(fast.error.is_empty() && fb.error.is_empty());
        assert_eq!((fast.root, fast.elements, fast.chars), (fb.root, fb.elements, fb.chars));

        // 3) 실제 손상된 XML(닫는 태그 불일치·비허용 C0 제어문자)은 xml-invalid 를 반환해야 한다.
        let broken_tag = "<?pi x?><법령><조문>본문</법령>".as_bytes();
        let r_broken = audit_xml_bytes(broken_tag);
        assert!(r_broken.error.starts_with("xml-invalid:"), "{r_broken:?}");

        let bad_c0 = b"<doc>a\x02b</doc>";
        let r_c0 = audit_xml_bytes(bad_c0);
        assert!(r_c0.error.starts_with("xml-invalid:"), "{r_c0:?}");

        // 4) UTF-16 BOM(LE) + 한글 PI 문서도 재할당 없이 정확히 디코딩·집계되어야 한다.
        let mut utf16_le = vec![0xFFu8, 0xFEu8];
        for u in "<?pi x?><법령><조문>한글 본문</조문></법령>".encode_utf16() {
            utf16_le.extend_from_slice(&u.to_le_bytes());
        }
        let r_u16 = audit_xml_bytes(&utf16_le);
        assert!(r_u16.error.is_empty(), "{r_u16:?}");
        assert_eq!((r_u16.root.as_str(), r_u16.elements, r_u16.chars), ("법령", 2, 5));
    }

    #[test]
    fn rejects_encoding_mismatches_and_strict_xml_1_0_namespace_violations() {
        let mut u16le_utf8_decl = vec![0xFFu8, 0xFEu8];
        for u in "<?xml version=\"1.0\" encoding=\"UTF-8\"?><법령/>".encode_utf16() {
            u16le_utf8_decl.extend_from_slice(&u.to_le_bytes());
        }
        assert!(!audit_xml_bytes(&u16le_utf8_decl).error.is_empty());

        let mut utf8_bom_u16_decl = vec![0xEFu8, 0xBBu8, 0xBFu8];
        utf8_bom_u16_decl.extend_from_slice(b"<?xml version=\"1.0\" encoding=\"UTF-16\"?><a/>");
        assert!(!audit_xml_bytes(&utf8_bom_u16_decl).error.is_empty());

        assert!(!audit_xml_bytes(b"<?xml version=\"1.0\" encoding=\"UTF-16\"?><a/>").error.is_empty());
        assert!(!audit_xml_bytes(b"<?xml version=\"1.0\" encoding=\"euc-kr\"?><a/>").error.is_empty());
        assert!(!audit_xml_bytes("<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><법령/>".as_bytes()).error.is_empty());

        let mut double_bom = vec![0xEFu8, 0xBBu8, 0xBFu8, 0xEFu8, 0xBBu8, 0xBFu8];
        double_bom.extend_from_slice(b"<a/>");
        assert!(!audit_xml_bytes(&double_bom).error.is_empty(), "double BOM");

        for bad in [
            "<?xml version=\"1.0 \"?><a/>",
            "<?xml version=\"1.0\" standalone=\"YES\"?><a/>",
            "<?XML v?><a/>",
            "<a xmlns=\"http://a\" xmlns=\"http://b\"/>",
            "<p:a xmlns:p=\"http://a\"><b xmlns:p=\"\"/></p:a>",
            "<a xmlns:xmlns=\"http://a\"/>",
            "<:a/>",
            "<a :b=\"1\"/>",
            "<\u{FEFF}a/>",
            "<a \u{FEFF}b=\"1\"/>",
        ] {
            let res = audit_xml_bytes(bad.as_bytes());
            assert!(!res.error.is_empty(), "유효하지 않은 XML 이 통과함: {bad} -> {res:?}");
        }
    }

    #[test]
    fn snapshot_audit_and_scan_reject_empty_broken_symlinks_and_corrupt_catalogs() {
        use std::ffi::OsStr;
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!("klaw_audit_608_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let out_dir = base.join("out");

        assert_ne!(cmd_scan(&[]), 0);
        assert_ne!(cmd_scan(&[base.join("missing.xml").to_string_lossy().into_owned()]), 0);
        assert_ne!(cmd_scan(&[base.to_string_lossy().into_owned()]), 0);

        let empty_snap = base.join("empty_snap");
        std::fs::create_dir_all(&empty_snap).unwrap();
        assert_eq!(run_snapshot_audit(&empty_snap, &out_dir, 1, &[], 64), Ok(1));

        let man_only = base.join("man_only");
        std::fs::create_dir_all(man_only.join("law")).unwrap();
        std::fs::write(man_only.join("law/manifest.jsonl"), "{\"id\":\"1\"}\n").unwrap();
        assert_eq!(run_snapshot_audit(&man_only, &out_dir, 1, &[], 64), Ok(1));

        assert!(matches!(run_snapshot_audit(&man_only.join("law"), &out_dir, 1, &[], 64), Err((1, _))));

        let snap = base.join("valid_snap");
        std::fs::create_dir_all(snap.join("law/body")).unwrap();
        std::fs::write(snap.join("law/catalog.jsonl"), "{\"id\":\"1\"}\n").unwrap();
        std::fs::write(snap.join("law/body/1.xml"), "<법령><조문>본문</조문></법령>").unwrap();
        assert_eq!(run_snapshot_audit(&snap, &out_dir, 1, &[], 64), Ok(0));

        symlink(snap.join("law/body/nonexistent.xml"), snap.join("law/body/gone.xml")).unwrap();
        std::fs::write(snap.join("law/catalog.jsonl"), "{\"id\":\"1\"}\n{\"id\":\"2\"}\n").unwrap();
        assert_eq!(run_snapshot_audit(&snap, &out_dir, 1, &[], 64), Ok(1));
        std::fs::remove_file(snap.join("law/body/gone.xml")).unwrap();

        assert_eq!(run_snapshot_audit(&snap, &out_dir, 1, &[], 64), Ok(1));
        std::fs::write(snap.join("law/catalog.jsonl"), "").unwrap();
        assert_eq!(run_snapshot_audit(&snap, &out_dir, 1, &[], 64), Ok(1));

        std::fs::write(snap.join("law/catalog.jsonl"), "{\"id\":\"1\"}\n\n").unwrap();
        assert_eq!(run_snapshot_audit(&snap, &out_dir, 1, &[], 64), Ok(1));
        std::fs::write(snap.join("law/catalog.jsonl"), "not-json\n").unwrap();
        assert_eq!(run_snapshot_audit(&snap, &out_dir, 1, &[], 64), Ok(1));

        // list-only 모드라도 0바이트 catalog.jsonl 은 구조 오류(exit 1)여야 함 (#608)
        let list_empty_cat = base.join("list_empty_cat");
        std::fs::create_dir_all(list_empty_cat.join("licbyl/list")).unwrap();
        std::fs::write(list_empty_cat.join("licbyl/catalog.jsonl"), "").unwrap();
        std::fs::write(
            list_empty_cat.join("licbyl/list/page_0001.xml"),
            "<LawSearch><totalCnt>1</totalCnt></LawSearch>",
        )
        .unwrap();
        assert_eq!(run_snapshot_audit(&list_empty_cat, &out_dir, 1, &[], 64), Ok(1));

        // 깊은 중첩 JSON 객체는 스택 오버플로 없이 깊이 상한(128)에서 거부되어야 함
        let ok_128 = format!("{}\"v\"{}", "{\"a\":".repeat(128), "}".repeat(128));
        assert!(json::is_valid_json_object_line(&ok_128));
        let too_deep = format!("{}\"v\"{}", "{\"a\":".repeat(129), "}".repeat(129));
        assert!(!json::is_valid_json_object_line(&too_deep));

        // body 가 일반 파일인 경우 거부
        let file_body = base.join("file_body_snap");
        std::fs::create_dir_all(file_body.join("law")).unwrap();
        std::fs::write(file_body.join("law/catalog.jsonl"), "{\"id\":\"1\"}\n").unwrap();
        std::fs::write(file_body.join("law/body"), "not-a-dir").unwrap();
        assert_eq!(run_snapshot_audit(&file_body, &out_dir, 1, &[], 64), Ok(1));

        let non_utf8_snap = base.join("non_utf8");
        std::fs::create_dir_all(&non_utf8_snap).unwrap();
        let bad_cat = non_utf8_snap.join(OsStr::from_bytes(b"cat_\x80"));
        if std::fs::create_dir_all(&bad_cat).is_ok() {
            assert!(matches!(run_snapshot_audit(&non_utf8_snap, &out_dir, 1, &[], 64), Err((2, _))));
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}

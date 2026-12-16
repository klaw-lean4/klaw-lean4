//! Elasticsearch nori 사용자 사전 결정적 생성기 (`db/es_userdict.py` Rust 포팅, #147, #366).

use klaw_xml::parse_law_xml;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn normalize_dict_term(term: &str) -> Option<String> {
    let cleaned: String = term
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | 'ㆍ' | '‧' | '・'))
        .collect();
    let len = cleaned.chars().count();
    if !(2..=30).contains(&len) {
        return None;
    }
    let has_hangul = cleaned.chars().any(|c| ('가'..='힣').contains(&c));
    if !has_hangul {
        return None;
    }
    let valid = cleaned
        .chars()
        .all(|c| ('가'..='힣').contains(&c) || c.is_ascii_alphanumeric());
    if valid { Some(cleaned) } else { None }
}

pub fn extract_terms_from_text(text: &str) -> BTreeSet<String> {
    static DEF_RX: OnceLock<Regex> = OnceLock::new();
    static ABBR_RX: OnceLock<Regex> = OnceLock::new();
    let def_rx = DEF_RX.get_or_init(|| {
        Regex::new(r#"["“]([가-힣A-Za-z0-9·ㆍ‧・ ]{2,30})["”](?:이?란|이?라\s*함은)"#).unwrap()
    });
    let abbr_rx = ABBR_RX.get_or_init(|| {
        Regex::new(r#"이하\s*(?:(?:이\s*(?:법|영|규칙|조례|장|절|관|조|항|호|목)|제\d+조(?:의\d+)?(?:\s*제\d+항)?)\s*에서\s*)?["“]([가-힣A-Za-z0-9·ㆍ‧・ ]{2,30})["”](?:이?라\s*한다)"#).unwrap()
    });
    let mut terms = BTreeSet::new();
    for rx in [def_rx, abbr_rx] {
        for c in rx.captures_iter(text) {
            if let Some(t) = normalize_dict_term(&c[1]) {
                terms.insert(t);
            }
        }
    }
    terms
}

pub fn extract_terms_from_catalog(
    catalog_path: &Path,
    allowed_levels: Option<&HashSet<String>>,
) -> BTreeSet<String> {
    let mut terms = BTreeSet::new();
    let Ok(txt) = fs::read_to_string(catalog_path) else {
        return terms;
    };
    for ln in txt.lines() {
        if ln.trim().is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(ln) else { continue };
        let kind = row.get("kind").and_then(Value::as_str).unwrap_or("");
        if let Some(al) = allowed_levels {
            if !al.contains(kind) {
                continue;
            }
        }
        let name = row.get("name").and_then(Value::as_str).unwrap_or("");
        if let Some(t) = normalize_dict_term(name) {
            terms.insert(t);
        }
    }
    terms
}

#[allow(dead_code)]
pub fn extract_terms_from_xml_dir(
    xml_dir: &Path,
    allowed_levels: Option<&HashSet<String>>,
    limit: usize,
) -> BTreeSet<String> {
    extract_terms_from_xml_dir_counted(xml_dir, allowed_levels, limit).0
}

fn extract_terms_from_xml_dir_counted(
    xml_dir: &Path,
    allowed_levels: Option<&HashSet<String>>,
    limit: usize,
) -> (BTreeSet<String>, usize) {
    let mut terms = BTreeSet::new();
    let Ok(rd) = fs::read_dir(xml_dir) else {
        return (terms, 0);
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("xml"))
        .collect();
    files.sort();
    if limit > 0 {
        files.truncate(limit);
    }
    let file_count = files.len();
    for p in files {
        let Ok(parsed) = parse_law_xml(&p.to_string_lossy(), false, None, false) else {
            continue;
        };
        if let Some(al) = allowed_levels {
            if !al.contains(&parsed.kind) {
                continue;
            }
        }
        if let Some(t) = normalize_dict_term(&parsed.name) {
            terms.insert(t);
        }
        for art in &parsed.articles {
            let mut chunks = vec![art.text.as_str()];
            for para in &art.paras {
                chunks.push(para.text.as_str());
                for it in &para.items {
                    chunks.push(it.text.as_str());
                    for sub in &it.subs {
                        chunks.push(sub.text.as_str());
                    }
                }
            }
            terms.extend(extract_terms_from_text(&chunks.join("\n")));
        }
    }
    (terms, file_count)
}

fn write_file_atomic(out: &Path, body: &str) -> std::io::Result<()> {
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let file_name = out
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("userdict.txt");
    let tmp = out.with_file_name(format!(".{file_name}.tmp.{}", std::process::id()));
    if let Err(e) = fs::write(&tmp, body) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, out) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    let mut raw: Option<PathBuf> = None;
    let mut kinds = "law".to_string();
    let mut levels = String::new();
    let mut no_xml = false;
    let mut limit = 0usize;
    let mut out: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--raw" if i + 1 < args.len() => { raw = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--kinds" if i + 1 < args.len() => { kinds = args[i + 1].clone(); i += 2; }
            "--levels" if i + 1 < args.len() => { levels = args[i + 1].clone(); i += 2; }
            "--no-xml" => { no_xml = true; i += 1; }
            "--limit" if i + 1 < args.len() => {
                match args[i + 1].parse::<usize>() {
                    Ok(v) => limit = v,
                    Err(_) => {
                        eprintln!("es-userdict: 잘못된 --limit 값: {}", args[i + 1]);
                        return 2;
                    }
                }
                i += 2;
            }
            "--out" if i + 1 < args.len() => { out = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "-h" | "--help" => {
                eprintln!("usage: klaw-db es-userdict --raw DIR --out FILE [--kinds law] [--levels ...] [--no-xml] [--limit N]");
                return 0;
            }
            other => { eprintln!("es-userdict: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    let (Some(raw), Some(out)) = (raw, out) else {
        eprintln!("--raw 및 --out 필요");
        return 2;
    };
    if !raw.is_dir() {
        eprintln!("es-userdict: --raw 디렉터리가 존재하지 않습니다: {}", raw.display());
        return 2;
    }
    let allowed: Option<HashSet<String>> = {
        let s: HashSet<String> = levels
            .split(',')
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect();
        if s.is_empty() { None } else { Some(s) }
    };
    let mut terms = BTreeSet::new();
    let mut scanned_catalogs = 0usize;
    let mut scanned_xmls = 0usize;
    for k in kinds.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let cat = raw.join(k).join("catalog.jsonl");
        if cat.is_file() {
            scanned_catalogs += 1;
            terms.extend(extract_terms_from_catalog(&cat, allowed.as_ref()));
        }
        if !no_xml {
            let body = raw.join(k).join("body");
            let dir = if body.is_dir() {
                body
            } else if raw.join(k).is_dir() {
                raw.join(k)
            } else {
                raw.clone()
            };
            let (xml_terms, cnt) = extract_terms_from_xml_dir_counted(&dir, allowed.as_ref(), limit);
            scanned_xmls += cnt;
            terms.extend(xml_terms);
        }
    }
    if scanned_catalogs == 0 && scanned_xmls == 0 {
        eprintln!("es-userdict: 읽을 수 있는 catalog.jsonl 또는 XML 파일이 없습니다: {}", raw.display());
        return 2;
    }
    if terms.is_empty() {
        eprintln!("es-userdict: 추출된 용어가 0건이므로 기존 출력 파일을 변경하지 않습니다");
        return 2;
    }
    let body = terms.iter().map(|t| format!("{t}\n")).collect::<String>();
    if let Err(e) = write_file_atomic(&out, &body) {
        eprintln!("es-userdict 쓰기 실패: {e}");
        return 1;
    }
    println!("사용자 사전 생성 완료: {} ({}건)", out.display(), terms.len());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_defined_and_abbreviated_terms() {
        let txt = r#"1. "개인·정보처리자"란 업무를 목적으로... (이하 "처리자"라 한다)"#;
        let terms = extract_terms_from_text(txt);
        assert!(terms.contains("개인정보처리자"));
        assert!(terms.contains("처리자"));
    }

    #[test]
    fn extracts_scoped_abbreviated_terms() {
        let txt = r#"국가기관(이하 이 법에서 "공공기관"이라 한다), 제1항에 따른 자(이하 이 조에서 "사업자"라 한다), 신청한 자(이하 제3조에서 "청구인"이라 한다)"#;
        let terms = extract_terms_from_text(txt);
        assert!(terms.contains("공공기관"));
        assert!(terms.contains("사업자"));
        assert!(terms.contains("청구인"));
    }

    #[test]
    fn run_preserves_existing_out_on_missing_or_empty_raw() {
        let tmp = std::env::temp_dir().join(format!("klaw_es_userdict_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let out = tmp.join("dict.txt");
        fs::write(&out, "기존용어\n").unwrap();

        // 존재하지 않는 --raw
        let rc_missing = run(&[
            "--raw".into(),
            tmp.join("does_not_exist").to_string_lossy().into(),
            "--out".into(),
            out.to_string_lossy().into(),
        ]);
        assert_eq!(rc_missing, 2);
        assert_eq!(fs::read_to_string(&out).unwrap(), "기존용어\n");

        // 비어 있는 --raw
        let empty_raw = tmp.join("empty_raw");
        fs::create_dir_all(&empty_raw).unwrap();
        let rc_empty = run(&[
            "--raw".into(),
            empty_raw.to_string_lossy().into(),
            "--out".into(),
            out.to_string_lossy().into(),
        ]);
        assert_eq!(rc_empty, 2);
        assert_eq!(fs::read_to_string(&out).unwrap(), "기존용어\n");

        // 잘못된 --limit
        let rc_limit = run(&[
            "--raw".into(),
            empty_raw.to_string_lossy().into(),
            "--limit".into(),
            "abc".into(),
            "--out".into(),
            out.to_string_lossy().into(),
        ]);
        assert_eq!(rc_limit, 2);
        assert_eq!(fs::read_to_string(&out).unwrap(), "기존용어\n");

        let _ = fs::remove_dir_all(&tmp);
    }
}

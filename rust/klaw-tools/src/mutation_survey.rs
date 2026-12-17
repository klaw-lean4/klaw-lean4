//! 실제 법령에 결함 하나를 결정적으로 심어 KLawC 검사기의 탐지율을 측정 (`scripts/mutation_survey.py` Rust 포팅, #366).
//!
//! 사용:
//!   klaw-tools mutation-survey --body <snap>/law/body --evidence <out> [--seed 20261211] [--per-kind 5]

use regex::Regex;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub fn replace_once(text: &str, before: &str, after: &str) -> Result<String, String> {
    if before == after {
        return Err("same-value".into());
    }
    let count = text.matches(before).count();
    if count != 1 {
        return Err(format!("occurrence-{count}"));
    }
    Ok(text.replacen(before, after, 1))
}

fn extract_article_header(block: &str) -> Option<(i64, i64)> {
    static YN_RX: OnceLock<Regex> = OnceLock::new();
    static NO_RX: OnceLock<Regex> = OnceLock::new();
    static BR_RX: OnceLock<Regex> = OnceLock::new();
    let yn_rx = YN_RX.get_or_init(|| Regex::new(r"<조문여부>\s*([^<]*?)\s*</조문여부>").unwrap());
    let no_rx = NO_RX.get_or_init(|| Regex::new(r"<조문번호>\s*(\d+)\s*</조문번호>").unwrap());
    let br_rx = BR_RX.get_or_init(|| Regex::new(r"<조문가지번호>\s*(\d+)\s*</조문가지번호>").unwrap());

    if let Some(yn) = yn_rx.captures(block) {
        if yn[1].trim() != "조문" {
            return None;
        }
    }
    let no_str = &no_rx.captures(block)?[1];
    let br_opt = br_rx.captures(block).and_then(|c| c[1].parse::<i64>().ok());
    let (n, b) = if br_opt.is_none() && no_str.len() == 6 {
        let n: i64 = no_str[..4].parse().ok()?;
        let b: i64 = no_str[4..].parse().ok()?;
        (n, b)
    } else {
        let n: i64 = no_str.parse().ok()?;
        (n, br_opt.unwrap_or(0))
    };
    if n > 0 { Some((n, b)) } else { None }
}

fn is_self_citation_prefix(before: &str) -> bool {
    static SELF_RX: OnceLock<Regex> = OnceLock::new();
    let self_rx = SELF_RX
        .get_or_init(|| Regex::new(r#"(?:^|[\s,(·ㆍ“"「\[])이\s*(?:법|영|규칙|조례)$"#).unwrap());
    self_rx.is_match(before.trim_end())
}

fn is_chained_citation_gap(gap: &str) -> bool {
    static CHAIN_GAP_RX: OnceLock<Regex> = OnceLock::new();
    let rx = CHAIN_GAP_RX.get_or_init(|| {
        Regex::new(
            r"^(?:\s*(?:제\d+항|제\d+호(?:의\d+)?|[가-하거-허]목))*(?:\s*(?:및|또는|와|과|이나|나|부터|내지|에서|[~∼,·ㆍ]))+\s*$",
        )
        .unwrap()
    });
    rx.is_match(gap)
}

fn is_external_citation_prefix(before: &str) -> bool {
    static BRACKET_LAW_RX: OnceLock<Regex> = OnceLock::new();
    static BARE_LEVEL_RX: OnceLock<Regex> = OnceLock::new();
    static NAMED_LAW_RX: OnceLock<Regex> = OnceLock::new();
    let bracket_law_rx = BRACKET_LAW_RX.get_or_init(|| {
        Regex::new(r"」\s*(?:시행령|시행규칙|규칙|조례)?$").unwrap()
    });
    let bare_level_rx = BARE_LEVEL_RX.get_or_init(|| {
        Regex::new(r#"(?:^|[\s,(·ㆍ“"「\[])(?:같은\s*법|동법|법|영|시행령|시행규칙|규칙|조례)$"#).unwrap()
    });
    let named_law_rx = NAMED_LAW_RX.get_or_init(|| {
        Regex::new(r"[가-힣]+(?:법률|법|시행령|시행규칙|규칙|조례|헌법|규정|기준|고시|훈령|예규)$").unwrap()
    });

    let trimmed = before.trim_end();
    if trimmed.is_empty() || is_self_citation_prefix(trimmed) {
        return false;
    }
    bracket_law_rx.is_match(trimmed)
        || bare_level_rx.is_match(trimmed)
        || named_law_rx.is_match(trimmed)
}

/// 본문 태그(`<조문내용>`, `<항내용>`, `<호내용>`, `<목내용>`) 내부의 순수 자기 법령 인용 후보를
/// `(block 내 시작 바이트, block 내 끝 바이트, 조번호, 가지번호, 토큰)` 목록으로 반환한다.
fn self_citations_in_block(block: &str) -> Vec<(usize, usize, i64, i64, String)> {
    static BODY_TAG_RX: OnceLock<Regex> = OnceLock::new();
    static LEAD_HEADING_RX: OnceLock<Regex> = OnceLock::new();
    static NOTE_RX: OnceLock<Regex> = OnceLock::new();
    static CITE_RX: OnceLock<Regex> = OnceLock::new();
    let body_tag_rx = BODY_TAG_RX.get_or_init(|| {
        Regex::new(
            r"(?s)<조문내용(?:\s[^>]*)?>.*?</조문내용>|<항내용(?:\s[^>]*)?>.*?</항내용>|<호내용(?:\s[^>]*)?>.*?</호내용>|<목내용(?:\s[^>]*)?>.*?</목내용>",
        )
        .unwrap()
    });
    let lead_heading_rx = LEAD_HEADING_RX
        .get_or_init(|| Regex::new(r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?").unwrap());
    let note_rx = NOTE_RX.get_or_init(|| {
        Regex::new(
            r"<(?:개정|신설|전문개정|제목개정|타법개정|삭제|시행일)[^>]*>|\[(?:전문개정|본조신설|제목개정|타법개정|개정|신설|삭제)[^\]]*\]",
        )
        .unwrap()
    });
    let cite_rx = CITE_RX.get_or_init(|| Regex::new(r"제(\d+)조(?:의(\d+))?").unwrap());

    let mut out = Vec::new();
    for m in body_tag_rx.find_iter(block) {
        let tag_str = m.as_str();
        let is_jo_body = tag_str.starts_with("<조문내용");
        let Some(open_end) = tag_str.find('>') else { continue };
        let Some(close_start) = tag_str.rfind("</") else { continue };
        if open_end + 1 >= close_start {
            continue;
        }
        let mut inner_start = m.start() + open_end + 1;
        let mut inner_end = m.start() + close_start;
        let raw_inner = &block[inner_start..inner_end];
        if let Some(rest) = raw_inner.strip_prefix("<![CDATA[") {
            if rest.ends_with("]]>") {
                inner_start += 9;
                inner_end -= 3;
            }
        }
        let inner = &block[inner_start..inner_end];
        let heading_skip = if is_jo_body {
            lead_heading_rx.find(inner).map(|h| h.end()).unwrap_or(0)
        } else {
            0
        };
        let excluded: Vec<(usize, usize)> = note_rx
            .find_iter(inner)
            .map(|nm| (nm.start(), nm.end()))
            .collect();

        let mut prev_cite_end: Option<usize> = None;
        let mut prev_was_external = false;
        for cap in cite_rx.captures_iter(inner) {
            let Some(full) = cap.get(0) else { continue };
            if full.start() < heading_skip {
                continue;
            }
            if excluded
                .iter()
                .any(|&(s, e)| full.start() >= s && full.end() <= e)
            {
                continue;
            }
            let before = &inner[heading_skip..full.start()];
            let is_ext = if is_self_citation_prefix(before) {
                false
            } else if is_external_citation_prefix(before) {
                true
            } else if let Some(pe) = prev_cite_end {
                prev_was_external && is_chained_citation_gap(&inner[pe..full.start()])
            } else {
                false
            };
            prev_cite_end = Some(full.end());
            prev_was_external = is_ext;
            if is_ext {
                continue;
            }
            let rn: i64 = cap[1].parse().unwrap_or(0);
            let rb: i64 = cap.get(2).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
            if rn > 0 {
                out.push((
                    inner_start + full.start(),
                    inner_start + full.end(),
                    rn,
                    rb,
                    full.as_str().to_string(),
                ));
            }
        }
    }
    out
}

pub fn delete_article(text: &str, number: i64, branch: i64) -> Result<(String, String), String> {
    static ART_RX: OnceLock<Regex> = OnceLock::new();
    let art_rx = ART_RX.get_or_init(|| Regex::new(r"(?s)<조문단위(?:\s[^>]*)?>.*?</조문단위>").unwrap());

    let mut hits = Vec::new();
    for m in art_rx.find_iter(text) {
        if let Some((n, b)) = extract_article_header(m.as_str()) {
            if n == number && b == branch {
                hits.push(m);
            }
        }
    }
    if hits.len() != 1 {
        return Err(format!("article-occurrence-{}", hits.len()));
    }
    let m = hits[0];
    let mut out = String::with_capacity(text.len() - m.as_str().len());
    out.push_str(&text[..m.start()]);
    out.push_str(&text[m.end()..]);
    Ok((out, m.as_str().to_string()))
}

pub fn find_referenced_article(text: &str) -> Option<(i64, i64, String)> {
    static ART_RX: OnceLock<Regex> = OnceLock::new();
    let art_rx = ART_RX.get_or_init(|| Regex::new(r"(?s)<조문단위(?:\s[^>]*)?>.*?</조문단위>").unwrap());

    let mut blocks: Vec<(i64, i64, &str)> = Vec::new();
    let mut existing = std::collections::HashSet::new();
    for m in art_rx.find_iter(text) {
        let s = m.as_str();
        let Some((n, b)) = extract_article_header(s) else { continue };
        existing.insert((n, b));
        blocks.push((n, b, s));
    }
    for (self_n, self_b, body) in &blocks {
        for (_, _, rn, rb, tok) in self_citations_in_block(body) {
            if (rn, rb) != (*self_n, *self_b) && existing.contains(&(rn, rb)) {
                return Some((rn, rb, tok));
            }
        }
    }
    None
}

pub fn replace_reference(
    text: &str,
    target_no: i64,
    target_br: i64,
    cite_token: &str,
    replacement: &str,
) -> Result<String, String> {
    if cite_token == replacement {
        return Err("same-value".into());
    }
    static ART_RX: OnceLock<Regex> = OnceLock::new();
    let art_rx = ART_RX.get_or_init(|| Regex::new(r"(?s)<조문단위(?:\s[^>]*)?>.*?</조문단위>").unwrap());

    for m in art_rx.find_iter(text) {
        let s = m.as_str();
        let Some((n, b)) = extract_article_header(s) else { continue };
        if n == target_no && b == target_br {
            continue;
        }
        for (cs, ce, rn, rb, tok) in self_citations_in_block(s) {
            if rn == target_no && rb == target_br && tok == cite_token {
                let start = m.start() + cs;
                let end = m.start() + ce;
                let mut out = String::with_capacity(text.len() - (end - start) + replacement.len());
                out.push_str(&text[..start]);
                out.push_str(replacement);
                out.push_str(&text[end..]);
                return Ok(out);
            }
        }
    }
    Err("reference-not-found".into())
}

fn seed_key(seed: u64, name: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325 ^ seed;
    for b in name.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58476d1ce4e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d049bb133111eb);
    h ^ (h >> 31)
}

fn order_by_seed(xmls: &mut [PathBuf], seed: u64) {
    xmls.sort();
    xmls.sort_by_key(|p| {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        seed_key(seed, name)
    });
}

fn find_klaw_build() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let sib = exe.with_file_name("klaw-build");
        if sib.is_file() {
            return sib;
        }
    }
    PathBuf::from("rust/target/release/klaw-build")
}

fn count_lines(p: &Path) -> usize {
    fs::read_to_string(p)
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

pub fn run(args: &[String]) -> i32 {
    let mut body_dir: Option<PathBuf> = None;
    let mut evidence_dir: Option<PathBuf> = None;
    let mut seed: u64 = 20261211;
    let mut per_kind: usize = 5;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--body" if i + 1 < args.len() => { body_dir = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--evidence" if i + 1 < args.len() => { evidence_dir = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--seed" if i + 1 < args.len() => {
                match args[i + 1].parse::<u64>() {
                    Ok(v) => seed = v,
                    Err(_) => {
                        eprintln!("mutation-survey: 잘못된 --seed 값: {}", args[i + 1]);
                        return 2;
                    }
                }
                i += 2;
            }
            "--per-kind" if i + 1 < args.len() => {
                match args[i + 1].parse::<usize>() {
                    Ok(v) if v >= 1 => per_kind = v,
                    _ => {
                        eprintln!("mutation-survey: --per-kind 는 1 이상의 정수여야 합니다: {}", args[i + 1]);
                        return 2;
                    }
                }
                i += 2;
            }
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools mutation-survey --body <xml-dir> --evidence <out-dir> [--seed 20261211] [--per-kind 5]");
                return 0;
            }
            other => { eprintln!("mutation-survey: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    let (Some(body_dir), Some(evidence_dir)) = (body_dir, evidence_dir) else {
        eprintln!("--body 및 --evidence 가 필요합니다");
        return 2;
    };
    if !body_dir.is_dir() {
        eprintln!("mutation-survey: --body 디렉터리가 존재하지 않습니다: {}", body_dir.display());
        return 2;
    }
    let klaw_build = find_klaw_build();
    if !klaw_build.is_file() {
        eprintln!("mutation-survey: klaw-build 바이너리를 찾을 수 없습니다: {}", klaw_build.display());
        return 2;
    }
    let rd = match fs::read_dir(&body_dir) {
        Ok(rd) => rd,
        Err(e) => {
            eprintln!("mutation-survey: --body 읽기 실패: {e}");
            return 2;
        }
    };
    let mut xmls: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("xml"))
        .collect();
    if xmls.is_empty() {
        eprintln!("mutation-survey: --body 에 XML 파일이 없습니다: {}", body_dir.display());
        return 2;
    }
    if let Err(e) = fs::create_dir_all(&evidence_dir) {
        eprintln!("{e}");
        return 1;
    }
    order_by_seed(&mut xmls, seed);

    let mut by_kind: BTreeMap<&'static str, (usize, usize)> = BTreeMap::from([
        ("delete_referenced_article", (0, 0)),
        ("rewrite_reference_number", (0, 0)),
    ]);
    let mut records = Vec::new();
    let mut build_failures = 0usize;
    let tmp_root = evidence_dir.join("_work");
    let _ = fs::create_dir_all(&tmp_root);

    for (idx, p) in xmls.iter().enumerate() {
        let del_done = by_kind["delete_referenced_article"].0 >= per_kind;
        let rew_done = by_kind["rewrite_reference_number"].0 >= per_kind;
        if del_done && rew_done {
            break;
        }
        let Ok(raw) = fs::read_to_string(p) else { continue };
        let Some((target_no, target_br, cite_token)) = find_referenced_article(&raw) else { continue };

        let mut variants: Vec<(&'static str, String)> = Vec::new();
        if !del_done {
            if let Ok((mutated, _)) = delete_article(&raw, target_no, target_br) {
                variants.push(("delete_referenced_article", mutated));
            }
        }
        if !rew_done {
            if let Ok(mutated) = replace_reference(&raw, target_no, target_br, &cite_token, "제99999조") {
                variants.push(("rewrite_reference_number", mutated));
            }
        }
        if variants.is_empty() {
            continue;
        }

        let case_dir = tmp_root.join(format!("case_{idx}"));
        let base_in = case_dir.join("base_in");
        let base_out = case_dir.join("base_out");
        let _ = fs::create_dir_all(&base_in);
        let fname = p.file_name().unwrap();
        let _ = fs::write(base_in.join(fname), &raw);
        let b_status = Command::new(&klaw_build)
            .args(["all", "--raw", &base_in.to_string_lossy(), "--out", &base_out.to_string_lossy(), "--no-sem"])
            .status();
        if !matches!(b_status, Ok(s) if s.success()) {
            build_failures += 1;
            eprintln!("mutation-survey: base klaw-build 실패 ({}): {:?}", fname.to_string_lossy(), b_status);
            continue;
        }
        let bf = count_lines(&base_out.join("faults.jsonl"));

        for (kind, mutated) in variants {
            let mut_in = case_dir.join(format!("mut_in_{kind}"));
            let mut_out = case_dir.join(format!("mut_out_{kind}"));
            let _ = fs::create_dir_all(&mut_in);
            let _ = fs::write(mut_in.join(fname), &mutated);
            let m_status = Command::new(&klaw_build)
                .args(["all", "--raw", &mut_in.to_string_lossy(), "--out", &mut_out.to_string_lossy(), "--no-sem"])
                .status();
            if !matches!(m_status, Ok(s) if s.success()) {
                build_failures += 1;
                eprintln!("mutation-survey: mut({kind}) klaw-build 실패 ({}): {:?}", fname.to_string_lossy(), m_status);
                continue;
            }
            let mf = count_lines(&mut_out.join("faults.jsonl"));
            let hit = mf > bf;
            let entry = by_kind.entry(kind).or_insert((0, 0));
            entry.0 += 1;
            if hit {
                entry.1 += 1;
            }
            records.push(json!({
                "kind": kind,
                "file": fname.to_string_lossy(),
                "article_no": target_no,
                "article_branch": target_br,
                "base_faults": bf,
                "mut_faults": mf,
                "detected": hit,
            }));
        }
    }
    let _ = fs::remove_dir_all(&tmp_root);
    let valid: usize = by_kind.values().map(|(v, _)| *v).sum();
    let detected: usize = by_kind.values().map(|(_, d)| *d).sum();
    let by_kind_json: BTreeMap<&str, serde_json::Value> = by_kind
        .iter()
        .map(|(&k, &(v, d))| (k, json!({"valid": v, "detected": d})))
        .collect();
    let summary = json!({
        "seed": seed,
        "valid": valid,
        "detected": detected,
        "build_failures": build_failures,
        "by_kind": by_kind_json,
        "records": records,
    });
    if let Err(e) = fs::write(
        evidence_dir.join("summary.json"),
        serde_json::to_string_pretty(&summary).unwrap_or_default() + "\n",
    ) {
        eprintln!("mutation-survey: summary.json 쓰기 실패: {e}");
        return 1;
    }
    println!("[mutation-survey] valid={valid} detected={detected} build_failures={build_failures} -> {}/summary.json", evidence_dir.display());
    if valid == 0 {
        eprintln!("mutation-survey: 유효 표본이 0건입니다 (build_failures={build_failures})");
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_article_removes_exact_article() {
        let xml = "<법령><조문단위><조문번호>1</조문번호>가</조문단위><조문단위><조문번호>2</조문번호>나</조문단위></법령>";
        let (out, removed) = delete_article(xml, 1, 0).unwrap();
        assert!(removed.contains("<조문번호>1</조문번호>"));
        assert!(!out.contains("<조문번호>1</조문번호>"));
        assert!(out.contains("<조문번호>2</조문번호>"));
    }

    #[test]
    fn replace_once_rejects_ambiguous() {
        assert_eq!(replace_once("a b c", "b", "x").unwrap(), "a x c");
        assert!(replace_once("a b b", "b", "x").is_err());
        assert!(replace_once("a b", "b", "b").is_err());
    }

    #[test]
    fn find_referenced_article_ignores_self_heading_and_picks_cross_ref() {
        let no_cross = "<법령><조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 목적이다.</조문내용></조문단위><조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위></법령>";
        assert_eq!(find_referenced_article(no_cross), None);

        let with_cross = "<법령><조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 목적이다.</조문내용></조문단위><조문단위><조문번호>2</조문번호><조문내용>제2조(적용) 제3조의2에 따른다.</조문내용></조문단위><조문단위><조문번호>3</조문번호><조문가지번호>2</조문가지번호><조문내용>제3조의2(특례) 특례.</조문내용></조문단위></법령>";
        assert_eq!(
            find_referenced_article(with_cross),
            Some((3, 2, "제3조의2".to_string()))
        );
    }

    #[test]
    fn replace_reference_rewrites_citing_article_without_touching_target_or_branch() {
        let xml = "<법령><조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 제2조의2 및 제2조에 따른다.</조문내용></조문단위><조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위><조문단위><조문번호>2</조문번호><조문가지번호>2</조문가지번호><조문내용>제2조의2(특례) 특례.</조문내용></조문단위></법령>";
        let mutated = replace_reference(xml, 2, 0, "제2조", "제99999조").unwrap();
        assert!(mutated.contains("제1조(목적) 제2조의2 및 제99999조에 따른다."));
        assert!(mutated.contains("제2조(정의) 정의이다."));
        assert!(replace_reference(xml, 2, 0, "제2조", "제2조").is_err());
        assert!(replace_reference(xml, 99, 0, "제99조", "제99999조").is_err());
    }

    #[test]
    fn order_by_seed_is_deterministic_and_seed_sensitive() {
        let base: Vec<PathBuf> = (0..10).map(|i| PathBuf::from(format!("law_{i:02}.xml"))).collect();
        let mut a = base.clone();
        let mut b = base.clone();
        let mut c = base;
        order_by_seed(&mut a, 20261211);
        order_by_seed(&mut b, 20261211);
        order_by_seed(&mut c, 20261212);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn skips_non_article_preamble_and_handles_reordered_branch_and_six_digit_code() {
        let xml = concat!(
            "<법령>",
            "<조문단위><조문번호>1</조문번호><조문여부>전문</조문여부><조문내용>제1장 총칙</조문내용></조문단위>",
            "<조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문내용>제1조(목적) 제3조의2에 따른다.</조문내용></조문단위>",
            "<조문단위><조문번호>3</조문번호><조문여부>조문</조문여부><조문제목>특례</조문제목><조문가지번호>2</조문가지번호><조문내용>제3조의2(특례) 특례.</조문내용></조문단위>",
            "</법령>"
        );
        assert_eq!(
            find_referenced_article(xml),
            Some((3, 2, "제3조의2".to_string()))
        );
        let (deleted_1, _) = delete_article(xml, 1, 0).unwrap();
        assert!(deleted_1.contains("<조문여부>전문</조문여부>"));
        assert!(!deleted_1.contains("제1조(목적)"));
        let (deleted_3_2, _) = delete_article(xml, 3, 2).unwrap();
        assert!(!deleted_3_2.contains("제3조의2(특례)"));

        // 자치법규 6자리 조문번호 (000302 -> 제3조의2)
        let ord = concat!(
            "<자치법규>",
            "<조문단위><조문번호>000100</조문번호><조문여부>조문</조문여부><조문내용>제1조(목적) 제3조의2를 준용한다.</조문내용></조문단위>",
            "<조문단위><조문번호>000302</조문번호><조문여부>조문</조문여부><조문내용>제3조의2(준용) 준용.</조문내용></조문단위>",
            "</자치법규>"
        );
        assert_eq!(
            find_referenced_article(ord),
            Some((3, 2, "제3조의2".to_string()))
        );
        assert!(delete_article(ord, 3, 2).is_ok());
    }

    #[test]
    fn ignores_external_citations_and_amendment_notes_but_allows_self_prefix() {
        let external_only = concat!(
            "<법령>",
            "<조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문제목>제2조 특례</조문제목>",
            "<조문내용>제1조(목적) 「민법」 제2조, 법 제2조, 영 제2조, 민법 제2조에 따른다. <개정 2024.1.1. 제2조></조문내용></조문단위>",
            "<조문단위><조문번호>2</조문번호><조문여부>조문</조문여부><조문내용>제2조(정의) 정의다.</조문내용></조문단위>",
            "</법령>"
        );
        assert_eq!(find_referenced_article(external_only), None);
        assert!(replace_reference(external_only, 2, 0, "제2조", "제99999조").is_err());

        let with_self_prefix = concat!(
            "<법령>",
            "<조문단위><조문번호>1</조문번호><조문여부>조문</조문여부>",
            "<조문내용>제1조(목적) 「민법」 제2조 및 이 법 제2조에 따른다.</조문내용></조문단위>",
            "<조문단위><조문번호>2</조문번호><조문여부>조문</조문여부><조문내용>제2조(정의) 정의다.</조문내용></조문단위>",
            "</법령>"
        );
        assert_eq!(
            find_referenced_article(with_self_prefix),
            Some((2, 0, "제2조".to_string()))
        );
        let mutated = replace_reference(with_self_prefix, 2, 0, "제2조", "제99999조").unwrap();
        assert!(mutated.contains("「민법」 제2조 및 이 법 제99999조에 따른다."));

        // 타법 인용 연쇄(`및`, `또는`, `부터 ~ 까지`) 뒤쪽 조문을 자기 인용으로 오인하면 안 된다 (#708)
        let chained_external = concat!(
            "<법령>",
            "<조문단위><조문번호>1</조문번호><조문여부>조문</조문여부>",
            "<조문내용>제1조(목적) 「민법」 제2조 및 제3조, 같은 법 제2조제1항부터 제3조까지 또는 「상법」 제2조 또는 제3조에 따른다.</조문내용></조문단위>",
            "<조문단위><조문번호>2</조문번호><조문여부>조문</조문여부><조문내용>제2조(정의) 정의다.</조문내용></조문단위>",
            "<조문단위><조문번호>3</조문번호><조문여부>조문</조문여부><조문내용>제3조(적용) 적용이다.</조문내용></조문단위>",
            "</법령>"
        );
        assert_eq!(find_referenced_article(chained_external), None);

        let chained_then_self = concat!(
            "<법령>",
            "<조문단위><조문번호>1</조문번호><조문여부>조문</조문여부>",
            "<조문내용>제1조(목적) 「민법」 제2조 및 이 법 제3조에 따른다.</조문내용></조문단위>",
            "<조문단위><조문번호>2</조문번호><조문여부>조문</조문여부><조문내용>제2조(정의) 정의다.</조문내용></조문단위>",
            "<조문단위><조문번호>3</조문번호><조문여부>조문</조문여부><조문내용>제3조(적용) 적용이다.</조문내용></조문단위>",
            "</법령>"
        );
        assert_eq!(
            find_referenced_article(chained_then_self),
            Some((3, 0, "제3조".to_string()))
        );
    }

    #[test]
    fn cli_rejects_missing_body_dir_and_bad_numeric_args() {
        let tmp = std::env::temp_dir().join(format!("klaw_mut_survey_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let ev = tmp.join("ev");

        assert_eq!(
            run(&[
                "--body".into(),
                tmp.join("missing").to_string_lossy().into(),
                "--evidence".into(),
                ev.to_string_lossy().into(),
            ]),
            2
        );
        assert_eq!(
            run(&[
                "--body".into(),
                tmp.to_string_lossy().into(),
                "--evidence".into(),
                ev.to_string_lossy().into(),
                "--per-kind".into(),
                "0".into(),
            ]),
            2
        );
        assert_eq!(
            run(&[
                "--body".into(),
                tmp.to_string_lossy().into(),
                "--evidence".into(),
                ev.to_string_lossy().into(),
                "--seed".into(),
                "notanumber".into(),
            ]),
            2
        );
        // 빈 --body 디렉터리(XML 0개)도 exit 2
        assert_eq!(
            run(&[
                "--body".into(),
                tmp.to_string_lossy().into(),
                "--evidence".into(),
                ev.to_string_lossy().into(),
            ]),
            2
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}

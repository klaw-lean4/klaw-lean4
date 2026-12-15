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

pub fn delete_article(text: &str, number: i64, branch: i64) -> Result<(String, String), String> {
    static ART_RX: OnceLock<Regex> = OnceLock::new();
    static NO_RX: OnceLock<Regex> = OnceLock::new();
    let art_rx = ART_RX.get_or_init(|| Regex::new(r"(?s)<조문단위(?:\s[^>]*)?>.*?</조문단위>").unwrap());
    let no_rx = NO_RX.get_or_init(|| Regex::new(r"<조문번호>(\d+)</조문번호>(?:\s*<조문가지번호>(\d+)</조문가지번호>)?").unwrap());

    let mut hits = Vec::new();
    for m in art_rx.find_iter(text) {
        if let Some(c) = no_rx.captures(m.as_str()) {
            let n: i64 = c[1].parse().unwrap_or(0);
            let b: i64 = c.get(2).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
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
    static NO_RX: OnceLock<Regex> = OnceLock::new();
    static CITE_RX: OnceLock<Regex> = OnceLock::new();
    let art_rx = ART_RX.get_or_init(|| Regex::new(r"(?s)<조문단위(?:\s[^>]*)?>.*?</조문단위>").unwrap());
    let no_rx = NO_RX.get_or_init(|| {
        Regex::new(r"<조문번호>(\d+)</조문번호>(?:\s*<조문가지번호>(\d+)</조문가지번호>)?").unwrap()
    });
    let cite_rx = CITE_RX.get_or_init(|| Regex::new(r"제(\d+)조(?:의(\d+))?").unwrap());

    let mut blocks: Vec<(i64, i64, &str)> = Vec::new();
    let mut existing = std::collections::HashSet::new();
    for m in art_rx.find_iter(text) {
        let s = m.as_str();
        let Some(c) = no_rx.captures(s) else { continue };
        let n: i64 = c[1].parse().unwrap_or(0);
        let b: i64 = c.get(2).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
        if n > 0 {
            existing.insert((n, b));
            blocks.push((n, b, s));
        }
    }
    for (self_n, self_b, body) in &blocks {
        for cap in cite_rx.captures_iter(body) {
            let rn: i64 = cap[1].parse().unwrap_or(0);
            let rb: i64 = cap.get(2).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
            if rn > 0 && (rn, rb) != (*self_n, *self_b) && existing.contains(&(rn, rb)) {
                return Some((rn, rb, cap[0].to_string()));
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
    static NO_RX: OnceLock<Regex> = OnceLock::new();
    static CITE_RX: OnceLock<Regex> = OnceLock::new();
    let art_rx = ART_RX.get_or_init(|| Regex::new(r"(?s)<조문단위(?:\s[^>]*)?>.*?</조문단위>").unwrap());
    let no_rx = NO_RX.get_or_init(|| {
        Regex::new(r"<조문번호>(\d+)</조문번호>(?:\s*<조문가지번호>(\d+)</조문가지번호>)?").unwrap()
    });
    let cite_rx = CITE_RX.get_or_init(|| Regex::new(r"제(\d+)조(?:의(\d+))?").unwrap());

    for m in art_rx.find_iter(text) {
        let s = m.as_str();
        let Some(c) = no_rx.captures(s) else { continue };
        let n: i64 = c[1].parse().unwrap_or(0);
        let b: i64 = c.get(2).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
        if n == target_no && b == target_br {
            continue;
        }
        for cap in cite_rx.captures_iter(s) {
            let rn: i64 = cap[1].parse().unwrap_or(0);
            let rb: i64 = cap.get(2).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
            let Some(full) = cap.get(0) else { continue };
            if rn == target_no && rb == target_br && full.as_str() == cite_token {
                let start = m.start() + full.start();
                let end = m.start() + full.end();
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
            "--seed" if i + 1 < args.len() => { seed = args[i + 1].parse().unwrap_or(20261211); i += 2; }
            "--per-kind" if i + 1 < args.len() => { per_kind = args[i + 1].parse().unwrap_or(5); i += 2; }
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
    if let Err(e) = fs::create_dir_all(&evidence_dir) {
        eprintln!("{e}");
        return 1;
    }
    let klaw_build = find_klaw_build();
    let mut xmls: Vec<PathBuf> = fs::read_dir(&body_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("xml"))
        .collect();
    order_by_seed(&mut xmls, seed);

    let mut by_kind: BTreeMap<&'static str, (usize, usize)> = BTreeMap::from([
        ("delete_referenced_article", (0, 0)),
        ("rewrite_reference_number", (0, 0)),
    ]);
    let mut records = Vec::new();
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
        let b_ok = Command::new(&klaw_build)
            .args(["all", "--raw", &base_in.to_string_lossy(), "--out", &base_out.to_string_lossy(), "--no-sem"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !b_ok {
            continue;
        }
        let bf = count_lines(&base_out.join("faults.jsonl"));

        for (kind, mutated) in variants {
            let mut_in = case_dir.join(format!("mut_in_{kind}"));
            let mut_out = case_dir.join(format!("mut_out_{kind}"));
            let _ = fs::create_dir_all(&mut_in);
            let _ = fs::write(mut_in.join(fname), &mutated);
            let m_ok = Command::new(&klaw_build)
                .args(["all", "--raw", &mut_in.to_string_lossy(), "--out", &mut_out.to_string_lossy(), "--no-sem"])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !m_ok {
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
        "by_kind": by_kind_json,
        "records": records,
    });
    let _ = fs::write(
        evidence_dir.join("summary.json"),
        serde_json::to_string_pretty(&summary).unwrap_or_default() + "\n",
    );
    println!("[mutation-survey] valid={valid} detected={detected} -> {}/summary.json", evidence_dir.display());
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
}

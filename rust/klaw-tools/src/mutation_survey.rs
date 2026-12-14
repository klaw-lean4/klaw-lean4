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
    xmls.sort();

    static CITE_RX: OnceLock<Regex> = OnceLock::new();
    let cite_rx = CITE_RX.get_or_init(|| Regex::new(r"제(\d+)조").unwrap());
    let mut detected = 0usize;
    let mut valid = 0usize;
    let mut records = Vec::new();
    let tmp_root = evidence_dir.join("_work");
    let _ = fs::create_dir_all(&tmp_root);

    for (idx, p) in xmls.iter().enumerate() {
        if valid >= per_kind {
            break;
        }
        let Ok(raw) = fs::read_to_string(p) else { continue };
        let Some(cap) = cite_rx.captures(&raw) else { continue };
        let target_no: i64 = cap[1].parse().unwrap_or(0);
        if target_no == 0 {
            continue;
        }
        let Ok((mutated, _)) = delete_article(&raw, target_no, 0) else { continue };
        let case_dir = tmp_root.join(format!("case_{idx}"));
        let base_in = case_dir.join("base_in");
        let mut_in = case_dir.join("mut_in");
        let base_out = case_dir.join("base_out");
        let mut_out = case_dir.join("mut_out");
        let _ = fs::create_dir_all(&base_in);
        let _ = fs::create_dir_all(&mut_in);
        let fname = p.file_name().unwrap();
        let _ = fs::write(base_in.join(fname), &raw);
        let _ = fs::write(mut_in.join(fname), &mutated);

        let b_ok = Command::new(&klaw_build)
            .args(["all", "--raw", &base_in.to_string_lossy(), "--out", &base_out.to_string_lossy(), "--no-sem"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let m_ok = Command::new(&klaw_build)
            .args(["all", "--raw", &mut_in.to_string_lossy(), "--out", &mut_out.to_string_lossy(), "--no-sem"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !b_ok || !m_ok {
            continue;
        }
        valid += 1;
        let bf = count_lines(&base_out.join("faults.jsonl"));
        let mf = count_lines(&mut_out.join("faults.jsonl"));
        let hit = mf > bf;
        if hit {
            detected += 1;
        }
        records.push(json!({
            "kind": "delete_referenced_article",
            "file": fname.to_string_lossy(),
            "article_no": target_no,
            "base_faults": bf,
            "mut_faults": mf,
            "detected": hit,
        }));
    }
    let _ = fs::remove_dir_all(&tmp_root);
    let summary = json!({
        "seed": seed,
        "valid": valid,
        "detected": detected,
        "by_kind": BTreeMap::from([("delete_referenced_article", json!({"valid": valid, "detected": detected}))]),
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
}

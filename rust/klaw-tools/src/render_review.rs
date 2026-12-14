//! 법령 컴파일러 결과를 검토 카드와 스냅샷 차이로 변환 (`scripts/render_review.py` Rust 포팅, #366).
//!
//! 사용:
//!   klaw-tools render-review --build DIR --out FILE [--reviewed JSON]
//!   klaw-tools render-review --diff OLD NEW --out FILE

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct FindingItem {
    pub source: String,
    pub grade: String,
    pub kind: String,
    pub law: String,
    pub art: String,
    pub quote: String,
    pub lean: String,
    pub summary: String,
    pub key: String,
}

pub fn art_label(code: i64) -> String {
    if code == 0 {
        return "부칙".to_string();
    }
    let base = code / 1000;
    let sub = code % 1000;
    if sub == 0 {
        format!("제{base}조")
    } else {
        format!("제{base}조의{sub}")
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn law_url(name: &str) -> String {
    format!(
        "https://www.law.go.kr/법령/{}",
        percent_encode(&name.replace(' ', ""))
    )
}

fn load_jsonl(dir: &Path, name: &str) -> Vec<Value> {
    let path = dir.join(name);
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect()
}

fn fingerprint(source: &str, kind: &str, law: &str, art: &str, quote: &str, summary: &str, lean: &str) -> String {
    let mut h = Sha256::new();
    h.update(format!("{quote}\0{summary}\0{lean}").as_bytes());
    let digest: String = format!("{:x}", h.finalize()).chars().take(12).collect();
    let q60: String = quote.chars().take(60).collect();
    format!("{source}|{kind}|{law}|{art}|{q60}|{digest}")
}

fn field_str(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn law_of(v: &Value) -> String {
    let ln = field_str(v, "law_name");
    if !ln.is_empty() {
        ln
    } else {
        field_str(v, "law")
    }
}

fn art_of(v: &Value) -> String {
    match v.get("art") {
        Some(Value::Number(n)) => n.as_i64().map(art_label).unwrap_or_default(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub fn findings(dir: &Path) -> Vec<FindingItem> {
    let mut items = Vec::new();

    for rec in load_jsonl(dir, "faults.jsonl") {
        let law = law_of(&rec);
        let art = art_of(&rec);
        let quote = take_chars(&field_str(&rec, "quote"), 200);
        let msg = field_str(&rec, "msg");
        let kind = field_str(&rec, "kind");
        let lean = field_str(&rec, "lean");
        let key = fingerprint("faults.jsonl", &kind, &law, &art, &quote, &msg, &lean);
        items.push(FindingItem {
            source: "faults.jsonl".into(),
            grade: field_str(&rec, "grade"),
            kind,
            law,
            art,
            quote,
            lean,
            summary: msg,
            key,
        });
    }

    for rec in load_jsonl(dir, "conflicts.jsonl") {
        let side_a = rec.get("a").unwrap_or(&Value::Null);
        let side_b = rec.get("b").unwrap_or(&Value::Null);
        let law = law_of(side_a);
        let art = art_of(side_a);
        let quote = take_chars(&field_str(side_a, "text"), 200);
        let other = format!("{} {}", field_str(side_b, "law"), field_str(side_b, "art"));
        let summary = format!("두 규범이 같은 행위에 반대 양상을 준다 (상대측: {other})");
        let kind = field_str(&rec, "kind");
        let lean = field_str(&rec, "lean");
        let key = fingerprint("conflicts.jsonl", &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source: "conflicts.jsonl".into(),
            grade: field_str(&rec, "grade"),
            kind,
            law,
            art,
            quote,
            lean,
            summary,
            key,
        });
    }

    for rec in load_jsonl(dir, "quantity_conflicts.jsonl") {
        let side_a = rec.get("a").unwrap_or(&Value::Null);
        let law = law_of(side_a);
        let art = art_of(side_a);
        let quote = take_chars(&field_str(side_a, "text"), 200);
        let summary = "두 수치 조건이 겹치지 않는다".to_string();
        let kind = field_str(&rec, "kind");
        let lean = field_str(&rec, "lean");
        let key = fingerprint("quantity_conflicts.jsonl", &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source: "quantity_conflicts.jsonl".into(),
            grade: field_str(&rec, "grade"),
            kind,
            law,
            art,
            quote,
            lean,
            summary,
            key,
        });
    }

    for rec in load_jsonl(dir, "fines.jsonl") {
        let amount = rec.get("amount").and_then(Value::as_f64).unwrap_or(0.0);
        let cap = rec.get("cap").and_then(Value::as_f64).unwrap_or(0.0);
        if amount <= cap {
            continue;
        }
        let law = law_of(&rec);
        let art = art_of(&rec);
        let quote = take_chars(&field_str(&rec, "text"), 200);
        let summary = format!("금액 {amount}원이 상한 {cap}원보다 크다");
        let mut kind = field_str(&rec, "kind");
        if kind.is_empty() {
            kind = "fine".into();
        }
        let lean = field_str(&rec, "lean");
        let key = fingerprint("fines.jsonl", &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source: "fines.jsonl".into(),
            grade: "C".into(),
            kind,
            law,
            art,
            quote,
            lean,
            summary,
            key,
        });
    }

    for rec in load_jsonl(dir, "farkas_conflicts.jsonl") {
        let first = rec
            .get("constraints")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .unwrap_or(&Value::Null);
        let law = law_of(first);
        let art = art_of(first);
        let quote = take_chars(&field_str(first, "text"), 200);
        let summary = "기한 제약이 함께 성립할 수 없다".to_string();
        let kind = field_str(&rec, "kind");
        let lean = field_str(&rec, "lean");
        let key = fingerprint("farkas_conflicts.jsonl", &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source: "farkas_conflicts.jsonl".into(),
            grade: field_str(&rec, "grade"),
            kind,
            law,
            art,
            quote,
            lean,
            summary,
            key,
        });
    }

    items
}

pub fn render_cards(items: &[FindingItem], reviewed: &HashSet<String>) -> String {
    let mut lines = vec!["# 검토 카드".to_string(), String::new()];
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for it in items {
        *counts.entry((it.source.clone(), it.grade.clone())).or_insert(0) += 1;
    }
    if !counts.is_empty() {
        lines.push("| 출처 | 등급 | 건수 |".into());
        lines.push("|------|------|------|".into());
        for ((src, grade), cnt) in counts {
            lines.push(format!("| {src} | {grade} | {cnt} |"));
        }
        lines.push(String::new());
    }

    let mut pending: Vec<&FindingItem> = items
        .iter()
        .filter(|it| !reviewed.contains(&it.key))
        .collect();
    pending.sort_by(|a, b| {
        (&a.grade, &a.source, &a.law, &a.art).cmp(&(&b.grade, &b.source, &b.law, &b.art))
    });

    for it in pending {
        lines.push(format!("## {} {}: {} {}", it.grade, it.kind, it.law, it.art));
        lines.push(String::new());
        lines.push(format!("- **요약**: {}", it.summary));
        lines.push("- **원문 발췌**:".into());
        lines.push(format!("  > {}", it.quote.replace('\n', " ")));
        if !it.lean.is_empty() {
            lines.push(format!("- **Lean 정리**: `{}`", it.lean));
        }
        lines.push(format!("- **출처**: [{}]({})", it.law, law_url(&it.law)));
        lines.push("- [ ] 원문과 같은 뜻인가 (예 / 아니오 / 잘 모르겠음)".into());
        lines.push(String::new());
    }
    lines.join("\n")
}

pub fn render_diff(old_dir: &Path, new_dir: &Path) -> String {
    let old_items = findings(old_dir);
    let new_items = findings(new_dir);
    let old_keys: HashMap<&str, &FindingItem> = old_items.iter().map(|i| (i.key.as_str(), i)).collect();
    let new_keys: HashMap<&str, &FindingItem> = new_items.iter().map(|i| (i.key.as_str(), i)).collect();

    let mut added: Vec<&FindingItem> = new_keys
        .iter()
        .filter(|(k, _)| !old_keys.contains_key(*k))
        .map(|(_, v)| *v)
        .collect();
    let mut removed: Vec<&FindingItem> = old_keys
        .iter()
        .filter(|(k, _)| !new_keys.contains_key(*k))
        .map(|(_, v)| *v)
        .collect();
    added.sort_by(|a, b| (&a.grade, &a.source, &a.law, &a.art).cmp(&(&b.grade, &b.source, &b.law, &b.art)));
    removed.sort_by(|a, b| (&a.grade, &a.source, &a.law, &a.art).cmp(&(&b.grade, &b.source, &b.law, &b.art)));

    let mut lines = vec![format!("## 새로 생긴 항목 ({})", added.len()), String::new()];
    for it in added {
        lines.push(format!("- {} {} {} {}", it.grade, it.kind, it.law, it.art));
    }
    lines.push(String::new());
    lines.push(format!("## 사라진 항목 ({})", removed.len()));
    lines.push(String::new());
    for it in removed {
        lines.push(format!("- {} {} {} {}", it.grade, it.kind, it.law, it.art));
    }
    lines.push(String::new());
    lines.push("## 범위 변화".into());
    lines.push(String::new());

    let old_cov = fs::read_to_string(old_dir.join("coverage.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let new_cov = fs::read_to_string(new_dir.join("coverage.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    if let (Some(oc), Some(nc)) = (old_cov, new_cov) {
        for metric in ["units", "parsed", "coverage"] {
            let ov = oc.get(metric).and_then(Value::as_f64).unwrap_or(0.0);
            let nv = nc.get(metric).and_then(Value::as_f64).unwrap_or(0.0);
            let diff = nv - ov;
            let sign = if diff > 0.0 { "+" } else { "" };
            if diff.fract() == 0.0 {
                lines.push(format!("- {metric}: {sign}{}", diff as i64));
            } else {
                lines.push(format!("- {metric}: {sign}{diff:.4}"));
            }
        }
    } else {
        lines.push("- coverage.json이 양쪽 모두 없거나 한쪽에만 존재하여 비교 불가".into());
    }
    lines.push(String::new());
    lines.join("\n")
}

pub fn run(args: &[String]) -> i32 {
    let mut build: Option<String> = None;
    let mut diff: Option<(String, String)> = None;
    let mut out: Option<String> = None;
    let mut reviewed_path: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--build" if i + 1 < args.len() => {
                build = Some(args[i + 1].clone());
                i += 2;
            }
            "--diff" if i + 2 < args.len() => {
                diff = Some((args[i + 1].clone(), args[i + 2].clone()));
                i += 3;
            }
            "--out" if i + 1 < args.len() => {
                out = Some(args[i + 1].clone());
                i += 2;
            }
            "--reviewed" if i + 1 < args.len() => {
                reviewed_path = Some(args[i + 1].clone());
                i += 2;
            }
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools render-review (--build DIR | --diff OLD NEW) --out FILE [--reviewed JSON]");
                return 0;
            }
            other => {
                eprintln!("render-review: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    let Some(out_file) = out else {
        eprintln!("render-review: --out FILE 이 필요합니다");
        return 2;
    };
    if build.is_some() == diff.is_some() {
        eprintln!("render-review: --build 또는 --diff 중 하나를 지정해야 합니다");
        return 2;
    }

    let (output, summary) = if let Some(bdir) = build {
        let reviewed: HashSet<String> = if let Some(rp) = reviewed_path {
            match fs::read_to_string(&rp).and_then(|s| {
                serde_json::from_str::<Vec<String>>(&s)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            }) {
                Ok(v) => v.into_iter().collect(),
                Err(e) => {
                    eprintln!("render-review: reviewed 파일 읽기 실패: {e}");
                    return 1;
                }
            }
        } else {
            HashSet::new()
        };
        let all = findings(Path::new(&bdir));
        let pending = all.iter().filter(|it| !reviewed.contains(&it.key)).count();
        (
            render_cards(&all, &reviewed),
            format!("검토 카드 생성 완료: 전체 {}건 중 미검토 {pending}건", all.len()),
        )
    } else {
        let (od, nd) = diff.unwrap();
        (
            render_diff(Path::new(&od), Path::new(&nd)),
            "빌드 간 차이 분석 완료".into(),
        )
    };

    if let Err(e) = fs::write(&out_file, output) {
        eprintln!("render-review: 출력 파일 쓰기 실패: {e}");
        return 1;
    }
    println!("{summary}");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn art_label_formats_correctly() {
        assert_eq!(art_label(0), "부칙");
        assert_eq!(art_label(3000), "제3조");
        assert_eq!(art_label(3002), "제3조의2");
    }

    #[test]
    fn renders_cards_and_diff() {
        let dir = std::env::temp_dir().join(format!("klaw_review_test_{}", std::process::id()));
        let old = dir.join("old");
        let new = dir.join("new");
        let _ = fs::create_dir_all(&old);
        let _ = fs::create_dir_all(&new);
        fs::write(
            old.join("faults.jsonl"),
            r#"{"grade":"A","kind":"danglingArticle","law_name":"시험법","art":5000,"quote":"제99조","msg":"없는 조"}"#,
        )
        .unwrap();
        fs::write(
            new.join("faults.jsonl"),
            r#"{"grade":"A","kind":"danglingArticle","law_name":"시험법","art":6000,"quote":"제88조","msg":"없는 조"}"#,
        )
        .unwrap();
        let items = findings(&old);
        assert_eq!(items.len(), 1);
        let md = render_cards(&items, &HashSet::new());
        assert!(md.contains("시험법 제5조"));
        let d = render_diff(&old, &new);
        assert!(d.contains("새로 생긴 항목 (1)") && d.contains("사라진 항목 (1)"));
        let _ = fs::remove_dir_all(&dir);
    }
}

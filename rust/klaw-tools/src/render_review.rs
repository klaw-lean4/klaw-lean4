//! 법령 컴파일러 결과를 검토 카드와 스냅샷 차이로 변환 (`scripts/render_review.py` Rust 포팅, #366).
//!
//! 사용:
//!   klaw-tools render-review --build DIR --out FILE [--reviewed JSON]
//!   klaw-tools render-review --diff OLD NEW --out FILE

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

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

const ARTIFACT_FILES: &[&str] = &[
    "faults.jsonl",
    "conflicts.jsonl",
    "quantity_conflicts.jsonl",
    "definition_conflicts.jsonl",
    "fines.jsonl",
    "farkas_conflicts.jsonl",
    "typing.jsonl",
    "penalty_targets.jsonl",
];

fn has_artifact(dir: &Path) -> bool {
    ARTIFACT_FILES.iter().any(|n| dir.join(n).is_file())
}

fn is_shard_dir(dir: &Path) -> bool {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let b = name.as_bytes();
    b.len() >= 2 && b[0] == b'p' && b[1..].iter().all(u8::is_ascii_digit)
}

fn shards_active(dir: &Path) -> bool {
    let top = dir.join("summary.json");
    if !top.is_file() {
        return true;
    }
    match fs::read_to_string(&top)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        Some(Value::Object(obj)) => match obj.get("shards") {
            None => false,
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::Number(n)) => n.as_i64().is_some_and(|x| x > 0),
            _ => false,
        },
        _ => true,
    }
}

fn scan_artifact_dirs(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if has_artifact(dir) {
        out.push(dir.to_path_buf());
        return;
    }
    if depth >= 3 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    children.sort();
    let allow_shards = shards_active(dir);
    for child in children {
        let name = child.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if is_shard_dir(&child) && !allow_shards {
            continue;
        }
        if matches!(name, "shards" | "ast" | "sem" | "lean" | "raw") {
            continue;
        }
        scan_artifact_dirs(&child, depth + 1, out);
    }
}

/// 산출물 JSONL 을 가진 폴더들. 단일 코퍼스 출력·전체 빌드 루트·`p00..` 샤드를 모두 다룬다.
pub(crate) fn artifact_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for dirs in crate::ir_metrics::parts(dir).values() {
        out.extend(dirs.iter().cloned());
    }
    if has_artifact(dir) && !out.iter().any(|d| d == dir) {
        out.push(dir.to_path_buf());
    }
    if out.is_empty() {
        scan_artifact_dirs(dir, 0, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn load_jsonl(dir: &Path, name: &str) -> Result<Vec<Value>, String> {
    let path = dir.join(name);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut out = Vec::new();
    for (i, ln) in text.lines().enumerate() {
        let line = ln.trim();
        if line.is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(line)
            .map_err(|e| format!("{}:{}: JSON 이 아님 ({e})", path.display(), i + 1))?;
        out.push(v);
    }
    Ok(out)
}

fn fingerprint(
    source: &str,
    kind: &str,
    law: &str,
    art: &str,
    quote: &str,
    summary: &str,
    lean: &str,
) -> String {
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

pub fn findings(dir: &Path) -> Result<Vec<FindingItem>, String> {
    let mut items = Vec::new();
    if !dir.is_dir() {
        return Err(format!("빌드 폴더가 없음: {}", dir.display()));
    }
    for d in artifact_dirs(dir) {
        collect_findings(&d, "", &mut items)?;
    }
    Ok(items)
}

fn collect_findings(dir: &Path, prefix: &str, items: &mut Vec<FindingItem>) -> Result<(), String> {
    let src = |name: &str| format!("{prefix}{name}");
    for rec in load_jsonl(dir, "faults.jsonl")? {
        let law = law_of(&rec);
        let art = art_of(&rec);
        let quote = take_chars(&field_str(&rec, "quote"), 200);
        let msg = field_str(&rec, "msg");
        let kind = field_str(&rec, "kind");
        let lean = field_str(&rec, "lean");
        let source = src("faults.jsonl");
        let key = fingerprint(&source, &kind, &law, &art, &quote, &msg, &lean);
        items.push(FindingItem {
            source,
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

    for rec in load_jsonl(dir, "conflicts.jsonl")? {
        let side_a = rec.get("a").unwrap_or(&Value::Null);
        let side_b = rec.get("b").unwrap_or(&Value::Null);
        let law = law_of(side_a);
        let art = art_of(side_a);
        let quote = take_chars(&field_str(side_a, "text"), 200);
        let other = format!("{} {}", law_of(side_b), art_of(side_b));
        let summary = format!("두 규범이 같은 행위에 반대 양상을 준다 (상대측: {other})");
        let kind = field_str(&rec, "kind");
        let lean = field_str(&rec, "lean");
        let source = src("conflicts.jsonl");
        let key = fingerprint(&source, &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source,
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

    for rec in load_jsonl(dir, "quantity_conflicts.jsonl")? {
        let side_a = rec.get("a").unwrap_or(&Value::Null);
        let law = law_of(side_a);
        let art = art_of(side_a);
        let quote = take_chars(&field_str(side_a, "text"), 200);
        let summary = "두 수치 조건이 겹치지 않는다".to_string();
        let kind = field_str(&rec, "kind");
        let lean = field_str(&rec, "lean");
        let source = src("quantity_conflicts.jsonl");
        let key = fingerprint(&source, &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source,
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

    for rec in load_jsonl(dir, "definition_conflicts.jsonl")? {
        let variants = rec.get("variants").and_then(Value::as_array);
        let first = variants.and_then(|a| a.first()).unwrap_or(&Value::Null);
        let nvar = variants.map(|a| a.len()).unwrap_or(0);
        let law = law_of(first);
        let art = art_of(first);
        let quote = take_chars(&field_str(first, "text"), 200);
        let term = field_str(&rec, "term");
        let summary = if term.is_empty() {
            format!("정의가 {nvar}곳에서 다르다")
        } else {
            format!("용어 '{term}' 정의가 {nvar}곳에서 다르다")
        };
        let mut kind = field_str(&rec, "kind");
        if kind.is_empty() {
            kind = "정의 불일치".into();
        }
        let lean = field_str(&rec, "lean");
        let source = src("definition_conflicts.jsonl");
        let key = fingerprint(&source, &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source,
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

    for rec in load_jsonl(dir, "fines.jsonl")? {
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
        let source = src("fines.jsonl");
        let key = fingerprint(&source, &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source,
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

    for rec in load_jsonl(dir, "farkas_conflicts.jsonl")? {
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
        let source = src("farkas_conflicts.jsonl");
        let key = fingerprint(&source, &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source,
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

    for rec in load_jsonl(dir, "typing.jsonl")? {
        let law = law_of(&rec);
        let art = art_of(&rec);
        let quote = take_chars(&field_str(&rec, "text"), 200);
        let mut kind = field_str(&rec, "kind");
        if kind.is_empty() {
            kind = "법률유보".into();
        }
        let mut grade = field_str(&rec, "grade");
        if grade.is_empty() {
            grade = "M".into();
        }
        let subj = field_str(&rec, "subj");
        let act = field_str(&rec, "act");
        let modality = field_str(&rec, "mod");
        let summary =
            format!("법률유보 타입 오류 후보 (양상 {modality}, 주체 '{subj}', 행위 '{act}')");
        let lean = field_str(&rec, "lean");
        let source = src("typing.jsonl");
        let key = fingerprint(&source, &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source,
            grade,
            kind,
            law,
            art,
            quote,
            lean,
            summary,
            key,
        });
    }

    for rec in load_jsonl(dir, "penalty_targets.jsonl")? {
        let law = law_of(&rec);
        let art = art_of(&rec);
        let quote = take_chars(&field_str(&rec, "quote"), 200);
        let mut kind = field_str(&rec, "kind");
        if kind.is_empty() {
            kind = "penaltyTargetNoDuty".into();
        }
        let mut grade = field_str(&rec, "grade");
        if grade.is_empty() {
            grade = "M".into();
        }
        let summary = field_str(&rec, "msg");
        let lean = field_str(&rec, "lean");
        let source = src("penalty_targets.jsonl");
        let key = fingerprint(&source, &kind, &law, &art, &quote, &summary, &lean);
        items.push(FindingItem {
            source,
            grade,
            kind,
            law,
            art,
            quote,
            lean,
            summary,
            key,
        });
    }

    Ok(())
}

pub fn render_cards(items: &[FindingItem], reviewed: &HashSet<String>) -> String {
    let mut lines = vec!["# 검토 카드".to_string(), String::new()];
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for it in items {
        *counts
            .entry((it.source.clone(), it.grade.clone()))
            .or_insert(0) += 1;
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

pub fn render_diff(old_dir: &Path, new_dir: &Path) -> Result<String, String> {
    let old_items = findings(old_dir)?;
    let new_items = findings(new_dir)?;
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
    Ok(lines.join("\n"))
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
        let bpath = Path::new(&bdir);
        if !bpath.is_dir() {
            eprintln!("render-review: 빌드 폴더가 없음: {bdir}");
            return 1;
        }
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
        let all = match findings(bpath) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("render-review: {e}");
                return 1;
            }
        };
        let pending = all.iter().filter(|it| !reviewed.contains(&it.key)).count();
        (
            render_cards(&all, &reviewed),
            format!("검토 카드 생성 완료: 전체 {}건 중 미검토 {pending}건", all.len()),
        )
    } else {
        let (od, nd) = diff.unwrap();
        for d in [&od, &nd] {
            if !Path::new(d).is_dir() {
                eprintln!("render-review: 빌드 폴더가 없음: {d}");
                return 1;
            }
        }
        let md = match render_diff(Path::new(&od), Path::new(&nd)) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("render-review: {e}");
                return 1;
            }
        };
        (md, "빌드 간 차이 분석 완료".into())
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
        let items = findings(&old).unwrap();
        assert_eq!(items.len(), 1);
        let md = render_cards(&items, &HashSet::new());
        assert!(md.contains("시험법 제5조"));
        let d = render_diff(&old, &new).unwrap();
        assert!(d.contains("새로 생긴 항목 (1)") && d.contains("사라진 항목 (1)"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_missing_build_dir_and_corrupt_jsonl() {
        let base = std::env::temp_dir().join(format!("klaw_review_missing_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let out = base.join("cards.md");
        let missing = base.join("nope");
        let rc = run(&[
            "--build".into(),
            missing.display().to_string(),
            "--out".into(),
            out.display().to_string(),
        ]);
        assert_ne!(rc, 0, "없는 빌드 폴더는 성공하면 안 된다");

        let corrupt = base.join("corrupt");
        fs::create_dir_all(&corrupt).unwrap();
        fs::write(corrupt.join("faults.jsonl"), "{not json\n").unwrap();
        let rc = run(&[
            "--build".into(),
            corrupt.display().to_string(),
            "--out".into(),
            out.display().to_string(),
        ]);
        assert_ne!(rc, 0, "손상된 JSONL 줄은 성공하면 안 된다");

        let rc = run(&[
            "--diff".into(),
            missing.display().to_string(),
            corrupt.display().to_string(),
            "--out".into(),
            out.display().to_string(),
        ]);
        assert_ne!(rc, 0, "없는 폴더와의 diff 는 성공하면 안 된다");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reads_shards_and_definition_conflicts_and_formats_other_art() {
        let base = std::env::temp_dir().join(format!("klaw_review_shard_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let sh = base.join("sh_build");
        fs::create_dir_all(sh.join("p00")).unwrap();
        fs::write(
            sh.join("p00/faults.jsonl"),
            r#"{"grade":"A","kind":"danglingArticle","law_name":"시험법","art":5000,"quote":"제99조","msg":"없는 조"}"#,
        )
        .unwrap();
        let items = findings(&sh).unwrap();
        assert_eq!(items.len(), 1, "p00 샤드의 결함을 읽어야 한다");
        assert!(render_cards(&items, &HashSet::new()).contains("시험법 제5조"));

        let defdir = base.join("def");
        fs::create_dir_all(&defdir).unwrap();
        fs::write(
            defdir.join("definition_conflicts.jsonl"),
            r#"{"grade":"M","kind":"정의 불일치","term":"공직자","variants":[{"law":"시험법","art":"제2조 제1항","text":"\"공직자\"란 가이다."},{"law":"시험법","art":"제2조 제2항","text":"\"공직자\"란 나이다."}]}"#,
        )
        .unwrap();
        fs::write(
            defdir.join("conflicts.jsonl"),
            r#"{"grade":"C","kind":"권한 충돌","a":{"law":"시험법","law_name":"시험법","art":3000,"text":"갑은 할 수 있다."},"b":{"law":"시험법","law_name":"시험법","art":5000,"text":"갑은 할 수 없다."}}"#,
        )
        .unwrap();
        let items = findings(&defdir).unwrap();
        assert_eq!(items.len(), 2);
        let md = render_cards(&items, &HashSet::new());
        assert!(
            md.contains("공직자"),
            "정의 불일치 카드가 용어를 보여야 한다: {md}"
        );
        assert!(
            md.contains("상대측: 시험법 제5조"),
            "상대 조 번호는 제5조로 보여야 한다: {md}"
        );
        assert!(
            !md.contains("상대측: 시험법 5000"),
            "원시 정수가 나오면 안 된다: {md}"
        );
        let _ = fs::remove_dir_all(&base);
    }
}

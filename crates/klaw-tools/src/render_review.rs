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

/// 빌드 산출물 파일 이름. 정의 충돌까지 카드로 옮긴다.
const SOURCES: &[&str] = &[
    "faults.jsonl",
    "conflicts.jsonl",
    "quantity_conflicts.jsonl",
    "definition_conflicts.jsonl",
    "fines.jsonl",
    "farkas_conflicts.jsonl",
];
/// 하위 폴더를 훑을 때 들어가지 않는 이름(문장층·AST·Lean·원문 사본·샤드).
const SKIP_DIRS: &[&str] = &["sem", "ast", "lean", "raw", "shards", "_work"];
const SCAN_DEPTH: usize = 3;

pub fn art_label(code: i64) -> String {
    if code == 0 {
        return "부칙".to_string();
    }
    let base = code / 1000;
    let sub = code % 1000;
    if base < 1 {
        // 제0조의999 같은 라벨은 실제 조문이 아니다.
        return "미상".to_string();
    }
    if sub == 0 {
        format!("제{base}조")
    } else {
        format!("제{base}조의{sub}")
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'~') {
            out.push(*b as char);
        } else {
            // '.' 도 인코딩한다. `..` 이 상위 경로로 정규화되지 않게 한다.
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

/// 마크다운 카드 본문에 그대로 넣을 수 없는 문자를 이스케이프한다.
fn md_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' | '\r' | '\t' => out.push(' '),
            '\\' | '|' | '`' | '[' | ']' | '*' | '_' | '<' | '>' | '#' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn is_shard_dir(dir: &Path) -> bool {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let b = name.as_bytes();
    b.len() >= 2 && b[0] == b'p' && b[1..].iter().all(u8::is_ascii_digit)
}

/// 부모 폴더의 `summary.json` 이 샤드 빌드라고 말할 때만 `p00..` 샤드를 수집한다.
/// 비샤드 재빌드 뒤 남은 옛 샤드 폴더를 함께 수집하면 낡은 발견이 섞인다.
/// 요약이 없거나 읽히지 않으면 옛 동작대로 수집한다.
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

/// 후보 파일 목록. 최상위에 파일이 있어도 하위 코퍼스 산출물을 함께 모은다.
fn candidate_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for name in SOURCES {
        let p = root.join(name);
        if p.is_file() {
            out.push(((*name).to_string(), p));
        }
    }
    let mut queue: Vec<(PathBuf, usize)> = Vec::new();
    if let Ok(rd) = fs::read_dir(root) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                if is_shard_dir(&p) && !shards_active(root) {
                    continue;
                }
                queue.push((p, 1));
            }
        }
    }
    queue.sort();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    while let Some((dir, depth)) = queue.pop() {
        if depth > SCAN_DEPTH {
            continue;
        }
        let canon = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !seen_dirs.insert(canon) {
            continue;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else { continue };
            if p.is_dir() {
                if name.starts_with('.') || SKIP_DIRS.contains(&name) {
                    continue;
                }
                if is_shard_dir(&p) && !shards_active(&dir) {
                    continue;
                }
                queue.push((p, depth + 1));
            } else if SOURCES.contains(&name) {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .to_string();
                out.push((rel, p));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// JSONL 을 읽어 객체 행만 돌려준다. 객체가 아닌 행은 세어 경고로 남긴다.
fn load_jsonl(path: &Path, label: &str, warnings: &mut Vec<String>) -> Vec<Value> {
    let txt = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            warnings.push(format!("{label}: 읽지 못함 ({e})"));
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    let mut bad = 0usize;
    for (i, ln) in txt.lines().enumerate() {
        let t = ln.trim();
        if t.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(t) {
            Ok(v @ Value::Object(_)) => out.push(v),
            _ => {
                bad += 1;
                if bad <= 3 {
                    warnings.push(format!("{label}: {}번째 줄이 JSON 객체가 아님", i + 1));
                }
            }
        }
    }
    if bad > 3 {
        warnings.push(format!("{label}: 객체가 아닌 행 {bad}개 (나머지 생략)"));
    }
    out
}

fn fingerprint(source: &str, grade: &str, kind: &str, law: &str, art: &str, parts: &[String]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0u8]);
    }
    let digest: String = format!("{:x}", h.finalize()).chars().take(12).collect();
    let q60: String = parts.first().map(|s| s.chars().take(60).collect()).unwrap_or_default();
    format!("{source}|{kind}|{grade}|{law}|{art}|{q60}|{digest}")
}

fn field_str(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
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

fn as_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| {
            let f = n.as_f64()?;
            if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.0e15 {
                Some(f as i64)
            } else {
                None
            }
        }),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn art_of(v: &Value) -> (String, bool) {
    match v.get("art") {
        None | Some(Value::Null) => (String::new(), false),
        Some(Value::String(s)) if s.trim().is_empty() => (String::new(), false),
        Some(Value::String(s)) => (s.clone(), true),
        Some(other) => match as_int(other) {
            Some(code) if code >= 0 => (art_label(code), true),
            _ => ("미상".to_string(), false),
        },
    }
}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// 금액·상한: 숫자와 숫자 문자열을 모두 받는다. 없거나 해석할 수 없으면 None.
fn amount_of(v: &Value, k: &str) -> Option<f64> {
    match v.get(k) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let t: String = s
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                .collect();
            t.parse::<f64>().ok()
        }
        _ => None,
    }
}

fn object_at<'a>(rec: &'a Value, k: &str) -> Option<&'a Value> {
    match rec.get(k) {
        Some(v @ Value::Object(_)) => Some(v),
        _ => None,
    }
}

pub fn findings(dir: &Path) -> (Vec<FindingItem>, Vec<String>) {
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    // 같은 이유의 경고가 수천 줄이 되지 않게 파일마다 세 번까지만 적되, 초과분은 마지막에 총수로 남긴다 (#912).
    let mut art_warned: BTreeMap<String, usize> = BTreeMap::new();
    let mut warn_art = |label: &str, law: &str, warnings: &mut Vec<String>| {
        let n = art_warned.entry(label.to_string()).or_insert(0);
        if *n < 3 {
            warnings.push(format!("{label}: 조 코드가 없거나 잘못됨 ({law})"));
        }
        *n += 1;
    };
    for (label, path) in candidate_files(dir) {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let rows = load_jsonl(&path, &label, &mut warnings);
        let src = label.clone();
        for rec in rows {
            match name {
                "faults.jsonl" => {
                    let law = law_of(&rec);
                    let (art, art_ok) = art_of(&rec);
                    if !art_ok {
                        // 인용문이 아니라 법령명을 남긴다 (#912).
                        warn_art(&label, &law, &mut warnings);
                    }
                    let quote_full = field_str(&rec, "quote");
                    let quote = take_chars(&quote_full, 200);
                    let msg = field_str(&rec, "msg");
                    let kind = field_str(&rec, "kind");
                    let lean = field_str(&rec, "lean");
                    let grade = field_str(&rec, "grade");
                    let key = fingerprint(
                        &src,
                        &grade,
                        &kind,
                        &law,
                        &art,
                        &[quote_full, msg.clone(), lean.clone()],
                    );
                    items.push(FindingItem {
                        source: src.clone(),
                        grade,
                        kind,
                        law,
                        art,
                        quote,
                        lean,
                        summary: msg,
                        key,
                    });
                }
                "conflicts.jsonl" | "quantity_conflicts.jsonl" => {
                    let (Some(side_a), Some(side_b)) = (object_at(&rec, "a"), object_at(&rec, "b")) else {
                        warnings.push(format!("{label}: 충돌 상대측(a/b)이 없어 건너뜀"));
                        continue;
                    };
                    let law = law_of(side_a);
                    let (art, art_ok) = art_of(side_a);
                    if !art_ok {
                        warn_art(&label, &law, &mut warnings);
                    }
                    let quote_full = field_str(side_a, "text");
                    let quote = take_chars(&quote_full, 200);
                    let other_law = law_of(side_b);
                    let (other_art, _) = art_of(side_b);
                    let other_text = field_str(side_b, "text");
                    let other_desc = if other_art.is_empty() {
                        format!("{other_law} {}", field_str(side_b, "art"))
                    } else {
                        format!("{other_law} {other_art}")
                    };
                    let summary = if name == "conflicts.jsonl" {
                        format!("두 규범이 같은 행위에 반대 양상을 준다 (상대측: {other_desc})")
                    } else {
                        format!("두 수치 조건이 겹치지 않는다 (상대측: {other_desc})")
                    };
                    let kind = field_str(&rec, "kind");
                    let lean = field_str(&rec, "lean");
                    let grade = field_str(&rec, "grade");
                    // 상대측 본문도 키에 넣는다. 상대측만 바뀐 변화를 '차이 없음'으로 접지 않는다.
                    let key = fingerprint(
                        &src,
                        &grade,
                        &kind,
                        &law,
                        &art,
                        &[quote_full, other_text, summary.clone(), lean.clone()],
                    );
                    items.push(FindingItem {
                        source: src.clone(),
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
                "definition_conflicts.jsonl" => {
                    let variants: Vec<Value> = rec
                        .get("variants")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter(|v| v.is_object()).cloned().collect())
                        .unwrap_or_default();
                    let mut texts: Vec<String> = variants.iter().map(|v| field_str(v, "text")).collect();
                    let distinct: HashSet<&String> = texts.iter().collect();
                    if variants.len() < 2 || distinct.len() < 2 {
                        warnings.push(format!(
                            "{}: 정의 변형이 2개 미만이거나 같은 변형이 중복되어 건너뜀 ({})",
                            label,
                            field_str(&rec, "term")
                        ));
                        continue;
                    }
                    texts.sort();
                    let first = &variants[0];
                    let law = law_of(first);
                    let (art, art_ok) = art_of(first);
                    if !art_ok {
                        warn_art(&label, &law, &mut warnings);
                    }
                    let quote_full = field_str(first, "text");
                    let quote = take_chars(&quote_full, 200);
                    let term = field_str(&rec, "term");
                    let mut parts = vec![quote_full, term.clone()];
                    parts.extend(texts.iter().cloned());
                    let kind = field_str(&rec, "kind");
                    let lean = field_str(&rec, "lean");
                    let grade = field_str(&rec, "grade");
                    let key = fingerprint(&src, &grade, &kind, &law, &art, &parts);
                    items.push(FindingItem {
                        source: src.clone(),
                        grade,
                        kind,
                        law,
                        art,
                        quote,
                        lean,
                        summary: format!("용어 정의가 서로 다르다 (용어: {term})"),
                        key,
                    });
                }
                "fines.jsonl" => {
                    let (Some(amount), Some(cap)) = (amount_of(&rec, "amount"), amount_of(&rec, "cap")) else {
                        warnings.push(format!(
                            "{}: 과태료 amount/cap 이 없거나 숫자가 아니어서 건너뜀 ({})",
                            label,
                            law_of(&rec)
                        ));
                        continue;
                    };
                    if amount <= cap {
                        continue;
                    }
                    let law = law_of(&rec);
                    let (art, art_ok) = art_of(&rec);
                    if !art_ok {
                        warn_art(&label, &law, &mut warnings);
                    }
                    let quote_full = field_str(&rec, "text");
                    let quote = take_chars(&quote_full, 200);
                    let summary = format!("금액 {amount}원이 상한 {cap}원보다 크다");
                    let mut kind = field_str(&rec, "kind");
                    if kind.is_empty() {
                        kind = "fine".into();
                    }
                    let lean = field_str(&rec, "lean");
                    let key = fingerprint(&src, "C", &kind, &law, &art, &[quote_full, summary.clone(), lean.clone()]);
                    items.push(FindingItem {
                        source: src.clone(),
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
                "farkas_conflicts.jsonl" => {
                    let cons: Vec<Value> = rec
                        .get("constraints")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter(|v| v.is_object()).cloned().collect())
                        .unwrap_or_default();
                    if cons.is_empty() {
                        warnings.push(format!("{label}: Farkas 제약이 비어 있어 건너뜀"));
                        continue;
                    }
                    let first = &cons[0];
                    let law = law_of(first);
                    let (art, art_ok) = art_of(first);
                    if !art_ok {
                        warn_art(&label, &law, &mut warnings);
                    }
                    let quote_full = field_str(first, "text");
                    let quote = take_chars(&quote_full, 200);
                    let summary = "기한 제약이 함께 성립할 수 없다".to_string();
                    let kind = field_str(&rec, "kind");
                    let lean = field_str(&rec, "lean");
                    let grade = field_str(&rec, "grade");
                    let mut parts = vec![quote_full];
                    parts.extend(cons.iter().map(|c| field_str(c, "text")));
                    parts.push(summary.clone());
                    parts.push(lean.clone());
                    let key = fingerprint(&src, &grade, &kind, &law, &art, &parts);
                    items.push(FindingItem {
                        source: src.clone(),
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
                _ => {}
            }
        }
    }
    for (label, n) in &art_warned {
        if *n > 3 {
            warnings.push(format!("{label}: 조 코드 경고 {n}건 (앞 3건만 표시)"));
        }
    }
    (items, warnings)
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
            lines.push(format!("| {} | {} | {cnt} |", md_inline(&src), md_inline(&grade)));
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
        lines.push(format!(
            "## {} {}: {} {}",
            md_inline(&it.grade),
            md_inline(&it.kind),
            md_inline(&it.law),
            md_inline(&it.art)
        ));
        lines.push(String::new());
        lines.push(format!("- **요약**: {}", md_inline(&it.summary)));
        lines.push("- **원문 발췌**:".into());
        lines.push(format!("  > {}", md_inline(&it.quote)));
        if !it.lean.is_empty() {
            lines.push(format!("- **Lean 정리**: `{}`", it.lean.replace('`', "'")));
        }
        lines.push(format!("- **출처**: [{}]({})", md_inline(&it.law), law_url(&it.law)));
        lines.push("- [ ] 원문과 같은 뜻인가 (예 / 아니오 / 잘 모르겠음)".into());
        lines.push(String::new());
    }
    lines.join("\n")
}

fn sort_key<'a>(it: &'a FindingItem) -> (&'a str, &'a str, &'a str, &'a str, &'a str, &'a str) {
    (
        &it.grade,
        &it.source,
        &it.kind,
        &it.law,
        &it.art,
        &it.key,
    )
}

pub fn render_diff(old_dir: &Path, new_dir: &Path) -> String {
    let old_items = findings(old_dir).0;
    let new_items = findings(new_dir).0;
    // 같은 키가 1건에서 2건으로 늘어난 변화를 접지 않도록 개수로 센다.
    let count = |items: &[FindingItem]| -> HashMap<String, usize> {
        let mut m: HashMap<String, usize> = HashMap::new();
        for it in items {
            *m.entry(it.key.clone()).or_insert(0) += 1;
        }
        m
    };
    let old_counts = count(&old_items);
    let new_counts = count(&new_items);
    let first_of = |items: &[FindingItem]| -> HashMap<String, FindingItem> {
        items.iter().map(|i| (i.key.clone(), i.clone())).collect()
    };
    let old_first = first_of(&old_items);
    let new_first = first_of(&new_items);

    // (이번에 늘어난 수, 이후 전체 수, 항목)
    let mut added: Vec<(usize, usize, FindingItem)> = Vec::new();
    for (k, n) in &new_counts {
        let before = old_counts.get(k).copied().unwrap_or(0);
        if *n > before {
            added.push((*n - before, *n, new_first[k].clone()));
        }
    }
    let mut removed: Vec<(usize, usize, FindingItem)> = Vec::new();
    for (k, n) in &old_counts {
        let after = new_counts.get(k).copied().unwrap_or(0);
        if *n > after {
            removed.push((*n - after, *n, old_first[k].clone()));
        }
    }
    let order = |a: &(usize, usize, FindingItem), b: &(usize, usize, FindingItem)| {
        (sort_key(&a.2), a.0).cmp(&(sort_key(&b.2), b.0))
    };
    added.sort_by(order);
    removed.sort_by(order);

    let added_total: usize = added.iter().map(|(n, _, _)| *n).sum();
    let removed_total: usize = removed.iter().map(|(n, _, _)| *n).sum();
    let mut lines = vec![format!("## 새로 생긴 항목 ({added_total})"), String::new()];
    for (n, total, it) in &added {
        let _ = n;
        let more = if *total > 1 { format!(" (전체 {total}건)") } else { String::new() };
        lines.push(format!(
            "- {} {} {} {}{more}",
            md_inline(&it.grade),
            md_inline(&it.kind),
            md_inline(&it.law),
            md_inline(&it.art)
        ));
    }
    lines.push(String::new());
    lines.push(format!("## 사라진 항목 ({removed_total})"));
    lines.push(String::new());
    for (n, total, it) in &removed {
        let _ = n;
        let more = if *total > 1 { format!(" (전체 {total}건)") } else { String::new() };
        lines.push(format!(
            "- {} {} {} {}{more}",
            md_inline(&it.grade),
            md_inline(&it.kind),
            md_inline(&it.law),
            md_inline(&it.art)
        ));
    }
    lines.push(String::new());
    lines.push("## 범위 변화".into());
    lines.push(String::new());

    let read_cov = |dir: &Path| -> Result<Value, String> {
        let p = dir.join("coverage.json");
        if !p.is_file() {
            return Err("없음".into());
        }
        let txt = fs::read_to_string(&p).map_err(|e| format!("읽기 실패 ({e})"))?;
        let v: Value = serde_json::from_str(&txt).map_err(|_| "손상(JSON 해석 실패)".to_string())?;
        if !v.is_object() {
            return Err("손상(객체가 아님)".into());
        }
        Ok(v)
    };
    let oc = read_cov(old_dir);
    let nc = read_cov(new_dir);
    match (&oc, &nc) {
        (Ok(o), Ok(n)) => {
            for metric in ["units", "parsed", "coverage"] {
                let ov = o.get(metric).and_then(|v| match v {
                    Value::Number(n) => n.as_f64(),
                    Value::String(s) => s.trim().parse::<f64>().ok(),
                    _ => None,
                });
                let nv = n.get(metric).and_then(|v| match v {
                    Value::Number(n) => n.as_f64(),
                    Value::String(s) => s.trim().parse::<f64>().ok(),
                    _ => None,
                });
                match (ov, nv) {
                    (Some(ov), Some(nv)) => {
                        let diff = nv - ov;
                        let sign = if diff > 0.0 { "+" } else { "" };
                        if diff.fract() == 0.0 {
                            lines.push(format!("- {metric}: {sign}{}", diff as i64));
                        } else {
                            lines.push(format!("- {metric}: {sign}{diff:.4}"));
                        }
                    }
                    (o, n) => {
                        lines.push(format!(
                            "- {metric}: 비교 불가 (이전 {}, 이후 {})",
                            if o.is_none() { "값 없음" } else { "값 있음" },
                            if n.is_none() { "값 없음" } else { "값 있음" }
                        ));
                    }
                }
            }
        }
        _ => {
            let desc = |r: &Result<Value, String>| match r {
                Ok(_) => "정상".to_string(),
                Err(e) => e.clone(),
            };
            lines.push(format!("- 이전 빌드 coverage.json: {}", desc(&oc)));
            lines.push(format!("- 새 빌드 coverage.json: {}", desc(&nc)));
            lines.push("- coverage.json이 양쪽 모두 있어야 범위 변화를 비교할 수 있음".into());
        }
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
    if diff.is_some() && reviewed_path.is_some() {
        // 조용히 무시하지 않는다.
        eprintln!("render-review: --reviewed 는 --build 와 함께만 쓸 수 있습니다");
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
        let root = Path::new(&bdir);
        if !root.is_dir() {
            eprintln!("render-review: --build 디렉터리가 없음: {bdir}");
            return 2;
        }
        let (all, warnings) = findings(root);
        for w in &warnings {
            eprintln!("render-review: 경고: {w}");
        }
        if all.is_empty() && warnings.is_empty() && candidate_files(root).is_empty() {
            eprintln!("render-review: --build 에 검토할 산출물이 없음: {bdir}");
            return 1;
        }
        let pending = all.iter().filter(|it| !reviewed.contains(&it.key)).count();
        let warn = if warnings.is_empty() {
            String::new()
        } else {
            format!(" (경고 {}건)", warnings.len())
        };
        (
            render_cards(&all, &reviewed),
            format!("검토 카드 생성 완료: 전체 {}건 중 미검토 {pending}건{warn}", all.len()),
        )
    } else {
        let (od, nd) = diff.unwrap();
        for d in [&od, &nd] {
            if !Path::new(d).is_dir() {
                eprintln!("render-review: --diff 디렉터리가 없음: {d}");
                return 2;
            }
        }
        let (_, mut w) = findings(Path::new(&od));
        let (_, w2) = findings(Path::new(&nd));
        w.extend(w2);
        for x in &w {
            eprintln!("render-review: 경고: {x}");
        }
        (render_diff(Path::new(&od), Path::new(&nd)), "빌드 간 차이 분석 완료".into())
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

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("klaw_review_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn art_label_formats_correctly() {
        assert_eq!(art_label(0), "부칙");
        assert_eq!(art_label(3000), "제3조");
        assert_eq!(art_label(3002), "제3조의2");
        // 제0조의999·제0조의-1 은 실제 조문 라벨이 아니다.
        assert_eq!(art_label(999), "미상");
        assert_eq!(art_label(-1), "미상");
        assert_eq!(art_of(&serde_json::json!({"art": 5000.0})).0, "제5조");
        assert_eq!(art_of(&serde_json::json!({"art": 5000.5})).0, "미상");
    }

    #[test]
    fn stale_shard_dirs_are_skipped_when_summary_says_no_shards() {
        let dir = tmp("shards");
        fs::create_dir_all(dir.join("p00")).unwrap();
        fs::write(dir.join("faults.jsonl"), "{}\n").unwrap();
        fs::write(dir.join("p00/faults.jsonl"), "{}\n").unwrap();
        let rels = |d: &Path| -> Vec<String> {
            candidate_files(d).into_iter().map(|(r, _)| r).collect()
        };
        // 요약이 없으면 옛 동작대로 샤드도 수집한다.
        assert!(rels(&dir).iter().any(|r| r.contains("p00")), "{:?}", rels(&dir));
        // 비샤드 재빌드 요약이면 남은 옛 샤드를 수집하지 않는다.
        fs::write(dir.join("summary.json"), "{\"shards\": []}").unwrap();
        assert!(!rels(&dir).iter().any(|r| r.contains("p00")), "{:?}", rels(&dir));
        fs::write(dir.join("summary.json"), "{}").unwrap();
        assert!(!rels(&dir).iter().any(|r| r.contains("p00")), "{:?}", rels(&dir));
        // 샤드 빌드 요약이면 수집한다.
        fs::write(dir.join("summary.json"), "{\"shards\": [{}]}").unwrap();
        assert!(rels(&dir).iter().any(|r| r.contains("p00")), "{:?}", rels(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn grade_is_part_of_the_review_key() {
        let dir = tmp("grade");
        let body = |g: &str| {
            format!("{{\"grade\":\"{g}\",\"kind\":\"danglingArticle\",\"law_name\":\"시험법\",\"art\":5000,\"quote\":\"제99조를 인용한다\",\"msg\":\"없는 조\"}}\n")
        };
        fs::write(dir.join("faults.jsonl"), body("A")).unwrap();
        let a = findings(&dir).0;
        fs::write(dir.join("faults.jsonl"), body("B")).unwrap();
        let b = findings(&dir).0;
        assert_eq!(a.len(), 1);
        assert_ne!(a[0].key, b[0].key, "등급이 바뀌면 검토 키도 바뀌어야 한다");
        // 이미 A 로 검토했어도 B 는 다시 카드로 나온다.
        let reviewed: HashSet<String> = [a[0].key.clone()].into_iter().collect();
        let md = render_cards(&b, &reviewed);
        assert!(md.contains("## B danglingArticle: 시험법 제5조"), "{md}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_counts_duplicates_and_late_changes() {
        let old = tmp("diff_old");
        let new = tmp("diff_new");
        let row = |q: &str| {
            format!(
                "{{\"grade\":\"A\",\"kind\":\"danglingArticle\",\"law_name\":\"시험법\",\"art\":5000,\"quote\":\"{q}\",\"msg\":\"없는 조\"}}\n"
            )
        };
        fs::write(old.join("faults.jsonl"), row(&"가".repeat(250))).unwrap();
        // 같은 조문·같은 앞 60자, 뒤쪽만 다른 문장: 키가 달라져야 한다.
        let mut changed = "가".repeat(250);
        changed.push('나');
        fs::write(new.join("faults.jsonl"), row(&"가".repeat(250)) + &row(&changed)).unwrap();
        let d = render_diff(&old, &new);
        assert!(d.contains("새로 생긴 항목 (1)"), "{d}");

        // 같은 항목이 1건에서 2건으로 늘어난 경우
        fs::write(new.join("faults.jsonl"), row(&"가".repeat(250)) + &row(&"가".repeat(250))).unwrap();
        let d = render_diff(&old, &new);
        assert!(d.contains("새로 생긴 항목 (1)"), "{d}");
        assert!(d.contains("전체 2건"), "{d}");
        let _ = fs::remove_dir_all(&old);
        let _ = fs::remove_dir_all(&new);
    }

    #[test]
    fn diff_order_is_deterministic_when_only_kind_differs_929() {
        let old = tmp("diff_kind_old");
        let new = tmp("diff_kind_new");
        // 등급·출처·법령·조문이 같고 kind 만 다른 항목들: 정렬 키에 kind 가 없으면
        // HashMap 순회 순서대로 나와 실행마다 줄 순서가 바뀐다.
        let mut body = String::new();
        for k in ["kindf", "kindb", "kinde", "kinda", "kindd", "kindc"] {
            body.push_str(&format!(
                "{{\"grade\":\"A\",\"kind\":\"{k}\",\"law_name\":\"시험법\",\"art\":5000,\"quote\":\"제99조를 인용한다\",\"msg\":\"없는 조\"}}\n"
            ));
        }
        fs::write(new.join("faults.jsonl"), &body).unwrap();
        let d = render_diff(&old, &new);
        let pos = |k: &str| d.find(k).unwrap_or_else(|| panic!("{k} 없음: {d}"));
        let order = ["kinda", "kindb", "kindc", "kindd", "kinde", "kindf"];
        for pair in order.windows(2) {
            assert!(pos(pair[0]) < pos(pair[1]), "{} 가 {} 보다 뒤에 나옴", pair[0], pair[1]);
        }
        // 두 번 울려도 같은 결과다.
        assert_eq!(d, render_diff(&old, &new));
        let _ = fs::remove_dir_all(&old);
        let _ = fs::remove_dir_all(&new);
    }

    #[test]
    fn conflict_keys_include_the_other_side() {
        let old = tmp("conf_old");
        let new = tmp("conf_new");
        let row = |other: &str| {
            format!(
                "{{\"grade\":\"B\",\"kind\":\"duty\",\"a\":{{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"하여야 한다\"}},\"b\":{{\"law\":\"다른법\",\"art\":2000,\"text\":\"{other}\"}}}}\n"
            )
        };
        fs::write(old.join("conflicts.jsonl"), row("하면 된다")).unwrap();
        fs::write(new.join("conflicts.jsonl"), row("해서는 안 된다")).unwrap();
        let d = render_diff(&old, &new);
        assert!(d.contains("새로 생긴 항목 (1)") && d.contains("사라진 항목 (1)"), "{d}");
        let _ = fs::remove_dir_all(&old);
        let _ = fs::remove_dir_all(&new);
    }

    #[test]
    fn skips_non_object_and_incomplete_rows_with_warnings() {
        let dir = tmp("bad");
        fs::write(
            dir.join("faults.jsonl"),
            "123\nnull\n[]\n{\"grade\":\"A\",\"kind\":\"danglingArticle\",\"law_name\":\"시험법\",\"art\":1000,\"quote\":\"제9조\",\"msg\":\"m\"}\n",
        )
        .unwrap();
        fs::write(
            dir.join("conflicts.jsonl"),
            "{\"grade\":\"B\",\"kind\":\"duty\",\"a\":{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"가\"}}\n",
        )
        .unwrap();
        fs::write(dir.join("definition_conflicts.jsonl"), "{\"grade\":\"C\",\"term\":\"가\",\"variants\":[{\"text\":\"하나\"}]}\n").unwrap();
        fs::write(dir.join("farkas_conflicts.jsonl"), "{\"grade\":\"C\",\"constraints\":[]}\n").unwrap();
        fs::write(dir.join("fines.jsonl"), "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"과태료\"}\n").unwrap();
        let (items, warnings) = findings(&dir);
        assert_eq!(items.len(), 1, "정상 행만 카드가 된다: {items:?}");
        assert!(warnings.len() >= 6, "건너뛴 이유를 남긴다: {warnings:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fines_accept_numeric_strings_and_require_both_bounds() {
        let dir = tmp("fines");
        fs::write(
            dir.join("fines.jsonl"),
            concat!(
                "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"과태료\",\"amount\":\"1,000,000\",\"cap\":\"500,000\"}\n",
                "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"상한 없음\",\"amount\":1000}\n",
                "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"둘 다 없음\"}\n",
                "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"정상 범위\",\"amount\":100,\"cap\":200}\n"
            ),
        )
        .unwrap();
        let (items, warnings) = findings(&dir);
        assert_eq!(items.len(), 1);
        assert!(items[0].summary.contains("1000000"), "{}", items[0].summary);
        assert_eq!(warnings.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn definition_and_farkas_rows_are_rendered_with_all_variants() {
        let dir = tmp("defs");
        fs::write(
            dir.join("definition_conflicts.jsonl"),
            concat!(
                "{\"grade\":\"C\",\"term\":\"가\",\"variants\":[{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"가를 말한다\"},{\"law_name\":\"시험법\",\"art\":2000,\"text\":\"가를 뜻한다\"}]}\n",
                "{\"grade\":\"C\",\"term\":\"나\",\"variants\":[{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"나\"},{\"law_name\":\"시험법\",\"art\":2000,\"text\":\"나\"}]}\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("farkas_conflicts.jsonl"),
            "{\"grade\":\"C\",\"constraints\":[{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"5일 이내\"},{\"law_name\":\"시험법\",\"art\":2000,\"text\":\"10일 전\"}]}\n",
        )
        .unwrap();
        let (items, warnings) = findings(&dir);
        assert_eq!(items.len(), 2, "{items:?}");
        assert_eq!(warnings.len(), 1);
        let def = items.iter().find(|i| i.source == "definition_conflicts.jsonl").unwrap();
        let fk = items.iter().find(|i| i.source == "farkas_conflicts.jsonl").unwrap();
        assert_ne!(def.key, fk.key);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn art_warning_cap_reports_overflow_and_faults_warning_uses_law_name_912() {
        let dir = tmp("artcap");
        let mut body = String::new();
        for i in 0..5 {
            body.push_str(&format!(
                "{{\"grade\":\"A\",\"kind\":\"k\",\"law_name\":\"시험법\",\"art\":null,\"quote\":\"인용문 {i}호\",\"msg\":\"m\"}}\n"
            ));
        }
        fs::write(dir.join("faults.jsonl"), body).unwrap();
        let (items, warnings) = findings(&dir);
        assert_eq!(items.len(), 5);
        let cap_lines: Vec<&String> = warnings.iter().filter(|w| w.contains("조 코드가 없거나 잘못됨")).collect();
        assert_eq!(cap_lines.len(), 3, "파일당 3건까지 보여 준다: {warnings:?}");
        assert!(
            cap_lines.iter().all(|w| w.contains("(시험법)") && !w.contains("인용문")),
            "법령 자리에 인용문이 아니라 법령명이 와야 한다: {cap_lines:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("조 코드 경고 5건")),
            "초과분 총수를 남긴다: {warnings:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn escaping_and_urls_are_safe() {
        let dir = tmp("escape");
        fs::write(
            dir.join("faults.jsonl"),
            "{\"grade\":\"A\",\"kind\":\"k|\",\"law_name\":\"..\",\"art\":1000,\"quote\":\"첫 줄\\n둘째 | 줄 `코드` [링크]\",\"msg\":\"m\"}\n",
        )
        .unwrap();
        let (items, _) = findings(&dir);
        let md = render_cards(&items, &HashSet::new());
        assert!(md.contains("k\\|"), "{md}");
        assert!(md.contains("첫 줄 둘째 \\| 줄 \\`코드\\` \\[링크\\]"), "{md}");
        assert!(!law_url("..").ends_with("/.."), "{}", law_url(".."));
        assert!(law_url("..").contains("%2E%2E"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn coverage_status_distinguishes_missing_corrupt_and_values() {
        let old = tmp("cov_old");
        let new = tmp("cov_new");
        fs::write(old.join("coverage.json"), "{\"units\":100,\"parsed\":\"90\",\"coverage\":0.9}\n").unwrap();
        fs::write(new.join("coverage.json"), "{\"units\":103,\"parsed\":91}\n").unwrap();
        let d = render_diff(&old, &new);
        assert!(d.contains("- units: +3"), "{d}");
        assert!(d.contains("- parsed: +1"), "{d}");
        assert!(d.contains("- coverage: 비교 불가"), "{d}");

        fs::write(new.join("coverage.json"), "{깨짐").unwrap();
        let d = render_diff(&old, &new);
        assert!(d.contains("손상"), "{d}");
        assert!(!d.contains("양쪽 모두 없거나"), "손상과 부재를 같은 문구로 처리하지 않는다: {d}");

        fs::remove_file(new.join("coverage.json")).unwrap();
        let d = render_diff(&old, &new);
        assert!(d.contains("이전 빌드 coverage.json: 정상") && d.contains("새 빌드 coverage.json: 없음"), "{d}");
        let _ = fs::remove_dir_all(&old);
        let _ = fs::remove_dir_all(&new);
    }

    #[test]
    fn scans_subdirectories_when_root_has_no_artifacts() {
        let root = tmp("scan");
        fs::create_dir_all(root.join("law")).unwrap();
        fs::create_dir_all(root.join("ordin/sem")).unwrap();
        fs::write(
            root.join("law/faults.jsonl"),
            "{\"grade\":\"A\",\"kind\":\"danglingArticle\",\"law_name\":\"시험법\",\"art\":1000,\"quote\":\"제9조\",\"msg\":\"m\"}\n",
        )
        .unwrap();
        // sem 폴더 안의 산출물은 검토 대상이 아니다.
        fs::write(root.join("ordin/sem/faults.jsonl"), "{\"grade\":\"A\",\"kind\":\"x\",\"law_name\":\"무시\",\"art\":1000,\"quote\":\"q\"}\n").unwrap();
        let (items, _) = findings(&root);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source, "law/faults.jsonl");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn run_rejects_reviewed_with_diff_and_empty_build() {
        let dir = tmp("run");
        assert_eq!(run(&["--diff".into(), dir.to_string_lossy().into_owned(), dir.to_string_lossy().into_owned(), "--reviewed".into(), dir.join("r.json").to_string_lossy().into_owned(), "--out".into(), dir.join("o.md").to_string_lossy().into_owned()]), 2);
        // 산출물이 하나도 없는 빌드 디렉터리는 조용히 0건으로 성공하지 않는다.
        assert_eq!(run(&["--build".into(), dir.to_string_lossy().into_owned(), "--out".into(), dir.join("o.md").to_string_lossy().into_owned()]), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn renders_cards_and_diff() {
        let dir = tmp("cards");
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
        let items = findings(&old).0;
        assert_eq!(items.len(), 1);
        let md = render_cards(&items, &HashSet::new());
        assert!(md.contains("시험법 제5조"));
        let d = render_diff(&old, &new);
        assert!(d.contains("새로 생긴 항목 (1)") && d.contains("사라진 항목 (1)"));
        let _ = fs::remove_dir_all(&dir);
    }
}

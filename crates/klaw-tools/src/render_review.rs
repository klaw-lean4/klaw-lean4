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
    dir.file_name()
        .and_then(|n| n.to_str())
        .and_then(crate::ir_metrics::shard_index)
        .is_some()
}

/// 같은 부모 아래 같은 번호의 샤드 별칭(`p00`·`p000`) 중 수집에서 뺄 폴더.
/// 함께 수집하면 같은 발견이 카드로 두 번 나온다 (#870, INV-02).
fn shard_alias_drops(dirs: &[PathBuf], warnings: &mut Vec<String>) -> HashSet<PathBuf> {
    let mut by_index: std::collections::BTreeMap<u64, Vec<PathBuf>> = Default::default();
    for d in dirs {
        if let Some(idx) = d
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(crate::ir_metrics::shard_index)
        {
            by_index.entry(idx).or_default().push(d.clone());
        }
    }
    let mut drops = HashSet::new();
    for (idx, mut group) in by_index {
        if group.len() < 2 {
            continue;
        }
        group.sort();
        let canon = crate::ir_metrics::canonical_shard_name(idx);
        let kept = group
            .iter()
            .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(canon.as_str()))
            .cloned();
        for p in &group {
            if Some(p) != kept.as_ref() {
                warnings.push(format!(
                    "{}번 샤드 별칭 폴더를 수집에서 뺌: {}",
                    idx,
                    p.display()
                ));
                drops.insert(p.clone());
            }
        }
    }
    drops
}

/// 부모 폴더의 `summary.json` 이 샤드 빌드라고 말할 때만 `p00..` 샤드를 수집한다.
/// 비샤드 재빌드 뒤 남은 옛 샤드 폴더를 함께 수집하면 낡은 발견이 섞인다.
/// 요약이 없으면 샤드만으로 판단하고, 요약이 손상됐으면 옛 샤드를 수집하지 않고 경고한다 (#990 리뷰).
fn shards_active(dir: &Path, warnings: &mut Vec<String>) -> bool {
    let top = dir.join("summary.json");
    match fs::symlink_metadata(&top) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
        Ok(m) if !m.file_type().is_file() => {
            warnings.push(format!(
                "{}: summary.json 이 정규 파일이 아님",
                dir.display()
            ));
            return false;
        }
        Err(e) => {
            warnings.push(format!(
                "{}: summary.json 을 볼 수 없음 ({e})",
                dir.display()
            ));
            return false;
        }
        _ => {}
    }
    match fs::read_to_string(&top)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        Some(Value::Object(obj)) => match obj.get("shards") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x > 0.0),
            Some(Value::String(s)) => {
                let t = s.trim();
                !(t.is_empty() || t == "0")
            }
            Some(Value::Null) => false,
            Some(other) => {
                warnings.push(format!(
                    "{}: summary.json shards 형식이 잘못됨 ({other})",
                    dir.display()
                ));
                false
            }
        },
        _ => {
            warnings.push(format!(
                "{}: summary.json 이 손상돼 샤드를 수집하지 않음",
                dir.display()
            ));
            false
        }
    }
}

/// 후보 파일 목록. 최상위에 파일이 있어도 하위 코퍼스 산출물을 함께 모은다.
fn candidate_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut warnings = Vec::new();
    candidate_files_warn(root, &mut warnings)
}

fn candidate_files_warn(root: &Path, warnings: &mut Vec<String>) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for name in SOURCES {
        let p = root.join(name);
        if p.is_file() {
            out.push(((*name).to_string(), p));
        }
    }
    let mut queue: Vec<(PathBuf, usize)> = Vec::new();
    match fs::read_dir(root) {
        Ok(rd) => {
            let top_dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            // 비활성 샤드(상위 summary가 샤드 빌드가 아님을 말함)의 잔재는 어차피 수집하지
            // 않으므로 별칭 중복 경고도 남기지 않는다 (#870).
            let shards_on =
                !top_dirs.iter().any(|p| is_shard_dir(p)) || shards_active(root, warnings);
            let drops = if shards_on {
                shard_alias_drops(&top_dirs, warnings)
            } else {
                HashSet::new()
            };
            for p in top_dirs {
                if drops.contains(&p) {
                    continue;
                }
                if p.is_dir() {
                    // 최상위에도 하위와 같은 제외 규칙을 적용한다 (#870).
                    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    if name.starts_with('.') || SKIP_DIRS.contains(&name) {
                        continue;
                    }
                    if is_shard_dir(&p) && !shards_on {
                        continue;
                    }
                    queue.push((p, 1));
                }
            }
        }
        Err(e) => warnings.push(format!("빌드 폴더를 읽지 못함: {e}")),
    }
    queue.sort();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    // 루트로 돌아오는 심볼릭 링크가 같은 파일을 두 번 세지 않게 루트도 방문 집합에 넣는다 (#870).
    if let Ok(c) = fs::canonicalize(root) {
        seen_dirs.insert(c);
    }
    while let Some((dir, depth)) = queue.pop() {
        if depth > SCAN_DEPTH {
            warnings.push(format!(
                "깊이 제한({SCAN_DEPTH})을 넘어 폴더를 건너뜀: {}",
                dir.display()
            ));
            continue;
        }
        let canon = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !seen_dirs.insert(canon) {
            continue;
        }
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                warnings.push(format!("폴더를 읽지 못함 ({}): {e}", dir.display()));
                continue;
            }
        };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        let sub_dirs: Vec<PathBuf> = entries.iter().filter(|p| p.is_dir()).cloned().collect();
        // 비활성 샤드 잔재에서는 어차피 수집하지 않으므로 별칭 중복 경고를 남기지 않는다 (#870).
        let shards_on = !sub_dirs.iter().any(|p| is_shard_dir(p)) || shards_active(&dir, warnings);
        let drops = if shards_on {
            shard_alias_drops(&sub_dirs, warnings)
        } else {
            HashSet::new()
        };
        for p in entries {
            if drops.contains(&p) {
                continue;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if p.is_dir() {
                if name.starts_with('.') || SKIP_DIRS.contains(&name) {
                    continue;
                }
                if is_shard_dir(&p) && !shards_on {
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
    let txt = txt.strip_prefix('\u{feff}').unwrap_or(&txt);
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

/// 키 구분자와 충돌하지 않게 `%` 와 `|` 를 인코딩한다 (#870).
fn key_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' => out.push_str("%25"),
            '|' => out.push_str("%7C"),
            '\n' | '\r' | '\t' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn fingerprint(
    source: &str,
    grade: &str,
    kind: &str,
    law: &str,
    art: &str,
    parts: &[String],
) -> String {
    let mut h = Sha256::new();
    for p in parts {
        // 길이를 함께 해시해 구분자 없는 값 사이의 경계 충돌을 막는다.
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    let digest: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>().chars().take(12).collect();
    let q60: String = parts
        .first()
        .map(|s| s.chars().take(60).collect())
        .unwrap_or_default();
    format!(
        "{}|{}|{}|{}|{}|{}|{digest}",
        key_field(source),
        key_field(kind),
        key_field(grade),
        key_field(law),
        key_field(art),
        key_field(&q60)
    )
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

/// 금액·상한: 정수 숫자와 정수 문자열을 받는다. 문자를 지워 값을 바꾸지 않는다 (#870).
/// `1e9`·`100만원`·소수는 해석하지 않는다. 쉼표와 공백만 허용한다.
fn amount_of(v: &Value, k: &str) -> Option<i128> {
    match v.get(k) {
        Some(Value::Number(n)) => n
            .as_i64()
            .map(|x| x as i128)
            .or_else(|| n.as_u64().map(|x| x as i128)),
        Some(Value::String(s)) => {
            let t: String = s
                .chars()
                .filter(|c| *c != ',' && !c.is_whitespace())
                .collect();
            if t.is_empty() {
                return None;
            }
            let digits = t.strip_prefix('-').unwrap_or(&t);
            if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            t.parse::<i128>().ok()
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
    for (label, path) in candidate_files_warn(dir, &mut warnings) {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let rows = load_jsonl(&path, &label, &mut warnings);
        let src = label.clone();
        for rec in rows {
            match name {
                "faults.jsonl" => {
                    if rec.as_object().map_or(true, |m| m.is_empty()) {
                        warnings.push(format!("{label}: 빈 fault 행을 건너뜀"));
                        continue;
                    }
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
                    // 인용 대상(dst/target)만 바뀐 변화도 다른 검토 키가 되게 한다.
                    let target = format!(
                        "{}|{}|{}|{}",
                        field_str(&rec, "dst"),
                        field_str(&rec, "dst_name"),
                        field_str(&rec, "dst_art"),
                        field_str(&rec, "target_art")
                    );
                    let key = fingerprint(
                        &src,
                        &grade,
                        &kind,
                        &law,
                        &art,
                        &[quote_full, msg.clone(), lean.clone(), target],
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
                    let (Some(side_a), Some(side_b)) = (object_at(&rec, "a"), object_at(&rec, "b"))
                    else {
                        warnings.push(format!("{label}: 충돌 상대측(a/b)이 없어 건너뜀"));
                        continue;
                    };
                    if side_a == side_b {
                        warnings.push(format!("{label}: 양쪽이 같은 자기 충돌을 건너뜀"));
                        continue;
                    }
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
                    let raw = rec
                        .get("variants")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let dropped = raw.iter().filter(|v| !v.is_object()).count();
                    if dropped > 0 {
                        warnings.push(format!(
                            "{label}: 정의 변형 가운데 객체가 아닌 항목 {dropped}개를 버림"
                        ));
                    }
                    let mut variants: Vec<Value> =
                        raw.into_iter().filter(|v| v.is_object()).collect();
                    let mut texts: Vec<String> = variants
                        .iter()
                        .map(|v| {
                            let t = field_str(v, "text");
                            if t.is_empty() {
                                field_str(v, "quote")
                            } else {
                                t
                            }
                        })
                        .collect();
                    let distinct: HashSet<&String> =
                        texts.iter().filter(|t| !t.is_empty()).collect();
                    if variants.len() < 2 || distinct.len() < 2 {
                        warnings.push(format!(
                            "{}: 정의 변형이 2개 미만이거나 같은 변형이 중복되어 건너뜀 ({})",
                            label,
                            field_str(&rec, "term")
                        ));
                        continue;
                    }
                    // 입력 순서가 바뀌어도 키가 바뀌지 않게 (법, 조, 본문) 순으로 정렬한다 (#870).
                    variants.sort_by_key(|v| {
                        (
                            law_of(v),
                            art_of(v).0,
                            field_str(v, "text"),
                            field_str(v, "quote"),
                        )
                    });
                    texts.sort();
                    let first = &variants[0];
                    let law = law_of(first);
                    let (art, art_ok) = art_of(first);
                    if !art_ok {
                        warn_art(&label, &law, &mut warnings);
                    }
                    let quote_full = {
                        let t = field_str(first, "text");
                        if t.is_empty() {
                            field_str(first, "quote")
                        } else {
                            t
                        }
                    };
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
                    let (Some(amount), Some(cap)) =
                        (amount_of(&rec, "amount"), amount_of(&rec, "cap"))
                    else {
                        warnings.push(format!(
                            "{}: 과태료 amount/cap 이 없거나 숫자가 아니어서 건너뜀 ({})",
                            label,
                            law_of(&rec)
                        ));
                        continue;
                    };
                    if amount < 0 || cap < 0 {
                        warnings.push(format!(
                            "{}: 과태료 금액·상한이 음수여서 건너뜀 ({})",
                            label,
                            law_of(&rec)
                        ));
                        continue;
                    }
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
                    let key = fingerprint(
                        &src,
                        "C",
                        &kind,
                        &law,
                        &art,
                        &[quote_full, summary.clone(), lean.clone()],
                    );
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
                    let raw = rec
                        .get("constraints")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let dropped = raw.iter().filter(|v| !v.is_object()).count();
                    if dropped > 0 {
                        warnings.push(format!(
                            "{label}: Farkas 제약 가운데 객체가 아닌 항목 {dropped}개를 버림"
                        ));
                    }
                    let mut cons: Vec<Value> = raw.into_iter().filter(|v| v.is_object()).collect();
                    if cons.is_empty() {
                        warnings.push(format!("{label}: Farkas 제약이 비어 있어 건너뜀"));
                        continue;
                    }
                    // 입력 순서가 바뀌어도 키가 바뀌지 않게 정렬한다 (#870).
                    cons.sort_by_key(|v| (law_of(v), art_of(v).0, field_str(v, "text")));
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
        *counts
            .entry((it.source.clone(), it.grade.clone()))
            .or_insert(0) += 1;
    }
    if !counts.is_empty() {
        lines.push("| 출처 | 등급 | 건수 |".into());
        lines.push("|------|------|------|".into());
        for ((src, grade), cnt) in counts {
            lines.push(format!(
                "| {} | {} | {cnt} |",
                md_inline(&src),
                md_inline(&grade)
            ));
        }
        lines.push(String::new());
    }

    let mut pending: Vec<&FindingItem> = items
        .iter()
        .filter(|it| !reviewed.contains(&it.key))
        .collect();
    pending.sort_by(|a, b| {
        (&a.grade, &a.source, &a.law, &a.art, &a.kind, &a.key)
            .cmp(&(&b.grade, &b.source, &b.law, &b.art, &b.kind, &b.key))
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
            // Lean 필드의 줄바꿈도 카드 안 가짜 제목·항목을 만들지 못하게 공백으로 바꾼다 (#870).
            let lean_safe: String = it
                .lean
                .chars()
                .map(|c| match c {
                    '`' => '\'',
                    '\n' | '\r' | '\t' => ' ',
                    c => c,
                })
                .collect();
            lines.push(format!("- **Lean 정리**: `{lean_safe}`"));
        }
        lines.push(format!(
            "- **출처**: [{}]({})",
            md_inline(&it.law),
            law_url(&it.law)
        ));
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
        (sort_key(&a.2), &a.2.kind, &a.2.key, a.0).cmp(&(sort_key(&b.2), &b.2.kind, &b.2.key, b.0))
    };
    added.sort_by(order);
    removed.sort_by(order);

    let added_total: usize = added.iter().map(|(n, _, _)| *n).sum();
    let removed_total: usize = removed.iter().map(|(n, _, _)| *n).sum();
    let mut lines = vec![format!("## 새로 생긴 항목 ({added_total})"), String::new()];
    for (n, total, it) in &added {
        let _ = n;
        let more = if *total > 1 {
            format!(" (전체 {total}건)")
        } else {
            String::new()
        };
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
        let more = if *total > 1 {
            format!(" (전체 {total}건)")
        } else {
            String::new()
        };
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
        let v: Value =
            serde_json::from_str(&txt).map_err(|_| "손상(JSON 해석 실패)".to_string())?;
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
                            if o.is_none() {
                                "값 없음"
                            } else {
                                "값 있음"
                            },
                            if n.is_none() {
                                "값 없음"
                            } else {
                                "값 있음"
                            }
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

    // 출력 파일이 입력 산출물이나 검토 기록 파일과 같으면 그 파일을 마크다운으로 덮어쓴다 (#870).
    let same_path = |a: &Path, b: &Path| -> bool {
        let norm = |p: &Path| -> PathBuf {
            fs::canonicalize(p).unwrap_or_else(|_| {
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    std::env::current_dir().unwrap_or_default().join(p)
                }
            })
        };
        if norm(a) == norm(b) {
            return true;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) {
                if ma.dev() == mb.dev() && ma.ino() == mb.ino() {
                    return true;
                }
            }
        }
        false
    };
    let out_p = Path::new(&out_file);
    let protected: Vec<PathBuf> = if let Some(bdir) = &build {
        let mut v: Vec<PathBuf> = candidate_files(Path::new(bdir))
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        // coverage.json·summary.json 도 입력 산출물이라 덮어쓰지 않는다.
        v.push(Path::new(bdir).join("coverage.json"));
        v.push(Path::new(bdir).join("summary.json"));
        if let Some(rp) = &reviewed_path {
            v.push(PathBuf::from(rp));
        }
        v
    } else {
        let (od, nd) = diff.as_ref().unwrap();
        let mut v: Vec<PathBuf> = Vec::new();
        for d in [od, nd] {
            v.extend(candidate_files(Path::new(d)).into_iter().map(|(_, p)| p));
            v.push(Path::new(d).join("coverage.json"));
            v.push(Path::new(d).join("summary.json"));
        }
        v
    };
    for p in &protected {
        if same_path(out_p, p) {
            eprintln!(
                "render-review: 출력 경로가 입력 파일과 같습니다: {}",
                p.display()
            );
            return 2;
        }
    }

    let mut exit_code = 0;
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
        if all.is_empty() {
            if candidate_files(root).is_empty() {
                eprintln!("render-review: --build 에 검토할 산출물이 없음: {bdir}");
            } else {
                // 손상 입력만 있어 카드가 비면 성공으로 끝내지 않는다 (#870).
                eprintln!(
                    "render-review: --build 에서 카드로 만들 수 있는 항목이 0건입니다 (경고 {}건): {bdir}",
                    warnings.len()
                );
            }
            return 1;
        }
        if !warnings.is_empty() {
            // diff 모드와 같은 기준: 경고가 있으면 성공으로 끝내지 않는다.
            exit_code = 1;
        }
        let pending = all.iter().filter(|it| !reviewed.contains(&it.key)).count();
        let warn = if warnings.is_empty() {
            String::new()
        } else {
            format!(" (경고 {}건)", warnings.len())
        };
        (
            render_cards(&all, &reviewed),
            format!(
                "검토 카드 생성 완료: 전체 {}건 중 미검토 {pending}건{warn}",
                all.len()
            ),
        )
    } else {
        let (od, nd) = diff.unwrap();
        for d in [&od, &nd] {
            if !Path::new(d).is_dir() {
                eprintln!("render-review: --diff 디렉터리가 없음: {d}");
                return 2;
            }
        }
        let (old_items, mut w) = findings(Path::new(&od));
        let (new_items, w2) = findings(Path::new(&nd));
        w.extend(w2);
        for x in &w {
            eprintln!("render-review: 경고: {x}");
        }
        // 손상된 옛 산출물을 '사라진 항목'으로 계산하지 않도록 경고가 있으면 차이를 내지 않는다 (#870).
        if !w.is_empty() {
            eprintln!("render-review: 입력 산출물에 경고가 있어 차이를 계산하지 않습니다");
            return 1;
        }
        if old_items.is_empty() && new_items.is_empty() {
            eprintln!("render-review: 양쪽 빌드에 비교할 항목이 없습니다");
            return 1;
        }
        (
            render_diff(Path::new(&od), Path::new(&nd)),
            "빌드 간 차이 분석 완료".into(),
        )
    };

    // 원자 교체로 쓴다. 하드링크된 입력 파일을 절삭하지 않는다.
    if let Err(e) = crate::ir_metrics::write_atomic(out_p, &output) {
        eprintln!("render-review: 출력 파일 쓰기 실패: {e}");
        return 1;
    }
    println!("{summary}");
    exit_code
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
        let rels =
            |d: &Path| -> Vec<String> { candidate_files(d).into_iter().map(|(r, _)| r).collect() };
        // 요약이 없으면 옛 동작대로 샤드도 수집한다.
        assert!(
            rels(&dir).iter().any(|r| r.contains("p00")),
            "{:?}",
            rels(&dir)
        );
        // 비샤드 재빌드 요약이면 남은 옛 샤드를 수집하지 않는다.
        fs::write(dir.join("summary.json"), "{\"shards\": []}").unwrap();
        assert!(
            !rels(&dir).iter().any(|r| r.contains("p00")),
            "{:?}",
            rels(&dir)
        );
        fs::write(dir.join("summary.json"), "{}").unwrap();
        assert!(
            !rels(&dir).iter().any(|r| r.contains("p00")),
            "{:?}",
            rels(&dir)
        );
        // 샤드 빌드 요약이면 수집한다.
        fs::write(dir.join("summary.json"), "{\"shards\": [{}]}").unwrap();
        assert!(
            rels(&dir).iter().any(|r| r.contains("p00")),
            "{:?}",
            rels(&dir)
        );
        let _ = fs::remove_dir_all(&dir);
    }


    #[test]
    fn alias_shard_dirs_are_not_collected_twice_870() {
        let dir = tmp("alias870");
        let ordin = dir.join("ordin");
        for shard in ["p00", "p000", "p01"] {
            fs::create_dir_all(ordin.join(shard)).unwrap();
            fs::write(ordin.join(shard).join("faults.jsonl"), "{}\n").unwrap();
        }
        fs::write(
            ordin.join("summary.json"),
            "{\"shards\": [\"p00\", \"p01\"]}",
        )
        .unwrap();
        let rels: Vec<String> = candidate_files(&dir).into_iter().map(|(r, _)| r).collect();
        assert!(rels.iter().any(|r| r.contains("p00")), "{rels:?}");
        assert!(rels.iter().any(|r| r.contains("p01")), "{rels:?}");
        assert!(!rels.iter().any(|r| r.contains("p000")), "{rels:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn alias_shard_dirs_are_excluded_at_root_and_without_canonical_870() {
        // 루트 단계 별칭 제외: candidate_files 루트 바로 아래의 p00·p000·p01 (#870 NB-1).
        let root = tmp("alias_root_870");
        for shard in ["p00", "p000", "p01"] {
            fs::create_dir_all(root.join(shard)).unwrap();
            fs::write(root.join(shard).join("faults.jsonl"), "{}\n").unwrap();
        }
        fs::write(root.join("summary.json"), r#"{"shards": ["p00", "p01"]}"#).unwrap();
        let mut warnings = Vec::new();
        let rels: Vec<String> = candidate_files_warn(&root, &mut warnings)
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert!(rels.iter().any(|r| r.starts_with("p00/")), "{rels:?}");
        assert!(rels.iter().any(|r| r.starts_with("p01/")), "{rels:?}");
        assert!(!rels.iter().any(|r| r.contains("p000")), "{rels:?}");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("p000"), "{warnings:?}");
        // 루트 단계 비활성 샤드 잔재(`shards: []`, #1219 NB-2): 루트 바로 아래에서도 수집하지 않고
        // 별칭 경고도 남기지 않으며, 루트 자신의 산출물만 수집한다.
        fs::write(root.join("summary.json"), r#"{"shards": []}"#).unwrap();
        fs::write(root.join("faults.jsonl"), "{}
").unwrap();
        let mut warnings = Vec::new();
        let rels: Vec<String> = candidate_files_warn(&root, &mut warnings)
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert_eq!(rels, vec!["faults.jsonl".to_string()], "{rels:?}");
        assert!(
            warnings.is_empty(),
            "root-stage inactive shard leftovers must not emit alias warnings: {warnings:?}"
        );
        // 루트 단계 비활성 + 정규 표기 없는 별칭만(`p0` + `p000`)일 때도 경고가 0건이어야 한다.
        fs::remove_dir_all(root.join("p00")).unwrap();
        fs::remove_dir_all(root.join("p01")).unwrap();
        fs::create_dir_all(root.join("p0")).unwrap();
        fs::write(root.join("p0/faults.jsonl"), "{}
").unwrap();
        let mut warnings = Vec::new();
        let rels: Vec<String> = candidate_files_warn(&root, &mut warnings)
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert_eq!(rels, vec!["faults.jsonl".to_string()], "{rels:?}");
        assert!(
            warnings.is_empty(),
            "root-stage inactive ambiguous aliases must not emit alias warnings: {warnings:?}"
        );
        let _ = fs::remove_dir_all(&root);

        // 정규 표기 없는 별칭 중복(p0·p000)은 둘 다 제외하고 p01만 남긴다 (#870 NB-2).
        let dir = tmp("alias_nocanon_870");
        let ordin = dir.join("ordin");
        for shard in ["p0", "p000", "p01"] {
            fs::create_dir_all(ordin.join(shard)).unwrap();
            fs::write(ordin.join(shard).join("faults.jsonl"), "{}\n").unwrap();
        }
        fs::write(
            ordin.join("summary.json"),
            r#"{"shards": ["p0", "p000", "p01"]}"#,
        )
        .unwrap();
        let mut warnings = Vec::new();
        let rels: Vec<String> = candidate_files_warn(&dir, &mut warnings)
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert!(rels.iter().any(|r| r.starts_with("ordin/p01/")), "{rels:?}");
        assert!(!rels.iter().any(|r| r.starts_with("ordin/p0/")), "{rels:?}");
        assert!(
            !rels.iter().any(|r| r.starts_with("ordin/p000/")),
            "{rels:?}"
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings.iter().any(|w| w.ends_with("ordin/p0"))
                && warnings.iter().any(|w| w.ends_with("ordin/p000")),
            "{warnings:?}"
        );
        // 양성 대조: 별칭이 하나만 남으면(p000 단독) 그 샤드는 수집한다.
        fs::remove_dir_all(ordin.join("p0")).unwrap();
        let mut warnings = Vec::new();
        let rels: Vec<String> = candidate_files_warn(&dir, &mut warnings)
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert!(
            rels.iter().any(|r| r.starts_with("ordin/p000/")),
            "{rels:?}"
        );
        assert!(rels.iter().any(|r| r.starts_with("ordin/p01/")), "{rels:?}");
        assert!(warnings.is_empty(), "{warnings:?}");
        // 비활성 샤드 잔재(shards: [])에서는 수집하지도, 별칭 경고를 남기지도 않는다 (#870 nit).
        fs::write(ordin.join("summary.json"), r#"{"shards": []}"#).unwrap();
        fs::create_dir_all(ordin.join("p00")).unwrap();
        fs::write(ordin.join("p00/faults.jsonl"), "{}\n").unwrap();
        let mut warnings = Vec::new();
        let rels: Vec<String> = candidate_files_warn(&dir, &mut warnings)
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert!(!rels.iter().any(|r| r.contains("/p00/")), "{rels:?}");
        assert!(warnings.is_empty(), "{warnings:?}");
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
        fs::write(
            new.join("faults.jsonl"),
            row(&"가".repeat(250)) + &row(&changed),
        )
        .unwrap();
        let d = render_diff(&old, &new);
        assert!(d.contains("새로 생긴 항목 (1)"), "{d}");

        // 같은 항목이 1건에서 2건으로 늘어난 경우
        fs::write(
            new.join("faults.jsonl"),
            row(&"가".repeat(250)) + &row(&"가".repeat(250)),
        )
        .unwrap();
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
        assert!(
            d.contains("새로 생긴 항목 (1)") && d.contains("사라진 항목 (1)"),
            "{d}"
        );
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
        fs::write(
            dir.join("definition_conflicts.jsonl"),
            "{\"grade\":\"C\",\"term\":\"가\",\"variants\":[{\"text\":\"하나\"}]}\n",
        )
        .unwrap();
        fs::write(
            dir.join("farkas_conflicts.jsonl"),
            "{\"grade\":\"C\",\"constraints\":[]}\n",
        )
        .unwrap();
        fs::write(
            dir.join("fines.jsonl"),
            "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"과태료\"}\n",
        )
        .unwrap();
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
        let def = items
            .iter()
            .find(|i| i.source == "definition_conflicts.jsonl")
            .unwrap();
        let fk = items
            .iter()
            .find(|i| i.source == "farkas_conflicts.jsonl")
            .unwrap();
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
        let cap_lines: Vec<&String> = warnings
            .iter()
            .filter(|w| w.contains("조 코드가 없거나 잘못됨"))
            .collect();
        assert_eq!(cap_lines.len(), 3, "파일당 3건까지 보여 준다: {warnings:?}");
        assert!(
            cap_lines
                .iter()
                .all(|w| w.contains("(시험법)") && !w.contains("인용문")),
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
        assert!(
            md.contains("첫 줄 둘째 \\| 줄 \\`코드\\` \\[링크\\]"),
            "{md}"
        );
        assert!(!law_url("..").ends_with("/.."), "{}", law_url(".."));
        assert!(law_url("..").contains("%2E%2E"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn coverage_status_distinguishes_missing_corrupt_and_values() {
        let old = tmp("cov_old");
        let new = tmp("cov_new");
        fs::write(
            old.join("coverage.json"),
            "{\"units\":100,\"parsed\":\"90\",\"coverage\":0.9}\n",
        )
        .unwrap();
        fs::write(new.join("coverage.json"), "{\"units\":103,\"parsed\":91}\n").unwrap();
        let d = render_diff(&old, &new);
        assert!(d.contains("- units: +3"), "{d}");
        assert!(d.contains("- parsed: +1"), "{d}");
        assert!(d.contains("- coverage: 비교 불가"), "{d}");

        fs::write(new.join("coverage.json"), "{깨짐").unwrap();
        let d = render_diff(&old, &new);
        assert!(d.contains("손상"), "{d}");
        assert!(
            !d.contains("양쪽 모두 없거나"),
            "손상과 부재를 같은 문구로 처리하지 않는다: {d}"
        );

        fs::remove_file(new.join("coverage.json")).unwrap();
        let d = render_diff(&old, &new);
        assert!(
            d.contains("이전 빌드 coverage.json: 정상")
                && d.contains("새 빌드 coverage.json: 없음"),
            "{d}"
        );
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
        fs::write(
            root.join("ordin/sem/faults.jsonl"),
            "{\"grade\":\"A\",\"kind\":\"x\",\"law_name\":\"무시\",\"art\":1000,\"quote\":\"q\"}\n",
        )
        .unwrap();
        let (items, _) = findings(&root);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source, "law/faults.jsonl");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn run_rejects_reviewed_with_diff_and_empty_build() {
        let dir = tmp("run");
        assert_eq!(
            run(&[
                "--diff".into(),
                dir.to_string_lossy().into_owned(),
                dir.to_string_lossy().into_owned(),
                "--reviewed".into(),
                dir.join("r.json").to_string_lossy().into_owned(),
                "--out".into(),
                dir.join("o.md").to_string_lossy().into_owned()
            ]),
            2
        );
        // 산출물이 하나도 없는 빌드 디렉터리는 조용히 0건으로 성공하지 않는다.
        assert_eq!(
            run(&[
                "--build".into(),
                dir.to_string_lossy().into_owned(),
                "--out".into(),
                dir.join("o.md").to_string_lossy().into_owned()
            ]),
            1
        );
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
    #[test]
    fn root_exclusions_symlink_cycle_and_deep_dir_warnings_870() {
        let root = tmp("scan870");
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::create_dir_all(root.join("law")).unwrap();
        let row = "{\"grade\":\"A\",\"kind\":\"k\",\"law_name\":\"시험법\",\"art\":1000,\"quote\":\"제9조\",\"msg\":\"m\"}\n";
        fs::write(root.join("sem/faults.jsonl"), row).unwrap();
        fs::write(root.join(".hidden/faults.jsonl"), row).unwrap();
        fs::write(root.join("law/faults.jsonl"), row).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, root.join("law/loop")).unwrap();
        // 최상위 sem·숨김 폴더는 하위와 똑같이 제외한다.
        let (items, warnings) = findings(&root);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].source, "law/faults.jsonl");
        assert!(warnings.is_empty(), "{warnings:?}");
        // 깊은 폴더는 조용히 빠지지 않고 경고를 남긴다.
        let mut deep = root.join("law");
        for _ in 0..6 {
            deep = deep.join("d");
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("faults.jsonl"), row).unwrap();
        let (_, w2) = findings(&root);
        assert!(w2.iter().any(|w| w.contains("깊이 제한")), "{w2:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bom_corrupt_only_and_nested_non_object_warnings_870() {
        let dir = tmp("bom870");
        fs::write(
            dir.join("faults.jsonl"),
            "\u{feff}{\"grade\":\"A\",\"kind\":\"k\",\"law_name\":\"시험법\",\"art\":1000,\"quote\":\"제9조\",\"msg\":\"m\"}\n",
        )
        .unwrap();
        let (items, warnings) = findings(&dir);
        assert_eq!(
            items.len(),
            1,
            "BOM 붙은 첫 행을 버리지 않는다: {warnings:?}"
        );
        // 손상 입력만 있으면 빈 카드로 성공하지 않는다.
        let bad = tmp("corrupt_only870");
        fs::write(bad.join("faults.jsonl"), "not-json\n123\n").unwrap();
        let out = bad.join("o.md");
        let rc = run(&[
            "--build".into(),
            bad.to_string_lossy().into_owned(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 1);
        assert!(!out.exists());
        // 중첩된 비객체 변형·제약은 경고를 남긴다.
        let nest = tmp("nested870");
        fs::write(
            nest.join("definition_conflicts.jsonl"),
            "{\"grade\":\"C\",\"term\":\"가\",\"variants\":[123,{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"가를 말한다\"},{\"law_name\":\"시험법\",\"art\":2000,\"text\":\"가를 뜻한다\"}]}\n",
        )
        .unwrap();
        fs::write(
            nest.join("farkas_conflicts.jsonl"),
            "{\"grade\":\"C\",\"constraints\":[false,{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"5일\"},{\"law_name\":\"시험법\",\"art\":2000,\"text\":\"10일\"}]}\n",
        )
        .unwrap();
        let (_, w) = findings(&nest);
        assert!(
            w.iter()
                .any(|x| x.contains("정의 변형 가운데 객체가 아닌 항목")),
            "{w:?}"
        );
        assert!(
            w.iter()
                .any(|x| x.contains("Farkas 제약 가운데 객체가 아닌 항목")),
            "{w:?}"
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&bad);
        let _ = fs::remove_dir_all(&nest);
    }

    #[test]
    fn keys_are_order_independent_and_escaping_safe_870() {
        let a = tmp("order_a870");
        let b = tmp("order_b870");
        let v1 = "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"가를 말한다\"}";
        let v2 = "{\"law_name\":\"시험법\",\"art\":2000,\"text\":\"가를 뜻한다\"}";
        fs::write(
            a.join("definition_conflicts.jsonl"),
            format!("{{\"grade\":\"C\",\"term\":\"가\",\"variants\":[{v1},{v2}]}}\n"),
        )
        .unwrap();
        fs::write(
            b.join("definition_conflicts.jsonl"),
            format!("{{\"grade\":\"C\",\"term\":\"가\",\"variants\":[{v2},{v1}]}}\n"),
        )
        .unwrap();
        let ka = findings(&a).0.remove(0).key;
        let kb = findings(&b).0.remove(0).key;
        assert_eq!(ka, kb, "정의 변형 순서만 바뀌어도 키가 같아야 한다");
        let c1 = "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"5일 이내\"}";
        let c2 = "{\"law_name\":\"시험법\",\"art\":2000,\"text\":\"10일 전\"}";
        fs::write(
            a.join("farkas_conflicts.jsonl"),
            format!("{{\"grade\":\"C\",\"constraints\":[{c1},{c2}]}}\n"),
        )
        .unwrap();
        fs::write(
            b.join("farkas_conflicts.jsonl"),
            format!("{{\"grade\":\"C\",\"constraints\":[{c2},{c1}]}}\n"),
        )
        .unwrap();
        let fa = findings(&a)
            .0
            .iter()
            .find(|i| i.source == "farkas_conflicts.jsonl")
            .unwrap()
            .key
            .clone();
        let fb = findings(&b)
            .0
            .iter()
            .find(|i| i.source == "farkas_conflicts.jsonl")
            .unwrap()
            .key
            .clone();
        assert_eq!(fa, fb, "Farkas 제약 순서만 바뀌어도 키가 같아야 한다");
        // `|` 구분자 충돌 없이 인코딩한다.
        assert_eq!(key_field("a|b%c"), "a%7Cb%25c");
        let _ = fs::remove_dir_all(&a);
        let _ = fs::remove_dir_all(&b);
    }

    #[test]
    fn amount_parsing_is_strict_and_exact_870() {
        let dir = tmp("amount870");
        fs::write(
            dir.join("fines.jsonl"),
            concat!(
                "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"지수\",\"amount\":\"1e9\",\"cap\":500}\n",
                "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"단위\",\"amount\":\"100만원\",\"cap\":\"50만원\"}\n",
                "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"음수\",\"amount\":-10,\"cap\":-20}\n",
                "{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"큰수\",\"amount\":\"9007199254740993\",\"cap\":\"9007199254740992\"}\n"
            ),
        )
        .unwrap();
        let (items, warnings) = findings(&dir);
        assert_eq!(
            items.len(),
            1,
            "문자를 지워 만든 값은 쓰지 않는다: {items:?} {warnings:?}"
        );
        assert!(
            items[0].summary.contains("9007199254740993"),
            "{}",
            items[0].summary
        );
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("음수")), "{warnings:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lean_newline_empty_fault_self_conflict_and_out_collision_870() {
        let dir = tmp("misc870");
        fs::write(dir.join("faults.jsonl"), concat!(
            "{\"grade\":\"A\",\"kind\":\"k\",\"law_name\":\"시험법\",\"art\":1000,\"quote\":\"제9조\",\"msg\":\"m\",\"lean\":\"a\\n## 가짜 제목\"}\n",
            "{}\n"
        )).unwrap();
        fs::write(dir.join("conflicts.jsonl"), "{\"grade\":\"B\",\"kind\":\"duty\",\"a\":{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"하여야 한다\"},\"b\":{\"law_name\":\"시험법\",\"art\":1000,\"text\":\"하여야 한다\"}}\n").unwrap();
        let (items, warnings) = findings(&dir);
        assert_eq!(items.len(), 1, "{items:?} {warnings:?}");
        assert!(
            warnings.iter().any(|w| w.contains("빈 fault")),
            "{warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("자기 충돌")),
            "{warnings:?}"
        );
        let md = render_cards(&items, &HashSet::new());
        assert!(
            !md.lines().any(|l| l.starts_with("## 가짜")),
            "Lean 줄바꿈으로 가짜 제목을 만들지 않는다: {md}"
        );
        assert!(md.contains("- **Lean 정리**: `a ## 가짜 제목`"), "{md}");

        // 출력 경로가 입력 산출물과 같으면 덮어쓰지 않는다.
        let before = fs::read_to_string(dir.join("faults.jsonl")).unwrap();
        let rc = run(&[
            "--build".into(),
            dir.to_string_lossy().into_owned(),
            "--out".into(),
            dir.join("faults.jsonl").to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 2);
        assert_eq!(
            fs::read_to_string(dir.join("faults.jsonl")).unwrap(),
            before
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shard_summary_numeric_forms_keep_shards_870() {
        let dir = tmp("shardforms870");
        fs::create_dir_all(dir.join("p00")).unwrap();
        fs::write(dir.join("p00/faults.jsonl"), "{}\n").unwrap();
        for val in ["2.0", "\"2\""] {
            fs::write(dir.join("summary.json"), format!("{{\"shards\": {val}}}")).unwrap();
            let rels: Vec<String> = candidate_files(&dir).into_iter().map(|(r, _)| r).collect();
            assert!(
                rels.iter().any(|r| r.contains("p00")),
                "shards={val}: {rels:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_diff_is_not_success_870() {
        let a = tmp("emptya870");
        let b = tmp("emptyb870");
        fs::write(a.join("faults.jsonl"), "").unwrap();
        fs::write(b.join("faults.jsonl"), "").unwrap();
        let out = a.join("diff.md");
        let rc = run(&[
            "--diff".into(),
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 1, "빈 diff 를 성공으로 끝내지 않는다");
        let _ = fs::remove_dir_all(&a);
        let _ = fs::remove_dir_all(&b);
    }
}

#[cfg(test)]
mod review990_tests {
    use super::*;
    #[test]
    fn shards_false_and_damaged_summary_skip_stale_shards_990() {
        let dir = std::env::temp_dir().join(format!("klaw_rr990_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("p00")).unwrap();
        fs::write(dir.join("faults.jsonl"), "{}\n").unwrap();
        fs::write(dir.join("p00/faults.jsonl"), "{}\n").unwrap();
        let rels =
            |d: &Path| -> Vec<String> { candidate_files(d).into_iter().map(|(r, _)| r).collect() };
        fs::write(dir.join("summary.json"), "{\"shards\": false}").unwrap();
        assert!(
            !rels(&dir).iter().any(|r| r.contains("p00")),
            "{:?}",
            rels(&dir)
        );
        fs::write(dir.join("summary.json"), "{broken").unwrap();
        let mut w = Vec::new();
        let files = candidate_files_warn(&dir, &mut w);
        assert!(!files.iter().any(|(r, _)| r.contains("p00")));
        assert!(!w.is_empty(), "손상 summary 는 경고가 남아야 한다");
        fs::write(dir.join("summary.json"), "{\"shards\": true}").unwrap();
        assert!(rels(&dir).iter().any(|r| r.contains("p00")));
        let _ = fs::remove_dir_all(&dir);
    }
}

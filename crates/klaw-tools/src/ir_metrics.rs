//! IR 보고서의 빌드별 지표 (`scripts/ir_metrics.py` Rust 포팅, #284, #366).
//!
//! 사용:
//!   klaw-tools ir-metrics pack OUT --commit SHA --to DIR [--snap SNAP] [--peak-bytes N] [--findings FILE]
//!   klaw-tools ir-metrics fail --commit SHA --to DIR [--snap-date YYYY-MM-DD]
//!   klaw-tools ir-metrics check metrics.jsonl

use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use crate::{datetime, ir_findings, sensitive_guard};
use std::io::{BufRead, BufReader};

pub const SCHEMA: i64 = 1;
pub const CORPUS_KEYS: &[&str] = &[
    "laws",
    "refs",
    "refs_ok",
    "roundtrip_checked",
    "roundtrip_ok",
    "units",
    "parsed",
    "grade_a",
    "grade_b",
    "grade_c",
    "grade_m",
    "conflicts",
    "resolved",
    "quantity_conflicts",
    "definition_conflicts",
    "farkas_conflicts",
    "audit_declarations",
    "audit_runs",
];
const NOT_ADDITIVE: &[&str] = &["laws"];

pub fn is_sha40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn iso_date(text: &str) -> Option<String> {
    static RX: OnceLock<Regex> = OnceLock::new();
    // 긴 숫자열의 일부나 달력에 없는 날짜를 날짜로 받지 않는다 (#739/#870).
    let rx = RX.get_or_init(|| Regex::new(r"(\d{4})(-?)(\d{2})(-?)(\d{2})").unwrap());
    for caps in rx.captures_iter(text) {
        let m0 = caps.get(0).unwrap();
        let prev = text[..m0.start()].chars().next_back();
        let next = text[m0.end()..].chars().next();
        if prev.map_or(false, |c| c.is_ascii_digit()) || next.map_or(false, |c| c.is_ascii_digit())
        {
            continue;
        }
        if caps[2].is_empty() != caps[4].is_empty() {
            continue; // 2026-1225 같은 혼합 형식은 받지 않는다.
        }
        let Ok(y) = caps[1].parse::<i32>() else {
            continue;
        };
        let Ok(m) = caps[3].parse::<u32>() else {
            continue;
        };
        let Ok(d) = caps[5].parse::<u32>() else {
            continue;
        };
        if let Some(nd) = datetime::date_from_ymd(y, m, d) {
            return Some(datetime::format_date(nd));
        }
    }
    None
}

pub fn load_obj_checked(path: &Path) -> Result<Option<Map<String, Value>>, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: 읽기 실패: {e}", path.display())),
    };
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| format!("{}: JSON 파싱 실패: {e}", path.display()))?;
    v.as_object()
        .cloned()
        .map(Some)
        .ok_or_else(|| format!("{}: JSON 객체가 아님", path.display()))
}

pub fn records_checked(path: &Path) -> Result<Option<Vec<Value>>, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: 읽기 실패: {e}", path.display())),
    };
    let mut out = Vec::new();
    for (idx, ln) in text.lines().enumerate() {
        if ln.trim().is_empty() {
            continue;
        }
        let v = serde_json::from_str::<Value>(ln)
            .map_err(|e| format!("{}:{}: JSONL 파싱 실패: {e}", path.display(), idx + 1))?;
        out.push(v);
    }
    Ok(Some(out))
}

pub fn load_obj(path: &Path) -> Option<Map<String, Value>> {
    load_obj_checked(path).ok().flatten()
}

pub fn records(path: &Path) -> Option<Vec<Value>> {
    records_checked(path).ok().flatten()
}

/// 샤드 폴더 이름의 번호. `p00`·`p000`·`p0` 은 같은 0번 샤드의 별칭이다 (#870).
/// `p` + 1~6자리 ASCII 숫자만 샤드로 본다. 이 경계는 `klaw-build` `slice::shard_index`
/// (`crates/klaw-build/src/slice.rs`)와 같은 규칙이어야 한다 (#870 NB-3).
pub(crate) fn shard_index(name: &str) -> Option<u64> {
    let rest = name.strip_prefix('p')?;
    if rest.is_empty() || rest.len() > 6 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

/// 빌더가 쓰는 정규 샤드 표기 (`p00`..`p99`, 그 이상은 자리수 그대로).
pub(crate) fn canonical_shard_name(idx: u64) -> String {
    format!("p{idx:02}")
}

/// 상위 `summary.json` 기준으로 하위 `pNN` 샤드 집계가 활성 상태인지 판정한다 (#870).
/// - `summary.json` 이 없으면 샤드 전용 빌드로 보아 `true`.
/// - `summary.json` 이 손상됐으면 하위 샤드 폴백을 위해 경고를 남기고 `true`.
/// - 정상 객체면 `render_review::shards_active` 와 동일한 타입 규칙으로 판정한다:
///   `shards` 가 `true`, 비어 있지 않은 배열, 양수(`as_f64() > 0.0`, 예: `2`, `2.0`, `0.5`),
///   공백·`"0"` 이 아닌 문자열(예: `"2"`)일 때만 `true` 이고, 누락·`false`·`[]`·`0`(및 `0.0`·음수)·
///   `""`/`"0"`·`null` 은 무경고 `false`, 그 밖의 잘못된 타입(중첩 객체 `{}` 등)은 경고를 남기고 `false`.
fn top_summary_shards_active(top_summary: &Path, warnings: &mut Vec<String>) -> bool {
    if !top_summary.is_file() {
        return true;
    }
    match fs::read_to_string(top_summary)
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
                    "잘못된 shards 필드 타입 ({other}) — 비샤드 summary.json 으로 처리합니다: {}",
                    top_summary.display()
                ));
                false
            }
        },
        _ => {
            warnings.push(format!(
                "최상위 summary.json 파싱 실패 — 하위 샤드(pNN) 기준으로 집계합니다: {}",
                top_summary.display()
            ));
            true
        }
    }
}

pub fn parts(out: &Path) -> BTreeMap<String, Vec<PathBuf>> {
    let mut warnings = Vec::new();
    let found = parts_warn(out, &mut warnings);
    for w in warnings {
        eprintln!("[ir-metrics] 경고: {w}");
    }
    found
}

fn parts_warn(out: &Path, warnings: &mut Vec<String>) -> BTreeMap<String, Vec<PathBuf>> {
    let mut found = BTreeMap::new();
    let Ok(rd) = fs::read_dir(out) else {
        return found;
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for d in dirs {
        let Some(name) = d.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        if name.ends_with("-stage") {
            continue;
        }
        // 병합된 최상위 summary.json 이 있더라도 p00.. 샤드가 있으면 샤드별 conflicts.jsonl·lake.log 를 수집한다.
        let mut by_index: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
        if let Ok(sub) = fs::read_dir(&d) {
            for e in sub.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(idx) = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .and_then(shard_index)
                    {
                        by_index.entry(idx).or_default().push(p);
                    }
                }
            }
        }
        // p00·p000·p0 은 같은 샤드의 별칭이라 함께 세면 이중 집계다 (#870, INV-02).
        // 정규 표기(pNN)가 있으면 그것만 쓰고, 정규 표기가 없는 별칭 중복은
        // 어느 쪽이 진짜인지 알 수 없어 둘 다 빼고 경고한다.
        let mut shards = Vec::new();
        let mut alias_warnings: Vec<String> = Vec::new();
        // 정규 표기(pNN)가 없는 별칭 중복이라 묶음만 빼고 샤드를 하나도 남기지 못했는지 (#870 NB-4).
        let mut dropped_ambiguous = false;
        for (idx, mut group) in by_index {
            if group.len() == 1 {
                shards.push(group.pop().unwrap());
                continue;
            }
            group.sort();
            let canon = canonical_shard_name(idx);
            let kept = group
                .iter()
                .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(canon.as_str()))
                .cloned();
            alias_warnings.push(format!(
                "{}번 샤드 별칭 폴더가 둘 이상임 ({}) — {}",
                idx,
                group
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
                match &kept {
                    Some(k) => format!("정규 표기 {}만 집계합니다", k.display()),
                    None => "정규 표기가 없어 이 샤드를 집계에서 뺍니다".to_string(),
                }
            ));
            if let Some(k) = kept {
                shards.push(k);
            } else {
                dropped_ambiguous = true;
            }
        }
        // 샤드 폴더(또는 정규 표기 없는 별칭 묶음)가 있었을 때만 상위 summary 의 활성 여부를 본다.
        // 비활성 샤드 잔재(`shards` 누락·`[]`·`0`)는 정규 표기 유무와 상관없이 집계 대상이 아니므로
        // 별칭 경고를 남기지 않고 상위 summary 폴백만 쓴다 (#870, #1219 NB-1).
        let top_summary = d.join("summary.json");
        let is_active_sharded = if !shards.is_empty() || !alias_warnings.is_empty() {
            top_summary_shards_active(&top_summary, warnings)
        } else {
            false
        };
        if !shards.is_empty() {
            if is_active_sharded {
                found.insert(name, shards);
                warnings.extend(alias_warnings);
                continue;
            }
            if top_summary.is_file() || d.join("coverage.json").is_file() {
                found.insert(name, vec![d]);
            }
            continue;
        }
        // 샤드가 하나도 남지 않음: 정규 표기 없는 별칭 중복만 있던 경우(#870 NB-4)에도
        // 코퍼스를 `corpora` 에서 통째로 빠뜨리지 않는다. 상위 summary 가 있으면 예전처럼
        // 병합본으로(단, 상위 summary 가 비샤드 빌드면 별칭 경고는 억제), 없으면 `one()` 이
        // 모든 키 null 인 fail-closed 코퍼스로 남기고 경고를 출력한다.
        if top_summary.is_file() || d.join("coverage.json").is_file() {
            if is_active_sharded {
                warnings.extend(alias_warnings);
            }
            found.insert(name, vec![d]);
        } else if dropped_ambiguous {
            warnings.extend(alias_warnings);
            found.insert(name, vec![d]);
        }
    }
    found
}

fn audit_count(d: &Path) -> Option<i64> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| {
        Regex::new(r"(?:(\S+\.lean):\d+:\d+:\s*)?axiom audit ok:\s*(\d+)\s*declarations").unwrap()
    });
    for rel in [
        "lake.log",
        "lean/lake.log",
        "lean/audit.log",
        "audit.log",
        "lean/.lake/check.log",
    ] {
        let p = d.join(rel);
        if let Ok(txt) = fs::read_to_string(&p) {
            let mut by_file: BTreeMap<String, i64> = BTreeMap::new();
            let mut fallback: Option<i64> = None;
            for cap in rx.captures_iter(&txt) {
                if let Ok(n) = cap[2].parse::<i64>() {
                    if let Some(m) = cap.get(1) {
                        by_file.insert(m.as_str().to_string(), n);
                    } else {
                        fallback = Some(n);
                    }
                }
            }
            if !by_file.is_empty() {
                return Some(by_file.values().sum());
            }
            if let Some(n) = fallback {
                return Some(n);
            }
        }
    }
    None
}

fn one(d: &Path) -> Result<Map<String, Value>, String> {
    let mut m: Map<String, Value> = CORPUS_KEYS
        .iter()
        .map(|k| ((*k).to_string(), Value::Null))
        .collect();
    let s = load_obj_checked(&d.join("summary.json"))?;
    let c = load_obj_checked(&d.join("coverage.json"))?;
    // 있는 값이 정수가 아니거나 음수면 null 로 접지 않고 실패한다 (#990 리뷰).
    let strict_int =
        |obj: &Map<String, Value>, k: &str, file: &str| -> Result<Option<i64>, String> {
            match obj.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => match v.as_i64() {
                    Some(x) if x >= 0 => Ok(Some(x)),
                    _ => Err(format!(
                        "{}: {file}.{k} 가 0 이상의 정수가 아님: {v}",
                        d.display()
                    )),
                },
            }
        };
    if let Some(ref so) = s {
        for k in [
            "laws",
            "refs",
            "refs_ok",
            "roundtrip_checked",
            "roundtrip_ok",
        ] {
            if let Some(v) = strict_int(so, k, "summary.json")? {
                m.insert(k.into(), json!(v));
            }
        }
    }
    if let Some(ref co) = c {
        for k in ["units", "parsed"] {
            if let Some(v) = strict_int(co, k, "coverage.json")? {
                m.insert(k.into(), json!(v));
            }
        }
    }
    let mut recs: HashMap<&str, Option<Vec<Value>>> = HashMap::new();
    for k in [
        "conflicts",
        "quantity_conflicts",
        "definition_conflicts",
        "farkas_conflicts",
        "resolved",
    ] {
        recs.insert(k, records_checked(&d.join(format!("{k}.jsonl")))?);
    }
    for (k, v) in &recs {
        if let Some(arr) = v {
            m.insert((*k).into(), json!(arr.len() as i64));
        }
    }
    let graded_ok = ["conflicts", "quantity_conflicts", "definition_conflicts"]
        .iter()
        .all(|k| recs.get(k).and_then(|o| o.as_ref()).is_some());
    if let Some(fv) = s.as_ref().and_then(|so| so.get("faults")) {
        if !fv.is_null() && !fv.is_object() {
            return Err(format!(
                "{}: summary.json.faults 가 객체가 아님",
                d.display()
            ));
        }
    }
    if let Some(faults) = s
        .as_ref()
        .and_then(|so| so.get("faults"))
        .and_then(Value::as_object)
    {
        let mut g: HashMap<String, i64> = HashMap::new();
        for (k, v) in faults {
            let n = match v.as_i64() {
                Some(n) if n >= 0 => n,
                _ => {
                    return Err(format!(
                        "{}: summary.json.faults.{k} 가 0 이상의 정수가 아님: {v}",
                        d.display()
                    ))
            }
            };
            let gr = k.split('/').next().unwrap_or("");
            let e = g.entry(gr.to_string()).or_insert(0);
            *e = e
                .checked_add(n)
                .ok_or_else(|| format!("{}: summary.json.faults 합산이 넘침", d.display()))?;
        }
        if graded_ok {
            for k in [
                "conflicts",
                "quantity_conflicts",
                "definition_conflicts",
                "farkas_conflicts",
            ] {
                if let Some(Some(arr)) = recs.get(k) {
                    for r in arr {
                        let gr = r
                            .get("grade")
                            .and_then(Value::as_str)
                            .unwrap_or(if k == "farkas_conflicts" { "C" } else { "" });
                        if !gr.is_empty() {
                            *g.entry(gr.to_string()).or_insert(0) += 1;
                        }
                    }
                }
            }
            for x in ["A", "B", "C", "M"] {
                m.insert(
                    format!("grade_{}", x.to_lowercase()),
                    json!(*g.get(x).unwrap_or(&0)),
                );
            }
        } else {
            // --no-sem 등으로 충돌 파일이 없어도 summary.json의 구조 결함 A는 확정된다.
            // 의미층(coverage.json) 자체를 실행하지 않은 경우 구조 결함 M도 함께 확정한다.
            m.insert("grade_a".into(), json!(*g.get("A").unwrap_or(&0)));
            if c.is_none() {
                m.insert("grade_m".into(), json!(*g.get("M").unwrap_or(&0)));
            }
        }
    }
    if let Some(ad) = audit_count(d) {
        m.insert("audit_declarations".into(), json!(ad));
        m.insert("audit_runs".into(), json!(1));
    }
    Ok(m)
}

fn merge(rows: &[Map<String, Value>]) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for &k in CORPUS_KEYS {
        let vals: Vec<Option<i64>> = rows
            .iter()
            .map(|r| r.get(k).and_then(Value::as_i64))
            .collect();
        if vals.iter().any(Option::is_none) || vals.is_empty() {
            out.insert(k.into(), Value::Null);
        } else if NOT_ADDITIVE.contains(&k) {
            out.insert(k.into(), json!(vals[0].unwrap()));
        } else {
            let sum = vals
                .into_iter()
                .flatten()
                .try_fold(0i64, |a, b| a.checked_add(b))
                .ok_or_else(|| format!("코퍼스 {k} 합산이 넘침"))?;
            out.insert(k.into(), json!(sum));
        }
    }
    Ok(out)
}

const MAX_SAMPLES_PER_CORPUS: usize = 5;
const SAMPLE_BUCKET_CAP: usize = 8;

#[derive(Debug, Clone)]
struct SampleItem {
    grade: String,
    source: &'static str,
    kind: String,
    law: String,
    art: String,
    summary: String,
    quote: String,
}

impl SampleItem {
    /// 조문 번호는 숫자로 비교한다. 문자열 사전순이면 `제10조` 가 `제2조` 보다 앞서
    /// 앞쪽 조문이 샘플에서 밀린다(#929).
    fn cmp_key(&self, other: &Self) -> std::cmp::Ordering {
        natural_cmp(&self.law, &other.law)
            .then_with(|| natural_cmp(&self.art, &other.art))
            .then_with(|| self.summary.cmp(&other.summary))
    }

    fn to_json(&self) -> Value {
        json!({
            "grade": self.grade,
            "source": self.source,
            "kind": self.kind,
            "law": self.law,
            "art": self.art,
            "summary": self.summary,
            "quote": self.quote,
        })
    }
}

/// 숫자 연속 구간을 수치로 비교하는 자연순 비교(#929). `제2조 < 제10조`.
pub(crate) fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let mut ac = a.chars().peekable();
    let mut bc = b.chars().peekable();
    loop {
        match (ac.peek().copied(), bc.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                if x.is_ascii_digit() && y.is_ascii_digit() {
                    let mut xs = String::new();
                    while let Some(&c) = ac.peek() {
                        if !c.is_ascii_digit() {
                            break;
                        }
                        xs.push(c);
                        ac.next();
                    }
                    let mut ys = String::new();
                    while let Some(&c) = bc.peek() {
                        if !c.is_ascii_digit() {
                            break;
                        }
                        ys.push(c);
                        bc.next();
                    }
                    let xn = xs.trim_start_matches('0');
                    let yn = ys.trim_start_matches('0');
                    let ord = xn
                        .len()
                        .cmp(&yn.len())
                        .then_with(|| xn.cmp(yn))
                        .then_with(|| xs.len().cmp(&ys.len()));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                } else {
                    if x != y {
                        return x.cmp(&y);
                    }
                    ac.next();
                    bc.next();
                }
            }
        }
    }
}

fn grade_rank(g: &str) -> u8 {
    match g {
        "A" => 0,
        "B" => 1,
        "C" => 2,
        "M" => 3,
        _ => 4,
    }
}

fn source_rank(s: &str) -> u8 {
    match s {
        "conflict" => 0,
        "quantity_conflict" => 1,
        "definition_conflict" => 2,
        "farkas_conflict" => 3,
        "fault" => 4,
        _ => 5,
    }
}

fn clean_text(s: &str, max_chars: usize) -> String {
    let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut count = 0usize;
    for ch in collapsed.chars() {
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

fn fmt_int_comma(v: i64) -> String {
    let neg = v < 0;
    let s = v.unsigned_abs().to_string();
    let bytes = s.as_bytes();
    let mut out = String::new();
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(b as char);
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

fn format_art_loc(
    art_val: Option<&Value>,
    para_val: Option<&Value>,
    item_val: Option<&Value>,
) -> String {
    if let Some(s) = art_val.and_then(Value::as_str) {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return clean_text(trimmed, 48);
        }
    }
    let art = art_val.and_then(Value::as_i64).unwrap_or(0);
    let para = para_val.and_then(Value::as_i64).unwrap_or(0);
    let item = item_val.and_then(Value::as_i64).unwrap_or(0);
    if art >= 100_000_000 {
        let k = art / 100_000_000;
        let sec = match k {
            1 => "주문",
            2 => "판결요지",
            3 => "결정요지",
            4 => "재결요지",
            5 => "회답",
            6 => "별표",
            7 => "서식",
            8 => "부록",
            9 => "구조문",
            10 => "신조문",
            11 => "삼단비교",
            12 => "위임정보",
            13 => "관련법령",
            14 => "체계도",
            15 => "용어정의",
            16 => "용어연계",
            17 => "목록",
            18 => "판시사항",
            19 => "이유",
            20 => "전문",
            _ => "본문",
        };
        let n = art % 100_000_000;
        let mut out = if n != 0 {
            let (q, r) = (n / 1000, n % 1000);
            if q == 0 {
                format!("{sec} {r}")
            } else if r != 0 {
                format!("{sec} {q}의{r}")
            } else {
                format!("{sec} {q}")
            }
        } else {
            sec.to_string()
        };
        if para > 0 {
            out.push_str(&format!(" 문단 {para}"));
        }
        // 섹션 코드라도 호(item) 좌표는 침묵 탈락시키지 않고 접미 보존한다(INV-02/03).
        if item > 0 {
            let (iq, ir) = (item / 1000, item % 1000);
            if iq == 0 {
                out.push_str(&format!(" 제{item}호"));
            } else if ir != 0 {
                out.push_str(&format!(" 제{iq}호의{ir}"));
            } else {
                out.push_str(&format!(" 제{iq}호"));
            }
        }
        return out;
    }
    if art > 0 {
        let (q, r) = (art / 1000, art % 1000);
        let mut out = if r != 0 {
            format!("제{q}조의{r}")
        } else {
            format!("제{q}조")
        };
        if para > 0 {
            out.push_str(&format!(" 제{para}항"));
        }
        if item > 0 {
            let (iq, ir) = (item / 1000, item % 1000);
            if iq == 0 {
                out.push_str(&format!(" 제{item}호"));
            } else if ir != 0 {
                out.push_str(&format!(" 제{iq}호의{ir}"));
            } else {
                out.push_str(&format!(" 제{iq}호"));
            }
        }
        return out;
    }
    if para > 0 {
        format!("문단 {para}")
    } else {
        "본문".into()
    }
}

fn mod_ko(m: &str) -> &str {
    match m {
        "OBL" => "의무",
        "PROH" | "PROHIB" => "금지",
        "PERM" => "허용",
        "NOPOWER" => "무권한",
        "POWER" => "권한",
        "EXEMPT" => "면제",
        other => other,
    }
}

fn unit_ko(u: &str) -> &str {
    match u {
        "won" => "원",
        "pct" => "%",
        "day" => "일",
        "month" => "개월",
        "year" => "년",
        "hour" => "시간",
        "min" => "분",
        "person" => "명",
        "meter" => "m",
        "sqm" => "㎡",
        "km" => "km",
        other => other,
    }
}

fn fmt_rat(v: Option<&Value>, unit: &str) -> Option<String> {
    let arr = v?.as_array()?;
    let num = arr.first()?.as_i64()?;
    let den = arr.get(1).and_then(Value::as_i64).unwrap_or(1);
    let u = unit_ko(unit);
    if den == 1 {
        Some(format!("{}{u}", fmt_int_comma(num)))
    } else if den != 0 {
        let f = (num as f64) / (den as f64);
        Some(format!("{f:.2}{u}"))
    } else {
        None
    }
}

fn fmt_interval(side: &Value, unit: &str) -> String {
    let lo = fmt_rat(side.get("lo"), unit);
    let hi = fmt_rat(side.get("hi"), unit);
    let lo_open = side
        .get("lo_open")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let hi_open = side
        .get("hi_open")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match (lo, hi) {
        (Some(a), Some(b)) if a == b => a,
        (Some(a), Some(b)) => format!(
            "{}{a}~{b}{}",
            if lo_open { "(" } else { "[" },
            if hi_open { ")" } else { "]" }
        ),
        (Some(a), None) => format!("{a} {}", if lo_open { "초과" } else { "이상" }),
        (None, Some(b)) => format!("{b} {}", if hi_open { "미만" } else { "이하" }),
        (None, None) => "구간".into(),
    }
}

fn sample_from_fault(r: &Value) -> Option<SampleItem> {
    let grade = r.get("grade").and_then(Value::as_str)?.to_string();
    let kind = r.get("kind").and_then(Value::as_str)?.to_string();
    let law_raw = r
        .get("law_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| r.get("law").and_then(Value::as_str))
        .unwrap_or("");
    let law = clean_text(law_raw, 60);
    if law.is_empty() {
        return None;
    }
    let art = format_art_loc(r.get("art"), r.get("para"), r.get("item"));
    let msg = r.get("msg").and_then(Value::as_str).unwrap_or("");
    let summary = if !msg.is_empty() {
        clean_text(msg, 120)
    } else if let Some(cite) = r.get("cite").and_then(Value::as_str) {
        clean_text(&format!("인용 '{cite}'"), 120)
    } else {
        kind.clone()
    };
    let quote = r
        .get("quote")
        .and_then(Value::as_str)
        .map(|q| clean_text(q, 100))
        .unwrap_or_default();
    Some(SampleItem {
        grade,
        source: "fault",
        kind,
        law,
        art,
        summary,
        quote,
    })
}

fn side_law_name(side: &Value) -> String {
    let raw = side
        .get("law_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| side.get("law").and_then(Value::as_str))
        .unwrap_or("");
    clean_text(raw, 48)
}

fn sample_from_conflict(r: &Value) -> Option<SampleItem> {
    let grade = r.get("grade").and_then(Value::as_str)?.to_string();
    let kind = r
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("규범 충돌")
        .to_string();
    let a = r.get("a")?;
    let b = r.get("b")?;
    let la = side_law_name(a);
    let lb = side_law_name(b);
    if la.is_empty() && lb.is_empty() {
        return None;
    }
    let law = if la == lb || lb.is_empty() {
        la
    } else if la.is_empty() {
        lb
    } else {
        format!("{la} ↔ {lb}")
    };
    let aa = format_art_loc(a.get("art"), a.get("para"), a.get("item"));
    let ba = format_art_loc(b.get("art"), b.get("para"), b.get("item"));
    let art = if aa == ba {
        aa
    } else {
        format!("{aa} ↔ {ba}")
    };
    let scope = r.get("scope").and_then(Value::as_str).unwrap_or("");
    let subj = r.get("subj").and_then(Value::as_str).unwrap_or("");
    let act = r
        .get("act")
        .and_then(Value::as_str)
        .unwrap_or("")
        .replace('|', " ");
    let ma = mod_ko(a.get("mod").and_then(Value::as_str).unwrap_or(""));
    let mb = mod_ko(b.get("mod").and_then(Value::as_str).unwrap_or(""));
    let prefix = if scope.is_empty() {
        String::new()
    } else {
        format!("{scope}: ")
    };
    let summary = clean_text(
        &format!("{prefix}주체 '{subj}', 행위 '{act}' ({ma} vs {mb})"),
        120,
    );
    let quote = a
        .get("text")
        .and_then(Value::as_str)
        .map(|q| clean_text(q, 100))
        .unwrap_or_default();
    Some(SampleItem {
        grade,
        source: "conflict",
        kind,
        law,
        art,
        summary,
        quote,
    })
}

fn sample_from_quantity(r: &Value) -> Option<SampleItem> {
    let grade = r.get("grade").and_then(Value::as_str)?.to_string();
    let kind = r
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("수치 불일치")
        .to_string();
    let a = r.get("a")?;
    let b = r.get("b")?;
    let la = side_law_name(a);
    let lb = side_law_name(b);
    if la.is_empty() && lb.is_empty() {
        return None;
    }
    let law = if la == lb || lb.is_empty() {
        la
    } else if la.is_empty() {
        lb
    } else {
        format!("{la} ↔ {lb}")
    };
    let aa = format_art_loc(a.get("art"), a.get("para"), a.get("item"));
    let ba = format_art_loc(b.get("art"), b.get("para"), b.get("item"));
    let art = if aa == ba {
        aa
    } else {
        format!("{aa} ↔ {ba}")
    };
    let unit = r.get("unit").and_then(Value::as_str).unwrap_or("");
    let subj = r.get("subj").and_then(Value::as_str).unwrap_or("");
    let ia = fmt_interval(a, unit);
    let ib = fmt_interval(b, unit);
    let summary = clean_text(
        &format!("주체 '{subj}' 수치 구간 불일치 ({ia} vs {ib})"),
        120,
    );
    let quote = a
        .get("text")
        .and_then(Value::as_str)
        .map(|q| clean_text(q, 100))
        .unwrap_or_default();
    Some(SampleItem {
        grade,
        source: "quantity_conflict",
        kind,
        law,
        art,
        summary,
        quote,
    })
}

fn sample_from_definition(r: &Value) -> Option<SampleItem> {
    let grade = r
        .get("grade")
        .and_then(Value::as_str)
        .unwrap_or("M")
        .to_string();
    let kind = r
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("정의 불일치")
        .to_string();
    let term = r.get("term").and_then(Value::as_str).unwrap_or("");
    let variants = r.get("variants").and_then(Value::as_array)?;
    let v0 = variants.first()?;
    let l0 = side_law_name(v0);
    let l1 = variants.get(1).map(side_law_name).unwrap_or_default();
    let law = if l0.is_empty() {
        clean_text(r.get("family").and_then(Value::as_str).unwrap_or(""), 60)
    } else if l1.is_empty() || l0 == l1 {
        l0
    } else {
        format!("{l0} ↔ {l1}")
    };
    if law.is_empty() {
        return None;
    }
    let a0 = format_art_loc(v0.get("art"), v0.get("para"), v0.get("item"));
    let a1 = variants
        .get(1)
        .map(|v| format_art_loc(v.get("art"), v.get("para"), v.get("item")))
        .unwrap_or_default();
    let art = if a1.is_empty() || a0 == a1 {
        a0
    } else {
        format!("{a0} ↔ {a1}")
    };
    let summary = clean_text(
        &format!("용어 '{term}' 정의가 {}곳에서 다름", variants.len()),
        120,
    );
    let quote = v0
        .get("text")
        .and_then(Value::as_str)
        .map(|q| clean_text(q, 100))
        .unwrap_or_default();
    Some(SampleItem {
        grade,
        source: "definition_conflict",
        kind,
        law,
        art,
        summary,
        quote,
    })
}

fn sample_from_farkas(r: &Value) -> Option<SampleItem> {
    let grade = r
        .get("grade")
        .and_then(Value::as_str)
        .unwrap_or("C")
        .to_string();
    let kind = r
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("기한 모순")
        .to_string();
    let cons = r.get("constraints").and_then(Value::as_array)?;
    let c0 = cons.first()?;
    let l0 = side_law_name(c0);
    let l1 = cons.get(1).map(side_law_name).unwrap_or_default();
    let law = if l0.is_empty() {
        clean_text(r.get("fam").and_then(Value::as_str).unwrap_or(""), 60)
    } else if l1.is_empty() || l0 == l1 {
        l0
    } else {
        format!("{l0} ↔ {l1}")
    };
    if law.is_empty() {
        return None;
    }
    let a0 = format_art_loc(c0.get("art"), c0.get("para"), c0.get("item"));
    let a1 = cons
        .get(1)
        .map(|v| format_art_loc(v.get("art"), v.get("para"), v.get("item")))
        .unwrap_or_default();
    let art = if a1.is_empty() || a0 == a1 {
        a0
    } else {
        format!("{a0} ↔ {a1}")
    };
    let summary = clean_text(
        &format!("기한 제약 {}건이 함께 성립할 수 없음", cons.len()),
        120,
    );
    let quote = c0
        .get("text")
        .and_then(Value::as_str)
        .map(|q| clean_text(q, 100))
        .unwrap_or_default();
    Some(SampleItem {
        grade,
        source: "farkas_conflict",
        kind,
        law,
        art,
        summary,
        quote,
    })
}

fn push_bucket_sample(buckets: &mut BTreeMap<(u8, u8, String), Vec<SampleItem>>, cand: SampleItem) {
    let key = (
        grade_rank(&cand.grade),
        source_rank(cand.source),
        cand.kind.clone(),
    );
    let vec = buckets.entry(key).or_default();
    if let Some(pos) = vec.iter().position(|x| x.law == cand.law) {
        if cand.cmp_key(&vec[pos]) == std::cmp::Ordering::Less {
            vec[pos] = cand;
            vec.sort_by(|a, b| a.cmp_key(b));
        }
        return;
    }
    if vec.len() < SAMPLE_BUCKET_CAP {
        vec.push(cand);
        vec.sort_by(|a, b| a.cmp_key(b));
    } else if let Some(last) = vec.last() {
        if cand.cmp_key(last) == std::cmp::Ordering::Less {
            let idx = vec.len() - 1;
            vec[idx] = cand;
            vec.sort_by(|a, b| a.cmp_key(b));
        }
    }
}

fn stream_jsonl_samples<F>(
    path: &Path,
    buckets: &mut BTreeMap<(u8, u8, String), Vec<SampleItem>>,
    mut convert: F,
) -> Result<(), String>
where
    F: FnMut(&Value) -> Option<SampleItem>,
{
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: 읽기 실패: {e}", path.display())),
    };
    let reader = BufReader::new(file);
    for (idx, line_res) in reader.lines().enumerate() {
        let line =
            line_res.map_err(|e| format!("{}:{}: 읽기 실패: {e}", path.display(), idx + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        let v = serde_json::from_str::<Value>(&line)
            .map_err(|e| format!("{}:{}: JSONL 파싱 실패: {e}", path.display(), idx + 1))?;
        if let Some(item) = convert(&v) {
            push_bucket_sample(buckets, item);
        }
    }
    Ok(())
}

fn sanitize_sample(mut s: SampleItem) -> Option<SampleItem> {
    let head = format!("{} {} {}", s.law, s.art, s.summary);
    if !sensitive_guard::check_text(&head).is_empty() {
        return None;
    }
    if !s.quote.is_empty() && !sensitive_guard::check_text(&s.quote).is_empty() {
        s.quote.clear();
    }
    Some(s)
}

fn collect_corpus_samples(dirs: &[PathBuf]) -> Result<Vec<Value>, String> {
    let mut buckets: BTreeMap<(u8, u8, String), Vec<SampleItem>> = BTreeMap::new();
    for p in dirs {
        stream_jsonl_samples(&p.join("faults.jsonl"), &mut buckets, sample_from_fault)?;
        stream_jsonl_samples(
            &p.join("conflicts.jsonl"),
            &mut buckets,
            sample_from_conflict,
        )?;
        stream_jsonl_samples(
            &p.join("quantity_conflicts.jsonl"),
            &mut buckets,
            sample_from_quantity,
        )?;
        stream_jsonl_samples(
            &p.join("definition_conflicts.jsonl"),
            &mut buckets,
            sample_from_definition,
        )?;
        stream_jsonl_samples(
            &p.join("farkas_conflicts.jsonl"),
            &mut buckets,
            sample_from_farkas,
        )?;
    }
    if buckets.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(MAX_SAMPLES_PER_CORPUS);
    for round in 0..SAMPLE_BUCKET_CAP {
        if out.len() >= MAX_SAMPLES_PER_CORPUS {
            break;
        }
        for vec in buckets.values() {
            if out.len() >= MAX_SAMPLES_PER_CORPUS {
                break;
            }
            if let Some(cand) = vec.get(round) {
                if let Some(clean) = sanitize_sample(cand.clone()) {
                    out.push(clean.to_json());
                }
            }
        }
    }
    Ok(out)
}

fn detail(corpora: &BTreeMap<String, Vec<PathBuf>>, out: &Path) -> Result<Value, String> {
    let mut d_levels = Map::new();
    let mut d_reasons = Map::new();
    let mut d_tails = Map::new();
    let mut d_faults = Map::new();
    let mut d_samples = Map::new();
    let mut d_sources = Map::new();

    for (name, dirs) in corpora {
        let mut levels: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        let mut reasons: BTreeMap<String, i64> = BTreeMap::new();
        let mut tails: HashMap<String, i64> = HashMap::new();
        let mut faults: BTreeMap<String, i64> = BTreeMap::new();
        for p in dirs {
            if let Some(c) = load_obj_checked(&p.join("coverage.json"))? {
                let strict = |v: Option<&Value>, what: &str| -> Result<i64, String> {
                    match v {
                        None | Some(Value::Null) => Ok(0),
                        Some(x) => match x.as_i64() {
                            Some(n) if n >= 0 => Ok(n),
                            _ => Err(format!(
                                "{}: {what} 가 0 이상의 정수가 아님: {x}",
                                p.display()
                            )),
                        },
                    }
                };
                if let Some(blv) = c.get("by_level") {
                    if !blv.is_null() && !blv.is_object() {
                        return Err(format!("{}: coverage.by_level 이 객체가 아님", p.display()));
                    }
                }
                if let Some(bl) = c.get("by_level").and_then(Value::as_object) {
                    for (lv, v) in bl {
                        let ok = strict(v.get("ok"), "coverage.by_level.ok")?;
                        let fail = strict(v.get("fail"), "coverage.by_level.fail")?;
                        let e = levels.entry(lv.clone()).or_insert((0, 0));
                        e.0 = e.0.checked_add(ok).ok_or("by_level 합산 넘침")?;
                        e.1 = e.1.checked_add(fail).ok_or("by_level 합산 넘침")?;
                    }
                }
                if let Some(frv) = c.get("fail_reason") {
                    if !frv.is_null() && !frv.is_object() {
                        return Err(format!(
                            "{}: coverage.fail_reason 이 객체가 아님",
                            p.display()
                        ));
                    }
                }
                if let Some(fr) = c.get("fail_reason").and_then(Value::as_object) {
                    for (k, v) in fr {
                        let n = strict(Some(v), "coverage.fail_reason")?;
                        let e = reasons.entry(k.clone()).or_insert(0);
                        *e = e.checked_add(n).ok_or("fail_reason 합산 넘침")?;
                    }
                }
                if let Some(arr) = c
                    .get("next_grammar_work")
                    .and_then(|x| x.get("unknown_predicate_tails"))
                    .and_then(Value::as_array)
                {
                    for pair in arr {
                        let pa = pair.as_array().ok_or_else(|| {
                            format!(
                                "{}: unknown_predicate_tails 항목이 배열이 아님",
                                p.display()
                            )
                        })?;
                        let k = pa.first().and_then(Value::as_str).ok_or_else(|| {
                            format!(
                                "{}: unknown_predicate_tails 키가 문자열이 아님",
                                p.display()
                            )
                        })?;
                        let n = match pa.get(1).and_then(Value::as_i64) {
                            Some(n) if n >= 0 => n,
                            _ => {
                                return Err(format!(
                                    "{}: unknown_predicate_tails 값이 0 이상의 정수가 아님",
                                    p.display()
                                ))
                        }
                        };
                        let e = tails.entry(k.to_string()).or_insert(0);
                        *e = e.checked_add(n).ok_or("tails 합산 넘침")?;
                    }
                }
            }
            if let Some(s) = load_obj_checked(&p.join("summary.json"))? {
                if let Some(fv) = s.get("faults") {
                    if !fv.is_null() && !fv.is_object() {
                        return Err(format!("{}: summary.faults 가 객체가 아님", p.display()));
                    }
                }
                if let Some(fs_map) = s.get("faults").and_then(Value::as_object) {
                    for (k, v) in fs_map {
                        let n = match v.as_i64() {
                            Some(n) if n >= 0 => n,
                            _ => {
                                return Err(format!(
                                    "{}: summary.faults.{k} 가 0 이상의 정수가 아님: {v}",
                                    p.display()
                                ))
                            }
                        };
                        let e = faults.entry(k.clone()).or_insert(0);
                        *e = e.checked_add(n).ok_or("faults 합산 넘침")?;
                    }
                }
            }
        }
        let mut lv_obj = Map::new();
        for (lv, (ok, fail)) in levels {
            lv_obj.insert(lv, json!({"ok": ok, "fail": fail}));
        }
        d_levels.insert(name.clone(), Value::Object(lv_obj));
        d_reasons.insert(
            name.clone(),
            Value::Object(reasons.into_iter().map(|(k, v)| (k, json!(v))).collect()),
        );
        let mut top: Vec<(String, i64)> = tails
            .into_iter()
            .filter(|(k, _)| k.chars().any(|c| ('가'..='힣').contains(&c)))
            .collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top.truncate(5);
        d_tails.insert(
            name.clone(),
            Value::Array(top.into_iter().map(|(k, n)| json!([k, n])).collect()),
        );
        d_faults.insert(
            name.clone(),
            Value::Object(faults.into_iter().map(|(k, v)| (k, json!(v))).collect()),
        );
        let samples = collect_corpus_samples(dirs)?;
        if !samples.is_empty() {
            d_samples.insert(name.clone(), Value::Array(samples));
        }
    }

    if let Some(sa) = load_obj_checked(&out.join("source_audit.json"))? {
        if let Some(cats) = sa.get("categories").and_then(Value::as_object) {
            for (code, e) in cats {
                let body = e.get("body").unwrap_or(&Value::Null);
                d_sources.insert(
                    code.clone(),
                    json!({
                        "catalog": e.get("catalog_records").cloned().unwrap_or(Value::Null),
                        "files": body.get("files").cloned().unwrap_or(Value::Null),
                        "valid": body.get("xml_valid").cloned().unwrap_or(Value::Null),
                    }),
                );
            }
        }
    }

    Ok(json!({
        "levels": d_levels,
        "fail_reason": d_reasons,
        "unknown_tails": d_tails,
        "faults": d_faults,
        "samples": d_samples,
        "sources": d_sources,
    }))
}

fn snapshot_hash(snap: Option<&Path>) -> Result<Option<String>, String> {
    let Some(snap) = snap else {
        return Ok(None);
    };
    // --snap 을 지정했으면 없는 스냅샷·매니페스트를 null 해시로 통과시키지 않는다 (#990 리뷰).
    let rd =
        fs::read_dir(snap).map_err(|e| format!("스냅샷을 읽지 못함 ({}): {e}", snap.display()))?;
    let mut files = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| format!("스냅샷 항목을 읽지 못함: {e}"))?;
        let mf = ent.path().join("manifest.jsonl");
        if mf.is_file() {
            files.push((ent.file_name().to_string_lossy().to_string(), mf));
        }
    }
    if files.is_empty() {
        return Err(format!(
            "스냅샷에 manifest.jsonl 이 없음: {}",
            snap.display()
        ));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = Sha256::new();
    for (dir_name, mf) in files {
        // 손상된 매니페스트를 빈 목록의 해시로 접지 않는다 (#739/#870).
        let rows_v = records_checked(&mf)?
            .ok_or_else(|| format!("매니페스트가 사라짐: {}", mf.display()))?;
        if rows_v.is_empty() {
            return Err(format!("매니페스트가 비어 있음: {}", mf.display()));
                }
        let mut rows: Vec<(String, String)> = Vec::with_capacity(rows_v.len());
        for r in rows_v {
                let serial = r
                    .get("serial")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    format!(
                        "매니페스트 serial 이 비어 있지 않은 문자열이 아님: {}",
                        mf.display()
                    )
                })?
                .to_string();
                let sha = r
                    .get("sha256")
                    .and_then(Value::as_str)
                .filter(|h| {
                    h.len() == 64
                        && h.bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
                .ok_or_else(|| {
                    format!(
                        "매니페스트 sha256 이 64자 소문자 16진수가 아님: {}",
                        mf.display()
                    )
                })?
                .to_string();
            rows.push((serial, sha));
        }
        {
            let mut seen = std::collections::BTreeSet::new();
            for (serial, _) in &rows {
                if !seen.insert(serial.clone()) {
                    return Err(format!(
                        "매니페스트 serial 중복 ({serial}): {}",
                        mf.display()
                    ));
                }
            }
        }
        rows.sort();
        let payload = serde_json::to_string(&json!([dir_name, rows])).unwrap_or_default();
        h.update(payload.as_bytes());
    }
    Ok(Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect()))
}

pub fn check_row(r: &Value) -> Vec<String> {
    let Some(obj) = r.as_object() else {
        return vec!["객체가 아님".into()];
    };
    let mut errs = Vec::new();
    match obj.get("schema").and_then(Value::as_i64) {
        Some(v) if v == SCHEMA => {}
        _ => errs.push(format!("schema 가 {SCHEMA} 이 아님")),
    }
    if !is_sha40(obj.get("commit").and_then(Value::as_str).unwrap_or("")) {
        errs.push("commit 이 40자 해시가 아님".into());
    }
    match obj.get("finished").and_then(Value::as_str) {
        Some(fin) => {
            if datetime::parse_rfc3339(fin).is_none() {
                errs.push("finished 가 시간대 포함 시각이 아님".into());
            }
        }
        None => errs.push("finished 가 시각이 아님".into()),
    }
    match obj.get("snapshot").and_then(Value::as_object) {
        Some(snap) => {
            match snap.get("date") {
                None | Some(Value::Null) => {}
                Some(Value::String(d)) => {
                    if datetime::parse_date(d).is_none() {
                        errs.push("snapshot.date 가 YYYY-MM-DD 달력 날짜가 아님".into());
                    }
                }
                Some(_) => errs.push("snapshot.date 가 문자열이 아님".into()),
            }
            match snap.get("sha256") {
                None | Some(Value::Null) => {}
                Some(Value::String(h)) => {
                    if h.len() != 64
                        || !h
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    {
                        errs.push("snapshot.sha256 이 64자 소문자 16진수가 아님".into());
                    }
                }
                Some(_) => errs.push("snapshot.sha256 이 문자열이 아님".into()),
            }
        }
        None => errs.push("snapshot 이 객체가 아님".into()),
    }
    // build: seconds·peak_bytes 는 null 이거나 음수가 아닌 정수여야 한다.
    match obj.get("build") {
        None | Some(Value::Null) => {}
        Some(Value::Object(b)) => {
            for key in ["seconds", "peak_bytes"] {
                match b.get(key) {
                    None | Some(Value::Null) => {}
                    Some(v) => {
                        let ok = v
                            .as_i64()
                            .map(|x| x >= 0)
                            .or_else(|| v.as_u64().map(|_| true))
                            .unwrap_or(false);
                        if !ok {
                            errs.push(format!("build.{key} 가 0 이상의 정수나 null 이 아님"));
                        }
                    }
                }
            }
        }
        Some(_) => errs.push("build 가 객체가 아님".into()),
    }
    match obj.get("corpora").and_then(Value::as_object) {
        Some(corps) if !corps.is_empty() => {
            for (n, m) in corps {
                let bad: Vec<&str> = CORPUS_KEYS
                    .iter()
                    .copied()
                    .filter(|k| {
                        let v = m.get(*k);
                        !matches!(v, None | Some(Value::Null))
                            && !v.and_then(Value::as_i64).map(|x| x >= 0).unwrap_or(false)
                    })
                    .collect();
                if !bad.is_empty() {
                    errs.push(format!(
                        "{n}: 0 이상의 정수나 null 이어야 함: {}",
                        bad.join(", ")
                    ));
                }
            }
        }
        _ => errs.push("corpora 가 비어 있음".into()),
    }
    errs
}

pub fn row_key(r: &Value) -> (String, Option<String>) {
    let commit = r
        .get("commit")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date = r
        .get("snapshot")
        .and_then(|s| s.get("date"))
        .and_then(Value::as_str)
        .map(str::to_string);
    (commit, date)
}

pub fn read_rows(path: &Path) -> Result<Vec<Value>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut rows = Vec::new();
    for (i, ln) in text.lines().enumerate() {
        if ln.trim().is_empty() {
            continue;
        }
        let mut r: Value = serde_json::from_str(ln)
            .map_err(|_| format!("{}:{}: JSON 이 아님", path.display(), i + 1))?;
        let errs = check_row(&r);
        if !errs.is_empty() {
            return Err(format!("{}:{}: {}", path.display(), i + 1, errs.join("; ")));
        }
        if let Some(corps) = r.get_mut("corpora").and_then(Value::as_object_mut) {
            for m in corps.values_mut() {
                if let Some(mo) = m.as_object_mut() {
                    for &k in CORPUS_KEYS {
                        mo.entry(k.to_string()).or_insert(Value::Null);
                    }
                }
            }
        }
        if let Some(o) = r.as_object_mut() {
            o.entry("build".to_string()).or_insert_with(|| json!({}));
        }
        rows.push(r);
    }
    // check_row 가 finished 형식을 이미 검사하지만, 정렬 키에서 무효 시각을
    // epoch 0 으로 침묵 대체하지 않도록 여기서도 명시 오류로 드러낸다(#992).
    for r in &rows {
        let fin = r.get("finished").and_then(Value::as_str).unwrap_or("");
        if datetime::parse_rfc3339(fin).is_none() {
            return Err(format!("{}: finished 를 읽지 못함: {fin:?}", path.display()));
        }
    }
    rows.sort_by_cached_key(|r| {
        let (ts, nanos) = r
            .get("finished")
            .and_then(Value::as_str)
            .and_then(datetime::parse_rfc3339)
            .map(|dt| (dt.unix_timestamp(), dt.nanosecond()))
            .unwrap_or((0, 0));
        let commit = r.get("commit").and_then(Value::as_str).unwrap_or("").to_string();
        (ts, nanos, commit)
    });
    Ok(rows)
}

pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    if let Some(p) = path.parent() {
        if !p.as_os_str().is_empty() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
    }
    // 임시 파일은 고유 이름으로 O_EXCL 로 연다. 고정 이름이면 미리 심은 심볼릭 링크를
    // 따라가 대상을 절삭하거나, 같은 프로세스의 다른 스레드와 겹친다.
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp = path.with_file_name(format!(".{fname}.{}.{seq}.tmp", std::process::id()));
    let mut created = false;
    let res = (|| -> Result<(), String> {
        let mut opts = fs::OpenOptions::new();
        // create_new(O_EXCL)는 심볼릭 링크가 이미 있어도 실패하므로 링크를 따라가지 않는다.
        opts.write(true).create_new(true);
        let mut f = opts.open(&tmp).map_err(|e| e.to_string())?;
        created = true;
        #[cfg(unix)]
        if let Ok(m) = fs::metadata(path) {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(m.permissions().mode() & 0o7777))
                .map_err(|e| e.to_string())?;
        }
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        drop(f);
        fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        if let Some(p) = path.parent() {
            if let Ok(df) = fs::File::open(p) {
                let _ = df.sync_all();
            }
        }
        Ok(())
    })();
    if res.is_err() && created {
        let _ = fs::remove_file(&tmp);
    }
    res
}

pub fn upsert(path: &Path, row: &Value) -> Result<(), String> {
    // 읽기·판정·쓰기 사이에 다른 프로세스가 넣은 행을 덮어쓰지 않도록 직렬화한다 (#911).
    let _lock = crate::filelock::lock_exclusive(&crate::filelock::sibling_lock_path(path))?;
    let _ = read_rows(path)?;
    let old = if path.is_file() {
        fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        String::new()
    };
    let target_k = row_key(row);
    let mut keep: Vec<String> = old
        .lines()
        .filter(|ln| !ln.trim().is_empty())
        .filter(|ln| {
            serde_json::from_str::<Value>(ln)
                .map(|v| row_key(&v) != target_k)
                .unwrap_or(true)
        })
        .map(str::to_string)
        .collect();
    keep.push(serde_json::to_string(row).map_err(|e| e.to_string())?);
    write_atomic(path, &(keep.join("\n") + "\n"))
}

pub fn collect(
    out: &Path,
    commit: &str,
    snap: Option<&Path>,
    peak: Option<i64>,
) -> Result<(Value, Value), String> {
    let st = load_obj_checked(&out.join("build_status.json"))?
        .ok_or_else(|| "build_status.json 이 없어 성공한 빌드인지 알 수 없음".to_string())?;
    // result 가 없거나 문자열이 아니면 성공 빌드로 취급하지 않는다 (#739/#870).
    match st.get("result").and_then(Value::as_str) {
        Some("ok") => {}
        Some(res) => return Err(format!("성공한 빌드가 아님: {res}")),
        None => return Err("build_status.json 에 result 문자열이 없음".into()),
    }
    let corpora = parts(out);
    if corpora.is_empty() {
        return Err("빌드 출력에 코퍼스 결과가 없음".into());
    }
    let want = st
        .get("ordin_shards")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let mut metrics = Map::new();
    for (name, dirs) in &corpora {
        let mut m = if name == "ordin" && want > dirs.len() {
            CORPUS_KEYS
                .iter()
                .map(|k| ((*k).to_string(), Value::Null))
                .collect()
        } else {
            let mut rows = Vec::with_capacity(dirs.len());
            for d in dirs {
                rows.push(one(d)?);
            }
            merge(&rows)?
        };
        // 샤드 구조(단일 샤드 p00 포함)에 최상위 summary.json 이 있으면 병합본의 laws·roundtrip 지표를 우선 반영한다.
        let is_sharded = dirs.iter().any(|d| d != &out.join(name));
        if is_sharded {
            if let Some(merged_s) = load_obj_checked(&out.join(name).join("summary.json"))? {
                for &k in &["laws", "roundtrip_checked", "roundtrip_ok"] {
                    match merged_s.get(k) {
                        None | Some(Value::Null) => {}
                        Some(v) => match v.as_i64() {
                            Some(x) if x >= 0 => {
                                m.insert(k.into(), json!(x));
                            }
                            _ => {
                                return Err(format!(
                                    "{name}/summary.json.{k} 가 0 이상의 정수가 아님: {v}"
                                ))
                            }
                        },
                    }
                }
            }
            if m.get("audit_declarations").map_or(true, Value::is_null) {
                if let Some(ad) = audit_count(&out.join(name)) {
                    m.insert("audit_declarations".into(), json!(ad));
                    m.insert("audit_runs".into(), json!(1));
                }
            }
        }
        metrics.insert(name.clone(), Value::Object(m));
    }

    let when = match st.get("finished") {
        Some(Value::String(fin)) => datetime::parse_rfc3339_or_basic_offset(fin)
            .and_then(datetime::to_kst)
            .ok_or_else(|| {
                format!(
                    "build_status.finished 를 오프셋 있는 RFC3339 시각으로 읽지 못함: {fin:?}"
                )
            })?,
        Some(other) => {
            return Err(format!("build_status.finished 가 문자열이 아님: {other}"));
        }
        None => {
            // 완료 시각이 없는 예전 산출물만 결과 파일의 가장 새 mtime 으로 대신한다.
            // 후보가 없거나 epoch 이전이면 epoch 0(1970-01-01T09:00:00+09:00)을
            // 채워 넣지 않고 오류로 낸다(#929).
            let mut newest: Option<std::time::SystemTime> = None;
            for ds in corpora.values() {
                for d in ds {
                    if let Ok(rd) = fs::read_dir(d) {
                        for e in rd.flatten() {
                            if e.path().extension().and_then(|s| s.to_str()) == Some("json") {
                                if let Ok(mt) = e.metadata().and_then(|m| m.modified()) {
                                    newest = Some(match newest {
                                        Some(prev) if prev >= mt => prev,
                                        _ => mt,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            let Some(mt) = newest else {
                return Err(
                    "build_status.finished 가 없고 완료 시각을 대신할 결과 파일 시각도 없음".into(),
                );
            };
            let dur = mt.duration_since(UNIX_EPOCH).map_err(|_| {
                "build_status.finished 가 없고 결과 파일 시각이 epoch 이전이라 완료 시각을 정할 수 없음"
                    .to_string()
            })?;
            // 먼 미래 mtime 을 완료 시각으로 침묵 채택하지 않는다. 해상도
            // 반올림·미세 드리프트(60초 이내)만 허용한다(#992 리뷰 비차단).
            if mt
                .duration_since(std::time::SystemTime::now())
                .is_ok_and(|d| d > std::time::Duration::from_secs(60))
            {
                return Err(
                    "build_status.finished 가 없고 결과 파일 시각이 먼 미래라 완료 시각을 정할 수 없음"
                        .into(),
                );
            }
            let secs = i64::try_from(dur.as_secs())
                .map_err(|_| "결과 파일 시각이 표현 범위를 넘음".to_string())?;
            datetime::from_unix_kst(secs, dur.subsec_nanos())
                .ok_or_else(|| "결과 파일 시각을 한국 시각으로 바꾸지 못함".to_string())?
        }
    };

    let steps_arr = st.get("steps").and_then(Value::as_array);
    let has_ordin_step = steps_arr
        .map(|arr| {
            arr.iter().any(|s| {
                s.get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .starts_with("ordin")
            })
        })
        .unwrap_or(false);
    if let Some(sv) = st.get("steps") {
        if !sv.is_null() && !sv.is_array() {
            return Err("build_status.steps 가 배열이 아님".into());
        }
    }
    let seconds: Option<i64> = if corpora.contains_key("ordin") && !has_ordin_step {
        None
    } else {
        // 단계 하나라도 seconds 가 없으면 부분합을 전체 시간으로 기록하지 않는다.
        let mut vals: Vec<f64> = Vec::new();
        let mut complete = steps_arr.map(|a| !a.is_empty()).unwrap_or(false);
        for s in steps_arr.map(|a| a.as_slice()).unwrap_or(&[]) {
            match s.get("seconds") {
                None | Some(Value::Null) => complete = false,
                Some(v) => match v.as_f64() {
                    Some(x) if x.is_finite() && x >= 0.0 => vals.push(x),
                    _ => return Err("build_status.steps 의 seconds 가 음수이거나 수가 아님".into()),
                },
            }
        }
        if !complete || vals.is_empty() {
            None
        } else {
            Some(vals.iter().sum::<f64>().round() as i64)
        }
    };

    let snap_date = st
        .get("date")
        .and_then(Value::as_str)
        .and_then(iso_date)
        .or_else(|| {
            snap.and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .and_then(iso_date)
        });
    let row = json!({
        "schema": SCHEMA,
        "finished": datetime::format_rfc3339(when),
        "commit": commit,
        "snapshot": {"date": snap_date, "sha256": snapshot_hash(snap)?},
        "corpora": metrics,
        "build": {"seconds": seconds, "peak_bytes": peak},
    });
    let errs = check_row(&row);
    if !errs.is_empty() {
        return Err(format!("지표 줄이 스키마와 다름: {}", errs.join("; ")));
    }
    Ok((row, detail(&corpora, out)?))
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools ir-metrics <pack|fail|check> [options]");
        return if args.is_empty() { 2 } else { 0 };
    }
    let cmd = args[0].as_str();
    if cmd == "check" {
        let Some(f) = args.get(1) else {
            eprintln!("ir-metrics check <metrics.jsonl>");
            return 2;
        };
        if args.len() > 2 {
            eprintln!("ir-metrics check: 여분 인자: {}", args[2]);
            return 2;
        }
        // read_rows 는 upsert 때문에 없는 파일을 빈 목록으로 돌려주므로, check 에서는
        // 경로 오타·권한 오류·디렉터리를 "0줄 통과"나 거짓 "파일이 없음"으로 숨기지 않는다 (#912).
        let path = Path::new(f);
        match fs::metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("ir-metrics check: 파일이 없음: {f}");
                return 1;
            }
            Err(e) => {
                eprintln!("ir-metrics check: 파일을 확인하지 못함: {f}: {e}");
                return 1;
            }
            Ok(md) if !md.is_file() => {
                eprintln!("ir-metrics check: 파일이 아님: {f}");
                return 1;
            }
            Ok(_) => {}
        }
        return match read_rows(path) {
            Ok(rows) => {
                println!("{}줄, 스키마 검사 통과", rows.len());
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }

    let mut out_dir: Option<PathBuf> = None;
    let mut commit = String::new();
    let mut to_dir: Option<PathBuf> = None;
    let mut snap: Option<PathBuf> = None;
    let mut peak: Option<i64> = None;
    let mut findings = PathBuf::from("docs/ir-report/findings.jsonl");
    let mut findings_explicit = false;
    let mut snap_date = String::new();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--commit" if i + 1 < args.len() => {
                commit = args[i + 1].clone();
                i += 2;
            }
            "--to" if i + 1 < args.len() => {
                to_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--snap" if i + 1 < args.len() => {
                snap = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--peak-bytes" if i + 1 < args.len() => match args[i + 1].parse::<i64>() {
                Ok(v) if v >= 0 => {
                    peak = Some(v);
                    i += 2;
                }
                _ => {
                    eprintln!("--peak-bytes 는 0 이상의 정수여야 합니다: {}", args[i + 1]);
                    return 2;
                }
            },
            "--findings" if i + 1 < args.len() => {
                findings = PathBuf::from(&args[i + 1]);
                findings_explicit = true;
                i += 2;
            }
            "--snap-date" if i + 1 < args.len() => {
                snap_date = args[i + 1].clone();
                i += 2;
            }
            arg if !arg.starts_with('-') && out_dir.is_none() => {
                out_dir = Some(PathBuf::from(arg));
                i += 1;
            }
            other => {
                eprintln!("ir-metrics: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    if !is_sha40(&commit) {
        eprintln!("--commit 은 줄이지 않은 40자 커밋 해시");
        return 2;
    }
    let Some(to) = to_dir else {
        eprintln!("--to 폴더가 필요합니다");
        return 2;
    };

    let (item, when, kind) = if cmd == "pack" {
        let Some(od) = out_dir else {
            eprintln!("pack 에는 빌드 출력 폴더가 필요합니다");
            return 2;
        };
        let (row, det) = match collect(&od, &commit, snap.as_deref(), peak) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        let f_items = if findings_explicit || findings.exists() {
            match ir_findings::load(&findings) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            }
        } else {
            Vec::new()
        };
        let fib = match ir_findings::in_build_checked(&f_items, &od) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        let when = row
            .get("finished")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        (
            json!({"type": "build", "row": row, "detail": det, "findings_in_build": fib}),
            when,
            "build",
        )
    } else if cmd == "fail" {
        let when = datetime::format_offset_seconds(datetime::now_kst());
        (
            json!({"type": "failure", "at": when, "commit": commit, "snapshot": iso_date(&snap_date)}),
            when,
            "failure",
        )
    } else {
        eprintln!("알 수 없는 하위 명령: {cmd}");
        return 2;
    };

    let digits: String = when.chars().filter(char::is_ascii_digit).take(14).collect();
    let short_commit: String = commit.chars().take(12).collect();
    let dest = to.join(format!("{digits}-{kind}-{short_commit}.json"));
    // 같은 초·같은 커밋의 기존 산출물을 덮어쓰지 않는다 (#739/#870).
    if dest.exists() {
        eprintln!(
            "ir-metrics: 같은 이름의 산출물이 이미 있음: {}",
            dest.display()
        );
        return 1;
    }
    let body = serde_json::to_string_pretty(&item).unwrap_or_default() + "\n";
    if let Err(e) = write_atomic(&dest, &body) {
        eprintln!("{e}");
        return 1;
    }
    println!("{}", dest.file_name().unwrap().to_string_lossy());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_911_concurrent_upsert_does_not_lose_rows() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_upsert_911_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("metrics.jsonl");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut hs = vec![];
        for t in 0..2u32 {
            let p = path.clone();
            let b = barrier.clone();
            hs.push(std::thread::spawn(move || {
                b.wait();
                for i in 0..15u32 {
                    let commit = format!("{:040x}", (t as u64) * 1000 + i as u64 + 1);
                    let row = json!({
                        "schema": 1,
                        "finished": "2026-12-14T12:00:00+09:00",
                        "commit": commit,
                        "snapshot": {"date": "2026-12-09", "sha256": null},
                        "corpora": {"law": {"laws": 1}},
                        "build": {}
                    });
                    upsert(&p, &row).unwrap();
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        let rows = read_rows(&path).unwrap();
        assert_eq!(rows.len(), 30, "겹친 upsert 가 서로의 행을 덮어썼다");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_row_validates_schema() {
        let row = json!({
            "schema": 1,
            "finished": "2026-12-14T12:00:00+09:00",
            "commit": "0123456789abcdef0123456789abcdef01234567",
            "snapshot": {"date": "2026-12-09", "sha256": null},
            "corpora": {"law": {"laws": 100, "refs": 200, "refs_ok": 190}},
            "build": {"seconds": 60, "peak_bytes": null}
        });
        assert!(check_row(&row).is_empty());
    }

    #[test]
    fn parts_prefers_shards_even_when_merged_summary_exists() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_shards_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::create_dir_all(dir.join("ordin/p01")).unwrap();
        fs::write(
            dir.join("ordin/summary.json"),
            r#"{"laws":10,"shards":["p00","p01"]}"#,
        )
        .unwrap();
        for (shard, refs, grade, decls) in [("p00", 3, "B", 10), ("p01", 4, "C", 12)] {
            let sd = dir.join("ordin").join(shard);
            fs::write(
                sd.join("summary.json"),
                format!(r#"{{"laws":10,"refs":{refs},"refs_ok":{refs},"faults":{{}}}}"#),
            )
            .unwrap();
            fs::write(
                sd.join("conflicts.jsonl"),
                format!("{{\"grade\":\"{grade}\"}}\n"),
            )
            .unwrap();
            fs::write(sd.join("quantity_conflicts.jsonl"), "").unwrap();
            fs::write(sd.join("definition_conflicts.jsonl"), "").unwrap();
            fs::write(
                sd.join("lake.log"),
                format!("info: axiom audit ok: {decls} declarations\n"),
            )
            .unwrap();
        }

        let p = parts(&dir);
        let ord_dirs = p.get("ordin").expect("ordin shards detected");
        assert_eq!(ord_dirs.len(), 2);
        let rows: Vec<_> = ord_dirs.iter().map(|d| one(d).unwrap()).collect();
        let m = merge(&rows).unwrap();
        assert_eq!(m["conflicts"], 2);
        assert_eq!(m["grade_b"], 1);
        assert_eq!(m["grade_c"], 1);
        assert_eq!(m["audit_declarations"], 22);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_count_sums_distinct_shards_without_double_counting_replays() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_audit_shards_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("lake.log"),
            "info: KLawC/Shards/S000.lean:405:0: axiom audit ok: 351242 declarations\n\
             info: KLawC/Shards/S001.lean:11:0: axiom audit ok: 7045 declarations\n\
             info: KLawC/Shards/S000.lean:405:0: axiom audit ok: 351242 declarations\n",
        )
        .unwrap();
        assert_eq!(audit_count(&dir), Some(358287));
        fs::write(
            dir.join("lake.log"),
            "info: axiom audit ok: 10 declarations\n",
        )
        .unwrap();
        assert_eq!(audit_count(&dir), Some(10));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fail_command_handles_short_and_full_commit_without_panic() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_short_commit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rc_short = run(&[
            "fail".into(),
            "--commit".into(),
            "abc1234".into(),
            "--snap-date".into(),
            "20261214".into(),
            "--to".into(),
            dir.display().to_string(),
        ]);
        assert_eq!(rc_short, 2);

        let full = "0123456789abcdef0123456789abcdef01234567";
        let rc_ok = run(&[
            "fail".into(),
            "--commit".into(),
            full.into(),
            "--snap-date".into(),
            "20261214".into(),
            "--to".into(),
            dir.display().to_string(),
        ]);
        assert_eq!(rc_ok, 0);
        let found: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(found.len(), 1);
        assert!(
            found[0].ends_with("-failure-0123456789ab.json"),
            "{found:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_preserves_grade_a_and_m_for_no_sem_and_reads_lean_audit_log() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_nosem_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("lean")).unwrap();
        fs::write(
            dir.join("summary.json"),
            r#"{"laws":12,"refs":20,"refs_ok":18,"faults":{"A/danglingArticle":3,"M/danglingAnnex":2}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("lean/audit.log"),
            "info: KLawC/Refs/R000.lean:10:0: axiom audit ok: 42 declarations\n",
        )
        .unwrap();

        let m = one(&dir).unwrap();
        assert_eq!(m["grade_a"], 3);
        assert_eq!(m["grade_m"], 2);
        assert!(m["grade_b"].is_null());
        assert!(m["grade_c"].is_null());
        assert_eq!(m["audit_declarations"], 42);
        assert_eq!(m["audit_runs"], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_corpus_samples_is_order_independent_and_scrubs_sensitive_quotes() {
        let _sg_iso = sensitive_guard::isolate_local_patterns();
        let dir1 = std::env::temp_dir().join(format!("klaw_ir_samp1_{}", std::process::id()));
        let dir2 = std::env::temp_dir().join(format!("klaw_ir_samp2_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir1);
        let _ = fs::remove_dir_all(&dir2);
        fs::create_dir_all(&dir1).unwrap();
        fs::create_dir_all(&dir2).unwrap();

        let synth_ip = format!("{}.{}.{}.{}", 203, 0, 113, 10);
        let f_lines = vec![
            r#"{"grade":"M","kind":"invalidDate","law_name":"사건B","art":300000000,"para":2,"msg":"유효하지 않은 날짜: 1975.2.31.","quote":"1975.2.31.자 처분"}"#.to_string(),
            r#"{"grade":"A","kind":"deletedArticle","law_name":"사건A","art":200000000,"para":1,"msg":"삭제된 조문 인용: 가상법 제10조","quote":"가상법 제10조에 따름"}"#.to_string(),
            format!(
                r#"{{"grade":"M","kind":"citeOrder","law_name":"사건C","art":500000000,"para":1,"msg":"인용 순서 역전: 제2호제1항","quote":"접속 주소 {synth_ip} 확인"}}"#
            ),
        ];
        let q_lines = vec![
            r#"{"grade":"C","kind":"수치 불일치","unit":"day","subj":"사업자","a":{"law_name":"공정위 의결","art":500000000,"para":1,"lo":[30,1],"hi":[30,1]},"b":{"law_name":"가상법","art":5000,"lo":[10,1],"hi":[10,1]}}"#.to_string(),
        ];
        let c_lines = vec![
            r#"{"grade":"B","kind":"규범 충돌","subj":"신청인","act":"신고","a":{"law_name":"해석A","art":500000000,"para":0,"mod":"OBL"},"b":{"law_name":"가상법","art":3000,"mod":"PROH"}}"#.to_string(),
        ];

        fs::write(dir1.join("faults.jsonl"), f_lines.join("\n") + "\n").unwrap();
        fs::write(
            dir1.join("quantity_conflicts.jsonl"),
            q_lines.join("\n") + "\n",
        )
        .unwrap();
        fs::write(dir1.join("conflicts.jsonl"), c_lines.join("\n") + "\n").unwrap();

        let mut f_rev = f_lines.clone();
        f_rev.reverse();
        fs::write(dir2.join("faults.jsonl"), f_rev.join("\n") + "\n").unwrap();
        fs::write(
            dir2.join("quantity_conflicts.jsonl"),
            q_lines.join("\n") + "\n",
        )
        .unwrap();
        fs::write(dir2.join("conflicts.jsonl"), c_lines.join("\n") + "\n").unwrap();

        let s1 = collect_corpus_samples(&[dir1.clone()]).unwrap();
        let s2 = collect_corpus_samples(&[dir2.clone()]).unwrap();
        assert_eq!(s1, s2, "입력 줄 순서에 무관하게 동일 샘플이 나와야 한다");
        assert_eq!(s1.len(), 5);
        // 등급 순서 A → B → C → M 유지 확인
        assert_eq!(s1[0]["grade"], "A");
        assert_eq!(s1[0]["art"], "판결요지 문단 1");
        assert_eq!(s1[1]["grade"], "B");
        assert_eq!(s1[1]["kind"], "규범 충돌");
        assert_eq!(s1[1]["art"], "회답 ↔ 제3조");
        let b_summary = s1[1]["summary"].as_str().unwrap_or("");
        assert!(
            b_summary.contains("(의무 vs 금지)"),
            "PROH 양상이 한국어 '금지'로 표시되어야 함: {b_summary}"
        );
        assert!(
            !b_summary.contains("PROH"),
            "원시 영문 양상 코드가 노출되면 안 됨: {b_summary}"
        );
        assert_eq!(mod_ko("OBL"), "의무");
        assert_eq!(mod_ko("PROH"), "금지");
        assert_eq!(mod_ko("PROHIB"), "금지");
        assert_eq!(mod_ko("PERM"), "허용");
        assert_eq!(mod_ko("NOPOWER"), "무권한");
        assert_eq!(mod_ko("POWER"), "권한");
        assert_eq!(mod_ko("EXEMPT"), "면제");
        assert_eq!(s1[2]["grade"], "C");
        assert_eq!(s1[2]["kind"], "수치 불일치");
        // 민감정보가 들어 있는 quote는 비워지고 항목 자체는 유지되어야 한다.
        let c_item = s1.iter().find(|v| v["law"] == "사건C").expect("사건C 포함");
        assert_eq!(
            c_item["quote"], "",
            "민감정보가 든 quote가 비워지지 않음: {c_item}"
        );

        let _ = fs::remove_dir_all(&dir1);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn m2s1_format_art_loc_maps_all_20_sections_and_preserves_unknown_fallback() {
        for (k, expected) in [
            (1, "주문"),
            (2, "판결요지"),
            (3, "결정요지"),
            (4, "재결요지"),
            (5, "회답"),
            (6, "별표"),
            (7, "서식"),
            (8, "부록"),
            (9, "구조문"),
            (10, "신조문"),
            (11, "삼단비교"),
            (12, "위임정보"),
            (13, "관련법령"),
            (14, "체계도"),
            (15, "용어정의"),
            (16, "용어연계"),
            (17, "목록"),
            (18, "판시사항"),
            (19, "이유"),
            (20, "전문"),
        ] {
            let base = k * 100_000_000i64;
            assert_eq!(format_art_loc(Some(&json!(base)), None, None), expected);
            assert_eq!(
                format_art_loc(Some(&json!(base + 1)), None, None),
                format!("{expected} 1")
            );
            assert_eq!(
                format_art_loc(Some(&json!(base + 1002)), Some(&json!(2)), None),
                format!("{expected} 1의2 문단 2")
            );
        }
        // 양성 대조(INV-10): 19=이유·20=전문은 섹션 라벨과 순번·문단을 보존한다.
        assert_eq!(format_art_loc(Some(&json!(1_900_000_000i64)), None, None), "이유");
        assert_eq!(format_art_loc(Some(&json!(2_000_000_000i64)), None, None), "전문");
        assert_eq!(
            format_art_loc(Some(&json!(1_900_001_002i64)), Some(&json!(2)), None),
            "이유 1의2 문단 2"
        );
        // 음성 대조(INV-10): 미지원 섹션(21·99)은 "본문" 폴백을 유지하고 일반 조문 코드는 "제N조"를 유지한다.
        assert_eq!(format_art_loc(Some(&json!(2_100_000_000i64)), None, None), "본문");
        assert_eq!(format_art_loc(Some(&json!(9_900_000_000i64)), None, None), "본문");
        assert_eq!(
            format_art_loc(Some(&json!(1002)), Some(&json!(1)), Some(&json!(2000))),
            "제1조의2 제1항 제2호"
        );
        // blk1 대조: 섹션 코드 + 유효 호(item>=1000)는 침묵 탈락이 아니라 접미 보존(INV-02/03).
        assert_eq!(
            format_art_loc(Some(&json!(1_800_000_000i64)), Some(&json!(2)), Some(&json!(1500))),
            "판시사항 문단 2 제1호의500"
        );
        assert_eq!(
            format_art_loc(Some(&json!(1_800_000_000i64)), None, Some(&json!(1000))),
            "판시사항 제1호"
        );
        assert_eq!(
            format_art_loc(Some(&json!(600_000_000i64)), None, Some(&json!(2000))),
            "별표 제2호"
        );
    }

    #[test]
    fn parts_ignores_stale_pnn_dirs_when_top_summary_has_no_shards_field() {
        let root = std::env::temp_dir().join(format!("klaw_ir_parts_599_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let prec = root.join("prec");
        fs::create_dir_all(prec.join("p00")).unwrap();
        fs::write(
            prec.join("p00").join("summary.json"),
            r#"{"laws":1,"refs":3}"#,
        )
        .unwrap();
        fs::write(prec.join("summary.json"), r#"{"laws":1,"refs":0}"#).unwrap();

        let got = parts(&root);
        assert_eq!(got.get("prec"), Some(&vec![prec.clone()]));

        fs::write(
            prec.join("summary.json"),
            r#"{"laws":1,"refs":3,"shards":["p00"]}"#,
        )
        .unwrap();
        let got_sharded = parts(&root);
        assert_eq!(got_sharded.get("prec"), Some(&vec![prec.join("p00")]));

        fs::write(prec.join("summary.json"), "{corrupted").unwrap();
        let got_corrupt = parts(&root);
        assert_eq!(
            got_corrupt.get("prec"),
            Some(&vec![prec.join("p00")]),
            "최상위 summary.json 손상 시 유효한 하위 샤드로 폴백해야 함"
        );

        let _ = fs::remove_dir_all(&root);
    }


    #[test]
    fn parts_alias_shards_are_not_double_counted_870() {
        let root = std::env::temp_dir().join(format!("klaw_ir_alias_870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let ordin = root.join("ordin");
        for shard in ["p00", "p000", "p01"] {
            fs::create_dir_all(ordin.join(shard)).unwrap();
            fs::write(
                ordin.join(shard).join("summary.json"),
                r#"{"laws":1,"refs":3}"#,
            )
            .unwrap();
        }
        fs::write(
            ordin.join("summary.json"),
            r#"{"laws":2,"refs":6,"shards":["p00","p01"]}"#,
        )
        .unwrap();
        // p000 은 p00 의 별칭이라 따로 세지 않는다.
        assert_eq!(
            parts(&root).get("ordin"),
            Some(&vec![ordin.join("p00"), ordin.join("p01")])
        );
        // 정규 표기 없는 별칭 중복(p0·p000)은 어느 쪽도 집계하지 않는다.
        fs::remove_dir_all(ordin.join("p00")).unwrap();
        fs::create_dir_all(ordin.join("p0")).unwrap();
        fs::write(ordin.join("p0/summary.json"), r#"{"laws":1,"refs":3}"#).unwrap();
        assert_eq!(parts(&root).get("ordin"), Some(&vec![ordin.join("p01")]));
        // 별칭 하나만 있으면 그 샤드 자체이므로 집계한다.
        fs::remove_dir_all(ordin.join("p0")).unwrap();
        assert_eq!(
            parts(&root).get("ordin"),
            Some(&vec![ordin.join("p000"), ordin.join("p01")])
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parts_unaligned_alias_only_corpus_fails_closed_870() {
        // 정규 표기 없는 별칭 중복(p0·p000)뿐이고 상위 summary.json 이 없으면 코퍼스가
        // corpora 에서 통째로 사라지지 않고 전부 null 인 fail-closed 코퍼스로 남는다 (#870 NB-4).
        let root =
            std::env::temp_dir().join(format!("klaw_ir_alias_nb4_870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let ordin = root.join("ordin");
        for shard in ["p0", "p000"] {
            fs::create_dir_all(ordin.join(shard)).unwrap();
            fs::write(
                ordin.join(shard).join("summary.json"),
                r#"{"laws":1,"refs":100}"#,
            )
            .unwrap();
        }
        assert!(!ordin.join("summary.json").exists());
        // parts 는 ordin 을 디렉터리 그대로 남긴다 (사라지지 않음).
        assert_eq!(parts(&root).get("ordin"), Some(&vec![ordin.clone()]));
        // collect 는 ordin 코퍼스를 모든 키 null 로 유지한다.
        fs::write(
            root.join("build_status.json"),
            r#"{"result":"ok","steps":[],"finished":"2026-12-28T12:00:00Z"}"#,
        )
        .unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let (row, _) = collect(&root, commit, None, None).unwrap();
        let corpus = row["corpora"]["ordin"]
            .as_object()
            .expect("ordin fail-closed corpus");
        for k in CORPUS_KEYS {
            assert!(
                corpus.get(*k).is_some_and(Value::is_null),
                "{k}: {:?}",
                corpus.get(*k)
            );
        }
        // 양성 대조: 상위 summary.json 이 있으면 예전처럼 병합본으로 폴백한다.
        fs::write(
            ordin.join("summary.json"),
            r#"{"laws":2,"refs":30,"shards":["p0","p000"]}"#,
        )
        .unwrap();
        let (row2, _) = collect(&root, commit, None, None).unwrap();
        assert_eq!(row2["corpora"]["ordin"]["refs"], 30);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parts_suppresses_alias_warnings_only_when_top_summary_shards_inactive_870() {
        // #1219 NB-1 & NB-2: 비활성 샤드 잔재(`shards` 없음 / `[]` / `0`)에서는 정규 표기 유무
        // (`p00`+`p000` 뿐 아니라 `p0`+`p000`)와 무관하게 별칭 경고를 억제하고 상위 summary 만 쓴다.
        // 반대로 활성 샤드(`shards: [...]`, 상위 summary 부재, 손상된 summary.json, coverage.json 단독)
        // 에서는 별칭 경고와 fail-closed/폴백 동작을 그대로 유지한다.
        let root = std::env::temp_dir().join(format!(
            "klaw_ir_inactive_alias_warn_870_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let ordin = root.join("ordin");

        // Case A (음성/억제): `{"shards":[],"refs":5}` + 정규 표기 있는 별칭(`p00`+`p000`) -> 경고 0, 상위 폴백.
        for shard in ["p00", "p000"] {
            fs::create_dir_all(ordin.join(shard)).unwrap();
            fs::write(ordin.join(shard).join("summary.json"), r#"{"laws":1,"refs":99}"#).unwrap();
        }
        fs::write(ordin.join("summary.json"), r#"{"laws":1,"refs":5,"shards":[]}"#).unwrap();
        let mut warns = Vec::new();
        assert_eq!(parts_warn(&root, &mut warns).get("ordin"), Some(&vec![ordin.clone()]));
        assert!(warns.is_empty(), "inactive canonical+alias must emit no warning: {warns:?}");

        // Case B (음성/억제 — #1219 NB-1 핵심): `{"shards":[],"refs":5}` + 정규 표기 없는 별칭만(`p0`+`p000`)
        // -> 경고 0, 상위 폴백(`refs=5`). `shards` 필드 생략 및 `shards: 0` 도 동일하게 억제된다.
        fs::remove_dir_all(ordin.join("p00")).unwrap();
        fs::create_dir_all(ordin.join("p0")).unwrap();
        fs::write(ordin.join("p0/summary.json"), r#"{"laws":1,"refs":99}"#).unwrap();
        for inactive_summary in [
            r#"{"laws":1,"refs":5,"shards":[]}"#,
            r#"{"laws":1,"refs":5}"#,
            r#"{"laws":1,"refs":5,"shards":0}"#,
        ] {
            fs::write(ordin.join("summary.json"), inactive_summary).unwrap();
            let mut warns = Vec::new();
            assert_eq!(
                parts_warn(&root, &mut warns).get("ordin"),
                Some(&vec![ordin.clone()]),
                "{inactive_summary}"
            );
            assert!(
                warns.is_empty(),
                "inactive ambiguous-only shards must emit no alias warning for {inactive_summary}: {warns:?}"
            );
        }
        fs::write(
            root.join("build_status.json"),
            r#"{"result":"ok","steps":[],"finished":"2026-12-28T12:00:00Z"}"#,
        )
        .unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let (row_b, _) = collect(&root, commit, None, None).unwrap();
        assert_eq!(row_b["corpora"]["ordin"]["refs"], 5);

        // Case C (양성/경고 유지 — NB-4 fail-closed): 상위 summary 없음 + `p0`+`p000` -> 코퍼스 유지 + 별칭 경고 1건.
        fs::remove_file(ordin.join("summary.json")).unwrap();
        let mut warns = Vec::new();
        assert_eq!(parts_warn(&root, &mut warns).get("ordin"), Some(&vec![ordin.clone()]));
        assert_eq!(warns.len(), 1, "missing summary with p0+p000 must warn: {warns:?}");
        assert!(
            warns[0].contains("0번 샤드 별칭 폴더가 둘 이상임")
                && warns[0].contains("정규 표기가 없어"),
            "{warns:?}"
        );

        // Case C2 (양성/경고 유지): 상위 summary 없이 `coverage.json` 만 있을 때도 활성 샤드로 보고 별칭 경고를 유지한다.
        fs::write(ordin.join("coverage.json"), r#"{"ok":1}"#).unwrap();
        let mut warns = Vec::new();
        assert_eq!(parts_warn(&root, &mut warns).get("ordin"), Some(&vec![ordin.clone()]));
        assert_eq!(warns.len(), 1, "coverage-only corpus with p0+p000 must warn: {warns:?}");
        fs::remove_file(ordin.join("coverage.json")).unwrap();

        // Case D (양성/경고 유지): 상위 `{"shards":["p0","p000"],"refs":30}` -> 상위 폴백(`refs=30`) + 별칭 경고 1건.
        fs::write(
            ordin.join("summary.json"),
            r#"{"laws":2,"refs":30,"shards":["p0","p000"]}"#,
        )
        .unwrap();
        let mut warns = Vec::new();
        assert_eq!(parts_warn(&root, &mut warns).get("ordin"), Some(&vec![ordin.clone()]));
        assert_eq!(warns.len(), 1, "active sharded summary with p0+p000 must warn: {warns:?}");
        let (row_d, _) = collect(&root, commit, None, None).unwrap();
        assert_eq!(row_d["corpora"]["ordin"]["refs"], 30);

        // Case E (양성/경고 유지): 활성 샤드(`shards: ["p00"]`) + `p00`+`p000` -> `p00` 수집 + 별칭 경고 1건.
        fs::create_dir_all(ordin.join("p00")).unwrap();
        fs::write(ordin.join("p00/summary.json"), r#"{"laws":1,"refs":7}"#).unwrap();
        fs::remove_dir_all(ordin.join("p0")).unwrap();
        fs::write(
            ordin.join("summary.json"),
            r#"{"laws":1,"refs":7,"shards":["p00"]}"#,
        )
        .unwrap();
        let mut warns = Vec::new();
        assert_eq!(parts_warn(&root, &mut warns).get("ordin"), Some(&vec![ordin.join("p00")]));
        assert_eq!(warns.len(), 1, "active canonical+alias must warn: {warns:?}");
        assert!(warns[0].contains("정규 표기"), "{warns:?}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn top_summary_shards_active_matches_render_review_types_and_rejects_invalid_870() {
        // #1221 nb-1 & nb-2: `top_summary_shards_active` 의 `shards` 타입 해석을
        // `render_review::shards_active` (Bool / String / Null / Number as_f64 > 0.0)와 일치시키고,
        // 잘못된 타입(중첩 객체 `{}`)이 경고 1건과 함께 비활성(`false`)으로 처리됨을 고정해 M9 를 잡는다.
        let root = std::env::temp_dir().join(format!(
            "klaw_ir_shards_type_parity_870_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let ordin = root.join("ordin");
        fs::create_dir_all(ordin.join("p00")).unwrap();
        fs::write(ordin.join("p00/summary.json"), r#"{"laws":1,"refs":99}"#).unwrap();

        // 1. 양성(활성): `2.0`, `0.5`, `2`, `"2"`, `" p00 "`, `true`, `["p00"]` -> 무경고 하위 샤드(`p00`) 수집.
        for active_val in ["2.0", "0.5", "2", r#""2""#, r#"" p00 ""#, "true", r#"["p00"]"#] {
            fs::write(
                ordin.join("summary.json"),
                format!(r#"{{"laws":1,"refs":5,"shards":{active_val}}}"#),
            )
            .unwrap();
            let mut warns = Vec::new();
            assert_eq!(
                parts_warn(&root, &mut warns).get("ordin"),
                Some(&vec![ordin.join("p00")]),
                "active shards={active_val} must collect p00"
            );
            assert!(
                warns.is_empty(),
                "active shards={active_val} must not emit invalid-type warning: {warns:?}"
            );
        }

        // 2. 음성(무경고 비활성): `false`, `null`, `0`, `0.0`, `-1`, `-0.5`, `""`, `"   "`, `"0"`, `" 0 "`, `[]`
        //    -> 정규+별칭(`p00`+`p000`)에서도 경고 0건으로 상위 summary 폴백.
        fs::create_dir_all(ordin.join("p000")).unwrap();
        fs::write(ordin.join("p000/summary.json"), r#"{"laws":1,"refs":99}"#).unwrap();
        for inactive_val in [
            "false",
            "null",
            "0",
            "0.0",
            "-1",
            "-0.5",
            r#""""#,
            r#""   ""#,
            r#""0""#,
            r#"" 0 ""#,
            "[]",
        ] {
            fs::write(
                ordin.join("summary.json"),
                format!(r#"{{"laws":1,"refs":5,"shards":{inactive_val}}}"#),
            )
            .unwrap();
            let mut warns = Vec::new();
            assert_eq!(
                parts_warn(&root, &mut warns).get("ordin"),
                Some(&vec![ordin.clone()]),
                "inactive shards={inactive_val} must fall back to top summary"
            );
            assert!(
                warns.is_empty(),
                "inactive shards={inactive_val} must emit 0 warnings: {warns:?}"
            );
        }

        // 3. 잘못된 타입 경계(nb-2, M9 사살): 중첩 객체 `{}` / `{"count":2}` 는 잘못된 타입 경고만 남기고
        //    비활성(`false`)으로 폴백하며, 별칭 경고는 억제한다.
        for bad_val in ["{}", r#"{"count":2}"#] {
            fs::write(
                ordin.join("summary.json"),
                format!(r#"{{"laws":1,"refs":5,"shards":{bad_val}}}"#),
            )
            .unwrap();
            let mut warns = Vec::new();
            assert_eq!(
                parts_warn(&root, &mut warns).get("ordin"),
                Some(&vec![ordin.clone()]),
                "invalid-typed shards={bad_val} must fall back to top summary (inactive)"
            );
            assert_eq!(
                warns.len(),
                1,
                "invalid-typed shards={bad_val} must emit only invalid-type warning (not alias warning): {warns:?}"
            );
            assert!(
                warns[0].contains("잘못된 shards 필드 타입") && !warns[0].contains("별칭"),
                "unexpected warning for shards={bad_val}: {warns:?}"
            );
        }

        // 정규 표기 없는 모호 별칭만(`p0`+`p000`) 있을 때도 잘못된 타입은 비활성으로 폴백하고 별칭 경고는 억제한다.
        fs::remove_dir_all(ordin.join("p00")).unwrap();
        fs::create_dir_all(ordin.join("p0")).unwrap();
        fs::write(ordin.join("p0/summary.json"), r#"{"laws":1,"refs":99}"#).unwrap();
        fs::write(
            ordin.join("summary.json"),
            r#"{"laws":1,"refs":5,"shards":{"bad":true}}"#,
        )
        .unwrap();
        let mut warns = Vec::new();
        assert_eq!(
            parts_warn(&root, &mut warns).get("ordin"),
            Some(&vec![ordin.clone()])
        );
        assert_eq!(warns.len(), 1, "{warns:?}");
        assert!(
            warns[0].contains("잘못된 shards 필드 타입") && !warns[0].contains("별칭"),
            "{warns:?}"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn farkas_conflicts_included_in_metrics_samples_and_findings_619() {
        let _sg_iso = sensitive_guard::isolate_local_patterns();
        let dir = std::env::temp_dir().join(format!("klaw_ir_farkas_619_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let law_dir = dir.join("law");
        fs::create_dir_all(&law_dir).unwrap();
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","steps":[]}"#,
        )
        .unwrap();
        fs::write(
            law_dir.join("summary.json"),
            r#"{"laws":2,"refs":1,"refs_ok":1,"faults":{}}"#,
        )
        .unwrap();
        fs::write(law_dir.join("conflicts.jsonl"), "").unwrap();
        fs::write(law_dir.join("quantity_conflicts.jsonl"), "").unwrap();
        fs::write(law_dir.join("definition_conflicts.jsonl"), "").unwrap();
        fs::write(
            law_dir.join("farkas_conflicts.jsonl"),
            r#"{"grade":"C","kind":"기한 모순","fam":"가상법","lin":[1,1],"constraints":[{"law":"가상법","art":"제5조","w":10,"from":"신청","to":"결정","text":"10일 이내"},{"law":"가상법 시행령","art":"제3조","w":-15,"from":"결정","to":"신청","text":"15일 이후"}]}"#,
        )
        .unwrap();

        let commit = "0123456789abcdef0123456789abcdef01234567";
        let (row, det) = collect(&dir, commit, None, None).unwrap();
        assert_eq!(row["corpora"]["law"]["farkas_conflicts"], 1);
        assert_eq!(row["corpora"]["law"]["grade_c"], 1);
        let samps = det["samples"]["law"].as_array().expect("law samples");
        assert!(
            samps
                .iter()
                .any(|s| s["source"] == "farkas_conflict" && s["kind"] == "기한 모순"),
            "farkas_conflict 샘플이 포함되어야 함: {samps:?}"
        );

        let items = vec![json!({
            "id": "F-farkas-1",
            "kind": "기한 모순",
            "places": [
                {"law": "가상법", "art": "제5조"},
                {"law": "가상법 시행령", "art": "제3조"}
            ]
        })];
        let fib = ir_findings::in_build_checked(&items, &dir).unwrap();
        assert_eq!(fib.get("F-farkas-1"), Some(&true));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_jsonl_and_explicit_findings_fail_instead_of_silent_drop_619() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_corrupt_619_{}", std::process::id()));
        let out_to = dir.join("pack_out");
        let _ = fs::remove_dir_all(&dir);
        let law_dir = dir.join("law");
        fs::create_dir_all(&law_dir).unwrap();
        fs::create_dir_all(&out_to).unwrap();
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","steps":[]}"#,
        )
        .unwrap();
        fs::write(
            law_dir.join("summary.json"),
            r#"{"laws":1,"refs":0,"refs_ok":0,"faults":{}}"#,
        )
        .unwrap();
        fs::write(law_dir.join("conflicts.jsonl"), "{broken json\n").unwrap();
        fs::write(law_dir.join("quantity_conflicts.jsonl"), "").unwrap();
        fs::write(law_dir.join("definition_conflicts.jsonl"), "").unwrap();

        let commit = "0123456789abcdef0123456789abcdef01234567";
        assert!(
            collect(&dir, commit, None, None).is_err(),
            "손상된 conflicts.jsonl 은 오류여야 함"
        );

        // conflicts.jsonl 을 복구한 뒤 존재하지 않는 --findings 인자를 넘기면 pack 이 실패해야 함
        fs::write(law_dir.join("conflicts.jsonl"), "").unwrap();
        let rc = run(&[
            "pack".into(),
            dir.display().to_string(),
            "--commit".into(),
            commit.into(),
            "--to".into(),
            out_to.display().to_string(),
            "--findings".into(),
            dir.join("missing_findings.jsonl").display().to_string(),
        ]);
        assert_eq!(rc, 1, "누락된 --findings 는 비0 종료여야 함");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_shard_p00_inherits_top_level_summary_and_audit_619() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_p00_619_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","steps":[]}"#,
        )
        .unwrap();
        fs::write(
            dir.join("ordin/summary.json"),
            r#"{"laws":50,"roundtrip_checked":10,"roundtrip_ok":9,"shards":["p00"]}"#,
        )
        .unwrap();
        fs::write(
            dir.join("ordin/lake.log"),
            "info: axiom audit ok: 77 declarations\n",
        )
        .unwrap();
        fs::write(
            dir.join("ordin/p00/summary.json"),
            r#"{"laws":12,"refs":5,"refs_ok":5,"faults":{}}"#,
        )
        .unwrap();
        fs::write(dir.join("ordin/p00/conflicts.jsonl"), "").unwrap();
        fs::write(dir.join("ordin/p00/quantity_conflicts.jsonl"), "").unwrap();
        fs::write(dir.join("ordin/p00/definition_conflicts.jsonl"), "").unwrap();

        let commit = "0123456789abcdef0123456789abcdef01234567";
        let (row, _) = collect(&dir, commit, None, None).unwrap();
        assert_eq!(row["corpora"]["ordin"]["laws"], 50);
        assert_eq!(row["corpora"]["ordin"]["roundtrip_checked"], 10);
        assert_eq!(row["corpora"]["ordin"]["roundtrip_ok"], 9);
        assert_eq!(row["corpora"]["ordin"]["audit_declarations"], 77);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_missing_file_is_not_zero_rows_pass_912() {
        let dir =
            std::env::temp_dir().join(format!("klaw_ir_check_missing_912_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("nope.jsonl");
        assert_eq!(
            run(&["check".into(), missing.display().to_string()]),
            1,
            "없는 파일을 0줄 통과로 보고하면 안 됨"
        );
        assert_eq!(
            run(&["check".into(), dir.display().to_string()]),
            1,
            "디렉터리 경로도 통과하면 안 됨"
        );
        let empty = dir.join("empty.jsonl");
        fs::write(&empty, "").unwrap();
        assert_eq!(
            run(&["check".into(), empty.display().to_string()]),
            0,
            "실제로 빈 파일은 통과"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finished_without_offset_is_an_error_not_mtime_fallback_929() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_fin_929_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let law = dir.join("law");
        fs::create_dir_all(&law).unwrap();
        fs::write(law.join("summary.json"), r#"{"laws":1,"refs":0,"refs_ok":0,"faults":{}}"#).unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        // 오프셋 없는 시각은 침묵 대체되지 않고 오류다.
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","steps":[],"finished":"2026-12-14T20:00:00"}"#,
        )
        .unwrap();
        let err = collect(&dir, commit, None, None).unwrap_err();
        assert!(err.contains("finished"), "{err}");
        // 숫자도 아닌 값도 같은 오류다.
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","steps":[],"finished":123}"#,
        )
        .unwrap();
        assert!(collect(&dir, commit, None, None).is_err());
        // 오프셋 있는 시각은 받아 KST 로 바꿔 기록한다.
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","steps":[],"finished":"2026-12-14T20:00:00Z"}"#,
        )
        .unwrap();
        let (row, _) = collect(&dir, commit, None, None).unwrap();
        assert_eq!(row["finished"], "2026-12-15T05:00:00+09:00");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_finished_with_pre_epoch_files_errors_instead_of_epoch_zero_929() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_preepoch_929_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let law = dir.join("law");
        fs::create_dir_all(&law).unwrap();
        let sj = law.join("summary.json");
        fs::write(&sj, r#"{"laws":1,"refs":0,"refs_ok":0,"faults":{}}"#).unwrap();
        fs::write(dir.join("build_status.json"), r#"{"result":"ok","steps":[]}"#).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH - std::time::Duration::from_secs(3600);
        fs::File::options().write(true).open(&sj).unwrap().set_modified(old).unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let err = collect(&dir, commit, None, None).unwrap_err();
        assert!(err.contains("epoch"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_finished_with_far_future_files_errors_992() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_future_992_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let law = dir.join("law");
        fs::create_dir_all(&law).unwrap();
        let sj = law.join("summary.json");
        fs::write(&sj, r#"{"laws":1,"refs":0,"refs_ok":0,"faults":{}}"#).unwrap();
        fs::write(dir.join("build_status.json"), r#"{"result":"ok","steps":[]}"#).unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        // 먼 미래 mtime 은 완료 시각으로 침묵 채택되지 않는다.
        let far = std::time::SystemTime::now() + std::time::Duration::from_secs(10 * 365 * 86_400);
        fs::File::options().write(true).open(&sj).unwrap().set_modified(far).unwrap();
        let err = collect(&dir, commit, None, None).unwrap_err();
        assert!(err.contains("미래"), "{err}");
        // 수 초 미래(드리프트 허용 범위)는 받아들인다.
        let near = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        fs::File::options().write(true).open(&sj).unwrap().set_modified(near).unwrap();
        assert!(collect(&dir, commit, None, None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sample_order_compares_article_numbers_numerically_929() {
        let mk = |art: &str, summary: &str| SampleItem {
            grade: "A".into(),
            source: "conflict",
            kind: "k".into(),
            law: "시험법".into(),
            art: art.into(),
            summary: summary.into(),
            quote: String::new(),
        };
        // 같은 법령의 표본은 더 작은 (법, 조, 요약)을 남긴다. 문자열 비교면 제10조가
        // 제2조보다 앞서 이전에 들어온 제10조가 그대로 남는다.
        let mut buckets: BTreeMap<(u8, u8, String), Vec<SampleItem>> = BTreeMap::new();
        push_bucket_sample(&mut buckets, mk("제10조", "s"));
        push_bucket_sample(&mut buckets, mk("제2조", "s"));
        let list = buckets.values().next().unwrap();
        assert_eq!(list.len(), 1, "같은 법령 표본이 둘 남았다");
        assert_eq!(list[0].art, "제2조", "조문 번호를 문자열로 비교했다");
        assert_eq!(natural_cmp("제2조의2", "제10조"), std::cmp::Ordering::Less);
        // 서로 다른 법령이 버킷을 채우면 자연순으로 정렬된다.
        let mut multi: BTreeMap<(u8, u8, String), Vec<SampleItem>> = BTreeMap::new();
        for (law, art) in [("법10", "제1조"), ("법2", "제10조"), ("법1", "제2조")] {
            let mut it = mk(art, "s");
            it.law = law.into();
            push_bucket_sample(&mut multi, it);
        }
        let laws: Vec<&str> = multi.values().next().unwrap().iter().map(|s| s.law.as_str()).collect();
        assert_eq!(laws, vec!["법1", "법2", "법10"], "법령 번호를 문자열로 비교했다");
    }

    #[test]
    fn read_rows_orders_same_second_rows_by_subsecond_timestamp_929() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_readrows_929_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("metrics.jsonl");
        let row = |commit: &str, fin: &str| {
            format!(
                r#"{{"schema":1,"finished":"{fin}","commit":"{commit}","snapshot":{{"date":"2026-12-14","sha256":null}},"corpora":{{"law":{{"laws":1}}}},"build":{{}}}}"#
            )
        };
        let a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        // 파일에는 늦은 행(b)이 먼저, 같은 초의 이른 행(a)이 뒤에 있다.
        fs::write(
            &path,
            format!(
                "{}\n{}\n",
                row(b, "2026-12-14T12:00:00.900+09:00"),
                row(a, "2026-12-14T12:00:00.100+09:00")
            ),
        )
        .unwrap();
        let rows = read_rows(&path).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["commit"], a, "같은 초 안에서 파일 순서에 좌우됐다");
        assert_eq!(rows[1]["commit"], b);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn iso_date_rejects_calendar_and_boundary_garbage_870() {
        assert_eq!(iso_date("2026-12-09"), Some("2026-12-09".into()));
        assert_eq!(iso_date("20261214"), Some("2026-12-14".into()));
        assert_eq!(iso_date("2026-02-30"), None, "달력에 없는 날짜");
        assert_eq!(iso_date("12345678"), None, "긴 숫자열 속 날짜");
        assert_eq!(iso_date("99999999"), None);
        assert_eq!(iso_date("2026-12-19T15:23:32"), Some("2026-12-19".into()));
    }

    #[test]
    fn check_row_rejects_garbage_snapshot_schema_and_build_870() {
        let good = json!({
            "schema": 1,
            "finished": "2026-12-14T12:00:00+09:00",
            "commit": "0123456789abcdef0123456789abcdef01234567",
            "snapshot": {"date": "2026-12-09", "sha256": null},
            "corpora": {"law": {"laws": 1}},
            "build": {"seconds": 60, "peak_bytes": null}
        });
        assert!(check_row(&good).is_empty());
        for mutate in [
            json!({"schema": 999}),
            json!({"schema": -1}),
            json!({"snapshot": {"date": "2026-02-30", "sha256": null}}),
            json!({"snapshot": {"date": "2026-12-09", "sha256": "zz"}}),
            json!({"build": {"seconds": -1, "peak_bytes": null}}),
            json!({"build": {"seconds": "60", "peak_bytes": null}}),
            json!({"build": {"seconds": 1, "peak_bytes": -5}}),
        ] {
            let mut r = good.clone();
            for (k, v) in mutate.as_object().unwrap() {
                r[k] = v.clone();
            }
            assert!(!check_row(&r).is_empty(), "통과하면 안 됨: {r}");
        }
    }

    #[test]
    fn collect_requires_ok_build_status_and_snapshot_manifest_870() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_collect870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let law_dir = dir.join("law");
        fs::create_dir_all(&law_dir).unwrap();
        fs::write(
            law_dir.join("summary.json"),
            r#"{"laws":1,"refs":0,"refs_ok":0,"faults":{}}"#,
        )
        .unwrap();
        for f in [
            "conflicts.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
        ] {
            fs::write(law_dir.join(f), "").unwrap();
        }
        let commit = "0123456789abcdef0123456789abcdef01234567";
        // build_status.json 이 없으면 성공 빌드로 보지 않는다.
        assert!(collect(&dir, commit, None, None).is_err());
        // result 가 없거나 문자열이 아니어도 마찬가지다.
        fs::write(dir.join("build_status.json"), r#"{"steps":[]}"#).unwrap();
        assert!(collect(&dir, commit, None, None).is_err());
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":true,"steps":[]}"#,
        )
        .unwrap();
        assert!(collect(&dir, commit, None, None).is_err());
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","steps":[]}"#,
        )
        .unwrap();
        assert!(collect(&dir, commit, None, None).is_ok());

        // 손상된 매니페스트는 빈 목록 해시로 접지 않고 오류로 낸다.
        let snap = dir.join("snap20261209");
        fs::create_dir_all(snap.join("law")).unwrap();
        fs::write(snap.join("law/manifest.jsonl"), "{broken\n").unwrap();
        assert!(collect(&dir, commit, Some(&snap), None).is_err());
        fs::write(
            snap.join("law/manifest.jsonl"),
            "{\"serial\":\"1\",\"sha256\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}\n",
        )
        .unwrap();
        let (row, _) = collect(&dir, commit, Some(&snap), None).unwrap();
        assert_eq!(row["snapshot"]["date"], "2026-12-09");
        assert!(row["snapshot"]["sha256"].as_str().unwrap().len() == 64);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_rejects_bad_peak_bytes_check_extra_args_and_overwrite_870() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_cli870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let empty = dir.join("empty.jsonl");
        fs::write(&empty, "").unwrap();
        assert_eq!(
            run(&["check".into(), empty.display().to_string(), "extra".into()]),
            2
        );

        let out = dir.join("out");
        let law_dir = out.join("law");
        fs::create_dir_all(&law_dir).unwrap();
        fs::write(
            out.join("build_status.json"),
            r#"{"result":"ok","steps":[],"finished":"2026-12-09T12:00:00+09:00"}"#,
        )
        .unwrap();
        fs::write(
            law_dir.join("summary.json"),
            r#"{"laws":1,"refs":0,"refs_ok":0,"faults":{}}"#,
        )
        .unwrap();
        for f in [
            "conflicts.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
        ] {
            fs::write(law_dir.join(f), "").unwrap();
        }
        let to = dir.join("to");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            run(&[
                "pack".into(),
                out.display().to_string(),
                "--commit".into(),
                commit.into(),
                "--to".into(),
                to.display().to_string(),
                "--peak-bytes".into(),
                "abc".into()
            ]),
            2
        );
        assert_eq!(
            run(&[
                "pack".into(),
                out.display().to_string(),
                "--commit".into(),
                commit.into(),
                "--to".into(),
                to.display().to_string()
            ]),
            0
        );
        // 같은 초·같은 커밋으로 다시 pack 하면 덮어쓰지 않고 실패한다.
        assert_eq!(
            run(&[
                "pack".into(),
                out.display().to_string(),
                "--commit".into(),
                commit.into(),
                "--to".into(),
                to.display().to_string()
            ]),
            1
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod review990_tests {
    use super::*;
    #[test]
    fn snapshot_and_seconds_and_corpus_types_strict_990() {
        assert!(snapshot_hash(Some(Path::new("/nonexistent-klaw-990"))).is_err());
        assert!(snapshot_hash(None).unwrap().is_none());
        assert_eq!(iso_date("2026-1225"), None);
        assert_eq!(iso_date("2026-12-25").as_deref(), Some("2026-12-25"));
        assert_eq!(iso_date("20261225").as_deref(), Some("2026-12-25"));
    }
}

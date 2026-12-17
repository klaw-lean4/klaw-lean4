//! IR 보고서의 빌드별 지표 (`scripts/ir_metrics.py` Rust 포팅, #284, #366).
//!
//! 사용:
//!   klaw-tools ir-metrics pack OUT --commit SHA --to DIR [--snap SNAP] [--peak-bytes N] [--findings FILE]
//!   klaw-tools ir-metrics fail --commit SHA --to DIR [--snap-date YYYY-MM-DD]
//!   klaw-tools ir-metrics check metrics.jsonl

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone, Utc};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use crate::{ir_findings, sensitive_guard};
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

pub fn kst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).unwrap()
}

pub fn is_sha40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `YYYY-MM-DD` 또는 `YYYYMMDD` 전체가 실제 달력 날짜일 때만 정규화한다.
/// 긴 숫자열 속 부분 일치나 `2026-02-30` 같은 없는 날짜는 받지 않는다(#739).
pub fn iso_date(text: &str) -> Option<String> {
    let t = text.trim();
    let (y, m, d) = if t.len() == 10
        && t.as_bytes().get(4) == Some(&b'-')
        && t.as_bytes().get(7) == Some(&b'-')
    {
        (
            t.get(0..4)?.parse::<i32>().ok()?,
            t.get(5..7)?.parse::<u32>().ok()?,
            t.get(8..10)?.parse::<u32>().ok()?,
        )
    } else if t.len() == 8 && t.bytes().all(|b| b.is_ascii_digit()) {
        (
            t.get(0..4)?.parse::<i32>().ok()?,
            t.get(4..6)?.parse::<u32>().ok()?,
            t.get(6..8)?.parse::<u32>().ok()?,
        )
    } else {
        return None;
    };
    // 연 0 이하·먼 미래의 자리수 오입력(9999-99-99 등)은 달력 검사에서 걸러진다.
    NaiveDate::from_ymd_opt(y, m, d).map(|date| date.format("%Y-%m-%d").to_string())
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 객체 칸이 있으면 0 이상 정수여야 한다. 없으면 `Ok(None)`(부분 빌드),
/// 실수·문자열·음수·null 은 조용히 null 로 접지 않고 오류로 돌린다(#739).
fn nonneg_int_field(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<i64>, String> {
    match obj.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_i64()
            .filter(|x| *x >= 0)
            .map(Some)
            .ok_or_else(|| format!("{ctx}: {key} 가 0 이상의 정수가 아님: {v}")),
    }
}

fn check_le(
    m: &Map<String, Value>,
    ok_key: &str,
    total_key: &str,
    ctx: &str,
) -> Result<(), String> {
    if let (Some(ok), Some(total)) = (
        m.get(ok_key).and_then(Value::as_i64),
        m.get(total_key).and_then(Value::as_i64),
    ) {
        if ok > total {
            return Err(format!("{ctx}: {ok_key}({ok}) > {total_key}({total})"));
        }
    }
    Ok(())
}

fn checked_add(acc: i64, n: i64, ctx: &str) -> Result<i64, String> {
    acc.checked_add(n)
        .ok_or_else(|| format!("{ctx}: 합계가 i64 범위를 넘음"))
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

fn is_shard_name(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0] == b'p' && b[1..].iter().all(u8::is_ascii_digit)
}

/// `shards` 선언값(문자열 배열)을 검증한다. 숫자·문자열·중복·형식 밖 이름은 오류다(#739).
fn declared_shards(v: &Value, ctx: &str) -> Result<Vec<String>, String> {
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{ctx}: shards 가 문자열 배열이 아님: {v}"))?;
    let mut names: Vec<String> = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .filter(|s| is_shard_name(s))
            .ok_or_else(|| format!("{ctx}: shards 항목이 pNN 형식이 아님: {item}"))?;
        if names.iter().any(|n| n == s) {
            return Err(format!("{ctx}: shards 에 중복 항목: {s}"));
        }
        names.push(s.to_string());
    }
    names.sort();
    Ok(names)
}

/// 코퍼스별 활성 디렉터리(샤드 또는 최상위)를 찾는다.
/// 최상위 `summary.json`의 `shards` 선언과 실제 `pNN` 폴더가 어긋나면
/// 낡은 샤드를 조용히 집계하지 않고 오류로 돌린다(#739).
pub fn parts_checked(out: &Path) -> Result<BTreeMap<String, Vec<PathBuf>>, String> {
    let rd = fs::read_dir(out)
        .map_err(|e| format!("{}: 빌드 출력 폴더를 읽을 수 없음: {e}", out.display()))?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| format!("{}: 항목 읽기 실패: {e}", out.display()))?;
        let p = ent.path();
        if p.is_dir() {
            dirs.push(p);
        }
    }
    dirs.sort();
    let mut found = BTreeMap::new();
    for d in dirs {
        let name = d
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .ok_or_else(|| format!("{}: 코퍼스 이름이 UTF-8이 아님", d.display()))?;
        if name.ends_with("-stage") {
            continue;
        }
        // 실제 pNN 폴더 목록. 하위 폴더를 읽을 수 없으면 빈 결과로 접지 않는다.
        let mut actual: Vec<String> = Vec::new();
        let sub = fs::read_dir(&d)
            .map_err(|e| format!("{}: 코퍼스 폴더를 읽을 수 없음: {e}", d.display()))?;
        for ent in sub {
            let ent = ent.map_err(|e| format!("{}: 항목 읽기 실패: {e}", d.display()))?;
            let p = ent.path();
            if p.is_dir() {
                if let Some(sn) = p.file_name().and_then(|s| s.to_str()) {
                    if is_shard_name(sn) {
                        actual.push(sn.to_string());
                    }
                }
            }
        }
        actual.sort();
        // 최상위 summary.json 이 있으면 손상·비객체를 오류로 본다(선언 대조 재료이므로).
        let top_summary = load_obj_checked(&d.join("summary.json"))?;
        let declared: Option<Vec<String>> = match top_summary.as_ref().and_then(|o| o.get("shards"))
        {
            None => None,
            Some(v) => Some(declared_shards(v, &d.join("summary.json").display().to_string())?),
        };
        match declared {
            // shards 선언이 있고 비어 있지 않으면 실제 폴더와 정확히 같아야 한다.
            Some(names) if !names.is_empty() => {
                if names != actual {
                    return Err(format!(
                        "{}: shards 선언 {names:?} 과 실제 pNN 폴더 {actual:?} 가 다름",
                        d.display()
                    ));
                }
                found.insert(name, names.iter().map(|n| d.join(n)).collect());
            }
            // 선언이 없거나 빈 배열이면 최상위가 활성이다. 낡은 pNN 은 무시한다(#599).
            // 최상위 summary.json 자체가 없을 때만 pNN 폴더를 샤드로 본다.
            _ => {
                if top_summary.is_none() && !actual.is_empty() {
                    found.insert(name, actual.iter().map(|n| d.join(n)).collect());
                } else if top_summary.is_some() || d.join("coverage.json").is_file() {
                    found.insert(name, vec![d]);
                }
            }
        }
    }
    Ok(found)
}

/// 기존 호출자용 래퍼. 오류는 표준 오류로 알리고 빈 결과를 돌린다.
/// 지표를 확정하는 경로는 `parts_checked`를 써야 한다.
pub fn parts(out: &Path) -> BTreeMap<String, Vec<PathBuf>> {
    match parts_checked(out) {
        Ok(found) => found,
        Err(e) => {
            eprintln!("[ir-metrics] 오류: {e}");
            BTreeMap::new()
        }
    }
}

fn audit_count_checked(d: &Path) -> Result<Option<i64>, String> {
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
        let txt = match fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: 읽기 실패: {e}", p.display())),
        };
        let mut by_file: BTreeMap<String, i64> = BTreeMap::new();
        let mut fallback: Option<i64> = None;
        for cap in rx.captures_iter(&txt) {
            let n = cap[2]
                .parse::<i64>()
                .map_err(|_| format!("{}: 감사 선언 수가 i64 범위를 넘음: {}", p.display(), &cap[2]))?;
            if let Some(m) = cap.get(1) {
                by_file.insert(m.as_str().to_string(), n);
            } else {
                fallback = Some(n);
            }
        }
        if !by_file.is_empty() {
            let mut total = 0i64;
            for n in by_file.values() {
                total = checked_add(total, *n, &p.display().to_string())?;
            }
            return Ok(Some(total));
        }
        if let Some(n) = fallback {
            return Ok(Some(n));
        }
    }
    Ok(None)
}

fn one(d: &Path) -> Result<Map<String, Value>, String> {
    let mut m: Map<String, Value> = CORPUS_KEYS
        .iter()
        .map(|k| ((*k).to_string(), Value::Null))
        .collect();
    let ctx = d.display().to_string();
    let s = load_obj_checked(&d.join("summary.json"))?;
    let c = load_obj_checked(&d.join("coverage.json"))?;
    if let Some(ref so) = s {
        for k in ["laws", "refs", "refs_ok", "roundtrip_checked", "roundtrip_ok"] {
            if let Some(v) = nonneg_int_field(so, k, &format!("{ctx}/summary.json"))? {
                m.insert(k.into(), json!(v));
            }
        }
    }
    if let Some(ref co) = c {
        for k in ["units", "parsed"] {
            if let Some(v) = nonneg_int_field(co, k, &format!("{ctx}/coverage.json"))? {
                m.insert(k.into(), json!(v));
            }
        }
    }
    check_le(&m, "refs_ok", "refs", &ctx)?;
    check_le(&m, "roundtrip_ok", "roundtrip_checked", &ctx)?;
    check_le(&m, "parsed", "units", &ctx)?;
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
            for (idx, r) in arr.iter().enumerate() {
                if !r.is_object() {
                    return Err(format!("{ctx}/{k}.jsonl:{}: 기록이 객체가 아님", idx + 1));
                }
            }
            let n = i64::try_from(arr.len())
                .map_err(|_| format!("{ctx}/{k}.jsonl: 기록 수가 i64 범위를 넘음"))?;
            m.insert((*k).into(), json!(n));
        }
    }
    // 등급 검증: 없는 등급·Z 같은 값은 충돌 수에만 들어가고 등급 합계에서
    // 빠지는 어긋남을 만들므로 오류다. 정의 불일치(M)·기한 모순(C)은
    // 기존 산출물이 등급을 생략하므로 기본 등급으로 센다(#739).
    let mut record_grades: HashMap<String, i64> = HashMap::new();
    for k in [
        "conflicts",
        "quantity_conflicts",
        "definition_conflicts",
        "farkas_conflicts",
    ] {
        if let Some(Some(arr)) = recs.get(k) {
            for (idx, r) in arr.iter().enumerate() {
                let default = match k {
                    "definition_conflicts" => Some("M"),
                    "farkas_conflicts" => Some("C"),
                    _ => None,
                };
                let gr = match r.get("grade") {
                    None => default.ok_or_else(|| {
                        format!("{ctx}/{k}.jsonl:{}: grade 가 없음", idx + 1)
                    })?,
                    Some(v) => v
                        .as_str()
                        .filter(|g| matches!(*g, "A" | "B" | "C" | "M"))
                        .ok_or_else(|| {
                            format!("{ctx}/{k}.jsonl:{}: grade 가 A/B/C/M 이 아님: {v}", idx + 1)
                        })?,
                };
                let e = record_grades.entry(gr.to_string()).or_insert(0);
                *e = checked_add(*e, 1, &format!("{ctx}/{k}.jsonl"))?;
            }
        }
    }
    let graded_ok = ["conflicts", "quantity_conflicts", "definition_conflicts"]
        .iter()
        .all(|k| recs.get(k).and_then(|o| o.as_ref()).is_some());
    let faults = match s.as_ref().and_then(|so| so.get("faults")) {
        None => None,
        Some(v) => Some(
            v.as_object()
                .ok_or_else(|| format!("{ctx}/summary.json: faults 가 객체가 아님: {v}"))?,
        ),
    };
    let mut g: HashMap<String, i64> = HashMap::new();
    if let Some(faults) = faults {
        for (k, v) in faults {
            let n = v
                .as_i64()
                .filter(|x| *x >= 0)
                .ok_or_else(|| format!("{ctx}/summary.json: faults[{k}] 가 0 이상의 정수가 아님: {v}"))?;
            let gr = k.split('/').next().unwrap_or("");
            if !matches!(gr, "A" | "B" | "C" | "M") || k.ends_with('/') {
                return Err(format!("{ctx}/summary.json: faults 키의 등급이 A/B/C/M 이 아님: {k}"));
            }
            let e = g.entry(gr.to_string()).or_insert(0);
            *e = checked_add(*e, n, &format!("{ctx}/summary.json faults"))?;
        }
    }
    if graded_ok {
        for (gr, n) in &record_grades {
            let e = g.entry(gr.clone()).or_insert(0);
            *e = checked_add(*e, *n, &ctx)?;
        }
        for x in ["A", "B", "C", "M"] {
            m.insert(format!("grade_{}", x.to_lowercase()), json!(*g.get(x).unwrap_or(&0)));
        }
    } else if faults.is_some() {
        // --no-sem 등으로 충돌 파일이 없어도 summary.json의 구조 결함 A는 확정된다.
        // 의미층(coverage.json) 자체를 실행하지 않은 경우 구조 결함 M도 함께 확정한다.
        m.insert("grade_a".into(), json!(*g.get("A").unwrap_or(&0)));
        if c.is_none() {
            m.insert("grade_m".into(), json!(*g.get("M").unwrap_or(&0)));
        }
    }
    if let Some(ad) = audit_count_checked(d)? {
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
            let mut sum = 0i64;
            for v in vals.into_iter().flatten() {
                sum = checked_add(sum, v, &format!("샤드 합계 {k}"))?;
            }
            out.insert(k.into(), json!(sum));
        }
    }
    check_le(&out, "refs_ok", "refs", "샤드 합계")?;
    check_le(&out, "roundtrip_ok", "roundtrip_checked", "샤드 합계")?;
    check_le(&out, "parsed", "units", "샤드 합계")?;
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
    fn sort_key(&self) -> (&str, &str, &str) {
        (&self.law, &self.art, &self.summary)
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
    if neg { format!("-{out}") } else { out }
}

fn format_art_loc(art_val: Option<&Value>, para_val: Option<&Value>, item_val: Option<&Value>) -> String {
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
    let lo_open = side.get("lo_open").and_then(Value::as_bool).unwrap_or(false);
    let hi_open = side.get("hi_open").and_then(Value::as_bool).unwrap_or(false);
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
    let art = if aa == ba { aa } else { format!("{aa} ↔ {ba}") };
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
    let art = if aa == ba { aa } else { format!("{aa} ↔ {ba}") };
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
    let grade = r.get("grade").and_then(Value::as_str).unwrap_or("M").to_string();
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
    let grade = r.get("grade").and_then(Value::as_str).unwrap_or("C").to_string();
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

fn push_bucket_sample(
    buckets: &mut BTreeMap<(u8, u8, String), Vec<SampleItem>>,
    cand: SampleItem,
) {
    let key = (grade_rank(&cand.grade), source_rank(cand.source), cand.kind.clone());
    let vec = buckets.entry(key).or_default();
    if let Some(pos) = vec.iter().position(|x| x.law == cand.law) {
        if cand.sort_key() < vec[pos].sort_key() {
            vec[pos] = cand;
            vec.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        }
        return;
    }
    if vec.len() < SAMPLE_BUCKET_CAP {
        vec.push(cand);
        vec.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    } else if let Some(last) = vec.last() {
        if cand.sort_key() < last.sort_key() {
            let idx = vec.len() - 1;
            vec[idx] = cand;
            vec.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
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
        let line = line_res.map_err(|e| format!("{}:{}: 읽기 실패: {e}", path.display(), idx + 1))?;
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
        stream_jsonl_samples(&p.join("conflicts.jsonl"), &mut buckets, sample_from_conflict)?;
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

fn detail_count(v: Option<&Value>, ctx: &str) -> Result<i64, String> {
    match v {
        None => Ok(0),
        Some(v) => v
            .as_i64()
            .filter(|x| *x >= 0)
            .ok_or_else(|| format!("{ctx}: 0 이상의 정수가 아님: {v}")),
    }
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
            let ctx = p.display().to_string();
            if let Some(c) = load_obj_checked(&p.join("coverage.json"))? {
                if let Some(bl_v) = c.get("by_level") {
                    let bl = bl_v
                        .as_object()
                        .ok_or_else(|| format!("{ctx}/coverage.json: by_level 이 객체가 아님"))?;
                    for (lv, v) in bl {
                        let vo = v.as_object().ok_or_else(|| {
                            format!("{ctx}/coverage.json: by_level[{lv}] 가 객체가 아님")
                        })?;
                        let ok = detail_count(vo.get("ok"), &format!("{ctx} by_level[{lv}].ok"))?;
                        let fail =
                            detail_count(vo.get("fail"), &format!("{ctx} by_level[{lv}].fail"))?;
                        let e = levels.entry(lv.clone()).or_insert((0, 0));
                        e.0 = checked_add(e.0, ok, &ctx)?;
                        e.1 = checked_add(e.1, fail, &ctx)?;
                    }
                }
                if let Some(fr_v) = c.get("fail_reason") {
                    let fr = fr_v
                        .as_object()
                        .ok_or_else(|| format!("{ctx}/coverage.json: fail_reason 이 객체가 아님"))?;
                    for (k, v) in fr {
                        let n = detail_count(Some(v), &format!("{ctx} fail_reason[{k}]"))?;
                        let e = reasons.entry(k.clone()).or_insert(0);
                        *e = checked_add(*e, n, &ctx)?;
                    }
                }
                if let Some(ngw) = c.get("next_grammar_work") {
                    let ngw_o = ngw.as_object().ok_or_else(|| {
                        format!("{ctx}/coverage.json: next_grammar_work 가 객체가 아님")
                    })?;
                    if let Some(arr_v) = ngw_o.get("unknown_predicate_tails") {
                        let arr = arr_v.as_array().ok_or_else(|| {
                            format!("{ctx}/coverage.json: unknown_predicate_tails 가 배열이 아님")
                        })?;
                        for pair in arr {
                            let pa = pair.as_array().filter(|a| a.len() == 2).ok_or_else(|| {
                                format!("{ctx}/coverage.json: unknown_predicate_tails 항목이 [이름, 수] 가 아님: {pair}")
                            })?;
                            let k = pa[0].as_str().ok_or_else(|| {
                                format!("{ctx}/coverage.json: unknown_predicate_tails 이름이 문자열이 아님: {pair}")
                            })?;
                            let n = detail_count(Some(&pa[1]), &format!("{ctx} tails[{k}]"))?;
                            let e = tails.entry(k.to_string()).or_insert(0);
                            *e = checked_add(*e, n, &ctx)?;
                        }
                    }
                }
            }
            if let Some(s) = load_obj_checked(&p.join("summary.json"))? {
                if let Some(fs_v) = s.get("faults") {
                    let fs_map = fs_v
                        .as_object()
                        .ok_or_else(|| format!("{ctx}/summary.json: faults 가 객체가 아님"))?;
                    for (k, v) in fs_map {
                        let n = detail_count(Some(v), &format!("{ctx} faults[{k}]"))?;
                        let e = faults.entry(k.clone()).or_insert(0);
                        *e = checked_add(*e, n, &ctx)?;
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
        if let Some(cats_v) = sa.get("categories") {
            let cats = cats_v
                .as_object()
                .ok_or_else(|| "source_audit.json: categories 가 객체가 아님".to_string())?;
            for (code, e) in cats {
                let eo = e
                    .as_object()
                    .ok_or_else(|| format!("source_audit.json: categories[{code}] 가 객체가 아님"))?;
                let body = match eo.get("body") {
                    None => None,
                    Some(b) => Some(b.as_object().ok_or_else(|| {
                        format!("source_audit.json: categories[{code}].body 가 객체가 아님")
                    })?),
                };
                let pick = |o: Option<&Map<String, Value>>, key: &str| -> Result<Value, String> {
                    match o.and_then(|m| m.get(key)) {
                        None | Some(Value::Null) => Ok(Value::Null),
                        Some(v) => {
                            let n = detail_count(
                                Some(v),
                                &format!("source_audit.json categories[{code}].{key}"),
                            )?;
                            Ok(json!(n))
                        }
                    }
                };
                d_sources.insert(
                    code.clone(),
                    json!({
                        "catalog": pick(Some(eo), "catalog_records")?,
                        "files": pick(body, "files")?,
                        "valid": pick(body, "xml_valid")?,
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

/// 스냅샷 매니페스트 해시. 스냅샷을 주지 않으면 `Ok(None)`,
/// 줬는데 읽을 수 없거나 매니페스트가 없거나 행이 손상됐으면 오류다(#739).
/// 둘을 같은 null 로 접지 않는다.
fn snapshot_hash_checked(snap: Option<&Path>) -> Result<Option<String>, String> {
    let Some(snap) = snap else {
        return Ok(None);
    };
    let rd = fs::read_dir(snap)
        .map_err(|e| format!("{}: 스냅샷 폴더를 읽을 수 없음: {e}", snap.display()))?;
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| format!("{}: 항목 읽기 실패: {e}", snap.display()))?;
        let mf = ent.path().join("manifest.jsonl");
        if mf.is_file() {
            let dir_name = ent
                .file_name()
                .to_str()
                .map(str::to_string)
                .ok_or_else(|| format!("{}: 스냅샷 하위 이름이 UTF-8이 아님", ent.path().display()))?;
            files.push((dir_name, mf));
        }
    }
    if files.is_empty() {
        return Err(format!("{}: manifest.jsonl 이 하나도 없음", snap.display()));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = Sha256::new();
    for (dir_name, mf) in files {
        let recs = records_checked(&mf)?
            .ok_or_else(|| format!("{}: 매니페스트가 사라짐", mf.display()))?;
        if recs.is_empty() {
            return Err(format!("{}: 매니페스트가 비어 있음", mf.display()));
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut rows: Vec<(String, String)> = Vec::with_capacity(recs.len());
        for (idx, r) in recs.iter().enumerate() {
            let ro = r
                .as_object()
                .ok_or_else(|| format!("{}:{}: 기록이 객체가 아님", mf.display(), idx + 1))?;
            let serial = ro
                .get("serial")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("{}:{}: serial 이 비어 있지 않은 문자열이 아님", mf.display(), idx + 1))?;
            let sha = ro
                .get("sha256")
                .and_then(Value::as_str)
                .filter(|s| is_sha256_hex(s))
                .ok_or_else(|| format!("{}:{}: sha256 이 64자 소문자 해시가 아님", mf.display(), idx + 1))?;
            if !seen.insert(serial.to_string()) {
                return Err(format!("{}:{}: serial 중복: {serial}", mf.display(), idx + 1));
            }
            rows.push((serial.to_string(), sha.to_string()));
        }
        rows.sort();
        let payload = serde_json::to_string(&json!([dir_name, rows]))
            .map_err(|e| format!("스냅샷 해시 직렬화 실패: {e}"))?;
        h.update(payload.as_bytes());
    }
    Ok(Some(format!("{:x}", h.finalize())))
}

pub fn check_row(r: &Value) -> Vec<String> {
    let Some(obj) = r.as_object() else {
        return vec!["객체가 아님".into()];
    };
    let mut errs = Vec::new();
    if obj.get("schema").and_then(Value::as_i64) != Some(SCHEMA) {
        errs.push(format!("schema 가 {SCHEMA} 가 아님"));
    }
    if !is_sha40(obj.get("commit").and_then(Value::as_str).unwrap_or("")) {
        errs.push("commit 이 40자 해시가 아님".into());
    }
    match obj.get("finished").and_then(Value::as_str) {
        Some(fin) => {
            if DateTime::parse_from_rfc3339(fin).is_err() {
                errs.push("finished 가 시간대 포함 시각이 아님".into());
            }
        }
        None => errs.push("finished 가 시각이 아님".into()),
    }
    match obj.get("snapshot").and_then(Value::as_object) {
        Some(snap) => {
            match snap.get("date") {
                Some(Value::Null) => {}
                Some(Value::String(d)) if iso_date(d).as_deref() == Some(d.as_str()) => {}
                _ => errs.push("snapshot.date 가 YYYY-MM-DD 날짜나 null 이 아님".into()),
            }
            match snap.get("sha256") {
                Some(Value::Null) => {}
                Some(Value::String(s)) if is_sha256_hex(s) => {}
                _ => errs.push("snapshot.sha256 이 64자 소문자 해시나 null 이 아님".into()),
            }
        }
        None => errs.push("snapshot 이 객체가 아님".into()),
    }
    // build 는 옛 줄에서 없을 수 있으나, 있으면 seconds·peak_bytes 가
    // 0 이상의 정수나 null 이어야 한다(#739).
    if let Some(b) = obj.get("build") {
        match b.as_object() {
            Some(bo) => {
                for k in ["seconds", "peak_bytes"] {
                    match bo.get(k) {
                        None | Some(Value::Null) => {}
                        Some(v) if v.as_i64().is_some_and(|x| x >= 0) => {}
                        Some(v) => errs.push(format!("build.{k} 가 0 이상의 정수나 null 이 아님: {v}")),
                    }
                }
            }
            None => errs.push("build 가 객체가 아님".into()),
        }
    }
    match obj.get("corpora").and_then(Value::as_object) {
        Some(corps) if !corps.is_empty() => {
            for (n, m) in corps {
                if n.trim().is_empty() {
                    errs.push("코퍼스 이름이 비어 있음".into());
                    continue;
                }
                let Some(mo) = m.as_object() else {
                    errs.push(format!("{n}: 코퍼스 값이 객체가 아님"));
                    continue;
                };
                let bad: Vec<&str> = CORPUS_KEYS
                    .iter()
                    .copied()
                    .filter(|k| {
                        let v = mo.get(*k);
                        !matches!(v, None | Some(Value::Null))
                            && !v.and_then(Value::as_i64).map(|x| x >= 0).unwrap_or(false)
                    })
                    .collect();
                if !bad.is_empty() {
                    errs.push(format!("{n}: 0 이상의 정수나 null 이어야 함: {}", bad.join(", ")));
                }
                for (ok_key, total_key) in [
                    ("refs_ok", "refs"),
                    ("roundtrip_ok", "roundtrip_checked"),
                    ("parsed", "units"),
                ] {
                    if let Err(e) = check_le(mo, ok_key, total_key, n) {
                        errs.push(e);
                    }
                }
            }
        }
        _ => errs.push("corpora 가 비어 있음".into()),
    }
    errs
}

pub fn row_key(r: &Value) -> (String, Option<String>) {
    let commit = r.get("commit").and_then(Value::as_str).unwrap_or("").to_string();
    let date = r
        .get("snapshot")
        .and_then(|s| s.get("date"))
        .and_then(Value::as_str)
        .map(str::to_string);
    (commit, date)
}

/// 지표 줄을 읽는다. 없는 파일·디렉터리는 빈 목록이 아니라 오류다(#739).
/// 새 파일을 만드는 쪽은 `upsert`가 따로 처리한다.
pub fn read_rows(path: &Path) -> Result<Vec<Value>, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("{}: 지표 파일을 읽을 수 없음: {e}", path.display()))?;
    let mut rows = Vec::new();
    let mut seen_keys: HashSet<(String, Option<String>)> = HashSet::new();
    for (i, ln) in text.lines().enumerate() {
        if ln.trim().is_empty() {
            continue;
        }
        let mut r: Value = serde_json::from_str(ln)
            .map_err(|e| format!("{}:{}: JSON 이 아님: {e}", path.display(), i + 1))?;
        let errs = check_row(&r);
        if !errs.is_empty() {
            return Err(format!("{}:{}: {}", path.display(), i + 1, errs.join("; ")));
        }
        if !seen_keys.insert(row_key(&r)) {
            return Err(format!(
                "{}:{}: 같은 commit·snapshot.date 줄이 중복됨",
                path.display(),
                i + 1
            ));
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
    rows.sort_by_key(|r| {
        r.get("finished")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp())
            .unwrap_or(0)
    });
    Ok(rows)
}

pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(p) = path.parent() {
        if !p.as_os_str().is_empty() {
            fs::create_dir_all(p).map_err(|e| format!("{}: 폴더 만들기 실패: {e}", p.display()))?;
        }
    }
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    // 같은 프로세스의 동시 쓰기도 임시 파일이 겹치지 않게 일련번호를 붙인다.
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{fname}.{}.{seq}.tmp", std::process::id()));
    let write = (|| -> Result<(), String> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("{}: 임시 파일 만들기 실패: {e}", tmp.display()))?;
        f.write_all(text.as_bytes())
            .map_err(|e| format!("{}: 쓰기 실패: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("{}: 동기화 실패: {e}", tmp.display()))?;
        Ok(())
    })();
    if let Err(e) = write {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: 이름 바꾸기 실패: {e}", path.display()));
    }
    Ok(())
}

/// 이미 있는 파일을 덮지 않고 새로 만든다. 같은 초·같은 커밋 재실행이
/// 이전 산출물을 조용히 덮는 것을 막는다(#739).
fn write_new(path: &Path, text: &str) -> Result<(), String> {
    if let Some(p) = path.parent() {
        if !p.as_os_str().is_empty() {
            fs::create_dir_all(p).map_err(|e| format!("{}: 폴더 만들기 실패: {e}", p.display()))?;
        }
    }
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!("{}: 이미 있는 산출물이라 덮지 않음", path.display())
            } else {
                format!("{}: 파일 만들기 실패: {e}", path.display())
            }
        })?;
    if let Err(e) = f.write_all(text.as_bytes()).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(path);
        return Err(format!("{}: 쓰기 실패: {e}", path.display()));
    }
    Ok(())
}

/// `upsert` 동시 실행 잠금. 잠금 파일이 남아 있으면 시간 상한 뒤 오류로 알린다.
struct UpsertLock {
    path: PathBuf,
}

impl UpsertLock {
    fn acquire(target: &Path) -> Result<Self, String> {
        let fname = target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("{}: 파일 이름이 UTF-8이 아님", target.display()))?;
        let lock_path = target.with_file_name(format!(".{fname}.lock"));
        for _ in 0..200 {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(Self { path: lock_path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(e) => {
                    return Err(format!("{}: 잠금 파일 만들기 실패: {e}", lock_path.display()));
                }
            }
        }
        Err(format!(
            "{}: 잠금이 풀리지 않음(동시 실행 중이거나 남은 잠금 파일)",
            lock_path.display()
        ))
    }
}

impl Drop for UpsertLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[allow(dead_code)] // CLI 경로는 pack이며, upsert는 시험과 후속 호출용으로 유지한다(#739).
pub fn upsert(path: &Path, row: &Value) -> Result<(), String> {
    // 새 줄 자체를 먼저 검사한다. 잘못된 줄을 넣고 나중에야 깨지지 않게 한다(#739).
    let errs = check_row(row);
    if !errs.is_empty() {
        return Err(format!("넣을 지표 줄이 스키마와 다름: {}", errs.join("; ")));
    }
    if let Some(p) = path.parent() {
        if !p.as_os_str().is_empty() {
            fs::create_dir_all(p).map_err(|e| format!("{}: 폴더 만들기 실패: {e}", p.display()))?;
        }
    }
    let _lock = UpsertLock::acquire(path)?;
    let old = match fs::read_to_string(path) {
        Ok(t) => {
            // 기존 줄도 전부 검사한다(중복 키 포함).
            let _ = read_rows(path)?;
            t
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: 지표 파일을 읽을 수 없음: {e}", path.display())),
    };
    let target_k = row_key(row);
    let mut keep: Vec<String> = Vec::new();
    for (i, ln) in old.lines().enumerate() {
        if ln.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(ln)
            .map_err(|e| format!("{}:{}: JSON 이 아님: {e}", path.display(), i + 1))?;
        if row_key(&v) != target_k {
            keep.push(ln.to_string());
        }
    }
    keep.push(serde_json::to_string(row).map_err(|e| e.to_string())?);
    write_atomic(path, &(keep.join("\n") + "\n"))
}

pub fn collect(
    out: &Path,
    commit: &str,
    snap: Option<&Path>,
    peak: Option<i64>,
) -> Result<(Value, Value), String> {
    if !is_sha40(commit) {
        return Err("--commit 은 줄이지 않은 40자 커밋 해시".into());
    }
    if let Some(p) = peak {
        if p < 0 {
            return Err(format!("--peak-bytes 가 음수임: {p}"));
        }
    }
    // build_status.json 이 없거나 result 가 "ok" 문자열이 아니면 성공 빌드가 아니다(#739).
    let st = load_obj_checked(&out.join("build_status.json"))?
        .ok_or_else(|| format!("{}: build_status.json 이 없음", out.display()))?;
    match st.get("result") {
        Some(Value::String(res)) if res == "ok" => {}
        Some(other) => return Err(format!("성공한 빌드가 아님: result={other}")),
        None => return Err("성공한 빌드가 아님: build_status.json 에 result 가 없음".into()),
    }
    let corpora = parts_checked(out)?;
    if corpora.is_empty() {
        return Err("빌드 출력에 코퍼스 결과가 없음".into());
    }
    // ordin_shards 선언이 있으면 실제 ordin 디렉터리와 정확히 같아야 한다.
    // 다른 코퍼스의 샤드 누락은 parts_checked 의 summary 선언 대조가 잡는다(#739).
    if let Some(v) = st.get("ordin_shards") {
        let declared = declared_shards(v, "build_status.json ordin_shards")?;
        if declared.is_empty() {
            return Err("build_status.json: ordin_shards 가 비어 있음".into());
        }
        let Some(dirs) = corpora.get("ordin") else {
            return Err(format!(
                "build_status.json: ordin_shards {declared:?} 가 있는데 ordin 코퍼스가 없음"
            ));
        };
        let mut actual: Vec<String> = dirs
            .iter()
            .map(|d| {
                d.file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
                    .ok_or_else(|| format!("{}: ordin 디렉터리 이름이 UTF-8이 아님", d.display()))
            })
            .collect::<Result<Vec<String>, String>>()?;
        actual.sort();
        if actual != declared {
            return Err(format!(
                "ordin 샤드 선언 {declared:?} 과 실제 디렉터리 {actual:?} 가 다름"
            ));
        }
    }
    let mut metrics = Map::new();
    for (name, dirs) in &corpora {
        let mut rows = Vec::with_capacity(dirs.len());
        for d in dirs {
            rows.push(one(d)?);
        }
        let mut m = merge(&rows)?;
        // 샤드 구조(단일 샤드 p00 포함)에 최상위 summary.json 이 있으면 병합본의 laws·roundtrip 지표를 우선 반영한다.
        let is_sharded = dirs.iter().any(|d| d != &out.join(name));
        if is_sharded {
            if let Some(merged_s) = load_obj_checked(&out.join(name).join("summary.json"))? {
                let ctx = out.join(name).join("summary.json").display().to_string();
                for &k in &["laws", "roundtrip_checked", "roundtrip_ok"] {
                    if let Some(v) = nonneg_int_field(&merged_s, k, &ctx)? {
                        m.insert(k.into(), json!(v));
                    }
                }
                check_le(&m, "roundtrip_ok", "roundtrip_checked", &ctx)?;
            }
            if m.get("audit_declarations").map_or(true, Value::is_null) {
                if let Some(ad) = audit_count_checked(&out.join(name))? {
                    m.insert("audit_declarations".into(), json!(ad));
                    m.insert("audit_runs".into(), json!(1));
                }
            }
        }
        metrics.insert(name.clone(), Value::Object(m));
    }

    let when = match st.get("finished") {
        Some(Value::String(fin)) => DateTime::parse_from_rfc3339(fin)
            .or_else(|_| DateTime::parse_from_str(fin, "%Y-%m-%dT%H:%M:%S%z"))
            .map(|dt| dt.with_timezone(&kst()))
            .map_err(|_| format!("build_status.json: finished 가 시각이 아님: {fin}"))?,
        Some(other) => {
            return Err(format!("build_status.json: finished 가 문자열이 아님: {other}"));
        }
        None => {
            // finished 가 없는 옛 산출물은 코퍼스 JSON 의 가장 최근 수정 시각을 쓴다.
            let mut newest = 0i64;
            for ds in corpora.values() {
                for d in ds {
                    let rd = fs::read_dir(d)
                        .map_err(|e| format!("{}: 폴더를 읽을 수 없음: {e}", d.display()))?;
                    for ent in rd {
                        let ent = ent
                            .map_err(|e| format!("{}: 항목 읽기 실패: {e}", d.display()))?;
                        let p = ent.path();
                        if p.extension().and_then(|s| s.to_str()) == Some("json") {
                            let md = ent
                                .metadata()
                                .map_err(|e| format!("{}: 메타데이터 읽기 실패: {e}", p.display()))?;
                            let mt = md
                                .modified()
                                .map_err(|e| format!("{}: 수정 시각 읽기 실패: {e}", p.display()))?;
                            if let Ok(dur) = mt.duration_since(UNIX_EPOCH) {
                                newest = newest.max(dur.as_secs() as i64);
                            }
                        }
                    }
                }
            }
            if newest <= 0 {
                return Err("빌드 종료 시각을 정할 재료가 없음(finished 없음, JSON 수정 시각 없음)".into());
            }
            kst()
                .timestamp_opt(newest, 0)
                .single()
                .ok_or_else(|| "빌드 종료 시각 변환 실패".to_string())?
        }
    };

    // 단계 기록은 이름·seconds 가 모두 있어야 한다. 누락·음수·비수를 조용히 빼지 않는다(#739).
    let steps_arr = match st.get("steps") {
        Some(Value::Array(arr)) if !arr.is_empty() => arr,
        Some(other) => {
            return Err(format!("build_status.json: steps 가 비어 있지 않은 배열이 아님: {other}"));
        }
        None => return Err("build_status.json: steps 가 없음".into()),
    };
    let mut has_ordin_step = false;
    let mut total_seconds = 0f64;
    for (idx, s) in steps_arr.iter().enumerate() {
        let so = s
            .as_object()
            .ok_or_else(|| format!("build_status.json: steps[{idx}] 가 객체가 아님"))?;
        let name = so
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.trim().is_empty())
            .ok_or_else(|| format!("build_status.json: steps[{idx}].name 이 비어 있지 않은 문자열이 아님"))?;
        if name.starts_with("ordin") {
            has_ordin_step = true;
        }
        let secs = so
            .get("seconds")
            .and_then(Value::as_f64)
            .filter(|x| x.is_finite() && *x >= 0.0)
            .ok_or_else(|| {
                format!("build_status.json: steps[{idx}]({name}).seconds 가 0 이상의 수가 아님")
            })?;
        total_seconds += secs;
        if !total_seconds.is_finite() {
            return Err("build_status.json: 단계 seconds 합계가 유한하지 않음".into());
        }
    }
    // 자치법규 단계가 기록에 없으면 전체 시간을 확정할 수 없어 null 로 둔다(문서화된 동작).
    let seconds: Option<i64> = if corpora.contains_key("ordin") && !has_ordin_step {
        None
    } else {
        let rounded = total_seconds.round();
        if rounded > i64::MAX as f64 {
            return Err("build_status.json: 단계 seconds 합계가 i64 범위를 넘음".into());
        }
        Some(rounded as i64)
    };

    let snap_date = match st.get("date") {
        Some(Value::String(d)) => Some(
            iso_date(d)
                .ok_or_else(|| format!("build_status.json: date 가 실제 날짜가 아님: {d}"))?,
        ),
        Some(other) => {
            return Err(format!("build_status.json: date 가 문자열이 아님: {other}"));
        }
        None => snap
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .and_then(iso_date)
            .or_else(|| {
                st.get("snap")
                    .and_then(Value::as_str)
                    .and_then(|s| Path::new(s).file_name())
                    .and_then(|n| n.to_str())
                    .and_then(iso_date)
            }),
    };
    if snap.is_some() && snap_date.is_none() {
        return Err("스냅샷 날짜를 정할 수 없음(build_status date·스냅샷 폴더 이름 모두 날짜가 아님)".into());
    }
    let row = json!({
        "schema": SCHEMA,
        "finished": when.to_rfc3339(),
        "commit": commit,
        "snapshot": {"date": snap_date, "sha256": snapshot_hash_checked(snap)?},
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
    if args.is_empty() {
        eprintln!("usage: klaw-tools ir-metrics <pack|fail|check> [options]");
        return 2;
    }
    if args[0] == "-h" || args[0] == "--help" {
        if args.len() != 1 {
            eprintln!("ir-metrics: 도움말 뒤에 여분 인자가 있음");
            return 2;
        }
        eprintln!("usage: klaw-tools ir-metrics <pack|fail|check> [options]");
        return 0;
    }
    let cmd = args[0].as_str();
    if cmd == "check" {
        if args.len() != 2 || args[1].starts_with('-') {
            eprintln!("usage: ir-metrics check <metrics.jsonl>");
            return 2;
        }
        return match read_rows(Path::new(&args[1])) {
            Ok(rows) if !rows.is_empty() => {
                println!("{}줄, 스키마 검사 통과", rows.len());
                0
            }
            Ok(_) => {
                eprintln!("{}: 지표 줄이 0줄임", args[1]);
                1
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    if cmd != "pack" && cmd != "fail" {
        eprintln!("알 수 없는 하위 명령: {cmd}");
        return 2;
    }

    // 명령마다 허용 옵션을 고정하고, 중복·값 누락·다음 옵션 흡수를 막는다(#739).
    let allowed: &[&str] = if cmd == "pack" {
        &["--commit", "--to", "--snap", "--peak-bytes", "--findings"]
    } else {
        &["--commit", "--to", "--snap-date"]
    };
    let mut out_dir: Option<PathBuf> = None;
    let mut commit: Option<String> = None;
    let mut to_dir: Option<PathBuf> = None;
    let mut snap: Option<PathBuf> = None;
    let mut peak: Option<i64> = None;
    let mut findings = PathBuf::from("docs/ir-report/findings.jsonl");
    let mut findings_explicit = false;
    let mut snap_date: Option<String> = None;
    let mut seen_opts: HashSet<&str> = HashSet::new();

    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        if allowed.contains(&arg) {
            if !seen_opts.insert(arg) {
                eprintln!("ir-metrics: 중복 옵션: {arg}");
                return 2;
            }
            let Some(val) = args.get(i + 1).filter(|v| !v.starts_with("--")) else {
                eprintln!("ir-metrics: {arg} 값이 없음");
                return 2;
            };
            match arg {
                "--commit" => commit = Some(val.clone()),
                "--to" => to_dir = Some(PathBuf::from(val)),
                "--snap" => snap = Some(PathBuf::from(val)),
                "--findings" => {
                    findings = PathBuf::from(val);
                    findings_explicit = true;
                }
                "--snap-date" => snap_date = Some(val.clone()),
                "--peak-bytes" => match val.parse::<i64>() {
                    Ok(n) if n >= 0 => peak = Some(n),
                    _ => {
                        eprintln!("--peak-bytes 는 0 이상의 정수여야 함: {val}");
                        return 2;
                    }
                },
                _ => unreachable!(),
            }
            i += 2;
        } else if !arg.starts_with('-') && cmd == "pack" && out_dir.is_none() {
            out_dir = Some(PathBuf::from(arg));
            i += 1;
        } else {
            eprintln!("ir-metrics: 알 수 없거나 허용되지 않은 인자: {arg}");
            return 2;
        }
    }
    let Some(commit) = commit.filter(|c| is_sha40(c)) else {
        eprintln!("--commit 은 줄이지 않은 40자 커밋 해시");
        return 2;
    };
    let Some(to) = to_dir else {
        eprintln!("--to 폴더가 필요합니다");
        return 2;
    };
    let snap_date_iso: Option<String> = match &snap_date {
        None => None,
        Some(d) => match iso_date(d) {
            Some(v) => Some(v),
            None => {
                eprintln!("--snap-date 가 실제 날짜(YYYY-MM-DD)가 아님: {d}");
                return 2;
            }
        },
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
        let when = row.get("finished").and_then(Value::as_str).unwrap_or("").to_string();
        (
            json!({"type": "build", "row": row, "detail": det, "findings_in_build": fib}),
            when,
            "build",
        )
    } else {
        let when = Utc::now().with_timezone(&kst()).format("%Y-%m-%dT%H:%M:%S%:z").to_string();
        (
            json!({"type": "failure", "at": when, "commit": commit, "snapshot": snap_date_iso}),
            when,
            "failure",
        )
    };

    let digits: String = when.chars().filter(char::is_ascii_digit).take(14).collect();
    if digits.len() != 14 {
        eprintln!("산출물 파일 이름을 만들 시각이 아님: {when}");
        return 1;
    }
    let short_commit: String = commit.chars().take(12).collect();
    let dest = to.join(format!("{digits}-{kind}-{short_commit}.json"));
    let body = match serde_json::to_string_pretty(&item) {
        Ok(s) => s + "\n",
        Err(e) => {
            eprintln!("산출물 직렬화 실패: {e}");
            return 1;
        }
    };
    // 같은 초·같은 커밋으로 다시 실행해도 이전 산출물을 덮지 않는다(#739).
    if let Err(e) = write_new(&dest, &body) {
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
        fs::write(dir.join("ordin/summary.json"), r#"{"laws":10,"shards":["p00","p01"]}"#).unwrap();
        for (shard, refs, grade, decls) in [("p00", 3, "B", 10), ("p01", 4, "C", 12)] {
            let sd = dir.join("ordin").join(shard);
            fs::write(sd.join("summary.json"), format!(r#"{{"laws":10,"refs":{refs},"refs_ok":{refs},"faults":{{}}}}"#)).unwrap();
            fs::write(sd.join("conflicts.jsonl"), format!("{{\"grade\":\"{grade}\"}}\n")).unwrap();
            fs::write(sd.join("quantity_conflicts.jsonl"), "").unwrap();
            fs::write(sd.join("definition_conflicts.jsonl"), "").unwrap();
            fs::write(sd.join("lake.log"), format!("info: axiom audit ok: {decls} declarations\n")).unwrap();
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
        assert_eq!(audit_count_checked(&dir).unwrap(), Some(358287));
        fs::write(dir.join("lake.log"), "info: axiom audit ok: 10 declarations\n").unwrap();
        assert_eq!(audit_count_checked(&dir).unwrap(), Some(10));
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
        assert!(found[0].ends_with("-failure-0123456789ab.json"), "{found:?}");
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
        fs::write(dir1.join("quantity_conflicts.jsonl"), q_lines.join("\n") + "\n").unwrap();
        fs::write(dir1.join("conflicts.jsonl"), c_lines.join("\n") + "\n").unwrap();

        let mut f_rev = f_lines.clone();
        f_rev.reverse();
        fs::write(dir2.join("faults.jsonl"), f_rev.join("\n") + "\n").unwrap();
        fs::write(dir2.join("quantity_conflicts.jsonl"), q_lines.join("\n") + "\n").unwrap();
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
        assert!(b_summary.contains("(의무 vs 금지)"), "PROH 양상이 한국어 '금지'로 표시되어야 함: {b_summary}");
        assert!(!b_summary.contains("PROH"), "원시 영문 양상 코드가 노출되면 안 됨: {b_summary}");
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
        assert_eq!(c_item["quote"], "", "민감정보가 든 quote가 비워지지 않음: {c_item}");

        let _ = fs::remove_dir_all(&dir1);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn parts_ignores_stale_pnn_dirs_when_top_summary_has_no_shards_field() {
        let root = std::env::temp_dir().join(format!("klaw_ir_parts_599_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let prec = root.join("prec");
        fs::create_dir_all(prec.join("p00")).unwrap();
        fs::write(prec.join("p00").join("summary.json"), r#"{"laws":1,"refs":3}"#).unwrap();
        fs::write(prec.join("summary.json"), r#"{"laws":1,"refs":0}"#).unwrap();

        let got = parts(&root);
        assert_eq!(got.get("prec"), Some(&vec![prec.clone()]));

        fs::write(prec.join("summary.json"), r#"{"laws":1,"refs":3,"shards":["p00"]}"#).unwrap();
        let got_sharded = parts(&root);
        assert_eq!(got_sharded.get("prec"), Some(&vec![prec.join("p00")]));

        fs::write(prec.join("summary.json"), "{corrupted").unwrap();
        assert!(
            parts_checked(&root).is_err(),
            "최상위 summary.json 손상 시 낡은 하위 샤드를 조용히 집계하면 안 됨(#739)"
        );
        assert!(parts(&root).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn farkas_conflicts_included_in_metrics_samples_and_findings_619() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_farkas_619_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let law_dir = dir.join("law");
        fs::create_dir_all(&law_dir).unwrap();
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","steps":[{"name":"law","seconds":3}]}"#,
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
            samps.iter().any(|s| s["source"] == "farkas_conflict" && s["kind"] == "기한 모순"),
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
            r#"{"result":"ok","steps":[{"name":"law","seconds":3}]}"#,
        )
        .unwrap();
        fs::write(law_dir.join("summary.json"), r#"{"laws":1,"refs":0,"refs_ok":0,"faults":{}}"#).unwrap();
        fs::write(law_dir.join("conflicts.jsonl"), "{broken json\n").unwrap();
        fs::write(law_dir.join("quantity_conflicts.jsonl"), "").unwrap();
        fs::write(law_dir.join("definition_conflicts.jsonl"), "").unwrap();

        let commit = "0123456789abcdef0123456789abcdef01234567";
        assert!(collect(&dir, commit, None, None).is_err(), "손상된 conflicts.jsonl 은 오류여야 함");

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
            r#"{"result":"ok","ordin_shards":["p00"],"steps":[{"name":"ordin","seconds":3}]}"#,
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

    fn tmp739(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("klaw_ir739_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn valid_row739() -> Value {
        json!({
            "schema": 1,
            "finished": "2026-12-14T12:00:00+09:00",
            "commit": "0123456789abcdef0123456789abcdef01234567",
            "snapshot": {"date": "2026-12-09", "sha256": null},
            "corpora": {"law": {"laws": 100, "refs": 200, "refs_ok": 190, "units": 10, "parsed": 9}},
            "build": {"seconds": 60, "peak_bytes": null}
        })
    }

    #[test]
    fn iso_date_rejects_invalid_and_embedded_739() {
        assert_eq!(iso_date("2026-12-14").as_deref(), Some("2026-12-14"));
        assert_eq!(iso_date("20261214").as_deref(), Some("2026-12-14"));
        assert_eq!(iso_date("2024-02-29").as_deref(), Some("2024-02-29"));
        for bad in ["2026-02-30", "2026-02-29", "12345678", "99999999", "9999-99-99",
                    "x20261214", "202612145", "2026-12-14T00:00:00", "2026/12/14", ""] {
            assert_eq!(iso_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn parts_checked_rejects_shard_mismatch_and_bad_shards_739() {
        let root = tmp739("parts");
        fs::create_dir_all(root.join("ordin/p00")).unwrap();
        fs::write(root.join("ordin/summary.json"), r#"{"laws":1,"shards":["p99"]}"#).unwrap();
        assert!(parts_checked(&root).is_err(), "선언 p99·실제 p00 불일치");
        fs::write(root.join("ordin/summary.json"), r#"{"laws":1,"shards":2}"#).unwrap();
        assert!(parts_checked(&root).is_err(), "숫자 shards");
        fs::write(root.join("ordin/summary.json"), r#"{"laws":1,"shards":["p00","p00"]}"#).unwrap();
        assert!(parts_checked(&root).is_err(), "중복 shards");
        fs::write(root.join("ordin/summary.json"), r#"{"laws":1,"shards":["../p00"]}"#).unwrap();
        assert!(parts_checked(&root).is_err(), "형식 밖 shards");
        assert!(parts_checked(&root.join("없는폴더")).is_err(), "없는 출력 폴더");
        fs::write(root.join("ordin/summary.json"), r#"{"laws":1,"shards":["p00"]}"#).unwrap();
        assert_eq!(parts_checked(&root).unwrap()["ordin"], vec![root.join("ordin/p00")]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn one_rejects_bad_numbers_and_inversions_739() {
        let dir = tmp739("one_num");
        for summary in [
            r#"{"laws":1,"refs":1.5,"refs_ok":1,"faults":{}}"#,
            r#"{"laws":1,"refs":"10","refs_ok":1,"faults":{}}"#,
            r#"{"laws":1,"refs":10,"refs_ok":11,"faults":{}}"#,
            r#"{"laws":-1,"refs":10,"refs_ok":1,"faults":{}}"#,
            r#"{"laws":1,"refs":10,"refs_ok":1,"faults":{"A/x":-2}}"#,
            r#"{"laws":1,"refs":10,"refs_ok":1,"faults":{"Z/x":2}}"#,
            r#"{"laws":1,"refs":10,"refs_ok":1,"faults":[]}"#,
        ] {
            fs::write(dir.join("summary.json"), summary).unwrap();
            assert!(one(&dir).is_err(), "{summary}");
        }
        fs::write(dir.join("summary.json"), r#"{"laws":1,"refs":10,"refs_ok":1,"faults":{}}"#).unwrap();
        fs::write(dir.join("coverage.json"), r#"{"units":5,"parsed":6}"#).unwrap();
        assert!(one(&dir).is_err(), "parsed > units");
        fs::write(dir.join("coverage.json"), r#"{"units":5,"parsed":5}"#).unwrap();
        assert!(one(&dir).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_rejects_missing_or_unknown_grade_739() {
        let dir = tmp739("one_grade");
        fs::write(dir.join("summary.json"), r#"{"laws":1,"refs":0,"refs_ok":0,"faults":{}}"#).unwrap();
        fs::write(dir.join("quantity_conflicts.jsonl"), "").unwrap();
        // 등급 없는 정의 불일치는 기본 M 으로 세어 등급 합과 충돌 수가 맞는다.
        fs::write(dir.join("definition_conflicts.jsonl"), "{\"term\":\"x\"}\n").unwrap();
        fs::write(dir.join("conflicts.jsonl"), "{\"grade\":\"Z\"}\n").unwrap();
        assert!(one(&dir).is_err(), "등급 Z");
        fs::write(dir.join("conflicts.jsonl"), "{\"kind\":\"x\"}\n").unwrap();
        assert!(one(&dir).is_err(), "등급 없음");
        fs::write(dir.join("conflicts.jsonl"), "{\"grade\":\"B\"}\n").unwrap();
        let m = one(&dir).unwrap();
        assert_eq!(m["conflicts"], 1);
        assert_eq!(m["grade_b"], 1);
        assert_eq!(m["definition_conflicts"], 1);
        assert_eq!(m["grade_m"], 1);
        fs::write(dir.join("farkas_conflicts.jsonl"), "{\"grade\":\"Z\"}\n").unwrap();
        assert!(one(&dir).is_err(), "farkas 등급 Z");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_rejects_overflow_739() {
        let mut a = Map::new();
        a.insert("grade_a".into(), json!(i64::MAX));
        let mut b = Map::new();
        b.insert("grade_a".into(), json!(1));
        assert!(merge(&[a, b]).is_err());
    }

    #[test]
    fn check_row_rejects_bad_schema_snapshot_build_corpus_739() {
        assert!(check_row(&valid_row739()).is_empty());
        let mut cases: Vec<Value> = Vec::new();
        let mut r = valid_row739(); r["schema"] = json!(2); cases.push(r);
        let mut r = valid_row739(); r["schema"] = json!("1"); cases.push(r);
        let mut r = valid_row739(); r["snapshot"]["date"] = json!("2026-02-30"); cases.push(r);
        let mut r = valid_row739(); r["snapshot"]["date"] = json!(20261209); cases.push(r);
        let mut r = valid_row739(); r["snapshot"]["sha256"] = json!("xyz"); cases.push(r);
        let mut r = valid_row739(); r["snapshot"] = json!({}); cases.push(r);
        let mut r = valid_row739(); r["build"]["seconds"] = json!(-1); cases.push(r);
        let mut r = valid_row739(); r["build"]["peak_bytes"] = json!("1024"); cases.push(r);
        let mut r = valid_row739(); r["corpora"]["law"] = json!(123); cases.push(r);
        let mut r = valid_row739(); r["corpora"]["law"]["refs_ok"] = json!(201); cases.push(r);
        for (i, case) in cases.iter().enumerate() {
            assert!(!check_row(case).is_empty(), "case {i}: {case}");
        }
    }

    #[test]
    fn read_rows_missing_and_upsert_validates_and_waits_for_lock_739() {
        let dir = tmp739("rows");
        let path = dir.join("metrics.jsonl");
        assert!(read_rows(&path).is_err(), "없는 파일");
        assert!(read_rows(&dir).is_err(), "디렉터리");
        let mut bad = valid_row739();
        bad["schema"] = json!(99);
        assert!(upsert(&path, &bad).is_err(), "잘못된 새 줄");
        assert!(!path.exists(), "잘못된 줄로 파일이 생기면 안 됨");
        upsert(&path, &valid_row739()).unwrap();
        assert_eq!(read_rows(&path).unwrap().len(), 1);
        // 같은 키 중복 줄이 이미 있으면 읽기가 실패한다.
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{text}{text}")).unwrap();
        assert!(read_rows(&path).is_err(), "중복 키");
        fs::write(&path, &text).unwrap();
        // 잠금을 쥔 동안 upsert 는 기다렸다가 잠금이 풀리면 진행한다.
        let lock = UpsertLock::acquire(&path).unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(lock);
        });
        let mut row2 = valid_row739();
        row2["snapshot"]["date"] = json!("2026-12-10");
        upsert(&path, &row2).unwrap();
        releaser.join().unwrap();
        assert_eq!(read_rows(&path).unwrap().len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_hash_checked_distinguishes_missing_and_corrupt_739() {
        let dir = tmp739("snap");
        assert_eq!(snapshot_hash_checked(None).unwrap(), None);
        assert!(snapshot_hash_checked(Some(&dir.join("없음"))).is_err(), "없는 스냅샷");
        assert!(snapshot_hash_checked(Some(&dir)).is_err(), "매니페스트 없음");
        fs::create_dir_all(dir.join("law")).unwrap();
        let mf = dir.join("law/manifest.jsonl");
        fs::write(&mf, "{broken\n").unwrap();
        assert!(snapshot_hash_checked(Some(&dir)).is_err(), "손상 매니페스트");
        fs::write(&mf, "{\"serial\":\"1\"}\n").unwrap();
        assert!(snapshot_hash_checked(Some(&dir)).is_err(), "sha256 누락");
        let sha = "a".repeat(64);
        fs::write(&mf, format!("{{\"serial\":\"1\",\"sha256\":\"{sha}\"}}\n{{\"serial\":\"1\",\"sha256\":\"{sha}\"}}\n")).unwrap();
        assert!(snapshot_hash_checked(Some(&dir)).is_err(), "serial 중복");
        fs::write(&mf, format!("{{\"serial\":\"1\",\"sha256\":\"{sha}\"}}\n")).unwrap();
        let h = snapshot_hash_checked(Some(&dir)).unwrap().unwrap();
        assert_eq!(h.len(), 64);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_rejects_bad_build_status_steps_and_peak_739() {
        let dir = tmp739("collect");
        fs::create_dir_all(dir.join("law")).unwrap();
        fs::write(dir.join("law/summary.json"), r#"{"laws":1,"refs":0,"refs_ok":0,"faults":{}}"#).unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        assert!(collect(&dir, commit, None, None).is_err(), "build_status 없음");
        for status in [
            r#"{"steps":[{"name":"law","seconds":1}]}"#,
            r#"{"result":"fail","steps":[{"name":"law","seconds":1}]}"#,
            r#"{"result":1,"steps":[{"name":"law","seconds":1}]}"#,
            r#"{"result":"ok"}"#,
            r#"{"result":"ok","steps":[]}"#,
            r#"{"result":"ok","steps":[{"name":"law"}]}"#,
            r#"{"result":"ok","steps":[{"name":"law","seconds":-1}]}"#,
            r#"{"result":"ok","steps":[{"name":"law","seconds":"1"}]}"#,
            r#"{"result":"ok","ordin_shards":["p00"],"steps":[{"name":"law","seconds":1}]}"#,
        ] {
            fs::write(dir.join("build_status.json"), status).unwrap();
            assert!(collect(&dir, commit, None, None).is_err(), "{status}");
        }
        fs::write(dir.join("build_status.json"), r#"{"result":"ok","steps":[{"name":"law","seconds":1.5}]}"#).unwrap();
        assert!(collect(&dir, commit, None, Some(-1)).is_err(), "음수 peak");
        let (row, _) = collect(&dir, commit, None, Some(1024)).unwrap();
        assert_eq!(row["build"]["seconds"], 2);
        assert_eq!(row["build"]["peak_bytes"], 1024);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_rejects_extra_args_bad_peak_and_overwrite_739() {
        let dir = tmp739("run");
        let full = "0123456789abcdef0123456789abcdef01234567";
        let to = dir.display().to_string();
        assert_eq!(run(&["check".into(), "없는파일.jsonl".into()]), 1);
        assert_eq!(run(&["check".into(), "a.jsonl".into(), "extra".into()]), 2);
        assert_eq!(run(&["-h".into(), "extra".into()]), 2);
        let empty = dir.join("empty.jsonl");
        fs::write(&empty, "").unwrap();
        assert_eq!(run(&["check".into(), empty.display().to_string()]), 1, "0줄");
        assert_eq!(run(&[
            "pack".into(), to.clone(), "--commit".into(), full.into(),
            "--to".into(), to.clone(), "--peak-bytes".into(), "abc".into(),
        ]), 2, "peak-bytes abc");
        assert_eq!(run(&[
            "pack".into(), to.clone(), "--commit".into(), full.into(),
            "--to".into(), to.clone(), "--peak-bytes".into(), "-1".into(),
        ]), 2, "peak-bytes 음수");
        assert_eq!(run(&[
            "fail".into(), "--commit".into(), full.into(),
            "--to".into(), to.clone(), "--to".into(), to.clone(),
        ]), 2, "중복 옵션");
        assert_eq!(run(&[
            "fail".into(), "--commit".into(), full.into(),
            "--to".into(), to.clone(), "--snap-date".into(), "2026-02-30".into(),
        ]), 2, "없는 날짜");
        assert_eq!(run(&[
            "fail".into(), "extra".into(), "--commit".into(), full.into(), "--to".into(), to.clone(),
        ]), 2, "fail 위치 인자");
        assert_eq!(run(&[
            "fail".into(), "--commit".into(), "--to".into(), to.clone(),
        ]), 2, "옵션 값이 다음 옵션 흡수");
        let dest = dir.join("out.json");
        write_new(&dest, "first\n").unwrap();
        assert!(write_new(&dest, "second\n").is_err(), "덮어쓰기 금지");
        assert_eq!(fs::read_to_string(&dest).unwrap(), "first\n");
        let _ = fs::remove_dir_all(&dir);
    }
}

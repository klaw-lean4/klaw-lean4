//! README.md · README.en.md 자동 통계·빌드 보고 동기화 (`scripts/auto_build.py` Rust 포팅, #366).

use regex::{NoExpand, Regex};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const DOC_SCOPES: &[(&str, &str, &str, &str, &str)] = &[
    (
        "detc",
        "헌재결정례",
        "규범 분석(결정요지·주문), 헌재 대조",
        "Constitutional Court Decisions",
        "Normative analysis (holdings/orders), Const. Court cross-check",
    ),
    (
        "prec",
        "판례",
        "규범 분석(판결요지·주문), 인용 대조",
        "Court Precedents",
        "Normative analysis (holdings/orders), citation check",
    ),
    (
        "expc",
        "법령해석례",
        "규범 분석(회답), 인용 대조",
        "Legal Interpretations",
        "Normative analysis (answers/reasons), citation check",
    ),
    (
        "decc",
        "행정심판례",
        "규범 분석(재결요지·주문), 인용 대조",
        "Admin. Adjudication Decisions",
        "Normative analysis (orders/reasons), citation check",
    ),
    (
        "trty",
        "조약",
        "규범 분석(조약 안), 조약 대조",
        "Treaties",
        "Normative analysis (articles), treaty check",
    ),
    (
        "licbyl",
        "별표·서식",
        "규범 분석(법령 XML 의 별표 본문, 표 제외)",
        "`licbyl` Lists",
        "Normative analysis (statutory schedules)",
    ),
];

#[derive(Debug, Clone, Default)]
pub struct CorpusMetrics {
    pub laws: u64,
    pub refs: u64,
    pub refs_ok: u64,
    pub roundtrip_checked: u64,
    pub roundtrip_ok: u64,
    pub structural_faults: u64,
    pub delegation_candidates: u64,
    pub units: u64,
    pub parsed: u64,
    pub conflicts: u64,
    pub resolved: u64,
    pub quantity_conflicts: u64,
    pub definition_conflicts: u64,
    pub farkas_conflicts: u64,
    pub typing_candidates: u64,
    pub audit_declarations: u64,
}

#[derive(Debug, Clone, Default)]
pub struct BuildLogResult {
    pub status: String,
    pub total: String,
    pub audit: String,
    pub warnings: String,
    pub passed_tests: usize,
    pub phases: Vec<String>,
}

fn fmt_comma(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn fmt_pct(num: u64, den: u64, decimals: usize) -> String {
    let v = if den > 0 {
        100.0 * (num as f64) / (den as f64)
    } else {
        0.0
    };
    match decimals {
        3 => format!("{v:.3}"),
        _ => format!("{v:.2}"),
    }
}

fn default_today() -> String {
    if let Ok(out) = Command::new("date").arg("+%Y-%m-%d").output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' {
                return s;
            }
        }
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    // Howard Hinnant civil-from-days (UTC)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

fn read_json_obj(path: &Path) -> Option<Map<String, Value>> {
    if !path.is_file() {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&text).ok()?;
    val.as_object().cloned()
}

fn count_jsonl(path: &Path) -> u64 {
    if !path.is_file() {
        return 0;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return 0;
    };
    text.lines().filter(|l| !l.trim().is_empty()).count() as u64
}

fn audit_count(dir: &Path) -> u64 {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| {
        Regex::new(r"(?:(\S+\.lean):\d+:\d+:\s*)?axiom audit ok:\s*(\d+)\s*declarations")
            .expect("valid audit regex")
    });
    for rel in [
        "lake.log",
        "lean/lake.log",
        "lean/audit.log",
        "audit.log",
        "lean/.lake/check.log",
    ] {
        let p = dir.join(rel);
        if p.is_file() {
            if let Ok(text) = fs::read_to_string(&p) {
                let mut by_file: BTreeMap<String, u64> = BTreeMap::new();
                let mut fallback: Option<u64> = None;
                for cap in rx.captures_iter(&text) {
                    if let Ok(n) = cap[2].parse::<u64>() {
                        if let Some(m) = cap.get(1) {
                            by_file.insert(m.as_str().to_string(), n);
                        } else {
                            fallback = Some(n);
                        }
                    }
                }
                if !by_file.is_empty() {
                    return by_file.values().sum();
                }
                if let Some(n) = fallback {
                    return n;
                }
            }
        }
    }
    0
}

fn val_u64(obj: &Map<String, Value>, key: &str) -> u64 {
    obj.get(key).and_then(|v| v.as_u64()).unwrap_or(0)
}

pub fn load_corpus_metrics(out: &Path, name: &str) -> Option<CorpusMetrics> {
    let mut dir = out.join(name);
    if name == "law" && (out.join("law_admrul").is_dir() || !dir.is_dir()) {
        dir = out.join("law_admrul");
    }
    let summary = read_json_obj(&dir.join("summary.json"));
    let coverage = read_json_obj(&dir.join("coverage.json"));
    // 병합된 최상위 summary.json 이 있더라도 p00.. 샤드가 있으면 샤드별 conflicts.jsonl·lake.log 를 합산한다.
    let mut shards: Vec<PathBuf> = fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    let b = n.as_bytes();
                    b.len() >= 2 && b[0] == b'p' && b[1..].iter().all(u8::is_ascii_digit)
                })
        })
        .collect();
    shards.sort();
    if !shards.is_empty() {
        let mut rows = Vec::with_capacity(shards.len());
        for shard in &shards {
            let sname = shard.file_name()?.to_str()?;
            rows.push(load_corpus_metrics(&dir, sname)?);
        }
        let mut combined = CorpusMetrics {
            laws: rows[0].laws,
            ..Default::default()
        };
        for r in &rows {
            combined.refs += r.refs;
            combined.refs_ok += r.refs_ok;
            combined.roundtrip_checked += r.roundtrip_checked;
            combined.roundtrip_ok += r.roundtrip_ok;
            combined.structural_faults += r.structural_faults;
            combined.delegation_candidates += r.delegation_candidates;
            combined.units += r.units;
            combined.parsed += r.parsed;
            combined.conflicts += r.conflicts;
            combined.resolved += r.resolved;
            combined.quantity_conflicts += r.quantity_conflicts;
            combined.definition_conflicts += r.definition_conflicts;
            combined.farkas_conflicts += r.farkas_conflicts;
            combined.typing_candidates += r.typing_candidates;
            combined.audit_declarations += r.audit_declarations;
        }
        if let Some(merged_s) = summary.as_ref() {
            if let Some(v) = merged_s.get("laws").and_then(Value::as_u64) {
                combined.laws = v;
            }
            if let Some(v) = merged_s.get("roundtrip_checked").and_then(Value::as_u64) {
                combined.roundtrip_checked = v;
            }
            if let Some(v) = merged_s.get("roundtrip_ok").and_then(Value::as_u64) {
                combined.roundtrip_ok = v;
            }
        }
        if combined.audit_declarations == 0 {
            combined.audit_declarations = audit_count(&dir);
        }
        return Some(combined);
    }
    if summary.is_none() {
        return None;
    }

    let summary = summary?;
    let coverage = coverage.unwrap_or_default();
    let faults = summary.get("faults").and_then(|v| v.as_object());
    let mut structural_faults = 0u64;
    let mut delegation_candidates = 0u64;
    if let Some(f) = faults {
        for (k, v) in f {
            let cnt = v.as_u64().unwrap_or(0);
            if k.starts_with("A/") {
                structural_faults += cnt;
            }
            if k == "M/delegationUnreceived" {
                delegation_candidates = cnt;
            }
        }
    }

    Some(CorpusMetrics {
        laws: val_u64(&summary, "laws"),
        refs: val_u64(&summary, "refs"),
        refs_ok: val_u64(&summary, "refs_ok"),
        roundtrip_checked: val_u64(&summary, "roundtrip_checked"),
        roundtrip_ok: val_u64(&summary, "roundtrip_ok"),
        structural_faults,
        delegation_candidates,
        units: val_u64(&coverage, "units"),
        parsed: val_u64(&coverage, "parsed"),
        conflicts: count_jsonl(&dir.join("conflicts.jsonl")),
        resolved: count_jsonl(&dir.join("resolved.jsonl")),
        quantity_conflicts: count_jsonl(&dir.join("quantity_conflicts.jsonl")),
        definition_conflicts: count_jsonl(&dir.join("definition_conflicts.jsonl")),
        farkas_conflicts: count_jsonl(&dir.join("farkas_conflicts.jsonl")),
        typing_candidates: count_jsonl(&dir.join("typing.jsonl")),
        audit_declarations: audit_count(&dir),
    })
}

fn doc_kinds(out: &Path) -> Vec<&'static str> {
    let mut out_kinds = Vec::new();
    for &(kind, _, _, _, _) in DOC_SCOPES {
        let cov_ok = read_json_obj(&out.join(kind).join("coverage.json"))
            .is_some_and(|m| !m.is_empty());
        let sum_ok = read_json_obj(&out.join(kind).join("summary.json"))
            .and_then(|m| m.get("doc").and_then(|v| v.as_str()).map(|s| s == kind))
            .unwrap_or(false);
        if cov_ok && sum_ok {
            out_kinds.push(kind);
        }
    }
    out_kinds
}

fn format_doc_kinds_ko(out: &Path) -> String {
    let kinds = doc_kinds(out);
    if kinds.is_empty() {
        return String::new();
    }
    let mut rows = Vec::new();
    for kind in kinds {
        let Some(m) = load_corpus_metrics(out, kind) else {
            continue;
        };
        let summary = read_json_obj(&out.join(kind).join("summary.json")).unwrap_or_default();
        let stats = summary.get("doc_stats").and_then(|v| v.as_object());
        let docs_read = stats.map(|s| val_u64(s, "docs_read")).unwrap_or(0);
        let docs_tot = stats.map(|s| val_u64(s, "docs")).unwrap_or(0);
        let mut missing = 0u64;
        if let Some(f) = summary.get("faults").and_then(|v| v.as_object()) {
            for (k, v) in f {
                let tail = k.rsplit('/').next().unwrap_or("");
                if tail.starts_with("dangling") || tail.starts_with("deleted") {
                    missing += v.as_u64().unwrap_or(0);
                }
            }
        }
        let ko_label = DOC_SCOPES
            .iter()
            .find(|x| x.0 == kind)
            .map(|x| x.1)
            .unwrap_or(kind);
        let ir_pct = if m.units > 0 {
            format!(" ({:.2}%)", 100.0 * (m.parsed as f64) / (m.units as f64))
        } else {
            String::new()
        };
        rows.push(format!(
            "| {ko_label} | {}/{} | {}/{} | {}/{}{ir_pct} | {} | {} | {} | {} |",
            fmt_comma(docs_read),
            fmt_comma(docs_tot),
            fmt_comma(m.refs_ok),
            fmt_comma(m.refs),
            fmt_comma(m.parsed),
            fmt_comma(m.units),
            fmt_comma(missing),
            fmt_comma(m.conflicts),
            fmt_comma(m.resolved),
            fmt_comma(m.audit_declarations),
        ));
    }
    if rows.is_empty() {
        return String::new();
    }
    format!(
        "#### 법령 아닌 원문의 규범 분석\n\n\
         | 원문 유형 | 읽은 문서 / 전체 | 유효 인용 / 전체 | IR 파싱 | 없는·삭제된 조 인용 | 충돌 후보 | 해소 쌍 | Lean 감사 선언 |\n\
         |---|---:|---:|---:|---:|---:|---:|---:|\n\
         {}\n\n\
         판례류는 요지·회답·주문만 읽고, 문서마다 사안 조건을 붙입니다. 그래서 판례류가 낀 충돌 후보는 모든 상황의 모순(B)이 아닙니다. \
         문서 날짜가 현행 판보다 앞서면 없는 조 인용을 세지 않습니다.\n\n",
        rows.join("\n")
    )
}

fn source_audit_totals(audit: &Map<String, Value>) -> Result<(usize, u64, u64), String> {
    let cats = audit
        .get("categories")
        .and_then(|v| v.as_object())
        .filter(|m| !m.is_empty())
        .ok_or_else(|| "원문 유형별 메트릭이 없거나 객체 형식이 아닙니다".to_string())?;
    let mut total_catalog = 0u64;
    let mut total_chars = 0u64;
    for (code, entry_val) in cats {
        let entry = entry_val
            .as_object()
            .ok_or_else(|| format!("{code} 원문 유형 메트릭 형식이 객체가 아닙니다"))?;
        let catalog = entry
            .get("catalog_records")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;
        let body = entry
            .get("body")
            .and_then(|v| v.as_object())
            .ok_or_else(|| format!("{code} 본문/목록 XML 메트릭이 없습니다"))?;
        let listing = entry
            .get("list")
            .and_then(|v| v.as_object())
            .ok_or_else(|| format!("{code} 본문/목록 XML 메트릭이 없습니다"))?;
        let body_chars = body
            .get("text_characters")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;
        let list_chars = listing
            .get("text_characters")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;
        total_catalog += catalog;
        total_chars += body_chars + list_chars;
    }
    Ok((cats.len(), total_catalog, total_chars))
}

fn format_source_audit(
    audit: &Map<String, Value>,
    docs: &[&'static str],
    english: bool,
) -> Result<String, String> {
    let cats = audit
        .get("categories")
        .and_then(|v| v.as_object())
        .filter(|m| !m.is_empty())
        .ok_or_else(|| "원문 유형별 메트릭이 없거나 객체 형식이 아닙니다".to_string())?;
    let scope_arr = audit
        .get("semantic_scope")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "원문 유형별 분석 범위 형식이 올바르지 않습니다".to_string())?;
    let mut semantic_scope: Vec<&str> = Vec::with_capacity(scope_arr.len());
    for item in scope_arr {
        let s = item
            .as_str()
            .ok_or_else(|| "원문 유형별 분석 범위 형식이 올바르지 않습니다".to_string())?;
        semantic_scope.push(s);
    }

    let sorted: BTreeMap<&String, &Value> = cats.iter().collect();
    let mut rows = Vec::with_capacity(sorted.len());
    for (code, entry_val) in sorted {
        let entry = entry_val
            .as_object()
            .ok_or_else(|| format!("{code} 원문 유형 메트릭 형식이 객체가 아닙니다"))?;
        let body = entry
            .get("body")
            .and_then(|v| v.as_object())
            .ok_or_else(|| format!("{code} 본문/목록 XML 메트릭이 없습니다"))?;
        let listing = entry
            .get("list")
            .and_then(|v| v.as_object())
            .ok_or_else(|| format!("{code} 본문/목록 XML 메트릭이 없습니다"))?;
        let catalog = entry
            .get("catalog_records")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;
        let body_files = body
            .get("files")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;
        let body_valid = body
            .get("xml_valid")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;
        let list_files = listing
            .get("files")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;
        let list_valid = listing
            .get("xml_valid")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;
        let body_chars = body
            .get("text_characters")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;
        let list_chars = listing
            .get("text_characters")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다"))?;

        let missing_label = match entry.get("body_missing_records") {
            None | Some(Value::Null) => "—".to_string(),
            Some(v) => {
                let n = v
                    .as_u64()
                    .ok_or_else(|| format!("{code} 본문 미확보 건수가 올바르지 않습니다"))?;
                fmt_comma(n)
            }
        };

        let mode = entry.get("mode").and_then(|v| v.as_str()).unwrap_or("");
        let scope = if english {
            let mut s = if (code == "law" || code == "admrul")
                && semantic_scope.contains(&"law+admrul")
            {
                "Normative analysis"
            } else if code == "ordin" && semantic_scope.contains(&"ordin") {
                "Normative analysis"
            } else if code == "detc" && semantic_scope.contains(&"detc") {
                "Const. Court cross-check"
            } else if (code == "prec" || code == "expc" || code == "decc")
                && semantic_scope.contains(&code.as_str())
            {
                "Citation cross-check"
            } else if code == "trty" && semantic_scope.contains(&"trty") {
                "Treaty cross-check"
            } else if mode == "list-only" {
                "List XML check (no body)"
            } else if body_files > 0 {
                "XML structure &amp; body check"
            } else {
                "No XML input"
            };
            if docs.contains(&code.as_str()) {
                if let Some(found) = DOC_SCOPES.iter().find(|x| x.0 == code.as_str()) {
                    s = found.4;
                }
            }
            s
        } else {
            let mut s = if (code == "law" || code == "admrul")
                && semantic_scope.contains(&"law+admrul")
            {
                "규범 분석"
            } else if code == "ordin" && semantic_scope.contains(&"ordin") {
                "규범 분석"
            } else if code == "detc" && semantic_scope.contains(&"detc") {
                "헌재 대조"
            } else if (code == "prec" || code == "expc" || code == "decc")
                && semantic_scope.contains(&code.as_str())
            {
                "인용 대조"
            } else if code == "trty" && semantic_scope.contains(&"trty") {
                "조약 대조"
            } else if mode == "list-only" {
                "목록 XML 점검 (본문 없음)"
            } else if body_files > 0 {
                "XML 구조·본문 점검"
            } else {
                "XML 입력 없음"
            };
            if docs.contains(&code.as_str()) {
                if let Some(found) = DOC_SCOPES.iter().find(|x| x.0 == code.as_str()) {
                    s = found.2;
                }
            }
            s
        };

        let label = match (code.as_str(), english) {
            ("law", true) => "Statutes (Acts &amp; Decrees)",
            ("admrul", true) => "Administrative Rules",
            ("ordin", true) => "Local Ordinances",
            ("detc", true) => "Constitutional Court Decisions",
            ("decc", true) => "Admin. Adjudication Decisions",
            ("expc", true) => "Legal Interpretations",
            ("licbyl", true) => "`licbyl` Lists",
            ("prec", true) => "Court Precedents",
            ("trty", true) => "Treaties",
            ("law", false) => "법령",
            ("admrul", false) => "행정규칙",
            ("ordin", false) => "자치법규",
            ("detc", false) => "헌재결정례",
            ("decc", false) => "행정심판례",
            ("expc", false) => "법령해석례",
            ("licbyl", false) => "licbyl 목록",
            ("prec", false) => "판례",
            ("trty", false) => "조약",
            (other, _) => other,
        };

        rows.push(format!(
            "| {label} | {} | {}/{} | {}/{} | {missing_label} | {} | {scope} |",
            fmt_comma(catalog),
            fmt_comma(body_valid),
            fmt_comma(body_files),
            fmt_comma(list_valid),
            fmt_comma(list_files),
            fmt_comma(body_chars + list_chars),
        ));
    }

    if english {
        Ok(format!(
            "### Full Source Category Audit\n\n\
             | Source Category | Catalog Items | Body XML Valid / Total | List XML Valid / Total | Estimated Missing Body | XML Text Characters | Processing Scope |\n\
             |---|---:|---:|---:|---:|---:|---|\n\
             {}\n",
            rows.join("\n")
        ))
    } else {
        let tail = if docs.is_empty() {
            "규범 분석은 법령·행정규칙·자치법규에 적용하고, 그 밖의 유형은 XML 구조와 본문 가용성만 점검합니다. licbyl은 목록 XML만 있어 본문 분석을 하지 않습니다.\n"
        } else {
            "규범 분석의 범위는 처리 범위 칸과 같습니다. licbyl은 목록 XML만 있어, 본문은 법령 XML 안의 별표에서 읽습니다.\n"
        };
        Ok(format!(
            "#### 전체 원문 분류 처리 현황\n\n\
             | 원문 유형 | 카탈로그 항목 | 본문 XML 정상/전체 | 목록 XML 정상/전체 | 본문 미확보 추정 | XML 텍스트 문자 | 처리 범위 |\n\
             |---|---:|---:|---:|---:|---:|---|\n\
             {}\n\n\
             XML 정상 수와 텍스트 문자는 원문 구조·입력 범위 점검값이며 법적 결론이 아닙니다. {tail}",
            rows.join("\n")
        ))
    }
}

fn format_corpus_row(label: &str, m: &CorpusMetrics) -> String {
    format!(
        "| {label} | {} | {}/{} ({}%) | {}/{} ({}%) | {}/{} ({}%) | {} | {} | {} | {} | {} | {} | {} | {} |",
        fmt_comma(m.laws),
        fmt_comma(m.refs_ok),
        fmt_comma(m.refs),
        fmt_pct(m.refs_ok, m.refs, 2),
        fmt_comma(m.roundtrip_ok),
        fmt_comma(m.roundtrip_checked),
        fmt_pct(m.roundtrip_ok, m.roundtrip_checked, 3),
        fmt_comma(m.parsed),
        fmt_comma(m.units),
        fmt_pct(m.parsed, m.units, 2),
        fmt_comma(m.structural_faults),
        fmt_comma(m.conflicts),
        fmt_comma(m.resolved),
        fmt_comma(m.quantity_conflicts),
        fmt_comma(m.definition_conflicts),
        fmt_comma(m.delegation_candidates),
        fmt_comma(m.typing_candidates),
        fmt_comma(m.audit_declarations),
    )
}

fn format_summary_row_ko(label: &str, m: &CorpusMetrics, suffix: &str) -> String {
    format!(
        "| {label} | **{}건** | 원문 왕복 **{} / {}** ({}%)<br>유효 인용 **{} / {}** ({}%)<br>문장·항목 IR **{} / {}** ({}%) | 구조 결함 신호(A) **{}**<br>규범 충돌 후보 **{}** · 해소 **{}**<br>수치 충돌 **{}** · 정의 충돌 **{}**<br>위임 미이행 후보(M) **{}** · 법률유보 후보 **{}** | Lean 감사 **{}개 선언** 통과{suffix} |",
        fmt_comma(m.laws),
        fmt_comma(m.roundtrip_ok),
        fmt_comma(m.roundtrip_checked),
        fmt_pct(m.roundtrip_ok, m.roundtrip_checked, 3),
        fmt_comma(m.refs_ok),
        fmt_comma(m.refs),
        fmt_pct(m.refs_ok, m.refs, 2),
        fmt_comma(m.parsed),
        fmt_comma(m.units),
        fmt_pct(m.parsed, m.units, 2),
        fmt_comma(m.structural_faults),
        fmt_comma(m.conflicts),
        fmt_comma(m.resolved),
        fmt_comma(m.quantity_conflicts),
        fmt_comma(m.definition_conflicts),
        fmt_comma(m.delegation_candidates),
        fmt_comma(m.typing_candidates),
        fmt_comma(m.audit_declarations),
    )
}

fn format_summary_row_en(label: &str, m: &CorpusMetrics, suffix: &str) -> String {
    format!(
        "| {label} | **{}** | Round-trip **{} / {}** ({}%)<br>Valid citations **{} / {}** ({}%)<br>Sentence/item IR **{} / {}** ({}%) | Structural signals (A) **{}**<br>Conflict candidates **{}** · Resolved **{}**<br>Numeric conflicts **{}** · Definition conflicts **{}**<br>Unfulfilled delegation (M) **{}** · Reservation candidates **{}** | Axiom audit **{} declarations** passed{suffix} |",
        fmt_comma(m.laws),
        fmt_comma(m.roundtrip_ok),
        fmt_comma(m.roundtrip_checked),
        fmt_pct(m.roundtrip_ok, m.roundtrip_checked, 3),
        fmt_comma(m.refs_ok),
        fmt_comma(m.refs),
        fmt_pct(m.refs_ok, m.refs, 2),
        fmt_comma(m.parsed),
        fmt_comma(m.units),
        fmt_pct(m.parsed, m.units, 2),
        fmt_comma(m.structural_faults),
        fmt_comma(m.conflicts),
        fmt_comma(m.resolved),
        fmt_comma(m.quantity_conflicts),
        fmt_comma(m.definition_conflicts),
        fmt_comma(m.delegation_candidates),
        fmt_comma(m.typing_candidates),
        fmt_comma(m.audit_declarations),
    )
}

fn format_kpi_ko(
    law: &CorpusMetrics,
    ord: &CorpusMetrics,
    snap_label: &str,
    build_date: &str,
    source_totals: Option<(usize, u64, u64)>,
) -> String {
    let tot_laws = law.laws + ord.laws;
    let refs_ok = law.refs_ok + ord.refs_ok;
    let refs_tot = law.refs + ord.refs;
    let ir_ok = law.parsed + ord.parsed;
    let ir_tot = law.units + ord.units;
    let rt_ok = law.roundtrip_ok + ord.roundtrip_ok;
    let rt_tot = law.roundtrip_checked + ord.roundtrip_checked;
    let audited = law.audit_declarations + ord.audit_declarations;
    let audit_line = match source_totals {
        Some((cats, items, chars)) => format!(
            "\n> 전체 원문 {cats}개 유형 **{}건**, 총 **{}자(약 {:.2}억 자)** XML 구조·본문 점검 완료.",
            fmt_comma(items),
            fmt_comma(chars),
            (chars as f64) / 1e8,
        ),
        None => String::new(),
    };
    format!(
        "<!-- AUTO_KPI_START -->\n\
         <table width=\"100%\">\n  <tr>\n\
             <td align=\"center\" width=\"25%\">\n\
               <h3>{}건</h3>\n\
               <strong>규범 분석 완료 법령</strong><br />\n\
               <sub>법령·행정규칙 {} + 자치법규 {}</sub>\n\
             </td>\n\
             <td align=\"center\" width=\"25%\">\n\
               <h3>{}건</h3>\n\
               <strong>유효 인용 연결 ({}%)</strong><br />\n\
               <sub>전체 {}건 중 실제 조문 연결</sub>\n\
             </td>\n\
             <td align=\"center\" width=\"25%\">\n\
               <h3>{}문장</h3>\n\
               <strong>규범 IR 파싱 ({}%)</strong><br />\n\
               <sub>원문 왕복 일치 {} / {} ({}%)</sub>\n\
             </td>\n\
             <td align=\"center\" width=\"25%\">\n\
               <h3>{}선언</h3>\n\
               <strong>Lean 4 공리 감사 통과</strong><br />\n\
               <sub>실행 합계 · sorry 0 · native_decide 0 · LLM 0</sub>\n\
             </td>\n\
           </tr>\n</table>\n\n\
         > 입력 스냅샷 기준일: **{snap_label}** · 코퍼스 재분석 완료: **{build_date}**  {audit_line}\n\
         <!-- AUTO_KPI_END -->",
        fmt_comma(tot_laws),
        fmt_comma(law.laws),
        fmt_comma(ord.laws),
        fmt_comma(refs_ok),
        fmt_pct(refs_ok, refs_tot, 2),
        fmt_comma(refs_tot),
        fmt_comma(ir_ok),
        fmt_pct(ir_ok, ir_tot, 2),
        fmt_comma(rt_ok),
        fmt_comma(rt_tot),
        fmt_pct(rt_ok, rt_tot, 3),
        fmt_comma(audited),
    )
}

fn format_kpi_en(
    law: &CorpusMetrics,
    ord: &CorpusMetrics,
    snap_label: &str,
    build_date: &str,
    source_totals: Option<(usize, u64, u64)>,
) -> String {
    let tot_laws = law.laws + ord.laws;
    let refs_ok = law.refs_ok + ord.refs_ok;
    let refs_tot = law.refs + ord.refs;
    let ir_ok = law.parsed + ord.parsed;
    let ir_tot = law.units + ord.units;
    let rt_ok = law.roundtrip_ok + ord.roundtrip_ok;
    let rt_tot = law.roundtrip_checked + ord.roundtrip_checked;
    let audited = law.audit_declarations + ord.audit_declarations;
    let audit_line = match source_totals {
        Some((cats, items, chars)) => format!(
            "\n> **Full {cats}-Category Source Audit:** **{}** catalog items, totaling **{}** XML text characters (~{:.2}B chars).",
            fmt_comma(items),
            fmt_comma(chars),
            (chars as f64) / 1e9,
        ),
        None => String::new(),
    };
    format!(
        "<!-- AUTO_KPI_START -->\n\
         <table width=\"100%\">\n  <tr>\n\
             <td align=\"center\" width=\"25%\">\n\
               <h3>{}</h3>\n\
               <strong>Norm-Analyzed Laws</strong><br />\n\
               <sub>Statutes &amp; Rules {} + Ordinances {}</sub>\n\
             </td>\n\
             <td align=\"center\" width=\"25%\">\n\
               <h3>{}</h3>\n\
               <strong>Valid Citations ({}%)</strong><br />\n\
               <sub>Resolved to existing clauses out of {}</sub>\n\
             </td>\n\
             <td align=\"center\" width=\"25%\">\n\
               <h3>{}</h3>\n\
               <strong>Norm IR Parsed ({}%)</strong><br />\n\
               <sub>Round-trip fidelity {} / {} ({}%)</sub>\n\
             </td>\n\
             <td align=\"center\" width=\"25%\">\n\
               <h3>{}</h3>\n\
               <strong>Lean 4 Axiom Audits Passed</strong><br />\n\
               <sub>Sum across runs · sorry 0 · native_decide 0 · LLM 0</sub>\n\
             </td>\n\
           </tr>\n</table>\n\n\
         > **Input Snapshot:** {snap_label} · **Corpus Reanalysis Completed:** {build_date}  {audit_line}\n\
         <!-- AUTO_KPI_END -->",
        fmt_comma(tot_laws),
        fmt_comma(law.laws),
        fmt_comma(ord.laws),
        fmt_comma(refs_ok),
        fmt_pct(refs_ok, refs_tot, 2),
        fmt_comma(refs_tot),
        fmt_comma(ir_ok),
        fmt_pct(ir_ok, ir_tot, 2),
        fmt_comma(rt_ok),
        fmt_comma(rt_tot),
        fmt_pct(rt_ok, rt_tot, 3),
        fmt_comma(audited),
    )
}

fn snapshot_label(snapshot: &Path) -> String {
    let name = snapshot
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown");
    let rx = Regex::new(r"\d{4}-?\d{2}-?\d{2}").expect("valid date regex");
    let raw = rx
        .find(name)
        .map(|m| m.as_str().to_string())
        .unwrap_or_else(|| name.to_string());
    if raw.len() == 8 && raw.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &raw[0..4], &raw[4..6], &raw[6..8])
    } else {
        raw
    }
}

fn extract_build_log_audits(build_log: Option<&Path>) -> Vec<u64> {
    let Some(p) = build_log else {
        return Vec::new();
    };
    if !p.is_file() {
        return Vec::new();
    }
    let Ok(mut text) = fs::read_to_string(p) else {
        return Vec::new();
    };
    let scopes: Vec<&str> = DOC_SCOPES.iter().map(|x| x.0).collect();
    let strip_pat = format!(
        r"(?ms)^\[kbuild\] lake build (?:{}):.*?(?=^\[kbuild\]|\z)",
        scopes.join("|")
    );
    if let Ok(strip_rx) = Regex::new(&strip_pat) {
        text = strip_rx.replace_all(&text, NoExpand("")).into_owned();
    }
    let rx = Regex::new(r"axiom audit ok:\s*(\d+)\s*declarations").expect("valid audit regex");
    rx.captures_iter(&text)
        .filter_map(|c| c[1].parse::<u64>().ok())
        .collect()
}

fn count_resolution_labels(out: &Path) -> Vec<(&'static str, &'static str, u64)> {
    let mut dir = out.join("law_admrul");
    if !dir.is_dir() {
        dir = out.join("law");
    }
    let resolved_file = dir.join("resolved.jsonl");
    let labels: &[(&str, &str, &str)] = &[
        ("Restrict.coexist", "Restrict.coexist", "Restrict.coexist"),
        ("묵시적 특별규정", "Implicit lex specialis", "묵시적 특별규정"),
        ("같은 조 특칙", "Same-article special provisions", "같은 조 안의"),
        ("적합 조건", "Fitness constraint", "'이 법에 적합'"),
        ("단서", "Provisos", "단서(다만)"),
        ("위임 범위 요건", "Delegation scope requirements", "위임 범위 요건"),
        ("배타 조건", "Mutually exclusive conditions", "조건이 서로 배타"),
        ("효력 기한 지남", "Expired effective deadline", "효력 기한이 기준일 전에 지난"),
    ];
    let mut counts: Vec<(&'static str, &'static str, u64)> = Vec::new();
    if let Ok(content) = fs::read_to_string(&resolved_file) {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let why = serde_json::from_str::<Value>(trimmed)
                .ok()
                .and_then(|v| v.get("why").and_then(|w| w.as_str()).map(str::to_string))
                .unwrap_or_default();
            let (ko, en) = labels
                .iter()
                .find(|(_, _, marker)| why.contains(marker))
                .map(|(k, e, _)| (*k, *e))
                .unwrap_or(("기타", "Other"));
            if let Some(slot) = counts.iter_mut().find(|(k, _, _)| *k == ko) {
                slot.2 += 1;
            } else {
                counts.push((ko, en, 1));
            }
        }
    }
    counts
}

pub fn parse_build_log(log_path: &Path) -> Result<BuildLogResult, String> {
    let text = fs::read_to_string(log_path)
        .map_err(|e| format!("빌드 로그를 읽지 못했습니다 ({}): {e}", log_path.display()))?;
    let total_rx = Regex::new(r"(?m)^총 실행 시간:\s*(\d+)s$").expect("valid regex");
    let audit_rx = Regex::new(r"axiom audit ok:\s*(\d+)\s*declarations").expect("valid regex");
    let warn_rx = Regex::new(r"(?m)^lean warnings:\s*(\d+)").expect("valid regex");
    let pass_rx = Regex::new(r"(?m)^PASS:").expect("valid regex");
    let phase_rx = Regex::new(r"(?m)^DONE:\s*(.+?)\s*\((\d+)s\)$").expect("valid regex");
    let ok_rx = Regex::new(r"(?m)^CHECK OK$").expect("valid regex");
    let fail_rx = Regex::new(r"(?m)^CHECK FAILED$").expect("valid regex");

    let status = if ok_rx.is_match(&text) {
        "CHECK OK"
    } else if fail_rx.is_match(&text) {
        "CHECK FAILED"
    } else {
        "비정상 종료"
    };
    let phases: Vec<String> = phase_rx
        .captures_iter(&text)
        .map(|c| format!("- `{}`: {}초", &c[1], &c[2]))
        .collect();
    Ok(BuildLogResult {
        status: status.to_string(),
        total: total_rx
            .captures(&text)
            .map(|c| c[1].to_string())
            .unwrap_or_default(),
        audit: audit_rx
            .captures(&text)
            .map(|c| c[1].to_string())
            .unwrap_or_default(),
        warnings: warn_rx
            .captures(&text)
            .map(|c| c[1].to_string())
            .unwrap_or_default(),
        passed_tests: pass_rx.find_iter(&text).count(),
        phases,
    })
}

pub fn update_readme_ko_build(
    readme_path: &Path,
    log_path: &Path,
    elapsed: f64,
    date_override: Option<&str>,
) -> Result<bool, String> {
    let result = parse_build_log(log_path)?;
    let heading = "### 최근 전체 빌드 결과";
    let divider = "\n---\n";
    let text = fs::read_to_string(readme_path)
        .map_err(|e| format!("README를 읽지 못했습니다: {e}"))?;
    let current_date = date_override
        .map(str::to_string)
        .unwrap_or_else(default_today);

    let date_rx =
        Regex::new(r"(<!-- AUTO_BUILD_DATE -->).*?(<!-- /AUTO_BUILD_DATE -->)").expect("valid regex");
    let date_hits = date_rx.find_iter(&text).count();
    let replacement = format!("<!-- AUTO_BUILD_DATE -->{current_date}<!-- /AUTO_BUILD_DATE -->");
    let text = date_rx
        .replace_all(&text, NoExpand(&replacement))
        .into_owned();

    let Some(start) = text.find(heading) else {
        return Ok(false);
    };
    let Some(rel_end) = text[start..].find(divider) else {
        return Ok(false);
    };
    let end = start + rel_end;

    let total = if result.total.is_empty() {
        format!("{elapsed:.0}")
    } else {
        result.total
    };
    let (outcome, audit_text, warning_text) = if result.status == "CHECK OK" {
        let a = if result.audit.is_empty() {
            "개수 미확인".to_string()
        } else {
            format!("{}개 선언 통과", result.audit)
        };
        let w = if result.warnings.is_empty() {
            "0개".to_string()
        } else {
            format!("{}개", result.warnings)
        };
        ("전체 검증 성공", a, w)
    } else {
        let w = if result.warnings.is_empty() {
            "기록 없음".to_string()
        } else {
            format!("{}개 기록", result.warnings)
        };
        (
            "전체 검증 실패 또는 비정상 종료",
            "실패 실행에서는 검증 통과로 표시하지 않음".to_string(),
            w,
        )
    };

    let mut block = format!(
        "{heading}\n\n\
         전체 코드 검증 실행일: **{current_date}**. \
         코퍼스 통계 기준일은 상단 스냅샷 날짜를 따르며 전체 빌드에서 재산출되지 않습니다.\n\n\
         전체 검증은 `bash scripts/check.sh`로 실행해 `{}`를 확인했습니다.\n\n\
         | 항목 | 검증 결과 |\n\
         |---|---|\n\
         | 결과 | {outcome} |\n\
         | 실행 시간 | 전체 {total}초 |\n\
         | 독립 Python/분석 시험 | 성공한 `PASS:` 항목 {}개 |\n\
         | Lean 공리 감사 | {audit_text} |\n\
         | Lean 경고 | {warning_text} |\n\
         | 인용 구조 | 없는 조·항·호·목·별표, 삭제 항목, 항 없는 조의 호, 준용 순환과 지배자 위임 사슬 검사 |\n\
         | 규범 충돌 | 양상 반대 규범과 모든 상황 충돌 또는 증인 상황 충돌을 Lean 커널로 재검사 |\n\
         | 수치 모순 | 수치 구간과 기한 차이를 Farkas/수치 검사로 재검사하고 세법 견본 경계를 확인 |\n\
         | 위임 범위 | 세법 견본의 위임 한도와 국세·지방세 위치 대응 검사 |\n\
         | 단계 결과 | 아래 단계별 실행 시간을 이 실행의 로그에서 자동 추출 |\n",
        result.status, result.passed_tests
    );
    if !result.phases.is_empty() {
        block.push_str("\n완료 단계:\n\n");
        block.push_str(&result.phases.join("\n"));
        block.push('\n');
    }
    block.push('\n');

    let mut updated = String::with_capacity(text.len() + block.len());
    updated.push_str(&text[..start]);
    updated.push_str(&block);
    updated.push_str(&text[end..]);
    fs::write(readme_path, updated).map_err(|e| format!("README 쓰기 실패: {e}"))?;
    Ok(date_hits > 0 || start > 0)
}

pub fn update_readme_en_build(
    readme_path: &Path,
    log_path: &Path,
    elapsed: f64,
    date_override: Option<&str>,
) -> Result<bool, String> {
    let result = parse_build_log(log_path)?;
    let text = fs::read_to_string(readme_path)
        .map_err(|e| format!("README.en.md를 읽지 못했습니다: {e}"))?;
    let current_date = date_override
        .map(str::to_string)
        .unwrap_or_else(default_today);

    let date_rx =
        Regex::new(r"(<!-- AUTO_BUILD_DATE -->).*?(<!-- /AUTO_BUILD_DATE -->)").expect("valid regex");
    let date_hits = date_rx.find_iter(&text).count();
    let date_rep = format!("<!-- AUTO_BUILD_DATE -->{current_date}<!-- /AUTO_BUILD_DATE -->");
    let text = date_rx.replace_all(&text, NoExpand(&date_rep)).into_owned();

    let total = if result.total.is_empty() {
        format!("{elapsed:.0}")
    } else {
        result.total
    };
    let (audit_text, warning_text) = if result.status == "CHECK OK" {
        let a = if result.audit.is_empty() {
            "count unavailable".to_string()
        } else {
            format!("{} declarations passed", result.audit)
        };
        let w = if result.warnings.is_empty() {
            "0 Lean warnings".to_string()
        } else {
            format!("{} Lean warnings", result.warnings)
        };
        (a, w)
    } else {
        let w = if result.warnings.is_empty() {
            "no warnings recorded".to_string()
        } else {
            format!("{} Lean warnings", result.warnings)
        };
        ("not marked as passed on failed run".to_string(), w)
    };

    let block = format!(
        "<!-- AUTO_BUILD_REPORT_START -->\n\
         ### Latest Full Code Verification (`scripts/check.sh`)\n\n\
         - **Run Date:** {current_date} (`{}`, total **{total}s**)\n\
         - **Python / Analysis Suites:** {} independent `PASS:` suites\n\
         - **Lean Axiom Audit:** {audit_text} ({warning_text})\n\
         <!-- AUTO_BUILD_REPORT_END -->",
        result.status, result.passed_tests
    );
    let block_rx =
        Regex::new(r"(?s)<!-- AUTO_BUILD_REPORT_START -->.*?<!-- AUTO_BUILD_REPORT_END -->")
            .expect("valid regex");
    let has_block = block_rx.is_match(&text);
    if !has_block && date_hits == 0 {
        return Ok(false);
    }
    let text = block_rx.replace(&text, NoExpand(&block)).into_owned();
    fs::write(readme_path, text).map_err(|e| format!("README.en.md 쓰기 실패: {e}"))?;
    Ok(true)
}

pub fn update_readme_ko_corpus(
    readme_path: &Path,
    snapshot: &Path,
    out: &Path,
    completed_date: Option<&str>,
    build_log: Option<&Path>,
) -> Result<bool, String> {
    let Some(mut law) = load_corpus_metrics(out, "law") else {
        return Ok(false);
    };
    let Some(mut ord) = load_corpus_metrics(out, "ordin") else {
        return Ok(false);
    };
    if law.laws == 0 || ord.laws == 0 {
        return Ok(false);
    }

    let docs = doc_kinds(out);
    let audit_path = out.join("source_audit.json");
    let (source_report, source_totals) = if audit_path.is_file() {
        let audit_obj = read_json_obj(&audit_path)
            .ok_or_else(|| "원문 유형별 메트릭이 없거나 객체 형식이 아닙니다".to_string())?;
        let sr = format_source_audit(&audit_obj, &docs, false)?;
        let totals = source_audit_totals(&audit_obj).ok();
        (sr, totals)
    } else {
        (String::new(), None)
    };
    let doc_report = format_doc_kinds_ko(out);
    let full_source_report = if doc_report.is_empty() {
        source_report
    } else {
        format!("{source_report}\n{doc_report}")
    };

    let audit_counts = extract_build_log_audits(build_log);
    if law.audit_declarations == 0 && !audit_counts.is_empty() {
        law.audit_declarations = audit_counts[0];
    }
    let mut ordinance_runs = 1usize;
    if ord.audit_declarations == 0 && audit_counts.len() > 1 {
        ord.audit_declarations = audit_counts[1..].iter().sum();
        ordinance_runs = audit_counts.len() - 1;
    }
    let ordinance_note = if ordinance_runs > 1 {
        format!(
            "자치법규는 {ordinance_runs}개 분할 빌드의 합계라 프로젝트 간 고유 선언 수와 같지 않습니다. "
        )
    } else {
        String::new()
    };

    let snap_label = snapshot_label(snapshot);
    let build_date = completed_date
        .map(str::to_string)
        .unwrap_or_else(default_today);
    let heading = "### 최신 전체 코퍼스 빌드";
    let generated = format!(
        "<!-- AUTO_CORPUS_REPORT_START -->\n\
         {heading}\n\n\
         입력 스냅샷: **{snap_label}** · 코퍼스 재분석 완료: **{build_date}**\n\n\
         | 코퍼스 | 법령 | 유효 인용 / 전체 | 원문 왕복 | IR 파싱 | 구조 신호(A) | 충돌 후보 | 해소 쌍 | 수치 충돌 | 정의 충돌 | 위임 미이행 후보(M) | 법률유보 후보 | Lean 감사 선언(실행 합계) |\n\
         |---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n\
         {}\n\
         {}\n\n\
         {full_source_report}\n\
         위임 미이행과 법률유보 수치는 기계적 후보이며, 법령상 결함으로 단정하지 않습니다. \
         Lean 감사 선언은 각 빌드 실행의 검사 수를 합산합니다. \
         {ordinance_note}\
         전체 코드 검증(`scripts/check.sh`)은 코퍼스 재분석을 수행하지 않으므로 별도로 기록합니다.\n\
         <!-- AUTO_CORPUS_REPORT_END -->",
        format_corpus_row("법령·행정규칙", &law),
        format_corpus_row("자치법규", &ord),
    );

    let mut text = fs::read_to_string(readme_path)
        .map_err(|e| format!("README를 읽지 못했습니다: {e}"))?;
    let report_rx =
        Regex::new(r"(?s)<!-- AUTO_CORPUS_REPORT_START -->.*?<!-- AUTO_CORPUS_REPORT_END -->")
            .expect("valid regex");
    if report_rx.is_match(&text) {
        text = report_rx.replace(&text, NoExpand(&generated)).into_owned();
    } else if let Some(pos) = text.find("\n| 검증 대상 코퍼스 |") {
        let mut inserted = String::with_capacity(text.len() + generated.len() + 4);
        inserted.push_str(&text[..pos]);
        inserted.push_str("\n\n");
        inserted.push_str(&generated);
        inserted.push('\n');
        inserted.push_str(&text[pos..]);
        text = inserted;
    } else {
        return Ok(false);
    }

    let kpi_rx = Regex::new(r"(?s)<!-- AUTO_KPI_START -->.*?<!-- AUTO_KPI_END -->")
        .expect("valid regex");
    if kpi_rx.is_match(&text) {
        let kpi = format_kpi_ko(&law, &ord, &snap_label, &build_date, source_totals);
        text = kpi_rx.replace(&text, NoExpand(&kpi)).into_owned();
    }

    let int_row = format_summary_row_ko("**법령·행정규칙 통합 (`law` + `admrul`)**", &law, "");
    let int_rx = Regex::new(r"(?m)^\| \*\*법령·행정규칙 통합 .*?$").expect("valid regex");
    text = int_rx.replace(&text, NoExpand(&int_row)).into_owned();

    let ord_row = format_summary_row_ko("**자치법규 전체 (`ordin`)**", &ord, " (실행 합계)");
    let ord_rx = Regex::new(r"(?m)^\| \*\*자치법규 전체 .*?$").expect("valid regex");
    text = ord_rx.replace(&text, NoExpand(&ord_row)).into_owned();

    let legacy1 = Regex::new(r"(?m)^\| \*\*법률 등\*\*.*\n").expect("valid regex");
    text = legacy1.replace(&text, NoExpand("")).into_owned();
    let legacy2 = Regex::new(r"(?m)^\| \*\*자치법규 \(1차분\)\*\*.*\n").expect("valid regex");
    text = legacy2.replace(&text, NoExpand("")).into_owned();

    let res_counts = count_resolution_labels(out);
    let details_rx = Regex::new(
        r"<details>\n<summary><b>(?:통합 코퍼스\(|전체 코퍼스의 논리·배타 조건 해소 세부 내역)",
    )
    .expect("valid regex");
    if let Some(m) = details_rx.find(&text) {
        if let Some(rel_end) = text[m.start()..].find("</details>") {
            let end = m.start() + rel_end + "</details>".len();
            let total_res: u64 = res_counts.iter().map(|(_, _, c)| *c).sum();
            let bullets: String = res_counts
                .iter()
                .map(|(ko, _, c)| format!("- `{ko}`: **{}건**\n", fmt_comma(*c)))
                .collect();
            let details = format!(
                "<details>\n<summary><b>전체 코퍼스의 논리·배타 조건 해소 세부 내역 ({}건)</b></summary>\n\n{bullets}\n</details>",
                fmt_comma(total_res)
            );
            let mut next = String::with_capacity(text.len());
            next.push_str(&text[..m.start()]);
            next.push_str(&details);
            next.push_str(&text[end..]);
            text = next;
        }
    }

    let badge_rx = Regex::new(r"Axioms_Audited-[^)]*").expect("valid regex");
    let badge_rep = format!(
        "Axioms_Audited-{}-blueviolet.svg",
        fmt_comma(law.audit_declarations).replace(',', "%2C")
    );
    text = badge_rx.replace(&text, NoExpand(&badge_rep)).into_owned();

    let en_combined_rx = Regex::new(
        r"Across \*\*[\d,]+\*\* statutes, administrative rules, and local ordinances, it verified \*\*[\d,]+\*\* cross-references and audited \*\*[\d,]+\*\* Lean 4 declarations",
    )
    .expect("valid regex");
    let en_combined_rep = format!(
        "Across **{}** statutes, administrative rules, and local ordinances, it verified **{}** cross-references and audited **{}** Lean 4 declarations",
        fmt_comma(law.laws + ord.laws),
        fmt_comma(law.refs_ok + ord.refs_ok),
        fmt_comma(law.audit_declarations + ord.audit_declarations),
    );
    text = en_combined_rx
        .replace(&text, NoExpand(&en_combined_rep))
        .into_owned();

    let en_legacy_rx = Regex::new(
        r"Across \*\*[\d,]+\*\* integrated statutes &amp; administrative rules, it verified \*\*[\d,]+\*\* valid cross-references and audited \*\*[\d,]+\*\* Lean 4 declarations",
    )
    .expect("valid regex");
    let en_legacy_rep = format!(
        "Across **{}** integrated statutes &amp; administrative rules, it verified **{}** valid cross-references and audited **{}** Lean 4 declarations",
        fmt_comma(law.laws),
        fmt_comma(law.refs_ok),
        fmt_comma(law.audit_declarations),
    );
    text = en_legacy_rx
        .replace(&text, NoExpand(&en_legacy_rep))
        .into_owned();

    let anchor_rx = Regex::new(r"(\[한눈에 보는 결과\]\(#)[^)]+(\))").expect("valid regex");
    let heading_anchor = "최신-전체-코퍼스-빌드";
    let anchor_rep = format!("${{1}}{heading_anchor}${{2}}");
    text = anchor_rx.replace(&text, anchor_rep.as_str()).into_owned();

    fs::write(readme_path, text).map_err(|e| format!("README 쓰기 실패: {e}"))?;
    Ok(true)
}

pub fn update_readme_en_corpus(
    readme_path: &Path,
    snapshot: &Path,
    out: &Path,
    completed_date: Option<&str>,
    build_log: Option<&Path>,
) -> Result<bool, String> {
    let Some(mut law) = load_corpus_metrics(out, "law") else {
        return Ok(false);
    };
    let Some(mut ord) = load_corpus_metrics(out, "ordin") else {
        return Ok(false);
    };
    if law.laws == 0 || ord.laws == 0 {
        return Ok(false);
    }

    let docs = doc_kinds(out);
    let audit_path = out.join("source_audit.json");
    let (source_report, source_totals) = if audit_path.is_file() {
        let audit_obj = read_json_obj(&audit_path)
            .ok_or_else(|| "원문 유형별 메트릭이 없거나 객체 형식이 아닙니다".to_string())?;
        let sr = format_source_audit(&audit_obj, &docs, true)?;
        let totals = source_audit_totals(&audit_obj).ok();
        (sr, totals)
    } else {
        (String::new(), None)
    };

    let audit_counts = extract_build_log_audits(build_log);
    if law.audit_declarations == 0 && !audit_counts.is_empty() {
        law.audit_declarations = audit_counts[0];
    }
    let mut ordinance_runs = 1usize;
    if ord.audit_declarations == 0 && audit_counts.len() > 1 {
        ord.audit_declarations = audit_counts[1..].iter().sum();
        ordinance_runs = audit_counts.len() - 1;
    }
    let ordinance_note = if ordinance_runs > 1 {
        format!(
            "Local ordinances are summed across {ordinance_runs} sharded builds, so the sum is not a count of unique declarations. "
        )
    } else {
        String::new()
    };

    let snap_label = snapshot_label(snapshot);
    let build_date = completed_date
        .map(str::to_string)
        .unwrap_or_else(default_today);
    let sep = if source_report.is_empty() { "" } else { "\n" };
    let generated = format!(
        "<!-- AUTO_CORPUS_REPORT_START -->\n\
         ### Latest Full Corpus Build\n\n\
         Input snapshot: **{snap_label}** · Corpus reanalysis completed: **{build_date}**\n\n\
         | Corpus | Laws | Valid Citations / Total | Round-Trip | IR Parsing | Structural Signals (A) | Conflict Candidates | Resolved Pairs | Numeric Conflicts | Definition Conflicts | Unfulfilled Delegation (M) | Reservation Candidates | Lean Audited Declarations (Sum) |\n\
         |---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n\
         {}\n\
         {}\n\n\
         {source_report}{sep}\
         Unfulfilled delegation and statutory-reservation counts are mechanical candidates, not legal defects. \
         Lean audit declarations are summed across build executions. \
         {ordinance_note}\
         Full code verification (`scripts/check.sh`) does not reanalyze the corpus and is recorded separately.\n\
         <!-- AUTO_CORPUS_REPORT_END -->",
        format_corpus_row("Statutes &amp; Admin. Rules", &law),
        format_corpus_row("Local Ordinances", &ord),
    );

    let mut text = fs::read_to_string(readme_path)
        .map_err(|e| format!("README.en.md를 읽지 못했습니다: {e}"))?;
    let report_rx =
        Regex::new(r"(?s)<!-- AUTO_CORPUS_REPORT_START -->.*?<!-- AUTO_CORPUS_REPORT_END -->")
            .expect("valid regex");
    if !report_rx.is_match(&text) {
        return Ok(false);
    }
    text = report_rx.replace(&text, NoExpand(&generated)).into_owned();

    let kpi_rx = Regex::new(r"(?s)<!-- AUTO_KPI_START -->.*?<!-- AUTO_KPI_END -->")
        .expect("valid regex");
    if kpi_rx.is_match(&text) {
        let kpi = format_kpi_en(&law, &ord, &snap_label, &build_date, source_totals);
        text = kpi_rx.replace(&text, NoExpand(&kpi)).into_owned();
    }

    let int_row = format_summary_row_en("**Statutes &amp; Administrative Rules (`law` + `admrul`)**", &law, "");
    let int_rx =
        Regex::new(r"(?m)^\| \*\*Statutes &amp; Administrative Rules .*?$").expect("valid regex");
    text = int_rx.replace(&text, NoExpand(&int_row)).into_owned();

    let ord_row = format_summary_row_en("**Local Ordinances (`ordin`)**", &ord, " (sum across runs)");
    let ord_rx = Regex::new(r"(?m)^\| \*\*Local Ordinances .*?$").expect("valid regex");
    text = ord_rx.replace(&text, NoExpand(&ord_row)).into_owned();

    let res_counts = count_resolution_labels(out);
    let details_rx = Regex::new(
        r"<details>\n<summary><b>Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules",
    )
    .expect("valid regex");
    if let Some(m) = details_rx.find(&text) {
        if let Some(rel_end) = text[m.start()..].find("</details>") {
            let end = m.start() + rel_end + "</details>".len();
            let total_res: u64 = res_counts.iter().map(|(_, _, c)| *c).sum();
            let bullets: String = res_counts
                .iter()
                .map(|(ko, en, c)| {
                    if !ko.is_empty() && ko != en {
                        format!("- `{en}` (`{ko}`): **{}**\n", fmt_comma(*c))
                    } else {
                        format!("- `{en}`: **{}**\n", fmt_comma(*c))
                    }
                })
                .collect();
            let details = format!(
                "<details>\n<summary><b>Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules ({} resolved pairs)</b></summary>\n\n{bullets}\n</details>",
                fmt_comma(total_res)
            );
            let mut next = String::with_capacity(text.len());
            next.push_str(&text[..m.start()]);
            next.push_str(&details);
            next.push_str(&text[end..]);
            text = next;
        }
    }

    let badge_rx = Regex::new(r"Axioms_Audited-[^)]*").expect("valid regex");
    let badge_rep = format!(
        "Axioms_Audited-{}-blueviolet.svg",
        fmt_comma(law.audit_declarations).replace(',', "%2C")
    );
    text = badge_rx.replace(&text, NoExpand(&badge_rep)).into_owned();

    let ko_sum_rx = Regex::new(
        r"통합 코퍼스 \*\*[\d,]+건\*\*에서 유효 인용 \*\*[\d,]+건\*\*과 Lean 선언 \*\*[\d,]+건\*\*\(실행 합계\)",
    )
    .expect("valid regex");
    let ko_sum_rep = format!(
        "통합 코퍼스 **{}건**에서 유효 인용 **{}건**과 Lean 선언 **{}건**(실행 합계)",
        fmt_comma(law.laws + ord.laws),
        fmt_comma(law.refs_ok + ord.refs_ok),
        fmt_comma(law.audit_declarations + ord.audit_declarations),
    );
    text = ko_sum_rx.replace(&text, NoExpand(&ko_sum_rep)).into_owned();

    fs::write(readme_path, text).map_err(|e| format!("README.en.md 쓰기 실패: {e}"))?;
    Ok(true)
}

fn github_slug(heading: &str) -> String {
    let mut out = String::new();
    for ch in heading.trim().chars() {
        if ch.is_whitespace() {
            out.push('-');
        } else if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

pub fn check_repo(root: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    let code_rx = Regex::new(r"(?s)```.*?```").expect("valid code regex");
    let heading_rx = Regex::new(r"(?m)^#{1,6}\s+(.+)$").expect("valid heading regex");
    let link_rx = Regex::new(r#"\]\(([^)\s]+)(?:\s+(?:"[^"]*"|'[^']*'))?\)"#)
        .expect("valid link regex");
    let warn_adj_rx = Regex::new(r"<!-- AUTO_CORPUS_REPORT_END -->\s*> \[!WARNING\]\n")
        .expect("valid warning regex");
    let snap_rx =
        Regex::new(r"입력 스냅샷:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*").expect("valid snap regex");
    let re_rx = Regex::new(r"코퍼스 재분석 완료:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*")
        .expect("valid reanalyzed regex");
    let block_rx =
        Regex::new(r"(?s)<!-- AUTO_CORPUS_REPORT_START -->(.*?)<!-- AUTO_CORPUS_REPORT_END -->")
            .expect("valid block regex");

    for name in ["README.md", "README.en.md"] {
        let p = root.join(name);
        let Ok(txt) = fs::read_to_string(&p) else {
            errs.push(format!("{name}: 파일을 읽을 수 없음"));
            continue;
        };
        for marker in [
            "<!-- AUTO_KPI_START -->",
            "<!-- AUTO_KPI_END -->",
            "<!-- AUTO_BUILD_DATE -->",
            "<!-- /AUTO_BUILD_DATE -->",
            "<!-- AUTO_CORPUS_REPORT_START -->",
            "<!-- AUTO_CORPUS_REPORT_END -->",
        ] {
            if !txt.contains(marker) {
                errs.push(format!("{name}: {marker} 표지가 없음"));
            }
        }
        if name == "README.md" {
            if let Some(cap) = block_rx.captures(&txt) {
                let block = &cap[1];
                if !snap_rx.is_match(block) {
                    errs.push("README.md: AUTO_CORPUS_REPORT 안에 입력 스냅샷 날짜가 없음".into());
                }
                if !re_rx.is_match(block) {
                    errs.push("README.md: AUTO_CORPUS_REPORT 안에 코퍼스 재분석 날짜가 없음".into());
                }
                let first_header = block.lines().find(|l| l.trim_start().starts_with('|')).unwrap_or("");
                for col in ["법령", "유효 인용", "원문 왕복", "IR 파싱", "Lean 감사"] {
                    if !first_header.contains(col) {
                        errs.push(format!("README.md: AUTO_CORPUS_REPORT 표 머리에 '{col}' 열이 없음"));
                    }
                }
            }
            if !warn_adj_rx.is_match(&txt) {
                errs.push("README.md: AUTO_CORPUS_REPORT_END 바로 뒤에 > [!WARNING] 상자가 없음".into());
            }
            if let Some(pos) = txt.find("### 최근 전체 빌드 결과") {
                if !txt[pos..].contains("\n---\n") {
                    errs.push("README.md: '### 최근 전체 빌드 결과' 뒤에 '\\n---\\n' 구분선이 없음".into());
                }
            } else {
                errs.push("README.md: '### 최근 전체 빌드 결과' 절이 없음".into());
            }
            let needle = "\n### 한계\n";
            if let Some(pos) = txt.find(needle) {
                if !txt[pos + needle.len()..].contains("\n### ") {
                    errs.push("README.md: '### 한계' 뒤에 다음 '#' 제목이 없음".into());
                }
            } else {
                errs.push("README.md: '### 한계' 절이 없음".into());
            }
        } else {
            for marker in ["<!-- AUTO_BUILD_REPORT_START -->", "<!-- AUTO_BUILD_REPORT_END -->"] {
                if !txt.contains(marker) {
                    errs.push(format!("README.en.md: {marker} 표지가 없음"));
                }
            }
        }

        if txt.contains("for-the-badge") {
            errs.push(format!("{name}: for-the-badge 장식 배지가 포함되어 있음"));
        }
        for bad in ["부당하다", "허점", "입법 의도"] {
            if txt.contains(bad) {
                errs.push(format!("{name}: 가치 판단어 '{bad}' 포함"));
            }
        }

        let no_code = code_rx.replace_all(&txt, "");
        let mut slugs = Vec::new();
        for cap in heading_rx.captures_iter(&no_code) {
            let h = &cap[1];
            if h.chars()
                .any(|c| ('\u{1F300}'..='\u{1FAFF}').contains(&c) || ('\u{2600}'..='\u{27BF}').contains(&c))
            {
                errs.push(format!("{name}: 제목에 이모지 포함: {h}"));
            }
            slugs.push(github_slug(h));
        }

        for cap in link_rx.captures_iter(&no_code) {
            let target = &cap[1];
            if target.starts_with("http://")
                || target.starts_with("https://")
                || target.starts_with("mailto:")
            {
                continue;
            }
            if let Some(anchor) = target.strip_prefix('#') {
                if !slugs.iter().any(|s| s == anchor) {
                    errs.push(format!("{name}: 깨진 내부 앵커 #{anchor}"));
                }
            } else {
                let rel = target.split('#').next().unwrap_or(target);
                if !root.join(rel).exists() {
                    errs.push(format!("{name}: 없는 상대 경로 링크 {rel}"));
                }
            }
        }

        let hits = crate::sensitive_guard::check_text(&txt);
        for h in hits {
            errs.push(format!("{name}: 민감 정보 탐지: {h}"));
        }
    }
    errs
}

pub fn run(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        eprintln!("usage: klaw-tools readme-sync <corpus|build|check> [options]");
        return 2;
    };
    let rest = &args[1..];
    match sub {
        "build" => run_build(rest),
        "corpus" => run_corpus(rest),
        "check" => run_check(rest),
        "-h" | "--help" => {
            eprintln!("usage: klaw-tools readme-sync <corpus|build|check> [options]");
            0
        }
        other => {
            eprintln!("알 수 없는 readme-sync 하위 명령: {other}");
            2
        }
    }
}

fn run_check(args: &[String]) -> i32 {
    let mut root = PathBuf::from(".");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                root = PathBuf::from(&args[i]);
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let errs = check_repo(&root);
    if errs.is_empty() {
        println!("README CHECK OK");
        0
    } else {
        for e in &errs {
            eprintln!("FAIL: {e}");
        }
        1
    }
}

fn run_build(args: &[String]) -> i32 {
    let mut log_path: Option<PathBuf> = None;
    let mut elapsed: f64 = 0.0;
    let mut date_override: Option<String> = None;
    let mut readme = PathBuf::from("README.md");
    let mut readme_en: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--log" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                log_path = Some(PathBuf::from(&args[i]));
            }
            "--elapsed" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                let Ok(v) = args[i].parse::<f64>() else {
                    eprintln!("잘못된 --elapsed 값: {}", args[i]);
                    return 2;
                };
                elapsed = v;
            }
            "--date" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                date_override = Some(args[i].clone());
            }
            "--readme" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                readme = PathBuf::from(&args[i]);
            }
            "--readme-en" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                readme_en = Some(PathBuf::from(&args[i]));
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let Some(log) = log_path else {
        eprintln!("--log 인자가 필요합니다");
        return 2;
    };
    let ko_ok = match update_readme_ko_build(&readme, &log, elapsed, date_override.as_deref()) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if let Some(en_path) = readme_en {
        if !en_path.is_file() {
            eprintln!("--readme-en 파일이 없습니다: {}", en_path.display());
            return 1;
        }
        if let Err(e) = update_readme_en_build(&en_path, &log, elapsed, date_override.as_deref()) {
            eprintln!("{e}");
            return 1;
        }
    }
    if ko_ok { 0 } else { 1 }
}

fn run_corpus(args: &[String]) -> i32 {
    let mut snapshot: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut readme = PathBuf::from("README.md");
    let mut readme_en: Option<PathBuf> = None;
    let mut completed_date: Option<String> = None;
    let mut build_log: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--snapshot" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                snapshot = Some(PathBuf::from(&args[i]));
            }
            "--out" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                out = Some(PathBuf::from(&args[i]));
            }
            "--readme" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                readme = PathBuf::from(&args[i]);
            }
            "--readme-en" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                readme_en = Some(PathBuf::from(&args[i]));
            }
            "--completed-date" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                completed_date = Some(args[i].clone());
            }
            "--build-log" => {
                i += 1;
                if i >= args.len() {
                    return 2;
                }
                build_log = Some(PathBuf::from(&args[i]));
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let (Some(snap), Some(out_dir)) = (snapshot, out) else {
        eprintln!("--snapshot 과 --out 인자가 필요합니다");
        return 2;
    };
    let ko_ok = match update_readme_ko_corpus(
        &readme,
        &snap,
        &out_dir,
        completed_date.as_deref(),
        build_log.as_deref(),
    ) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if !ko_ok {
        return 1;
    }
    if let Some(en_path) = readme_en {
        if !en_path.is_file() {
            eprintln!("--readme-en 파일이 없습니다: {}", en_path.display());
            return 1;
        }
        if let Err(e) = update_readme_en_corpus(
            &en_path,
            &snap,
            &out_dir,
            completed_date.as_deref(),
            build_log.as_deref(),
        ) {
            eprintln!("{e}");
            return 1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("klaw-readme-sync-{tag}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_synthetic_corpus(root: &Path) -> PathBuf {
        let out = root.join("build");
        for name in ["law", "law_admrul", "ordin"] {
            let dir = out.join(name);
            fs::create_dir_all(&dir).unwrap();
            let laws = if name == "law_admrul" { 15 } else { 5 };
            fs::write(
                dir.join("summary.json"),
                format!(
                    "{{\"laws\":{laws},\"refs\":12,\"refs_ok\":10,\"roundtrip_checked\":20,\"roundtrip_ok\":19,\"faults\":{{\"A/danglingArticle\":2,\"M/delegationUnreceived\":1}}}}"
                ),
            )
            .unwrap();
            fs::write(
                dir.join("coverage.json"),
                r#"{"units":100,"parsed":90}"#,
            )
            .unwrap();
            if name == "law_admrul" {
                fs::write(
                    dir.join("lake.log"),
                    "info: axiom audit ok: 12 declarations\n",
                )
                .unwrap();
            }
            for f in [
                "conflicts.jsonl",
                "resolved.jsonl",
                "quantity_conflicts.jsonl",
                "definition_conflicts.jsonl",
                "typing.jsonl",
            ] {
                let cnt = if f == "resolved.jsonl" {
                    if name == "law" { 4 } else if name == "law_admrul" { 2 } else { 1 }
                } else {
                    1
                };
                let body = "{\"why\":\"묵시적 특별규정\"}\n".repeat(cnt);
                fs::write(dir.join(f), body).unwrap();
            }
        }
        let mut cats = Map::new();
        for code in ["law", "admrul", "ordin", "detc", "decc", "expc", "licbyl", "prec", "trty"] {
            let body_files = if code == "licbyl" { 0 } else { 1 };
            let list_files = if code == "licbyl" { 1 } else { 0 };
            let missing = if code == "licbyl" { Value::Null } else { Value::from(0) };
            let mode = if code == "licbyl" { "list-only" } else { "body" };
            cats.insert(
                code.to_string(),
                serde_json::json!({
                    "catalog_records": 1,
                    "body_missing_records": missing,
                    "mode": mode,
                    "body": {"files": body_files, "xml_valid": body_files, "xml_invalid": 0, "text_characters": 10},
                    "list": {"files": list_files, "xml_valid": list_files, "xml_invalid": 0, "text_characters": 0},
                }),
            );
        }
        fs::write(
            out.join("source_audit.json"),
            serde_json::json!({
                "semantic_scope": ["law+admrul", "ordin", "detc"],
                "categories": cats,
            })
            .to_string(),
        )
        .unwrap();
        out
    }

    #[test]
    fn ko_corpus_updates_kpi_tables_and_preserves_warning_and_build_date() {
        let root = temp_dir("ko-corpus");
        let out = make_synthetic_corpus(&root);
        let readme = root.join("README.md");
        fs::write(
            &readme,
            "[![Axioms Audited](https://img.shields.io/badge/Axioms_Audited-1-blueviolet.svg)](lean/KLawC/Audit.lean)\n\
             Across **1** statutes, administrative rules, and local ordinances, it verified **1** cross-references and audited **1** Lean 4 declarations.\n\
             <!-- AUTO_KPI_START -->\nold kpi\n<!-- AUTO_KPI_END -->\n\
             > 전체 코드 검증(`scripts/check.sh`) 실행일: **<!-- AUTO_BUILD_DATE -->2020-01-01<!-- /AUTO_BUILD_DATE -->**\n\
             | 검증 대상 코퍼스 | 규모 | 원문 왕복·인용·IR | 구조·충돌 지표 | Lean 4 커널 검증 결과 |\n\
             |---|---|---|---|---|\n\
             | **법령·행정규칙 통합 (`law` + `admrul`)** | old |\n\
             | **자치법규 전체 (`ordin`)** | old |\n\
             <details>\n<summary><b>전체 코퍼스의 논리·배타 조건 해소 세부 내역 (0건)</b></summary>\nold\n</details>\n\
             <!-- AUTO_CORPUS_REPORT_START -->\nold\n<!-- AUTO_CORPUS_REPORT_END -->\n\
             > [!WARNING]\n> keep warning\n",
        )
        .unwrap();

        assert!(update_readme_ko_corpus(
            &readme,
            Path::new("/data/snap/2026-12-09"),
            &out,
            Some("2026-12-12"),
            None,
        )
        .unwrap());
        // Idempotent second run
        assert!(update_readme_ko_corpus(
            &readme,
            Path::new("/data/snap/2026-12-09"),
            &out,
            Some("2026-12-12"),
            None,
        )
        .unwrap());

        let got = fs::read_to_string(&readme).unwrap();
        assert!(got.contains("<h3>20건</h3>"));
        assert!(got.contains("<h3>20건</h3>"));
        assert!(got.contains("<h3>180문장</h3>"));
        assert!(got.contains("<h3>12선언</h3>"));
        assert!(got.contains("Across **20** statutes, administrative rules, and local ordinances, it verified **20** cross-references and audited **12** Lean 4 declarations"));
        assert!(got.contains("<!-- AUTO_BUILD_DATE -->2020-01-01<!-- /AUTO_BUILD_DATE -->"));
        assert!(got.contains("| **법령·행정규칙 통합 (`law` + `admrul`)** | **15건** |"));
        assert!(got.contains("| **자치법규 전체 (`ordin`)** | **5건** |"));
        assert!(got.contains("전체 코퍼스의 논리·배타 조건 해소 세부 내역 (2건)"));
        assert!(got.contains("Axioms_Audited-12-blueviolet.svg"));
        assert!(got.contains("> [!WARNING]\n> keep warning"));
        assert!(got.contains("입력 스냅샷: **2026-12-09** · 코퍼스 재분석 완료: **2026-12-12**"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ko_build_updates_date_and_section_preserving_kpi_and_after_divider() {
        let root = temp_dir("ko-build");
        let readme = root.join("README.md");
        fs::write(
            &readme,
            "<!-- AUTO_KPI_START -->\nkeep kpi\n<!-- AUTO_KPI_END -->\n\
             > 전체 코드 검증: <!-- AUTO_BUILD_DATE -->2020-01-01<!-- /AUTO_BUILD_DATE -->\n\n\
             ### 최근 전체 빌드 결과\n\nold\n\n---\n\n## 자주 묻는 질문\n",
        )
        .unwrap();
        let log = root.join("check.log");
        fs::write(
            &log,
            "PASS: a (1s)\nPASS: b (1s)\nDONE: 1. 빌드 (12s)\n총 실행 시간: 20s\ninfo: axiom audit ok: 837 declarations\nlean warnings: 3\nCHECK OK\n",
        )
        .unwrap();
        assert!(update_readme_ko_build(&readme, &log, 20.0, Some("2026-12-14")).unwrap());
        let got = fs::read_to_string(&readme).unwrap();
        assert!(got.contains("<!-- AUTO_BUILD_DATE -->2026-12-14<!-- /AUTO_BUILD_DATE -->"));
        assert!(got.contains("837개 선언 통과"));
        assert!(got.contains("성공한 `PASS:` 항목 2개"));
        assert!(got.contains("keep kpi"));
        assert!(got.contains("## 자주 묻는 질문"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn en_corpus_and_build_updates_all_markers_idempotently() {
        let root = temp_dir("en-all");
        let out = make_synthetic_corpus(&root);
        let readme_en = root.join("README.en.md");
        fs::write(
            &readme_en,
            "[![Axioms Audited](https://img.shields.io/badge/Axioms_Audited-1-blueviolet.svg)](lean/KLawC/Audit.lean)\n\
             통합 코퍼스 **1건**에서 유효 인용 **1건**과 Lean 선언 **1건**(실행 합계) 검증.\n\
             <!-- AUTO_KPI_START -->\nold\n<!-- AUTO_KPI_END -->\n\
             > Full code verification: <!-- AUTO_BUILD_DATE -->2020-01-01<!-- /AUTO_BUILD_DATE -->\n\
             | **Statutes &amp; Administrative Rules (`law` + `admrul`)** | old |\n\
             | **Local Ordinances (`ordin`)** | old |\n\
             <details>\n<summary><b>Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules (0 resolved pairs)</b></summary>\nold\n</details>\n\
             <!-- AUTO_CORPUS_REPORT_START -->\nold\n<!-- AUTO_CORPUS_REPORT_END -->\n\
             <!-- AUTO_BUILD_REPORT_START -->\nold\n<!-- AUTO_BUILD_REPORT_END -->\n",
        )
        .unwrap();
        let log = root.join("check.log");
        fs::write(
            &log,
            "PASS: a\nPASS: b\n총 실행 시간: 140s\ninfo: axiom audit ok: 837 declarations\nlean warnings: 3\nCHECK OK\n",
        )
        .unwrap();

        assert!(update_readme_en_corpus(
            &readme_en,
            Path::new("/data/snap/2026-12-09"),
            &out,
            Some("2026-12-12"),
            None,
        )
        .unwrap());
        assert!(update_readme_en_build(&readme_en, &log, 140.0, Some("2026-12-14")).unwrap());

        let got = fs::read_to_string(&readme_en).unwrap();
        assert!(got.contains("<h3>20</h3>"));
        assert!(got.contains("통합 코퍼스 **20건**에서 유효 인용 **20건**과 Lean 선언 **12건**(실행 합계)"));
        assert!(got.contains("| **Statutes &amp; Administrative Rules (`law` + `admrul`)** | **15** |"));
        assert!(got.contains("| **Local Ordinances (`ordin`)** | **5** |"));
        assert!(got.contains("Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules (2 resolved pairs)"));
        assert!(got.contains("Axioms_Audited-12-blueviolet.svg"));
        assert!(got.contains("<!-- AUTO_BUILD_DATE -->2026-12-14<!-- /AUTO_BUILD_DATE -->"));
        assert!(got.contains("837 declarations passed (3 Lean warnings)"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sharded_metrics_aggregate_and_fail_on_incomplete_shard() {
        let root = temp_dir("shards");
        let law = root.join("law_admrul");
        for (name, refs) in [("p00", 10), ("p01", 10)] {
            let s = law.join(name);
            fs::create_dir_all(&s).unwrap();
            fs::write(
                s.join("summary.json"),
                format!("{{\"laws\":9,\"refs\":{refs},\"refs_ok\":8,\"roundtrip_checked\":7,\"roundtrip_ok\":6,\"faults\":{{\"A/danglingArticle\":2}}}}"),
            )
            .unwrap();
            fs::write(s.join("coverage.json"), r#"{"units":5,"parsed":4}"#).unwrap();
            fs::write(s.join("lake.log"), "info: axiom audit ok: 12 declarations\n").unwrap();
        }
        let m = load_corpus_metrics(&root, "law").unwrap();
        assert_eq!(m.laws, 9);
        assert_eq!(m.refs, 20);
        assert_eq!(m.structural_faults, 4);
        assert_eq!(m.audit_declarations, 24);
        // 최상위 병합 summary.json 이 존재하면 비가산 필드(laws 등)를 병합본으로 보정하면서 샤드의 conflicts·audit 은 유지한다.
        fs::write(law.join("summary.json"), r#"{"laws":18,"refs":20,"roundtrip_checked":14,"roundtrip_ok":12,"shards":["p00","p01"]}"#).unwrap();
        fs::create_dir_all(law.join("p00/lean")).unwrap();
        fs::remove_file(law.join("p00/lake.log")).unwrap();
        fs::write(
            law.join("p00/lean/audit.log"),
            "info: KLawC/Refs/R0.lean:1:0: axiom audit ok: 5 declarations\ninfo: KLawC/Refs/R1.lean:1:0: axiom audit ok: 7 declarations\n",
        )
        .unwrap();
        fs::write(law.join("p00/conflicts.jsonl"), "{}\n").unwrap();
        fs::write(law.join("p01/conflicts.jsonl"), "{}\n{}\n").unwrap();
        let m2 = load_corpus_metrics(&root, "law").unwrap();
        assert_eq!(m2.laws, 18);
        assert_eq!(m2.roundtrip_checked, 14);
        assert_eq!(m2.roundtrip_ok, 12);
        assert_eq!(m2.conflicts, 3);
        assert_eq!(m2.audit_declarations, 24);
        fs::create_dir_all(law.join("p02")).unwrap();
        assert!(load_corpus_metrics(&root, "law").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn real_repo_readmes_pass_check_and_survive_roundtrip_sync() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let errs = check_repo(&repo);
        assert!(errs.is_empty(), "check_repo errors: {errs:?}");

        let tmp = temp_dir("real-roundtrip");
        let out = make_synthetic_corpus(&tmp);
        let ko_copy = tmp.join("README.md");
        let en_copy = tmp.join("README.en.md");
        fs::copy(repo.join("README.md"), &ko_copy).unwrap();
        fs::copy(repo.join("README.en.md"), &en_copy).unwrap();

        let log = tmp.join("check.log");
        fs::write(
            &log,
            "PASS: a\nDONE: 1. 빌드 (5s)\n총 실행 시간: 10s\ninfo: axiom audit ok: 837 declarations\nlean warnings: 0\nCHECK OK\n",
        )
        .unwrap();

        assert!(update_readme_ko_corpus(
            &ko_copy,
            Path::new("/data/snap/2026-12-14"),
            &out,
            Some("2026-12-14"),
            None,
        )
        .unwrap());
        assert!(update_readme_ko_build(&ko_copy, &log, 10.0, Some("2026-12-14")).unwrap());
        assert!(update_readme_en_corpus(
            &en_copy,
            Path::new("/data/snap/2026-12-14"),
            &out,
            Some("2026-12-14"),
            None,
        )
        .unwrap());
        assert!(update_readme_en_build(&en_copy, &log, 10.0, Some("2026-12-14")).unwrap());

        let ko_after = fs::read_to_string(&ko_copy).unwrap();
        assert!(ko_after.contains("입력 스냅샷: **2026-12-14**"));
        assert!(ko_after.contains("<h3>20건</h3>"));
        assert!(ko_after.contains("<!-- AUTO_BUILD_DATE -->2026-12-14<!-- /AUTO_BUILD_DATE -->"));
        assert!(ko_after.contains("837개 선언 통과"));
        assert!(ko_after.contains("<!-- AUTO_CORPUS_REPORT_END -->\n\n> [!WARNING]"));
        assert!(ko_after.contains("\n### 한계\n"));

        let en_after = fs::read_to_string(&en_copy).unwrap();
        assert!(en_after.contains("<h3>20</h3>"));
        assert!(en_after.contains("<!-- AUTO_BUILD_DATE -->2026-12-14<!-- /AUTO_BUILD_DATE -->"));
        assert!(en_after.contains("837 declarations passed (0 Lean warnings)"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn missing_readme_en_fails_and_check_catches_titled_links_and_symbol_emoji() {
        let tmp = temp_dir("659");
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ko = tmp.join("README.md");
        let en = tmp.join("README.en.md");
        fs::copy(repo.join("README.md"), &ko).unwrap();
        fs::copy(repo.join("README.en.md"), &en).unwrap();
        let log = tmp.join("check.log");
        fs::write(&log, "PASS: a\n총 실행 시간: 1s\ninfo: axiom audit ok: 1 declarations\nCHECK OK\n").unwrap();
        let out = make_synthetic_corpus(&tmp);
        let missing_en = tmp.join("DOES_NOT_EXIST.en.md");

        // 존재하지 않는 --readme-en 경로는 침묵 무시 대신 실패(exit 1)해야 한다.
        assert_eq!(
            run(&[
                "build".into(),
                "--log".into(),
                log.to_string_lossy().into_owned(),
                "--readme".into(),
                ko.to_string_lossy().into_owned(),
                "--readme-en".into(),
                missing_en.to_string_lossy().into_owned(),
            ]),
            1
        );
        assert_eq!(
            run(&[
                "corpus".into(),
                "--snapshot".into(),
                tmp.join("2026-12-14").to_string_lossy().into_owned(),
                "--out".into(),
                out.to_string_lossy().into_owned(),
                "--readme".into(),
                ko.to_string_lossy().into_owned(),
                "--readme-en".into(),
                missing_en.to_string_lossy().into_owned(),
            ]),
            1
        );

        // 제목이 붙은 깨진 상대 링크·내부 앵커 및 기호 이모지 제목을 탐지해야 한다.
        let mut ko_bad = fs::read_to_string(&ko).unwrap();
        ko_bad.push_str(
            "\n## ⚠️ 주의\n\n[없는문서](docs/no_such_file.md \"설명\") [없는앵커](#no-such-anchor '설명')\n",
        );
        fs::write(&ko, ko_bad).unwrap();
        let errs = check_repo(&tmp);
        assert!(errs.iter().any(|e| e.contains("제목에 이모지 포함")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("없는 상대 경로 링크 docs/no_such_file.md")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("깨진 내부 앵커 #no-such-anchor")), "{errs:?}");

        let _ = fs::remove_dir_all(&tmp);
    }
}

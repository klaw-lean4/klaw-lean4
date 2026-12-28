//! README.md · README.en.md 자동 통계·빌드 보고 동기화 (`scripts/auto_build.py` Rust 포팅, #366).

use regex::{NoExpand, Regex};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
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

/// epoch 초의 한국 시각 날짜(YYYY-MM-DD). UTC+9 를 더한 뒤 UTC 달력 날짜로 읽는다.
fn kst_date_from_epoch(secs: u64) -> String {
    let days = (secs.saturating_add(9 * 3600) / 86_400) as i64;
    // Howard Hinnant civil-from-days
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

/// 오늘 날짜(한국 시각). 시스템 시간대나 `date` 명령에 따라 KST 자정~오전 9시에
/// 완료일이 하루 전(UTC 날짜)으로 기록되지 않게 한다(#929).
fn kst_today_from(t: SystemTime) -> Result<String, String> {
    // epoch 이전 시계를 1970-01-01 로 침묵 대체하지 않는다(INV-03·INV-06).
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "시스템 시계가 epoch 이전이라 오늘 날짜를 정할 수 없음".to_string())?
        .as_secs();
    Ok(kst_date_from_epoch(secs))
}

fn default_today() -> Result<String, String> {
    kst_today_from(SystemTime::now())
}

fn file_label(path: &Path) -> String {
    path.display().to_string()
}

/// JSON 객체를 읽는다. 없는 파일은 `None`, 깨진 파일은 오류다(침묵 0 금지).
fn read_json_obj(path: &Path) -> Result<Option<Map<String, Value>>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{} 읽기 실패: {e}", file_label(path)))?;
    let val: Value =
        serde_json::from_str(&text).map_err(|e| format!("{} JSON 파싱 실패: {e}", file_label(path)))?;
    match val {
        Value::Object(m) => Ok(Some(m)),
        _ => Err(format!("{} 가 JSON 객체가 아님", file_label(path))),
    }
}

/// JSONL 을 읽어 0이 아닌 줄을 돌려준다. 깨진 줄은 오류로 끝내고, 같은 내용의 줄은 한 번만 센다.
fn read_jsonl_rows(path: &Path) -> Result<Vec<String>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{} 읽기 실패: {e}", file_label(path)))?;
    let mut rows = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|e| format!("{} {}행이 JSON 이 아님: {e}", file_label(path), idx + 1))?;
        let canonical = serde_json::to_string(&value).unwrap_or_else(|_| trimmed.to_string());
        if seen.insert(canonical) {
            rows.push(trimmed.to_string());
        }
    }
    Ok(rows)
}

fn count_jsonl(path: &Path) -> Result<u64, String> {
    Ok(read_jsonl_rows(path)?.len() as u64)
}

const AUDIT_LOG_CANDIDATES: &[&str] = &[
    "lake.log",
    "lean/lake.log",
    "lean/audit.log",
    "audit.log",
    "lean/.lake/check.log",
];

fn audit_declarations_in(text: &str) -> Option<u64> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| {
        Regex::new(r"(?:(\S+\.lean):\d+:\d+:\s*)?axiom audit ok:\s*(\d+)\s*declarations")
            .expect("valid audit regex")
    });
    let mut by_file: BTreeMap<String, u64> = BTreeMap::new();
    let mut fallback: Option<u64> = None;
    for cap in rx.captures_iter(text) {
        if let Ok(n) = cap[2].parse::<u64>() {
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
    fallback
}

/// 감사 선언 수는 후보 로그 가운데 "감사 줄이 있는 가장 최근 파일"에서 읽는다.
/// 같은 파일이 다른 경로 표기로 두 번 나오면 한 번만 센다.
fn audit_count(dir: &Path) -> Result<u64, String> {
    let mut best: Option<(SystemTime, u64)> = None;
    let mut seen = std::collections::BTreeSet::new();
    for rel in AUDIT_LOG_CANDIDATES {
        let path = dir.join(rel);
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canonical) {
            continue;
        }
        let text =
            fs::read_to_string(&path).map_err(|e| format!("{} 읽기 실패: {e}", file_label(&path)))?;
        let Some(n) = audit_declarations_in(&text) else {
            continue;
        };
        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
        if best.is_none_or(|(t, _)| mtime >= t) {
            best = Some((mtime, n));
        }
    }
    Ok(best.map(|(_, n)| n).unwrap_or(0))
}

fn val_u64(obj: &Map<String, Value>, key: &str, path: &Path) -> Result<u64, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(0),
        Some(v) => v.as_u64().ok_or_else(|| {
            format!(
                "{}: '{key}' 값이 0 이상의 정수가 아님: {v}",
                file_label(path)
            )
        }),
    }
}

fn metric_dir(out: &Path, name: &str) -> PathBuf {
    let mut dir = out.join(name);
    if name == "law" && (out.join("law_admrul").is_dir() || !dir.is_dir()) {
        dir = out.join("law_admrul");
    }
    dir
}

/// 샤드 이름은 `p` + 숫자다. 실제 샤드 수는 수백을 넘지 않으므로 `p2026` 같은 네 자리
/// 백업 디렉터리는 샤드로 보지 않는다.
fn shard_number(name: &str) -> Option<u64> {
    let rest = name.strip_prefix('p')?;
    if rest.is_empty() || rest.len() > 3 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

/// 샤드 디렉터리를 번호 순서로 돌려준다. 번호가 0부터 이어지지 않으면 합산이 불완전하므로 오류다.
/// 상위 디렉터리를 가리키는 심볼릭 링크는 따라가지 않는다(재귀가 끝나지 않는다).
fn shard_dirs(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut found: Vec<(u64, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{} 읽기 실패: {e}", file_label(dir)))?;
        let ft = entry
            .file_type()
            .map_err(|e| format!("{} 읽기 실패: {e}", file_label(dir)))?;
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(n) = shard_number(&name) {
            found.push((n, entry.path()));
        }
    }
    found.sort_by_key(|(n, _)| *n);
    // 번호는 숫자 순서로 읽고, 가장 작은 번호부터 하나씩 이어져야 한다(빠지면 합산이 불완전하다).
    if let Some(&(base, _)) = found.first() {
        for (idx, (n, path)) in found.iter().enumerate() {
            let expect = base + idx as u64;
            if *n != expect {
                return Err(format!(
                    "샤드 번호가 {base}부터 이어지지 않음: {} ({expect}번 기대)",
                    file_label(path)
                ));
            }
        }
    }
    Ok(found.into_iter().map(|(_, path)| path).collect())
}

fn target_laws_from_summary(summary: &Map<String, Value>, summary_path: &Path) -> Result<u64, String> {
    let raw = val_u64(summary, "laws", summary_path)?;
    match summary.get("context_laws") {
        Some(Value::Null) | None => {}
        Some(v) => {
            let ctx = v.as_u64().ok_or_else(|| {
                format!(
                    "{}: 'context_laws' 가 0 이상의 정수가 아님: {v}",
                    file_label(summary_path)
                )
            })?;
            if ctx > raw {
                return Err(format!(
                    "{}: context_laws({ctx})가 laws({raw})보다 큼",
                    file_label(summary_path)
                ));
            }
            return Ok(raw - ctx);
        }
    }
    match summary.get("law_articles") {
        Some(Value::Null) | None => {}
        Some(v) => {
            let la = v.as_object().ok_or_else(|| {
                format!(
                    "{}: 'law_articles' 가 JSON 객체가 아님",
                    file_label(summary_path)
                )
            })?;
            let la_len = la.len() as u64;
            if la_len == 0 && raw > 0 {
                return Err(format!(
                    "{}: law_articles가 비어 있는데 laws({raw})가 0보다 큼",
                    file_label(summary_path)
                ));
            }
            if la_len > raw {
                return Err(format!(
                    "{}: law_articles 개수({la_len})가 laws({raw})보다 큼",
                    file_label(summary_path)
                ));
            }
            return Ok(la_len);
        }
    }
    Ok(raw)
}

pub fn load_corpus_metrics(out: &Path, name: &str) -> Result<Option<CorpusMetrics>, String> {
    load_metrics_in(&metric_dir(out, name), 0)
}

fn load_metrics_in(dir: &Path, depth: usize) -> Result<Option<CorpusMetrics>, String> {
    if depth > 2 {
        return Err(format!("샤드 디렉터리가 너무 깊음: {}", file_label(dir)));
    }
    let summary_path = dir.join("summary.json");
    let summary = read_json_obj(&summary_path)?;
    let coverage = read_json_obj(&dir.join("coverage.json"))?;
    // 병합된 최상위 summary.json 이 있더라도 p00.. 샤드가 있으면 샤드별 conflicts.jsonl·lake.log 를 합산한다.
    let shards = shard_dirs(dir)?;
    if !shards.is_empty() {
        let mut rows = Vec::with_capacity(shards.len());
        for shard in &shards {
            match load_metrics_in(shard, depth + 1)? {
                Some(m) => rows.push(m),
                None => {
                    return Err(format!("샤드 {} 에 summary.json 이 없음", file_label(shard)));
                }
            }
        }
        let mut combined = CorpusMetrics::default();
        for r in &rows {
            // 샤드는 법령을 나눠 맡으므로 법령 수도 합한다.
            combined.laws += r.laws;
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
            if merged_s.contains_key("laws") {
                combined.laws = target_laws_from_summary(merged_s, &summary_path)?;
            }
            if let Some(v) = merged_s.get("roundtrip_checked").and_then(Value::as_u64) {
                combined.roundtrip_checked = v;
            }
            if let Some(v) = merged_s.get("roundtrip_ok").and_then(Value::as_u64) {
                combined.roundtrip_ok = v;
            }
        }
        if combined.audit_declarations == 0 {
            combined.audit_declarations = audit_count(dir)?;
        }
        return Ok(Some(combined));
    }
    let Some(summary) = summary else {
        return Ok(None);
    };
    let coverage = coverage.ok_or_else(|| {
        format!(
            "{} 에 coverage.json 이 없음",
            file_label(&dir.join("coverage.json"))
        )
    })?;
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

    Ok(Some(CorpusMetrics {
        laws: target_laws_from_summary(&summary, &summary_path)?,
        refs: val_u64(&summary, "refs", &summary_path)?,
        refs_ok: val_u64(&summary, "refs_ok", &summary_path)?,
        roundtrip_checked: val_u64(&summary, "roundtrip_checked", &summary_path)?,
        roundtrip_ok: val_u64(&summary, "roundtrip_ok", &summary_path)?,
        structural_faults,
        delegation_candidates,
        units: val_u64(&coverage, "units", &dir.join("coverage.json"))?,
        parsed: val_u64(&coverage, "parsed", &dir.join("coverage.json"))?,
        conflicts: count_jsonl(&dir.join("conflicts.jsonl"))?,
        resolved: count_jsonl(&dir.join("resolved.jsonl"))?,
        quantity_conflicts: count_jsonl(&dir.join("quantity_conflicts.jsonl"))?,
        definition_conflicts: count_jsonl(&dir.join("definition_conflicts.jsonl"))?,
        farkas_conflicts: count_jsonl(&dir.join("farkas_conflicts.jsonl"))?,
        typing_candidates: count_jsonl(&dir.join("typing.jsonl"))?,
        audit_declarations: audit_count(dir)?,
    }))
}

/// 표에 넣기 전에 분모보다 큰 분자를 걸러 낸다(120.00% 같은 값이 새지 않게).
fn check_metrics(label: &str, m: &CorpusMetrics) -> Result<(), String> {
    for (what, num, den) in [
        ("유효 인용", m.refs_ok, m.refs),
        ("원문 왕복", m.roundtrip_ok, m.roundtrip_checked),
        ("IR 파싱", m.parsed, m.units),
    ] {
        if num > den {
            return Err(format!(
                "{label}: {what} {num} 이 전체 {den} 보다 큼(지표가 서로 맞지 않음)"
            ));
        }
    }
    // 충돌 후보(conflicts)와 해소 쌍(resolved)은 부분집합이 아니라 상호 배타적
    // 분할이고, 수치·정의·farkas 충돌은 독립 검사기 산출물이라 conflicts == 0
    // 이면서 이들이 양수인 상태는 정상이다(#1119 BLK-1). 모순 판정은 실제 상위
    // 모집단인 법령 0건 기준으로만 한다: 법령이 없는데 파생 지표가 양수면 모순이다.
    if m.laws == 0
        && (m.units > 0
            || m.refs > 0
            || m.roundtrip_checked > 0
            || m.structural_faults > 0
            || m.delegation_candidates > 0
            || m.typing_candidates > 0
            || m.conflicts > 0
            || m.resolved > 0
            || m.quantity_conflicts > 0
            || m.definition_conflicts > 0
            || m.farkas_conflicts > 0)
    {
        return Err(format!(
            "{}: 법령 0건인데 단위 {}·인용 {}·왕복 {}·구조 결함 {}·위임 후보 {}·타입 후보 {}·충돌 후보 {}·해소 쌍 {}·수치 {}·정의 {}·farkas {} 충돌이 있음(지표가 서로 맞지 않음)",
            label,
            m.units,
            m.refs,
            m.roundtrip_checked,
            m.structural_faults,
            m.delegation_candidates,
            m.typing_candidates,
            m.conflicts,
            m.resolved,
            m.quantity_conflicts,
            m.definition_conflicts,
            m.farkas_conflicts
        ));
    }
    Ok(())
}

fn doc_kinds(out: &Path) -> Result<Vec<&'static str>, String> {
    let mut out_kinds = Vec::new();
    for &(kind, _, _, _, _) in DOC_SCOPES {
        let cov_ok = read_json_obj(&out.join(kind).join("coverage.json"))?
            .is_some_and(|m| !m.is_empty());
        let sum_ok = read_json_obj(&out.join(kind).join("summary.json"))?
            .and_then(|m| m.get("doc").and_then(|v| v.as_str()).map(|s| s == kind))
            .unwrap_or(false);
        if cov_ok && sum_ok {
            out_kinds.push(kind);
        }
    }
    Ok(out_kinds)
}

fn format_doc_kinds_ko(out: &Path) -> Result<String, String> {
    let kinds = doc_kinds(out)?;
    if kinds.is_empty() {
        return Ok(String::new());
    }
    let mut rows = Vec::new();
    for kind in kinds {
        let Some(m) = load_corpus_metrics(out, kind)? else {
            continue;
        };
        check_metrics(kind, &m)?;
        let summary = read_json_obj(&out.join(kind).join("summary.json"))?.unwrap_or_default();
        let stats = summary.get("doc_stats").and_then(|v| v.as_object());
        let docs_read = stats.map(|s| val_u64(s, "docs_read", &out.join(kind))).transpose()?.unwrap_or(0);
        let docs_tot = stats.map(|s| val_u64(s, "docs", &out.join(kind))).transpose()?.unwrap_or(0);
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
        return Ok(String::new());
    }
    Ok(format!(
        "#### 법령 아닌 원문의 규범 분석\n\n\
         | 원문 유형 | 읽은 문서 / 전체 | 유효 인용 / 전체 | IR 파싱 | 없는·삭제된 조 인용 | 충돌 후보 | 해소 쌍 | Lean 감사 선언 |\n\
         |---|---:|---:|---:|---:|---:|---:|---:|\n\
         {}\n\n\
         판례류는 요지·회답·주문만 읽고, 문서마다 사안 조건을 붙입니다. 그래서 판례류가 낀 충돌 후보는 모든 상황의 모순(B)이 아닙니다. \
         문서 날짜가 현행 판보다 앞서면 없는 조 인용을 세지 않습니다.\n\n",
        rows.join("\n")
    ))
}

/// 원문 유형 코드가 표를 깨뜨리지 않는지 본다(`|`, 줄바꿈, 그 밖의 문자 금지).
fn validate_category_code(code: &str) -> Result<(), String> {
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(format!(
            "원문 유형 코드에 표를 깨는 글자나 알 수 없는 문자가 있음: {code:?}"
        ));
    }
    Ok(())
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
        validate_category_code(code)?;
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
    for code in sorted.keys() {
        validate_category_code(code)?;
    }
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

        if body_valid > body_files || list_valid > list_files {
            return Err(format!(
                "{code} 원문 유형: XML 정상 수가 전체 파일 수보다 큼"
            ));
        }
        if let Some(missing) = entry
            .get("body_missing_records")
            .and_then(|v| v.as_u64())
        {
            if missing > catalog {
                return Err(format!(
                    "{code} 원문 유형: 본문 미확보 건수가 카탈로그 항목 수보다 큼"
                ));
            }
        }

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

/// 문자열 안에서 달력 날짜로 읽히는 마지막 값을 고른다.
/// `backup20260101-snap-2026-12-14` → `2026-12-14`, `2026-99-99` → 없음.
fn date_in_name(name: &str) -> Option<String> {
    let rx = Regex::new(r"\d{4}-?\d{2}-?\d{2}").expect("valid date regex");
    let mut best: Option<String> = None;
    for m in rx.find_iter(name) {
        let raw = m.as_str();
        let norm = if raw.len() == 8 {
            format!("{}-{}-{}", &raw[0..4], &raw[4..6], &raw[6..8])
        } else {
            raw.to_string()
        };
        if chrono::NaiveDate::parse_from_str(&norm, "%Y-%m-%d").is_ok() {
            best = Some(norm);
        }
    }
    best
}

/// 스냅샷 경로에서 라벨을 뽑는다. 경로가 없으면 오류다(없는 경로의 라벨을 만들지 않는다).
fn snapshot_label(snapshot: &Path) -> Result<String, String> {
    if !snapshot.exists() {
        return Err(format!("스냅샷 경로가 없음: {}", file_label(snapshot)));
    }
    let name = snapshot
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown");
    date_in_name(name).ok_or_else(|| format!("스냅샷 경로 이름에서 달력 날짜를 찾지 못함: {name:?}"))
}

/// 지표를 만든 빌드가 성공으로 끝났고, 그 빌드의 스냅샷이 README 에 적는 스냅샷과 같은지 본다.
/// `build_status.json` 이 없는 예전 산출물은 대조할 재료가 없으므로 건너뛴다.
fn check_build_status(out: &Path, snap_label: &str) -> Result<(), String> {
    let path = out.join("build_status.json");
    let Some(status) = read_json_obj(&path)? else {
        return Ok(());
    };
    match status.get("result").and_then(Value::as_str) {
        Some("ok") => {}
        Some(other) => {
            return Err(format!(
                "{}: 코퍼스 빌드 결과가 {other:?} (ok 여야 함)",
                file_label(&path)
            ));
        }
        None => {}
    }
    if let Some(snap) = status
        .get("snap")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let built = date_in_name(snap).ok_or_else(|| {
            format!(
                "{}: snap 값에서 달력 날짜를 찾지 못함: {snap:?}",
                file_label(&path)
            )
        })?;
        if built != snap_label {
            return Err(format!(
                "지표를 만든 스냅샷({built})과 README 에 적는 스냅샷({snap_label})이 다름"
            ));
        }
    }
    Ok(())
}

/// 빌드 로그의 감사 선언 수를 `[kbuild] lake build <범위>:` 표지별로 모은다. 표지가 없으면
/// 빈 키("")로 모아 둔다.
fn extract_build_log_audits(
    build_log: Option<&Path>,
) -> Result<BTreeMap<String, Vec<u64>>, String> {
    let mut out: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let Some(path) = build_log else {
        return Ok(out);
    };
    if !path.exists() {
        return Ok(out);
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("{} 읽기 실패: {e}", file_label(path)))?;
    let text = raw.replace("\r\n", "\n");
    static SCOPE_RX: OnceLock<Regex> = OnceLock::new();
    let scope_rx = SCOPE_RX
        .get_or_init(|| Regex::new(r"^\[kbuild\] lake build ([A-Za-z0-9_]+):").expect("valid scope"));
    let audit_rx = Regex::new(r"axiom audit ok:\s*(\d+)\s*declarations").expect("valid audit");
    let mut scope = String::new();
    for line in text.lines() {
        if let Some(c) = scope_rx.captures(line) {
            scope = c[1].to_string();
        } else if line.starts_with("[kbuild]") {
            scope.clear();
        }
        for cap in audit_rx.captures_iter(line) {
            if let Ok(n) = cap[1].parse::<u64>() {
                out.entry(scope.clone()).or_default().push(n);
            }
        }
    }
    Ok(out)
}

fn first_scope_audit(audits: &BTreeMap<String, Vec<u64>>, scope: &str) -> Option<u64> {
    audits
        .get(scope)
        .and_then(|v| v.first().copied())
        .or_else(|| audits.get("").and_then(|v| v.first().copied()))
}

fn sum_scope_audits(audits: &BTreeMap<String, Vec<u64>>, scope: &str) -> (u64, usize) {
    match audits.get(scope) {
        Some(v) => (v.iter().sum(), v.len()),
        None => (0, 0),
    }
}

/// 해소 세부 내역을 세는 파일들. 샤드가 있으면 샤드별 resolved.jsonl 이 기준이다.
fn resolution_files(out: &Path) -> Result<Vec<PathBuf>, String> {
    let dir = metric_dir(out, "law");
    let shards = shard_dirs(&dir)?;
    Ok(if shards.is_empty() {
        vec![dir.join("resolved.jsonl")]
    } else {
        shards.iter().map(|s| s.join("resolved.jsonl")).collect()
    })
}

fn count_resolution_labels(out: &Path) -> Result<Vec<(&'static str, &'static str, u64)>, String> {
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
    for file in resolution_files(out)? {
        for row in read_jsonl_rows(&file)? {
            let why = serde_json::from_str::<Value>(&row)
                .ok()
                .and_then(|v| v.get("why").and_then(|w| w.as_str()).map(str::to_string))
                .ok_or_else(|| {
                    format!(
                        "{}: 'why' 가 없는 해소 줄: {}",
                        file_label(&file),
                        row.chars().take(80).collect::<String>()
                    )
                })?;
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
    Ok(counts)
}

fn validate_iso_date(value: &str, what: &str) -> Result<(), String> {
    if value.len() == 10 && chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok() {
        Ok(())
    } else {
        Err(format!("{what} 값이 YYYY-MM-DD 달력 날짜가 아님: {value:?}"))
    }
}

fn check_elapsed(elapsed: f64) -> Result<(), String> {
    if elapsed.is_finite() && elapsed >= 0.0 {
        Ok(())
    } else {
        Err(format!("--elapsed 값이 0 이상의 유한한 수가 아님: {elapsed}"))
    }
}

pub fn parse_build_log(log_path: &Path) -> Result<BuildLogResult, String> {
    let raw = fs::read_to_string(log_path)
        .map_err(|e| format!("빌드 로그를 읽지 못했습니다 ({}): {e}", log_path.display()))?;
    // CRLF·CR 로그도 같은 규칙으로 읽는다.
    let text = raw.replace("\r\n", "\n").replace('\r', "");
    let total_rx = Regex::new(r"(?m)^총 실행 시간:\s*(\d+)s$").expect("valid regex");
    let audit_rx = Regex::new(r"axiom audit ok:\s*(\d+)\s*declarations").expect("valid regex");
    let warn_rx = Regex::new(r"(?m)^lean warnings:\s*(\d+)").expect("valid regex");
    let pass_rx = Regex::new(r"(?m)^PASS:\s*\S").expect("valid regex");
    let phase_rx = Regex::new(r"(?m)^DONE:\s*(.+?)\s*\((\d+)s\)$").expect("valid regex");
    let ok_rx = Regex::new(r"(?m)^CHECK OK$").expect("valid regex");
    let fail_rx = Regex::new(r"(?m)^CHECK FAILED$").expect("valid regex");

    // 이어 붙인 로그에서는 마지막 실행만 읽는다. 두 상태가 모두 있으면 나중 줄이 그 실행의 결과다.
    let mut statuses: Vec<(usize, usize, bool)> = Vec::new();
    for m in ok_rx.find_iter(&text) {
        statuses.push((m.start(), m.end(), true));
    }
    for m in fail_rx.find_iter(&text) {
        statuses.push((m.start(), m.end(), false));
    }
    statuses.sort_by_key(|(start, _, _)| *start);
    let run_start = if statuses.len() >= 2 {
        statuses[statuses.len() - 2].1
    } else {
        0
    };
    let status = match statuses.last() {
        Some((_, _, true)) => "CHECK OK",
        Some((_, _, false)) => "CHECK FAILED",
        None => "비정상 종료",
    };
    let run = &text[run_start..];
    let last = |rx: &Regex| {
        rx.captures_iter(run)
            .last()
            .map(|c| c[1].to_string())
            .unwrap_or_default()
    };
    let audits: Vec<u64> = audit_rx
        .captures_iter(run)
        .filter_map(|c| c[1].parse::<u64>().ok())
        .collect();
    Ok(BuildLogResult {
        status: status.to_string(),
        total: last(&total_rx),
        audit: if audits.is_empty() {
            String::new()
        } else {
            audits.iter().sum::<u64>().to_string()
        },
        warnings: last(&warn_rx),
        passed_tests: pass_rx.find_iter(run).count(),
        phases: phase_rx
            .captures_iter(run)
            .map(|c| format!("- `{}`: {}초", &c[1], &c[2]))
            .collect(),
    })
}

// CLI 는 plan_* 로 두 파일을 함께 쓰고, 이 함수들은 시험과 단일 파일 갱신에 쓴다.
#[allow(dead_code)]
fn write_text_atomic(path: &Path, text: &str) -> Result<(), String> {
    crate::filelock::write_files_atomically(&[(path.to_path_buf(), text.as_bytes().to_vec())])
}

fn plan_ko_build(
    readme_path: &Path,
    log_path: &Path,
    elapsed: f64,
    date_override: Option<&str>,
) -> Result<Option<String>, String> {
    check_elapsed(elapsed)?;
    let result = parse_build_log(log_path)?;
    let heading = "### 최근 전체 빌드 결과";
    let divider = "\n---\n";
    let text = fs::read_to_string(readme_path)
        .map_err(|e| format!("README를 읽지 못했습니다: {e}"))?;
    let current_date = match date_override {
        Some(d) => {
            validate_iso_date(d, "--date")?;
            d.to_string()
        }
        None => default_today()?,
    };

    let date_rx =
        Regex::new(r"(<!-- AUTO_BUILD_DATE -->).*?(<!-- /AUTO_BUILD_DATE -->)").expect("valid regex");
    let replacement = format!("<!-- AUTO_BUILD_DATE -->{current_date}<!-- /AUTO_BUILD_DATE -->");
    let text = date_rx
        .replace_all(&text, NoExpand(&replacement))
        .into_owned();

    let Some(start) = text.find(heading) else {
        return Ok(None);
    };
    let Some(rel_end) = text[start..].find(divider) else {
        return Ok(None);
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

    let pass_row = if result.passed_tests > 0 {
        format!(
            "| 독립 보조 시험 | 성공한 `PASS:` 항목 {}개 |\n",
            result.passed_tests
        )
    } else {
        String::new()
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
         {pass_row}\
         | Lean 공리 감사 | {audit_text} |\n\
         | Lean 경고 | {warning_text} |\n\
         | 인용 구조 | 없는 조·항·호·목·별표, 삭제 항목, 항 없는 조의 호, 준용 순환과 지배자 위임 사슬 검사 |\n\
         | 규범 충돌 | 양상 반대 규범과 모든 상황 충돌 또는 증인 상황 충돌을 Lean 커널로 재검사 |\n\
         | 수치 모순 | 수치 구간과 기한 차이를 Farkas/수치 검사로 재검사하고 세법 견본 경계를 확인 |\n\
         | 위임 범위 | 세법 견본의 위임 한도와 국세·지방세 위치 대응 검사 |\n\
         | 단계 결과 | 아래 단계별 실행 시간을 이 실행의 로그에서 자동 추출 |\n",
        result.status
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
    // 절을 실제로 교체했으므로 성공이다(제목이 파일 맨 앞이어도 마찬가지).
    Ok(Some(updated))
}

// CLI 는 plan_* 로 두 파일을 함께 쓰고, 이 함수들은 시험과 단일 파일 갱신에 쓴다.
#[allow(dead_code)]
pub fn update_readme_ko_build(
    readme_path: &Path,
    log_path: &Path,
    elapsed: f64,
    date_override: Option<&str>,
) -> Result<bool, String> {
    match plan_ko_build(readme_path, log_path, elapsed, date_override)? {
        Some(updated) => {
            write_text_atomic(readme_path, &updated)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

fn plan_en_build(
    readme_path: &Path,
    log_path: &Path,
    elapsed: f64,
    date_override: Option<&str>,
) -> Result<Option<String>, String> {
    check_elapsed(elapsed)?;
    let result = parse_build_log(log_path)?;
    let text = fs::read_to_string(readme_path)
        .map_err(|e| format!("README.en.md를 읽지 못했습니다: {e}"))?;
    let current_date = match date_override {
        Some(d) => {
            validate_iso_date(d, "--date")?;
            d.to_string()
        }
        None => default_today()?,
    };

    let date_rx =
        Regex::new(r"(<!-- AUTO_BUILD_DATE -->).*?(<!-- /AUTO_BUILD_DATE -->)").expect("valid regex");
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

    let pass_line = if result.passed_tests > 0 {
        format!(
            "- **Auxiliary Suites:** {} independent `PASS:` suites\n",
            result.passed_tests
        )
    } else {
        String::new()
    };
    let block = format!(
        "<!-- AUTO_BUILD_REPORT_START -->\n\
         ### Latest Full Code Verification (`scripts/check.sh`)\n\n\
         - **Run Date:** {current_date} (`{}`, total **{total}s**)\n\
         {pass_line}\
         - **Lean Axiom Audit:** {audit_text} ({warning_text})\n\
         <!-- AUTO_BUILD_REPORT_END -->",
        result.status
    );
    let block_rx =
        Regex::new(r"(?s)<!-- AUTO_BUILD_REPORT_START -->.*?<!-- AUTO_BUILD_REPORT_END -->")
            .expect("valid regex");
    if !block_rx.is_match(&text) {
        // 보고서 블록이 없으면 날짜 표지만 바꾸고 성공이라고 보고하지 않는다.
        return Ok(None);
    }
    let text = block_rx.replace_all(&text, NoExpand(&block)).into_owned();
    Ok(Some(text))
}

// CLI 는 plan_* 로 두 파일을 함께 쓰고, 이 함수들은 시험과 단일 파일 갱신에 쓴다.
#[allow(dead_code)]
pub fn update_readme_en_build(
    readme_path: &Path,
    log_path: &Path,
    elapsed: f64,
    date_override: Option<&str>,
) -> Result<bool, String> {
    match plan_en_build(readme_path, log_path, elapsed, date_override)? {
        Some(updated) => {
            write_text_atomic(readme_path, &updated)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

fn plan_ko_corpus(
    readme_path: &Path,
    snapshot: &Path,
    out: &Path,
    completed_date: Option<&str>,
    build_log: Option<&Path>,
) -> Result<Option<String>, String> {
    let Some(mut law) = load_corpus_metrics(out, "law")? else {
        return Ok(None);
    };
    let Some(mut ord) = load_corpus_metrics(out, "ordin")? else {
        return Ok(None);
    };
    if law.laws == 0 || ord.laws == 0 {
        return Ok(None);
    }
    check_metrics("법령·행정규칙", &law)?;
    check_metrics("자치법규", &ord)?;

    let docs = doc_kinds(out)?;
    let audit_path = out.join("source_audit.json");
    let (source_report, source_totals) = if audit_path.is_file() {
        let audit_obj = read_json_obj(&audit_path)?
            .ok_or_else(|| format!("{} 가 JSON 객체가 아님", file_label(&audit_path)))?;
        let sr = format_source_audit(&audit_obj, &docs, false)?;
        let totals = source_audit_totals(&audit_obj).ok();
        (sr, totals)
    } else {
        (String::new(), None)
    };
    let doc_report = format_doc_kinds_ko(out)?;
    let full_source_report = if doc_report.is_empty() {
        source_report
    } else {
        format!("{source_report}\n{doc_report}")
    };

    // 감사 선언 수는 로그의 실행 범위 표지로 나눠 배정한다(순서로 짐작하지 않는다).
    let audits = extract_build_log_audits(build_log)?;
    if law.audit_declarations == 0 {
        if let Some(n) = first_scope_audit(&audits, "law") {
            law.audit_declarations = n;
        }
    }
    let mut ordinance_runs = 1usize;
    if ord.audit_declarations == 0 {
        let (sum, runs) = sum_scope_audits(&audits, "ordin");
        if runs > 0 {
            ord.audit_declarations = sum;
            ordinance_runs = runs;
        }
    }
    let ordinance_note = if ordinance_runs > 1 {
        format!(
            "자치법규는 {ordinance_runs}개 분할 빌드의 합계라 프로젝트 간 고유 선언 수와 같지 않습니다. "
        )
    } else {
        String::new()
    };

    let snap_label = snapshot_label(snapshot)?;
    check_build_status(out, &snap_label)?;
    let build_date = match completed_date {
        Some(d) => {
            validate_iso_date(d, "--completed-date")?;
            d.to_string()
        }
        None => default_today()?,
    };
    let res_counts = count_resolution_labels(out)?;
    let total_res: u64 = res_counts.iter().map(|(_, _, c)| *c).sum();
    if total_res != law.resolved {
        return Err(format!(
            "해소 세부 내역 합계({total_res})가 코퍼스 해소 쌍 수({})와 다름",
            law.resolved
        ));
    }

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
    let kpi_rx = Regex::new(r"(?s)<!-- AUTO_KPI_START -->.*?<!-- AUTO_KPI_END -->")
        .expect("valid regex");
    let int_rx = Regex::new(r"(?m)^\| \*\*법령·행정규칙 통합 .*?$").expect("valid regex");
    let ord_rx = Regex::new(r"(?m)^\| \*\*자치법규 전체 .*?$").expect("valid regex");
    let details_rx = Regex::new(
        r"<details>\n<summary><b>(?:통합 코퍼스\(|전체 코퍼스의 논리·배타 조건 해소 세부 내역|법령·행정규칙의 논리·배타 조건 해소 세부 내역)",
    )
    .expect("valid regex");
    let badge_rx =
        Regex::new(r"(Axioms_Audited(?:_law%2Badmrul)?)-[^)]*").expect("valid regex");

    // 자동 갱신 자리가 하나라도 없으면 일부만 바꾸고 성공하지 않는다.
    let has_report_slot = report_rx.is_match(&text) || text.contains("\n| 검증 대상 코퍼스 |");
    let mut missing: Vec<&str> = Vec::new();
    if !has_report_slot {
        missing.push("AUTO_CORPUS_REPORT 블록");
    }
    if !kpi_rx.is_match(&text) {
        missing.push("AUTO_KPI 블록");
    }
    if !int_rx.is_match(&text) {
        missing.push("법령·행정규칙 통합 요약 행");
    }
    if !ord_rx.is_match(&text) {
        missing.push("자치법규 전체 요약 행");
    }
    if details_rx.find(&text).is_none() {
        missing.push("해소 세부 내역 블록");
    }
    if !badge_rx.is_match(&text) {
        missing.push("Axioms_Audited 배지");
    }
    if !missing.is_empty() {
        return Err(format!(
            "README.md 에 자동 갱신 자리가 없어 일부만 바꾸지 않음: {}",
            missing.join(", ")
        ));
    }
    check_results_ready_for_corpus_sync("README.md", &text, &snap_label, law.laws, ord.laws)?;

    if report_rx.is_match(&text) {
        text = report_rx.replace_all(&text, NoExpand(&generated)).into_owned();
    } else {
        let pos = text.find("\n| 검증 대상 코퍼스 |").expect("slot checked");
        let mut inserted = String::with_capacity(text.len() + generated.len() + 4);
        inserted.push_str(&text[..pos]);
        inserted.push_str("\n\n");
        inserted.push_str(&generated);
        inserted.push('\n');
        inserted.push_str(&text[pos..]);
        text = inserted;
    }

    let kpi = format_kpi_ko(&law, &ord, &snap_label, &build_date, source_totals);
    text = kpi_rx.replace_all(&text, NoExpand(&kpi)).into_owned();

    let int_row = format_summary_row_ko("**법령·행정규칙 통합 (`law` + `admrul`)**", &law, "");
    text = int_rx.replace_all(&text, NoExpand(&int_row)).into_owned();

    let ord_row = format_summary_row_ko("**자치법규 전체 (`ordin`)**", &ord, " (실행 합계)");
    text = ord_rx.replace_all(&text, NoExpand(&ord_row)).into_owned();

    let legacy1 = Regex::new(r"(?m)^\| \*\*법률 등\*\*.*\n").expect("valid regex");
    text = legacy1.replace_all(&text, NoExpand("")).into_owned();
    let legacy2 = Regex::new(r"(?m)^\| \*\*자치법규 \(1차분\)\*\*.*\n").expect("valid regex");
    text = legacy2.replace_all(&text, NoExpand("")).into_owned();

    let bullets: String = res_counts
        .iter()
        .map(|(ko, _, c)| format!("- `{ko}`: **{}건**\n", fmt_comma(*c)))
        .collect();
    let details = format!(
        "<details>\n<summary><b>법령·행정규칙의 논리·배타 조건 해소 세부 내역 ({}건)</b></summary>\n\n{bullets}\n</details>",
        fmt_comma(total_res)
    );
    // 낡은 블록이 남지 않게 중복된 자동 블록도 모두 바꾼다.
    let starts: Vec<usize> = details_rx.find_iter(&text).map(|m| m.start()).collect();
    for start in starts.into_iter().rev() {
        if let Some(rel_end) = text[start..].find("</details>") {
            let end = start + rel_end + "</details>".len();
            text.replace_range(start..end, &details);
        }
    }

    let badge_rep = format!(
        "$1-{}-blueviolet.svg",
        fmt_comma(law.audit_declarations).replace(',', "%2C")
    );
    text = badge_rx.replace_all(&text, badge_rep.as_str()).into_owned();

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
        .replace_all(&text, NoExpand(&en_combined_rep))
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
        .replace_all(&text, NoExpand(&en_legacy_rep))
        .into_owned();

    let anchor_rx = Regex::new(r"(\[한눈에 보는 결과\]\(#)[^)]+(\))").expect("valid regex");
    let heading_anchor = "최신-전체-코퍼스-빌드";
    let anchor_rep = format!("${{1}}{heading_anchor}${{2}}");
    text = anchor_rx.replace_all(&text, anchor_rep.as_str()).into_owned();

    Ok(Some(text))
}

// CLI 는 plan_* 로 두 파일을 함께 쓰고, 이 함수들은 시험과 단일 파일 갱신에 쓴다.
#[allow(dead_code)]
pub fn update_readme_ko_corpus(
    readme_path: &Path,
    snapshot: &Path,
    out: &Path,
    completed_date: Option<&str>,
    build_log: Option<&Path>,
) -> Result<bool, String> {
    match plan_ko_corpus(readme_path, snapshot, out, completed_date, build_log)? {
        Some(text) => {
            write_text_atomic(readme_path, &text)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

fn plan_en_corpus(
    readme_path: &Path,
    snapshot: &Path,
    out: &Path,
    completed_date: Option<&str>,
    build_log: Option<&Path>,
) -> Result<Option<String>, String> {
    let Some(mut law) = load_corpus_metrics(out, "law")? else {
        return Ok(None);
    };
    let Some(mut ord) = load_corpus_metrics(out, "ordin")? else {
        return Ok(None);
    };
    if law.laws == 0 || ord.laws == 0 {
        return Ok(None);
    }
    check_metrics("Statutes", &law)?;
    check_metrics("Ordinances", &ord)?;

    let docs = doc_kinds(out)?;
    let audit_path = out.join("source_audit.json");
    let (source_report, source_totals) = if audit_path.is_file() {
        let audit_obj = read_json_obj(&audit_path)?
            .ok_or_else(|| format!("{} 가 JSON 객체가 아님", file_label(&audit_path)))?;
        let sr = format_source_audit(&audit_obj, &docs, true)?;
        let totals = source_audit_totals(&audit_obj).ok();
        (sr, totals)
    } else {
        (String::new(), None)
    };

    let audits = extract_build_log_audits(build_log)?;
    if law.audit_declarations == 0 {
        if let Some(n) = first_scope_audit(&audits, "law") {
            law.audit_declarations = n;
        }
    }
    let mut ordinance_runs = 1usize;
    if ord.audit_declarations == 0 {
        let (sum, runs) = sum_scope_audits(&audits, "ordin");
        if runs > 0 {
            ord.audit_declarations = sum;
            ordinance_runs = runs;
        }
    }
    let ordinance_note = if ordinance_runs > 1 {
        format!(
            "Local ordinances are summed across {ordinance_runs} sharded builds, so the sum is not a count of unique declarations. "
        )
    } else {
        String::new()
    };

    let snap_label = snapshot_label(snapshot)?;
    check_build_status(out, &snap_label)?;
    let build_date = match completed_date {
        Some(d) => {
            validate_iso_date(d, "--completed-date")?;
            d.to_string()
        }
        None => default_today()?,
    };
    let res_counts = count_resolution_labels(out)?;
    let total_res: u64 = res_counts.iter().map(|(_, _, c)| *c).sum();
    if total_res != law.resolved {
        return Err(format!(
            "해소 세부 내역 합계({total_res})가 코퍼스 해소 쌍 수({})와 다름",
            law.resolved
        ));
    }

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
    let kpi_rx = Regex::new(r"(?s)<!-- AUTO_KPI_START -->.*?<!-- AUTO_KPI_END -->")
        .expect("valid regex");
    let int_rx = Regex::new(r"(?m)^\| \*\*Statutes &amp; Administrative Rules .*?$")
        .expect("valid regex");
    let ord_rx = Regex::new(r"(?m)^\| \*\*Local Ordinances .*?$").expect("valid regex");
    let details_rx = Regex::new(
        r"<details>\n<summary><b>Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules",
    )
    .expect("valid regex");
    let badge_rx =
        Regex::new(r"(Axioms_Audited(?:_law%2Badmrul)?)-[^)]*").expect("valid regex");

    let mut missing: Vec<&str> = Vec::new();
    if !report_rx.is_match(&text) {
        missing.push("AUTO_CORPUS_REPORT 블록");
    }
    if !kpi_rx.is_match(&text) {
        missing.push("AUTO_KPI 블록");
    }
    if !int_rx.is_match(&text) {
        missing.push("Statutes & Administrative Rules 요약 행");
    }
    if !ord_rx.is_match(&text) {
        missing.push("Local Ordinances 요약 행");
    }
    if details_rx.find(&text).is_none() {
        missing.push("해소 세부 내역 블록");
    }
    if !badge_rx.is_match(&text) {
        missing.push("Axioms_Audited 배지");
    }
    if !missing.is_empty() {
        return Err(format!(
            "README.en.md 에 자동 갱신 자리가 없어 일부만 바꾸지 않음: {}",
            missing.join(", ")
        ));
    }
    check_results_ready_for_corpus_sync("README.en.md", &text, &snap_label, law.laws, ord.laws)?;

    text = report_rx.replace_all(&text, NoExpand(&generated)).into_owned();
    let kpi = format_kpi_en(&law, &ord, &snap_label, &build_date, source_totals);
    text = kpi_rx.replace_all(&text, NoExpand(&kpi)).into_owned();

    let int_row =
        format_summary_row_en("**Statutes &amp; Administrative Rules (`law` + `admrul`)**", &law, "");
    text = int_rx.replace_all(&text, NoExpand(&int_row)).into_owned();

    let ord_row = format_summary_row_en("**Local Ordinances (`ordin`)**", &ord, " (sum across runs)");
    text = ord_rx.replace_all(&text, NoExpand(&ord_row)).into_owned();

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
    let starts: Vec<usize> = details_rx.find_iter(&text).map(|m| m.start()).collect();
    for start in starts.into_iter().rev() {
        if let Some(rel_end) = text[start..].find("</details>") {
            let end = start + rel_end + "</details>".len();
            text.replace_range(start..end, &details);
        }
    }

    let badge_rep = format!(
        "$1-{}-blueviolet.svg",
        fmt_comma(law.audit_declarations).replace(',', "%2C")
    );
    text = badge_rx.replace_all(&text, badge_rep.as_str()).into_owned();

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
    text = ko_sum_rx.replace_all(&text, NoExpand(&ko_sum_rep)).into_owned();

    Ok(Some(text))
}

// CLI 는 plan_* 로 두 파일을 함께 쓰고, 이 함수들은 시험과 단일 파일 갱신에 쓴다.
#[allow(dead_code)]
pub fn update_readme_en_corpus(
    readme_path: &Path,
    snapshot: &Path,
    out: &Path,
    completed_date: Option<&str>,
    build_log: Option<&Path>,
) -> Result<bool, String> {
    match plan_en_corpus(readme_path, snapshot, out, completed_date, build_log)? {
        Some(text) => {
            write_text_atomic(readme_path, &text)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// CommonMark 코드 펜스 열기: 들여쓰기 0~3칸, 백틱/틸드 3개 이상.
/// 백틱 펜스의 정보 문자열에는 백틱이 올 수 없고, 4칸 이상 들여쓴 줄은 펜스가 아니다 (#912).
fn fence_marker(line: &str) -> Option<(char, usize)> {
    let leading = line.bytes().take_while(|&b| b == b' ').count();
    if leading > 3 {
        return None;
    }
    let trimmed = &line[leading..];
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    if ch == '`' && trimmed[count..].contains('`') {
        return None;
    }
    Some((ch, count))
}

fn is_fence_close(line: &str, fch: char, fcnt: usize) -> bool {
    let leading = line.bytes().take_while(|&b| b == b' ').count();
    if leading > 3 {
        return false;
    }
    let trimmed = line[leading..].trim_end();
    let count = trimmed.chars().take_while(|&c| c == fch).count();
    count >= fcnt && count == trimmed.len()
}

/// 펜스 코드 블록(백틱·물결)과 HTML 주석을 뺀 글. 해당 줄은 빈 줄로 남긴다.
fn without_fences_and_comments(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut in_comment = false;
    for line in text.lines() {
        if let Some((fch, fcnt)) = fence {
            if is_fence_close(line, fch, fcnt) {
                fence = None;
            }
            out.push(String::new());
            continue;
        }
        if !in_comment {
            if let Some(d) = fence_marker(line) {
                fence = Some(d);
                out.push(String::new());
                continue;
            }
        }
        let mut rest = line;
        let mut cleaned = String::with_capacity(line.len());
        loop {
            if in_comment {
                match rest.find("-->") {
                    Some(pos) => {
                        in_comment = false;
                        rest = &rest[pos + 3..];
                    }
                    None => break,
                }
            } else {
                match rest.find("<!--") {
                    Some(pos) => {
                        cleaned.push_str(&rest[..pos]);
                        in_comment = true;
                        rest = &rest[pos + 4..];
                    }
                    None => {
                        cleaned.push_str(rest);
                        break;
                    }
                }
            }
        }
        out.push(cleaned);
    }
    out.join("\n")
}

fn strip_inline_code(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let ticks = i - start;
            let mut found = None;
            let mut k = i;
            while k < bytes.len() {
                if bytes[k] == b'`' {
                    let s2 = k;
                    while k < bytes.len() && bytes[k] == b'`' {
                        k += 1;
                    }
                    if k - s2 == ticks {
                        found = Some(k);
                        break;
                    }
                } else {
                    k += 1;
                }
            }
            match found {
                Some(end) => {
                    out.push(' ');
                    i = end;
                }
                None => out.push_str(&s[start..i]),
            }
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// 링크·이미지·인라인 코드·HTML 태그를 걷어낸 제목 글자(주소가 앵커에 섞이지 않게).
fn slug_base(text: &str) -> String {
    let img = Regex::new(r"!\[([^\]]*)\]\([^)]*\)").expect("valid image regex");
    let link = Regex::new(r"\[([^\]]*)\]\([^)]*\)").expect("valid link regex");
    let ref_link = Regex::new(r"\[([^\]]*)\]\[[^\]]*\]").expect("valid ref link regex");
    let code = Regex::new(r"`+([^`]*)`+").expect("valid code regex");
    let tag = Regex::new(r"</?[A-Za-z][^<>]*>").expect("valid tag regex");
    let s = img.replace_all(text, "$1").into_owned();
    let s = link.replace_all(&s, "$1").into_owned();
    let s = ref_link.replace_all(&s, "$1").into_owned();
    let s = code.replace_all(&s, "$1").into_owned();
    tag.replace_all(&s, " ").into_owned()
}

pub fn github_slug(heading: &str) -> String {
    let base = slug_base(heading);
    let mut out = String::new();
    for ch in base.trim().chars() {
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

/// 문서의 제목과 앵커. 같은 제목이 두 번 나오면 GitHub 처럼 뒤에 `-1`, `-2` 를 붙인다.
fn heading_slugs(text: &str) -> Vec<String> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut out = Vec::new();
    for heading in headings(text) {
        let base = github_slug(&heading);
        let count = seen.entry(base.clone()).or_insert(0);
        if *count == 0 {
            out.push(base.clone());
        } else {
            out.push(format!("{base}-{count}"));
        }
        *count += 1;
    }
    out
}

fn headings(text: &str) -> Vec<String> {
    let visible = without_fences_and_comments(text);
    let lines: Vec<&str> = visible.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|&c| c == '#').count();
            let after = &trimmed[level..];
            if level <= 6 && after.starts_with(' ') && !after.trim().is_empty() {
                out.push(after.trim().trim_end_matches('#').trim().to_string());
                i += 1;
                continue;
            }
        }
        // 밑줄 제목(setext): 다음 줄이 = 또는 - 만으로 된 줄
        if !trimmed.is_empty() && i + 1 < lines.len() {
            let next = lines[i + 1].trim();
            if !next.is_empty()
                && (next.chars().all(|c| c == '=') || next.chars().all(|c| c == '-'))
            {
                out.push(trimmed.to_string());
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_iso_date(s: &str) -> bool {
    s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn is_emoji(c: char) -> bool {
    let cp = c as u32;
    matches!(cp, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0xFE00..=0xFE0F)
        || cp == 0x20E3
}

/// 표지 한 쌍의 안쪽 글. 표지가 여러 개거나 순서가 뒤집혀 있으면 오류를 남긴다.
fn marker_region(
    text: &str,
    name: &str,
    label: &str,
    start: &str,
    end: &str,
    errs: &mut Vec<String>,
) -> Option<String> {
    let starts: Vec<usize> = text.match_indices(start).map(|(i, _)| i).collect();
    let ends: Vec<usize> = text.match_indices(end).map(|(i, _)| i).collect();
    if starts.len() != 1 {
        errs.push(format!(
            "{name}: {label} 시작 표지가 {}개임(1개여야 함)",
            starts.len()
        ));
    }
    if ends.len() != 1 {
        errs.push(format!(
            "{name}: {label} 끝 표지가 {}개임(1개여야 함)",
            ends.len()
        ));
    }
    match (starts.first(), ends.first()) {
        (Some(&s), Some(&e)) if s + start.len() <= e => {
            Some(text[s + start.len()..e].to_string())
        }
        (Some(_), Some(_)) => {
            errs.push(format!("{name}: {label} 시작 표지가 끝 표지보다 뒤에 있음"));
            None
        }
        _ => None,
    }
}

fn first_date(inner: &str, pattern: &str) -> Option<String> {
    let rx = Regex::new(pattern).ok()?;
    Some(rx.captures(inner)?.get(1)?.as_str().to_string())
}

/// 패턴의 1번 캡처를 등장 순서대로 모두 돌려준다. 필수 메타 항목이 두 번
/// 이상 나오면 첫 값만 골라 모순 줄을 침묵으로 무시하지 않도록 개수를 센다.
fn all_captures(inner: &str, pattern: &str) -> Vec<String> {
    let Ok(rx) = Regex::new(pattern) else {
        return Vec::new();
    };
    rx.captures_iter(inner)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect()
}

fn parse_comma_u64(s: &str) -> Option<u64> {
    let cleaned = s.trim().replace("%2C", "").replace(',', "");
    if cleaned.is_empty() || !cleaned.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    cleaned.parse::<u64>().ok()
}

fn parse_ratio_pair(s: &str) -> Option<(u64, u64)> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"([\d,]+)\s*/\s*([\d,]+)").expect("valid ratio rx"));
    let cap = rx.captures(s)?;
    Some((parse_comma_u64(&cap[1])?, parse_comma_u64(&cap[2])?))
}

/// GFM 표 한 줄을 비이스케이프 파이프(직전 연속 `\` 개수가 짝수인 `|`) 기준으로 셀 분할한다.
/// GFM 표는 행 앞뒤 파이프가 선택 사항이므로, 비이스케이프 `|`를 하나 이상 포함하는 줄은
/// 앞/뒤 파이프가 생략돼 있어도 표 행으로 분할해 화면 렌더와 행 계수를 일치시킨다.
/// `render_readme_results.py`의 `esc()`가 셀 안 파이프를 `\|`(또는 `\\\|`)로 이스케이프할 때
/// GFM 렌더 결과와 열 수를 일치시키고, 닫는 `|` 자체가 `\|`로 이스케이프된 줄은 표 행으로 보지 않는다.
fn split_md_cells(line: &str) -> Option<Vec<&str>> {
    let t = line.trim();
    if t.len() < 3 {
        return None;
    }
    if t.ends_with('|') {
        let trailing_bs = t[..t.len() - 1]
            .bytes()
            .rev()
            .take_while(|&b| b == b'\\')
            .count();
        if trailing_bs % 2 == 1 {
            return None;
        }
    }
    // 파이프가 전혀 없는 일반 산문 줄은 표 행이 아니다. 이스케이프된 `\|`도 구분자가 아니다.
    let has_unescaped_pipe = {
        let mut bs_run = 0usize;
        t.bytes().any(|b| {
            if b == b'\\' {
                bs_run += 1;
                false
            } else {
                let is_delim = b == b'|' && bs_run % 2 == 0;
                bs_run = 0;
                is_delim
            }
        })
    };
    if !has_unescaped_pipe {
        return None;
    }
    let mut inner = t;
    if let Some(rest) = inner.strip_prefix('|') {
        inner = rest;
    }
    if let Some(rest) = inner.strip_suffix('|') {
        inner = rest;
    }
    if inner.is_empty() {
        return None;
    }
    let mut cells = Vec::new();
    let mut start = 0usize;
    let mut bs_run = 0usize;
    for (idx, b) in inner.bytes().enumerate() {
        if b == b'\\' {
            bs_run += 1;
        } else if b == b'|' && bs_run % 2 == 0 {
            cells.push(inner[start..idx].trim());
            start = idx + 1;
            bs_run = 0;
        } else {
            bs_run = 0;
        }
    }
    cells.push(inner[start..].trim());
    if cells
        .iter()
        .all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')))
    {
        return None;
    }
    Some(cells)
}

const RESULTS_START: &str = "<!-- klaw-results:start -->";
const RESULTS_END: &str = "<!-- klaw-results:end -->";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultsStatus {
    Completed,
    Running,
}

struct KlawResults {
    snapshot_date: String,
    status: ResultsStatus,
    law: u64,
    ordin: u64,
}

/// klaw-results 안쪽 글에서 기준일·상태·갱신일·법령/자치법규 수를 읽는다.
/// 하나라도 빠지거나 형식이 틀리면 오류를 남기고 None 을 돌려준다.
fn parse_klaw_results(name: &str, inner: &str, errs: &mut Vec<String>) -> Option<KlawResults> {
    let before = errs.len();
    let snaps = all_captures(inner, r"입력 스냅샷 기준일:\s*\*\*([^*]+)\*\*");
    let snap = match snaps.as_slice() {
        [] => {
            errs.push(format!(
                "{name}: klaw-results 안에 입력 스냅샷 기준일이 없음"
            ));
            None
        }
        [v] if is_iso_date(v.trim()) => Some(v.trim().to_string()),
        [v] => {
            errs.push(format!(
                "{name}: klaw-results 입력 스냅샷 기준일이 달력 날짜가 아님: {:?}",
                v.trim()
            ));
            None
        }
        many => {
            errs.push(format!(
                "{name}: klaw-results 입력 스냅샷 기준일이 {}개로 중복됨",
                many.len()
            ));
            None
        }
    };
    // 생성기(scripts/render_readme_results.py)가 쓰는 정확 라벨만 허용한다.
    // "미완료"·"완료 예정 · 진행 중"·"완료 아님" 같은 부분 문자열을 완료로 오독하지 않는다.
    let statuses = all_captures(inner, r"상태:\s*\*\*([^*]+)\*\*");
    let status = match statuses.as_slice() {
        [] => {
            errs.push(format!("{name}: klaw-results 안에 상태가 없음"));
            None
        }
        [v] => match v.trim() {
            "코퍼스 빌드 완료" => Some(ResultsStatus::Completed),
            "코퍼스 빌드 진행 중" => Some(ResultsStatus::Running),
            other => {
                errs.push(format!(
                    "{name}: klaw-results 상태가 생성기 정확 라벨(코퍼스 빌드 완료·코퍼스 빌드 진행 중)이 아님: {other:?}"
                ));
                None
            }
        },
        many => {
            errs.push(format!(
                "{name}: klaw-results 상태가 {}개로 중복됨",
                many.len()
            ));
            None
        }
    };
    let updates = all_captures(inner, r"지표 갱신:\s*([^\s·*]+)");
    match updates.as_slice() {
        [] => errs.push(format!("{name}: klaw-results 안에 지표 갱신일이 없음")),
        [v] if is_iso_date(v.trim()) => {}
        [v] => errs.push(format!(
            "{name}: klaw-results 지표 갱신일이 달력 날짜가 아님: {:?}",
            v.trim()
        )),
        many => errs.push(format!(
            "{name}: klaw-results 지표 갱신일이 {}개로 중복됨",
            many.len()
        )),
    }
    let mut law: Option<u64> = None;
    let mut ordin: Option<u64> = None;
    let mut law_rows = 0usize;
    let mut ordin_rows = 0usize;
    for line in inner.lines() {
        let Some(cells) = split_md_cells(line) else {
            continue;
        };
        // GFM 은 헤더(4열)보다 셀이 많은 행의 초과 셀을 잘라 4열 행으로 렌더하므로,
        // 법령/자치법규 라벨은 열 수와 무관하게 행 수를 세어 5열 우회 중복 행도 닫는다.
        // 값은 정상 4열 행에서만 읽어, 유일한 5열 행은 기존대로 건수 미확인 오류가 된다.
        if cells.first() == Some(&"법령·행정규칙 (law)") {
            law_rows += 1;
            if law_rows == 1 && cells.len() == 4 {
                law = parse_comma_u64(cells[1]);
            }
        } else if cells.first() == Some(&"자치법규 (ordin)") {
            ordin_rows += 1;
            if ordin_rows == 1 && cells.len() == 4 {
                ordin = parse_comma_u64(cells[1]);
            }
        }
    }
    if law_rows > 1 {
        errs.push(format!(
            "{name}: klaw-results 표에 법령·행정규칙 (law) 행이 {law_rows}개로 중복됨"
        ));
    }
    if ordin_rows > 1 {
        errs.push(format!(
            "{name}: klaw-results 표에 자치법규 (ordin) 행이 {ordin_rows}개로 중복됨"
        ));
    }
    if law.is_none() {
        errs.push(format!(
            "{name}: klaw-results 표에서 법령·행정규칙 (law) 건수를 읽지 못함"
        ));
    }
    if ordin.is_none() {
        errs.push(format!(
            "{name}: klaw-results 표에서 자치법규 (ordin) 건수를 읽지 못함"
        ));
    }
    if errs.len() != before {
        return None;
    }
    Some(KlawResults {
        snapshot_date: snap?,
        status: status?,
        law: law?,
        ordin: ordin?,
    })
}

/// README.md 는 klaw-results 표지가 정확히 한 쌍 있어야 하고, README.en.md 는
/// 없으면 허용하되 표지가 하나라도 있으면 같은 규칙으로 검증한다.
fn results_region_for(name: &str, txt: &str, errs: &mut Vec<String>) -> Option<String> {
    if name == "README.md" || txt.contains(RESULTS_START) || txt.contains(RESULTS_END) {
        marker_region(txt, name, "klaw-results", RESULTS_START, RESULTS_END, errs)
    } else {
        None
    }
}

/// klaw-results 스냅샷 기준일의 미래 상한(completed·running 공통). 오늘(KST)보다
/// 미래인 날짜는 오타·조작으로 보고 오류로 닫는다.
fn snapshot_future_error(name: &str, snapshot: &str) -> Option<String> {
    match default_today() {
        Ok(today) if snapshot > today.as_str() => Some(format!(
            "{name}: klaw-results 스냅샷({snapshot})이 오늘({today}, KST)보다 미래임"
        )),
        Ok(_) => None,
        Err(e) => Some(format!(
            "{name}: 오늘 날짜를 정할 수 없어 klaw-results 스냅샷({snapshot})의 미래 상한을 확인하지 못함: {e}"
        )),
    }
}

/// klaw-results 블록과 AUTO_KPI 스냅샷·수치의 정합성을 본다(P0-1).
/// completed 는 스냅샷 날짜가 AUTO_KPI 보다 오래되면 안 되고 같은 스냅샷이면
/// 법령/자치법규 수가 완전 일치해야 하며(더 새로운 스냅샷은 각 구간 기준일 명시로 허용), running 은
/// 기준일이 AUTO_KPI 보다 오래되지 않아야 하며, 두 상태 모두 기준일이 오늘(KST)보다
/// 미래면 안 된다(running 은 한정어도 있어야 한다).
fn check_results_consistency(
    name: &str,
    kpi: Option<&str>,
    results: Option<&str>,
    errs: &mut Vec<String>,
) {
    let Some(inner) = results else {
        return;
    };
    let Some(res) = parse_klaw_results(name, inner, errs) else {
        return;
    };
    let is_ko = name == "README.md";
    let kpi_snap_pat = if is_ko {
        r"입력 스냅샷 기준일:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*"
    } else {
        r"\*\*Input Snapshot:\*\*\s*(\d{4}-\d{2}-\d{2})"
    };
    let Some(kpi_snap) = kpi.and_then(|k| first_date(k, kpi_snap_pat)) else {
        errs.push(format!(
            "{name}: klaw-results 스냅샷({})과 대조할 AUTO_KPI 입력 스냅샷 날짜가 없음",
            res.snapshot_date
        ));
        return;
    };
    let kpi_laws = kpi.and_then(|k| {
        let pat = if is_ko {
            r"<h3>([\d,]+)건</h3>\s*<strong>규범 분석 완료 법령</strong><br />\s*<sub>법령·행정규칙 ([\d,]+) \+ 자치법규 ([\d,]+)</sub>"
        } else {
            r"<h3>([\d,]+)</h3>\s*<strong>Norm-Analyzed Laws</strong><br />\s*<sub>Statutes &amp; Rules ([\d,]+) \+ Ordinances ([\d,]+)</sub>"
        };
        let cap = Regex::new(pat).ok()?.captures(k)?;
        Some((parse_comma_u64(&cap[2])?, parse_comma_u64(&cap[3])?))
    });
    match res.status {
        ResultsStatus::Completed => {
            if res.snapshot_date < kpi_snap {
                errs.push(format!(
                    "{name}: klaw-results 스냅샷({})이 AUTO_KPI 스냅샷({})보다 오래됨(completed는 오래된 스냅샷 불가)",
                    res.snapshot_date, kpi_snap
                ));
            }
            if let Some(e) = snapshot_future_error(name, &res.snapshot_date) {
                errs.push(e);
            }
            if res.snapshot_date == kpi_snap {
                if let Some((law_k, ord_k)) = kpi_laws {
                    if res.law != law_k || res.ordin != ord_k {
                    errs.push(format!(
                        "{name}: klaw-results 법령·행정규칙 수({})·자치법규 수({})가 AUTO_KPI({law_k}·{ord_k}, 스냅샷 {kpi_snap})와 불일치(klaw-results 스냅샷 {})",
                        res.law, res.ordin, res.snapshot_date
                        ));
                    }
                }
            }
        }
        ResultsStatus::Running => {
            if res.snapshot_date < kpi_snap {
                errs.push(format!(
                    "{name}: klaw-results 스냅샷({})이 AUTO_KPI 스냅샷({})보다 오래됨",
                    res.snapshot_date, kpi_snap
                ));
            }
            if let Some(e) = snapshot_future_error(name, &res.snapshot_date) {
                errs.push(e);
            }
            if !inner.contains("코퍼스 빌드 진행 중") {
                errs.push(format!(
                    "{name}: klaw-results(running)에 '코퍼스 빌드 진행 중' 한정어가 없음"
                ));
            }
            if !inner.contains("1차 확정치") {
                errs.push(format!(
                    "{name}: klaw-results(running)에 '1차 확정치' 한정어가 없음"
                ));
            }
        }
    }
}

/// corpus sync 로 AUTO_KPI 스냅샷·수치가 갱신된 뒤에도 klaw-results 블록이
/// check_repo 규칙과 맞도록, 블록이 있으면 표지·필수 항목을 검사하고
/// 새 AUTO_KPI 와 어긋나면 쓰기 전에 Err 로 멈춘다(P0-2).
/// klaw-results 날짜 스탬프만 몰래 바꾸지 않는다 — 재렌더는 같은 snapshot_date 의
/// metrics 를 가진 렌더러가 수치와 함께 해야 한다.
fn check_results_ready_for_corpus_sync(
    name: &str,
    text: &str,
    new_snapshot: &str,
    new_law: u64,
    new_ordin: u64,
) -> Result<(), String> {
    let starts = text.matches(RESULTS_START).count();
    let ends = text.matches(RESULTS_END).count();
    if starts == 0 && ends == 0 {
        if name == "README.md" {
            return Err(format!(
                "{name}: klaw-results 표지가 없어 corpus sync 로 쓰지 않음(README.md 는 klaw-results 블록이 정확히 한 쌍 있어야 함)"
            ));
        }
        return Ok(());
    }
    if starts != 1 || ends != 1 {
        return Err(format!(
            "{name}: klaw-results 표지가 시작 {starts}개·끝 {ends}개로 한 쌍(1개씩)이 아니어서 쓰지 않음"
        ));
    }
    let s = text
        .find(RESULTS_START)
        .map(|i| i + RESULTS_START.len())
        .unwrap_or(0);
    let e = text.find(RESULTS_END).unwrap_or(0);
    if s > e {
        return Err(format!(
            "{name}: klaw-results 시작 표지가 끝 표지보다 뒤에 있어 쓰지 않음"
        ));
    }
    let inner = &text[s..e];
    let mut errs = Vec::new();
    let parsed = parse_klaw_results(name, inner, &mut errs);
    if !errs.is_empty() {
        return Err(format!(
            "{name}: klaw-results 블록이 불완전해 쓰지 않음: {}",
            errs.join("; ")
        ));
    }
    let Some(res) = parsed else {
        return Err(format!("{name}: klaw-results 블록을 읽지 못해 쓰지 않음"));
    };
    match res.status {
        ResultsStatus::Completed => {
            if res.snapshot_date.as_str() < new_snapshot {
                return Err(format!(
                    "{name}: corpus sync 로 AUTO_KPI 스냅샷이 {new_snapshot}가 되는데 klaw-results 스냅샷({})이 더 오래됨 — 동일 스냅샷 metrics로 klaw-results를 함께 재렌더해야 함",
                    res.snapshot_date
                ));
            }
            if let Some(e) = snapshot_future_error(name, &res.snapshot_date) {
                return Err(format!("{e} — 쓰지 않음"));
            }
            if res.snapshot_date == new_snapshot && (res.law != new_law || res.ordin != new_ordin) {
                return Err(format!(
                    "{name}: corpus sync 새 AUTO_KPI 법령 수({new_law}·{new_ordin}, 스냅샷 {new_snapshot})와 klaw-results 수치({}·{}, 스냅샷 {})가 다름 — 동일 스냅샷 metrics로 klaw-results를 함께 재렌더해야 함",
                    res.law, res.ordin, res.snapshot_date
                ));
            }
        }
        ResultsStatus::Running => {
            if res.snapshot_date.as_str() < new_snapshot {
                return Err(format!(
                    "{name}: corpus sync 로 AUTO_KPI 스냅샷이 {new_snapshot}가 되는데 klaw-results 스냅샷({})이 더 오래됨 — 날짜 스탬프만 바꾸지 않고 쓰기를 멈춤; 동일 스냅샷 metrics로 klaw-results를 먼저 재렌더해야 함",
                    res.snapshot_date
                ));
            }
            if let Some(e) = snapshot_future_error(name, &res.snapshot_date) {
                return Err(format!("{e} — 쓰지 않음"));
            }
            if !inner.contains("코퍼스 빌드 진행 중") || !inner.contains("1차 확정치") {
                return Err(format!(
                    "{name}: klaw-results(running)에 필요한 한정어('코퍼스 빌드 진행 중'·'1차 확정치')가 빠져 쓰지 않음"
                ));
            }
        }
    }
    Ok(())
}

fn check_corpus_consistency(
    name: &str,
    txt: &str,
    kpi: Option<&str>,
    corpus: Option<&str>,
    results: Option<&str>,
    errs: &mut Vec<String>,
) {
    check_results_consistency(name, kpi, results, errs);
    let is_ko = name == "README.md";
    let kpi_laws = kpi.and_then(|k| {
        let pat = if is_ko {
            r"<h3>([\d,]+)건</h3>\s*<strong>규범 분석 완료 법령</strong><br />\s*<sub>법령·행정규칙 ([\d,]+) \+ 자치법규 ([\d,]+)</sub>"
        } else {
            r"<h3>([\d,]+)</h3>\s*<strong>Norm-Analyzed Laws</strong><br />\s*<sub>Statutes &amp; Rules ([\d,]+) \+ Ordinances ([\d,]+)</sub>"
        };
        let cap = Regex::new(pat).ok()?.captures(k)?;
        Some((
            parse_comma_u64(&cap[1])?,
            parse_comma_u64(&cap[2])?,
            parse_comma_u64(&cap[3])?,
        ))
    });
    if kpi.is_some() && kpi_laws.is_none() {
        errs.push(format!(
            "{name}: AUTO_KPI 에서 규범 분석 법령 수(합계·세부)를 읽지 못함"
        ));
    }
    if let Some((tot, law_k, ord_k)) = kpi_laws {
        match law_k.checked_add(ord_k) {
            Some(sum) if sum != tot => errs.push(format!(
                "{name}: KPI 법령 합계 불일치 ({law_k} + {ord_k} != {tot})"
            )),
            None => errs.push(format!(
                "{name}: KPI 법령 합계가 u64 범위를 초과함 ({law_k} + {ord_k})"
            )),
            _ => {}
        }
    }
    let kpi_audited = kpi.and_then(|k| {
        let pat = if is_ko {
            r"<h3>([\d,]+)선언</h3>\s*<strong>Lean 4 공리 감사 통과</strong>"
        } else {
            r"<h3>([\d,]+)</h3>\s*<strong>Lean 4 Axiom Audits Passed</strong>"
        };
        let cap = Regex::new(pat).ok()?.captures(k)?;
        parse_comma_u64(&cap[1])
    });
    if kpi.is_some() && kpi_audited.is_none() {
        errs.push(format!(
            "{name}: AUTO_KPI 에서 Lean 공리 감사 선언 수를 읽지 못함"
        ));
    }
    // AUTO_KPI 블록이 있으면 전체 원문 합계 줄도 있어야 한다. 줄 자체를 지워
    // 카탈로그·문자 합계 대조를 침묵으로 빼는 것을 막는다.
    let kpi_source_totals = kpi.and_then(|k| {
        let pat = if is_ko {
            r"전체 원문 \d+개 유형 \*\*([\d,]+)건\*\*, 총 \*\*([\d,]+)자"
        } else {
            r"\*\*Full \d+-Category Source Audit:\*\* \*\*([\d,]+)\*\* catalog items, totaling \*\*([\d,]+)\*\* XML text characters"
        };
        let cap = Regex::new(pat).ok()?.captures(k)?;
        Some((parse_comma_u64(&cap[1])?, parse_comma_u64(&cap[2])?))
    });
    if kpi.is_some() && kpi_source_totals.is_none() {
        errs.push(format!(
            "{name}: AUTO_KPI 에서 전체 원문 분류 합계(카탈로그·문자 수)를 읽지 못함"
        ));
    }
    let badge_audited = Regex::new(r"Axioms_Audited(?:_law%2Badmrul)?-([\d%2C,]+)-blueviolet\.svg")
        .ok()
        .and_then(|rx| rx.captures(txt))
        .and_then(|c| parse_comma_u64(&c[1]));

    let Some(corp) = corpus else {
        return;
    };
    if badge_audited.is_none() {
        errs.push(format!("{name}: 상단 Axioms_Audited 배지 수치를 읽지 못함"));
    }
    let mut law_row: Option<(u64, u64)> = None;
    let mut ord_row: Option<(u64, u64)> = None;
    let mut law_cat: Option<(u64, u64)> = None;
    let mut admrul_cat: Option<(u64, u64)> = None;
    let mut ordin_cat: Option<(u64, u64, String)> = None;
    let mut cat_sum: Option<u64> = Some(0);
    let mut chars_sum: Option<u64> = Some(0);
    let mut audit_rows = 0usize;

    for line in corp.lines() {
        let Some(cells) = split_md_cells(line) else {
            continue;
        };
        if cells.len() == 13 {
            if cells[0] == "코퍼스" || cells[0] == "Corpus" {
                continue;
            }
            let (Some(laws), Some(audited)) = (parse_comma_u64(cells[1]), parse_comma_u64(cells[12])) else {
                errs.push(format!(
                    "{name}: 코퍼스 표 '{}' 행의 법령 수 또는 공리 감사 수 형식이 올바르지 않음",
                    cells[0]
                ));
                continue;
            };
            for (label, cell) in [("유효 인용", cells[2]), ("원문 왕복", cells[3]), ("IR 파싱", cells[4])] {
                match parse_ratio_pair(cell) {
                    Some((num, den)) => {
                        if num > den {
                            errs.push(format!(
                                "{name}: {} 행의 {label} 분자({num})가 분모({den})보다 큼",
                                cells[0]
                            ));
                        }
                    }
                    None => errs.push(format!(
                        "{name}: 코퍼스 표 '{}' 행의 {label} 비율 형식이 올바르지 않음",
                        cells[0]
                    )),
                }
            }
            if cells[0] == "법령·행정규칙" || cells[0] == "Statutes &amp; Admin. Rules" {
                law_row = Some((laws, audited));
            } else if cells[0] == "자치법규" || cells[0] == "Local Ordinances" {
                ord_row = Some((laws, audited));
            }
        } else if cells.len() == 7 {
            if cells[0] == "원문 유형" || cells[0] == "Source Category" {
                continue;
            }
            let (Some(cat), Some((body_ok, body_tot)), Some((list_ok, list_tot)), Some(chars)) = (
                parse_comma_u64(cells[1]),
                parse_ratio_pair(cells[2]),
                parse_ratio_pair(cells[3]),
                parse_comma_u64(cells[5]),
            ) else {
                errs.push(format!(
                    "{name}: 원문 분류 표 '{}' 행의 수치 형식이 올바르지 않음",
                    cells[0]
                ));
                continue;
            };
            if body_ok > body_tot || list_ok > list_tot {
                errs.push(format!(
                    "{name}: 원문 분류 '{}' XML 정상 수가 전체 파일 수보다 큼",
                    cells[0]
                ));
            }
            if body_tot > cat {
                errs.push(format!(
                    "{name}: 원문 분류 '{}' 본문 XML 수({body_tot})가 카탈로그({cat})보다 큼",
                    cells[0]
                ));
            }
            cat_sum = cat_sum.and_then(|acc| acc.checked_add(cat));
            chars_sum = chars_sum.and_then(|acc| acc.checked_add(chars));
            audit_rows += 1;
            match cells[0] {
                "법령" | "Statutes (Acts &amp; Decrees)" => law_cat = Some((cat, body_ok)),
                "행정규칙" | "Administrative Rules" => admrul_cat = Some((cat, body_ok)),
                "자치법규" | "Local Ordinances" => {
                    ordin_cat = Some((cat, body_ok, cells[6].to_string()));
                }
                _ => {}
            }
        }
    }

    if law_row.is_none() || ord_row.is_none() {
        errs.push(format!(
            "{name}: AUTO_CORPUS_REPORT 에 법령·행정규칙 또는 자치법규 집계 행이 없음"
        ));
    }
    // 원문 분류 표 전체를 지워도 필수 행 검사가 사라지지 않게, 코퍼스 블록이
    // 있으면(위에서 corpus 부재 시 반환) 필수 행을 항상 요구한다.
    if law_cat.is_none() || admrul_cat.is_none() || ordin_cat.is_none() {
        errs.push(format!(
            "{name}: 원문 분류 표에 필수 행(법령·행정규칙·자치법규)이 빠짐"
        ));
    }

    if let (Some((tot, law_k, ord_k)), Some((law_c, _)), Some((ord_c, _))) =
        (kpi_laws, law_row, ord_row)
    {
        match law_c.checked_add(ord_c) {
            Some(sum) => {
                if law_c != law_k || ord_c != ord_k || sum != tot {
                    errs.push(format!(
                        "{name}: KPI 법령 수({law_k}+{ord_k}={tot})와 코퍼스 표({law_c}+{ord_c})가 다름"
                    ));
                }
            }
            None => errs.push(format!(
                "{name}: 코퍼스 표 법령 합계가 u64 범위를 초과함 ({law_c}+{ord_c})"
            )),
        }
    }
    if let (Some(kpi_a), Some((_, law_a)), Some((_, ord_a))) = (kpi_audited, law_row, ord_row) {
        match law_a.checked_add(ord_a) {
            Some(sum) if sum != kpi_a => errs.push(format!(
                "{name}: KPI 공리 감사 합계({kpi_a})와 코퍼스 표 합계({law_a}+{ord_a})가 다름"
            )),
            None => errs.push(format!(
                "{name}: 코퍼스 표 공리 감사 합계가 u64 범위를 초과함 ({law_a}+{ord_a})"
            )),
            _ => {}
        }
    }
    if let (Some(badge_a), Some((_, law_a))) = (badge_audited, law_row) {
        if badge_a != law_a {
            errs.push(format!(
                "{name}: 상단 공리 감사 배지({badge_a})가 법령·행정규칙 감사 수({law_a})와 다름"
            ));
        }
    }
    if let (Some((law_c, _)), Some((lc, lb)), Some((ac, ab))) = (law_row, law_cat, admrul_cat) {
        match (lb.checked_add(ab), lc.checked_add(ac)) {
            (Some(body_sum), Some(cat_bound)) => {
                if law_c > body_sum || law_c > cat_bound {
                    errs.push(format!(
                        "{name}: 법령·행정규칙 분석 건수({law_c})가 정상 본문 XML({body_sum}) 또는 카탈로그({cat_bound}) 합계를 넘음"
                    ));
                }
            }
            _ => errs.push(format!(
                "{name}: 법령·행정규칙 원문 분류 합계가 u64 범위를 초과함"
            )),
        }
    }
    if let (Some((ord_c, _)), Some((oc, ob, scope))) = (ord_row, ordin_cat) {
        if ord_c > ob || ord_c > oc {
            errs.push(format!(
                "{name}: 자치법규 분석 건수({ord_c})가 정상 본문 XML({ob}) 또는 카탈로그({oc})를 넘음"
            ));
        }
        let expected_scope = if is_ko { "규범 분석" } else { "Normative analysis" };
        if ord_c > 0 && !scope.contains(expected_scope) {
            errs.push(format!(
                "{name}: 자치법규 규범 분석 건수({ord_c})가 있는데 원문 분류 처리 범위가 '{scope}'임('{expected_scope}' 필요)"
            ));
        }
    }
    if audit_rows > 0 {
        match (cat_sum, chars_sum) {
            (Some(cs), Some(chs)) => {
                if let Some((kpi_cats, kpi_chars)) = kpi_source_totals {
                    if cs != kpi_cats {
                        errs.push(format!(
                            "{name}: KPI 카탈로그 합계({kpi_cats})와 원문 분류 표 합계({cs})가 다름"
                        ));
                    }
                    if chs != kpi_chars {
                        errs.push(format!(
                            "{name}: KPI XML 문자 합계({kpi_chars})와 원문 분류 표 합계({chs})가 다름"
                        ));
                    }
                }
            }
            _ => errs.push(format!(
                "{name}: 원문 분류 표 카탈로그 또는 문자 합계가 u64 범위를 초과함"
            )),
        }
    }
}

pub fn check_repo(root: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    let warn_adj_rx =
        Regex::new(r"<!-- AUTO_CORPUS_REPORT_END -->\s*> \[!WARNING\]\n").expect("valid warning regex");
    let link_rx = Regex::new(r#"\]\(\s*([^)\s]+)(?:\s+(?:"[^"]*"|'[^']*'))?\s*\)"#)
        .expect("valid link regex");
    let ref_def_rx = Regex::new(r"(?m)^\s{0,3}\[[^\]]+\]:\s*(\S+)").expect("valid ref def regex");
    let html_link_rx = Regex::new(r#"(?i)<a\s[^>]*href\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
        .expect("valid html link regex");

    for name in ["README.md", "README.en.md"] {
        let p = root.join(name);
        let Ok(txt) = fs::read_to_string(&p) else {
            errs.push(format!("{name}: 파일을 읽을 수 없음"));
            continue;
        };

        // 자동 표지: 정확히 하나씩, 시작이 끝보다 앞.
        let kpi = marker_region(
            &txt,
            name,
            "AUTO_KPI",
            "<!-- AUTO_KPI_START -->",
            "<!-- AUTO_KPI_END -->",
            &mut errs,
        );
        let build_date = marker_region(
            &txt,
            name,
            "AUTO_BUILD_DATE",
            "<!-- AUTO_BUILD_DATE -->",
            "<!-- /AUTO_BUILD_DATE -->",
            &mut errs,
        );
        let corpus = marker_region(
            &txt,
            name,
            "AUTO_CORPUS_REPORT",
            "<!-- AUTO_CORPUS_REPORT_START -->",
            "<!-- AUTO_CORPUS_REPORT_END -->",
            &mut errs,
        );
        if name == "README.en.md" {
            marker_region(
                &txt,
                name,
                "AUTO_BUILD_REPORT",
                "<!-- AUTO_BUILD_REPORT_START -->",
                "<!-- AUTO_BUILD_REPORT_END -->",
                &mut errs,
            );
        }
        let results = results_region_for(name, &txt, &mut errs);

        if let Some(inner) = &build_date {
            let value = inner.trim();
            if !is_iso_date(value) {
                errs.push(format!(
                    "{name}: AUTO_BUILD_DATE 안 값이 달력 날짜가 아님: {value:?}"
                ));
            }
        }

        // 스냅샷·재분석 날짜는 형식이 아니라 달력 날짜인지 보고, KPI 와 코퍼스 보고가 같은 날짜를 쓰는지 본다.
        let (snap_pat, re_pat, kpi_snap_pat, kpi_re_pat) = if name == "README.md" {
            (
                r"입력 스냅샷(?: 기준일)?:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*",
                r"코퍼스 재분석 완료:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*",
                r"입력 스냅샷 기준일:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*",
                r"코퍼스 재분석 완료:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*",
            )
        } else {
            (
                r"Input snapshot:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*",
                r"Corpus reanalysis completed:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*",
                r"\*\*Input Snapshot:\*\*\s*(\d{4}-\d{2}-\d{2})",
                r"\*\*Corpus Reanalysis Completed:\*\*\s*(\d{4}-\d{2}-\d{2})",
            )
        };
        let corpus_snap = corpus.as_deref().and_then(|t| first_date(t, snap_pat));
        let corpus_re = corpus.as_deref().and_then(|t| first_date(t, re_pat));
        let kpi_snap = kpi.as_deref().and_then(|t| first_date(t, kpi_snap_pat));
        let kpi_re = kpi.as_deref().and_then(|t| first_date(t, kpi_re_pat));
        if corpus.is_some() {
            if corpus_snap.is_none() {
                errs.push(format!("{name}: AUTO_CORPUS_REPORT 안에 입력 스냅샷 날짜가 없음"));
            }
            if corpus_re.is_none() {
                errs.push(format!("{name}: AUTO_CORPUS_REPORT 안에 코퍼스 재분석 날짜가 없음"));
            }
        }
        if kpi.is_some() {
            if kpi_snap.is_none() {
                errs.push(format!("{name}: AUTO_KPI 안에 입력 스냅샷 날짜가 없음"));
            }
            if kpi_re.is_none() {
                errs.push(format!("{name}: AUTO_KPI 안에 코퍼스 재분석 날짜가 없음"));
            }
        }
        for (what, value) in [
            ("입력 스냅샷", &corpus_snap),
            ("코퍼스 재분석", &corpus_re),
            ("KPI 입력 스냅샷", &kpi_snap),
            ("KPI 코퍼스 재분석", &kpi_re),
        ] {
            if let Some(v) = value {
                if !is_iso_date(v) {
                    errs.push(format!("{name}: {what} 날짜가 달력 날짜가 아님: {v:?}"));
                }
            }
        }
        if let (Some(a), Some(b)) = (&corpus_snap, &kpi_snap) {
            if a != b {
                errs.push(format!(
                    "{name}: 코퍼스 보고 스냅샷({a})과 KPI 스냅샷({b})이 다름"
                ));
            }
        }
        if let (Some(a), Some(b)) = (&corpus_re, &kpi_re) {
            if a != b {
                errs.push(format!(
                    "{name}: 코퍼스 보고 재분석일({a})과 KPI 재분석일({b})이 다름"
                ));
            }
        }

        check_corpus_consistency(
            name,
            &txt,
            kpi.as_deref(),
            corpus.as_deref(),
            results.as_deref(),
            &mut errs,
        );

        if name == "README.md" {
            if let Some(block) = corpus.as_deref() {
                let first_header = block
                    .lines()
                    .find(|l| l.trim_start().starts_with('|'))
                    .unwrap_or("");
                for col in ["법령", "유효 인용", "원문 왕복", "IR 파싱", "Lean 감사"] {
                    if !first_header.contains(col) {
                        errs.push(format!(
                            "README.md: AUTO_CORPUS_REPORT 표 머리에 '{col}' 열이 없음"
                        ));
                    }
                }
            }
            if !warn_adj_rx.is_match(&txt) {
                errs.push("README.md: AUTO_CORPUS_REPORT_END 바로 뒤에 > [!WARNING] 상자가 없음".into());
            }
            if let Some(pos) = txt.find("### 최근 전체 빌드 결과") {
                if !txt[pos..].contains("\n---\n") {
                    errs.push(
                        "README.md: '### 최근 전체 빌드 결과' 뒤에 '\\n---\\n' 구분선이 없음".into(),
                    );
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
        }

        if txt.contains("for-the-badge") {
            errs.push(format!("{name}: for-the-badge 장식 배지가 포함되어 있음"));
        }

        // 코드·주석을 뺀 글에서 링크·제목·가치 판단어를 본다.
        let no_code = strip_inline_code(&without_fences_and_comments(&txt));
        let prose: String = no_code
            .lines()
            .filter(|l| !l.trim_start().starts_with('>'))
            .collect::<Vec<_>>()
            .join("\n");
        for bad in ["부당하다", "허점", "입법 의도"] {
            if prose.contains(bad) {
                errs.push(format!("{name}: 가치 판단어 '{bad}' 포함"));
            }
        }

        let slugs = heading_slugs(&txt);
        for heading in headings(&txt) {
            if heading.chars().any(is_emoji) {
                errs.push(format!("{name}: 제목에 이모지 포함: {heading}"));
            }
        }

        let mut targets: Vec<String> = Vec::new();
        for cap in link_rx.captures_iter(&no_code) {
            targets.push(cap[1].to_string());
        }
        for cap in ref_def_rx.captures_iter(&no_code) {
            targets.push(cap[1].to_string());
        }
        for cap in html_link_rx.captures_iter(&no_code) {
            let target = cap
                .get(1)
                .or_else(|| cap.get(2))
                .map(|m| m.as_str())
                .unwrap_or("");
            targets.push(target.to_string());
        }

        for target in targets {
            let target = target.trim();
            if target.is_empty() || target.starts_with('<') {
                continue;
            }
            // 스킴은 대소문자 구분 없이 본다(`HTTPS://`, `tel:`).
            if let Some(colon) = target.find(':') {
                let scheme = &target[..colon];
                if !scheme.is_empty()
                    && !scheme.contains('/')
                    && scheme
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
                {
                    continue;
                }
            }
            let (path_part, frag) = match target.split_once('#') {
                Some((p, f)) => (p, Some(f)),
                None => (target, None),
            };
            let decoded = percent_decode(path_part);
            if decoded.is_empty() {
                if let Some(f) = frag.filter(|f| !f.is_empty()) {
                    let anchor = percent_decode(f);
                    if !slugs.iter().any(|s| s == &anchor) {
                        errs.push(format!("{name}: 깨진 내부 앵커 #{anchor}"));
                    }
                }
                continue;
            }
            if decoded.starts_with('/') {
                errs.push(format!("{name}: 저장소 밖 절대 경로 링크 {decoded}"));
                continue;
            }
            let mut depth = 0i32;
            let mut escapes = false;
            for seg in decoded.split('/') {
                match seg {
                    "" | "." => {}
                    ".." => {
                        depth -= 1;
                        if depth < 0 {
                            escapes = true;
                        }
                    }
                    _ => depth += 1,
                }
            }
            if escapes {
                errs.push(format!("{name}: 저장소 밖으로 나가는 상대 경로 링크 {decoded}"));
                continue;
            }
            let target_path = root.join(&decoded);
            if !target_path.exists() {
                errs.push(format!("{name}: 없는 상대 경로 링크 {decoded}"));
                continue;
            }
            if let Some(f) = frag.filter(|f| !f.is_empty()) {
                // 마크다운 대상만 조각을 확인한다(코드 파일의 앵커는 여기서 다루지 않는다).
                if decoded.ends_with(".md") {
                    if let Ok(t) = fs::read_to_string(&target_path) {
                        let anchor = percent_decode(f);
                        if !heading_slugs(&t).iter().any(|s| s == &anchor) {
                            errs.push(format!("{name}: {decoded} 에 없는 조각 #{anchor}"));
                        }
                    }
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
            "--root" => match take_value(args, &mut i, "--root") {
                Ok(v) => root = PathBuf::from(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools readme-sync check [--root DIR]");
                return 0;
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

fn take_value(args: &[String], i: &mut usize, name: &str) -> Result<String, String> {
    let Some(value) = args.get(*i + 1) else {
        return Err(format!("{name} 뒤에 값이 없습니다"));
    };
    if value.starts_with('-') {
        return Err(format!("{name} 뒤에 값이 없습니다 (다음 인자 {value:?})"));
    }
    *i += 1;
    Ok(value.clone())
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
            "--log" => match take_value(args, &mut i, "--log") {
                Ok(v) => log_path = Some(PathBuf::from(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--elapsed" => {
                let value = match take_value(args, &mut i, "--elapsed") {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("{e}");
                        return 2;
                    }
                };
                match value.parse::<f64>() {
                    Ok(v) if v.is_finite() && v >= 0.0 => elapsed = v,
                    _ => {
                        eprintln!("잘못된 --elapsed 값(0 이상의 유한한 수가 아님): {value}");
                        return 2;
                    }
                }
            }
            "--date" => match take_value(args, &mut i, "--date") {
                Ok(v) => {
                    if let Err(e) = validate_iso_date(&v, "--date") {
                        eprintln!("{e}");
                        return 2;
                    }
                    date_override = Some(v)
                }
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--readme" => match take_value(args, &mut i, "--readme") {
                Ok(v) => readme = PathBuf::from(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--readme-en" => match take_value(args, &mut i, "--readme-en") {
                Ok(v) => readme_en = Some(PathBuf::from(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools readme-sync build --log FILE [options]");
                return 0;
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
    // 두 README 를 모두 계획한 뒤에 함께 쓴다(한쪽만 바뀐 채 실패하지 않게).
    let ko = match plan_ko_build(&readme, &log, elapsed, date_override.as_deref()) {
        Ok(Some(text)) => text,
        Ok(None) => {
            eprintln!("README 에 '### 최근 전체 빌드 결과' 절과 '---' 구분선이 없어 갱신하지 않음");
            return 1;
        }
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut entries = vec![(readme, ko.into_bytes())];
    if let Some(en) = readme_en {
        if !en.is_file() {
            eprintln!("--readme-en 파일이 없습니다: {}", en.display());
            return 1;
        }
        match plan_en_build(&en, &log, elapsed, date_override.as_deref()) {
            Ok(Some(text)) => entries.push((en, text.into_bytes())),
            Ok(None) => {
                eprintln!("README.en.md 에 AUTO_BUILD_REPORT 블록이 없어 갱신하지 않음");
                return 1;
            }
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
    }
    match crate::filelock::write_files_atomically(&entries) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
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
            "--snapshot" => match take_value(args, &mut i, "--snapshot") {
                Ok(v) => snapshot = Some(PathBuf::from(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--out" => match take_value(args, &mut i, "--out") {
                Ok(v) => out = Some(PathBuf::from(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--readme" => match take_value(args, &mut i, "--readme") {
                Ok(v) => readme = PathBuf::from(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--readme-en" => match take_value(args, &mut i, "--readme-en") {
                Ok(v) => readme_en = Some(PathBuf::from(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--completed-date" => match take_value(args, &mut i, "--completed-date") {
                Ok(v) => {
                    if let Err(e) = validate_iso_date(&v, "--completed-date") {
                        eprintln!("{e}");
                        return 2;
                    }
                    completed_date = Some(v)
                }
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--build-log" => match take_value(args, &mut i, "--build-log") {
                Ok(v) => build_log = Some(PathBuf::from(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools readme-sync corpus --snapshot DIR --out DIR [options]");
                return 0;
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
    // 한국어·영어 README 를 모두 계획한 뒤에 함께 쓴다.
    let ko = match plan_ko_corpus(
        &readme,
        &snap,
        &out_dir,
        completed_date.as_deref(),
        build_log.as_deref(),
    ) {
        Ok(Some(text)) => text,
        Ok(None) => {
            eprintln!("코퍼스 산출물이 없어 README 코퍼스 보고를 갱신하지 않음");
            return 1;
        }
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut entries = vec![(readme, ko.into_bytes())];
    if let Some(en) = readme_en {
        if !en.is_file() {
            eprintln!("--readme-en 파일이 없습니다: {}", en.display());
            return 1;
        }
        match plan_en_corpus(
            &en,
            &snap,
            &out_dir,
            completed_date.as_deref(),
            build_log.as_deref(),
        ) {
            Ok(Some(text)) => entries.push((en, text.into_bytes())),
            Ok(None) => {
                eprintln!("코퍼스 산출물이 없어 README.en.md 갱신을 건너뜀");
                return 1;
            }
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
    }
    match crate::filelock::write_files_atomically(&entries) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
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

    /// 스냅샷 경로는 실제로 있어야 한다(없는 경로의 라벨을 만들지 않는다).
    fn snapshot_dir(root: &Path, name: &str) -> PathBuf {
        let dir = root.join("snap").join(name);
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
            fs::write(dir.join("coverage.json"), r#"{"units":100,"parsed":90}"#).unwrap();
            if name == "law_admrul" {
                fs::write(dir.join("lake.log"), "info: axiom audit ok: 12 declarations\n").unwrap();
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
                let body: String = (0..cnt)
                    .map(|i| format!("{{\"why\":\"묵시적 특별규정\",\"i\":{i}}}\n"))
                    .collect();
                fs::write(dir.join(f), body).unwrap();
            }
        }
        let mut cats = Map::new();
        for code in ["law", "admrul", "ordin", "detc", "decc", "expc", "licbyl", "prec", "trty"] {
            let body_files = match code {
                "law" => 10,
                "admrul" | "ordin" => 5,
                "licbyl" => 0,
                _ => 1,
            };
            let catalog_records = if code == "licbyl" { 1 } else { body_files };
            let list_files = if code == "licbyl" { 1 } else { 0 };
            let missing = if code == "licbyl" { Value::Null } else { Value::from(0) };
            let mode = if code == "licbyl" { "list-only" } else { "body" };
            cats.insert(
                code.to_string(),
                serde_json::json!({
                    "catalog_records": catalog_records,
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

    fn ko_readme() -> String {
        // README.md 는 klaw-results 블록이 정확히 한 쌍 있어야 corpus sync 가 쓰기를 허용한다(validNB-1).
        format!(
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
             > [!WARNING]\n> keep warning\n\n{}\n",
            results_block("코퍼스 빌드 진행 중", "2026-12-18", 29_546, 168_111)
        )
    }

    fn en_readme() -> String {
        "[![Axioms Audited](https://img.shields.io/badge/Axioms_Audited-1-blueviolet.svg)](lean/KLawC/Audit.lean)\n\
         통합 코퍼스 **1건**에서 유효 인용 **1건**과 Lean 선언 **1건**(실행 합계) 검증.\n\
         <!-- AUTO_KPI_START -->\nold\n<!-- AUTO_KPI_END -->\n\
         > Full code verification: <!-- AUTO_BUILD_DATE -->2020-01-01<!-- /AUTO_BUILD_DATE -->\n\
         | **Statutes &amp; Administrative Rules (`law` + `admrul`)** | old |\n\
         | **Local Ordinances (`ordin`)** | old |\n\
         <details>\n<summary><b>Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules (0 resolved pairs)</b></summary>\nold\n</details>\n\
         <!-- AUTO_CORPUS_REPORT_START -->\nold\n<!-- AUTO_CORPUS_REPORT_END -->\n\
         <!-- AUTO_BUILD_REPORT_START -->\nold\n<!-- AUTO_BUILD_REPORT_END -->\n"
            .to_string()
    }

    #[test]
    fn build_log_reads_only_last_run_and_crlf() {
        let dir = temp_dir("log");
        let log = dir.join("check.log");
        fs::write(
            &log,
            "PASS: 옛 시험\nDONE: 0. 옛 단계 (3s)\n총 실행 시간: 99s\nCHECK OK\n\
             PASS: a\nPASS: b\nDONE: 1. 빌드 (12s)\n총 실행 시간: 20s\n\
             info: axiom audit ok: 837 declarations\nlean warnings: 3\nCHECK FAILED\n",
        )
        .unwrap();
        let r = parse_build_log(&log).unwrap();
        // 두 상태가 모두 있으면 나중 줄이 그 실행의 결과다.
        assert_eq!(r.status, "CHECK FAILED");
        // 옛 실행의 값이 아니라 마지막 실행 값
        assert_eq!(r.total, "20");
        assert_eq!(r.audit, "837");
        assert_eq!(r.warnings, "3");
        assert_eq!(r.passed_tests, 2);
        assert_eq!(r.phases.len(), 1);

        let crlf = dir.join("crlf.log");
        fs::write(
            &crlf,
            "PASS: a\r\nDONE: 1. 빌드 (12s)\r\n총 실행 시간: 20s\r\nlean warnings: 3\r\nCHECK OK\r\n",
        )
        .unwrap();
        let r2 = parse_build_log(&crlf).unwrap();
        assert_eq!(r2.status, "CHECK OK");
        assert_eq!(r2.total, "20");
        assert_eq!(r2.warnings, "3");
        assert_eq!(r2.phases.len(), 1);
        assert_eq!(r2.passed_tests, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_cli_rejects_bad_elapsed_and_bad_dates() {
        let dir = temp_dir("buildargs");
        let readme = dir.join("README.md");
        fs::write(&readme, "### 최근 전체 빌드 결과\n\nold\n\n---\n\n## 다음\n").unwrap();
        let log = dir.join("check.log");
        fs::write(&log, "CHECK OK\n").unwrap();
        let args = |extra: &[&str]| {
            let mut v: Vec<String> = vec![
                "--log".into(),
                log.to_string_lossy().into_owned(),
                "--readme".into(),
                readme.to_string_lossy().into_owned(),
            ];
            v.extend(extra.iter().map(|s| s.to_string()));
            v
        };
        assert_eq!(run_build(&args(&["--elapsed", "NaN"])), 2);
        assert_eq!(run_build(&args(&["--elapsed", "-5"])), 2);
        assert_eq!(run_build(&args(&["--elapsed", "inf"])), 2);
        assert_eq!(run_build(&args(&["--date", "2026-13-01"])), 2);
        assert_eq!(run_build(&args(&["--elapsed"])), 2);
        assert_eq!(run_build(&args(&["--elapsed", "20", "--date", "2026-12-14"])), 0);
        let got = fs::read_to_string(&readme).unwrap();
        assert!(got.contains("전체 20초"), "{got}");
        assert!(got.contains("2026-12-14"));
        assert!(!got.contains("nan"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ko_build_heading_at_file_start_reports_success() {
        let dir = temp_dir("ko-head");
        let readme = dir.join("README.md");
        fs::write(&readme, "### 최근 전체 빌드 결과\n\nold\n\n---\n\n## 다음\n").unwrap();
        let log = dir.join("check.log");
        fs::write(&log, "CHECK OK\n").unwrap();
        assert!(update_readme_ko_build(&readme, &log, 1.0, Some("2026-12-14")).unwrap());
        let got = fs::read_to_string(&readme).unwrap();
        assert!(got.starts_with("### 최근 전체 빌드 결과"));
        assert!(got.contains("## 다음"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn en_build_without_report_block_is_not_success() {
        let dir = temp_dir("en-noblock");
        let readme = dir.join("README.en.md");
        fs::write(
            &readme,
            "> run: <!-- AUTO_BUILD_DATE -->2020-01-01<!-- /AUTO_BUILD_DATE -->\n",
        )
        .unwrap();
        let log = dir.join("check.log");
        fs::write(&log, "CHECK OK\n").unwrap();
        assert!(!update_readme_en_build(&readme, &log, 1.0, Some("2026-12-14")).unwrap());
        // 보고서 블록이 없으면 날짜도 바꾸지 않는다(부분 갱신 금지).
        let got = fs::read_to_string(&readme).unwrap();
        assert!(got.contains("2020-01-01"));
        let _ = fs::remove_dir_all(&dir);
    }


    #[test]
    fn ko_corpus_updates_kpi_tables_and_preserves_warning_and_build_date() {
        let root = temp_dir("ko-corpus");
        let out = make_synthetic_corpus(&root);
        let snap = snapshot_dir(&root, "2026-12-09");
        let readme = root.join("README.md");
        fs::write(&readme, ko_readme()).unwrap();

        assert!(update_readme_ko_corpus(&readme, &snap, &out, Some("2026-12-12"), None).unwrap());
        // Idempotent second run
        assert!(update_readme_ko_corpus(&readme, &snap, &out, Some("2026-12-12"), None).unwrap());

        let got = fs::read_to_string(&readme).unwrap();
        assert!(got.contains("<h3>20건</h3>"));
        assert!(got.contains("<h3>180문장</h3>"));
        assert!(got.contains("<h3>12선언</h3>"));
        assert!(got.contains("Across **20** statutes, administrative rules, and local ordinances, it verified **20** cross-references and audited **12** Lean 4 declarations"));
        assert!(got.contains("<!-- AUTO_BUILD_DATE -->2020-01-01<!-- /AUTO_BUILD_DATE -->"));
        assert!(got.contains("| **법령·행정규칙 통합 (`law` + `admrul`)** | **15건** |"));
        assert!(got.contains("| **자치법규 전체 (`ordin`)** | **5건** |"));
        assert!(got.contains("법령·행정규칙의 논리·배타 조건 해소 세부 내역 (2건)"));
        assert!(got.contains("Axioms_Audited-12-blueviolet.svg"));
        assert!(got.contains("> [!WARNING]\n> keep warning"));
        assert!(got.contains("입력 스냅샷: **2026-12-09** · 코퍼스 재분석 완료: **2026-12-12**"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corpus_requires_every_automatic_slot() {
        let root = temp_dir("corpus-slots");
        let out = make_synthetic_corpus(&root);
        let snap = snapshot_dir(&root, "2026-12-09");
        let readme = root.join("README.md");
        let partial = "| 검증 대상 코퍼스 |\n<!-- AUTO_CORPUS_REPORT_START -->\n<!-- AUTO_CORPUS_REPORT_END -->\n";
        fs::write(&readme, partial).unwrap();
        let err = plan_ko_corpus(&readme, &snap, &out, Some("2026-12-12"), None).unwrap_err();
        assert!(err.contains("AUTO_KPI 블록"), "{err}");
        assert!(err.contains("해소 세부 내역"), "{err}");
        assert!(err.contains("Axioms_Audited 배지"), "{err}");
        // 일부만 바뀌지 않는다
        assert_eq!(fs::read_to_string(&readme).unwrap(), partial);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corpus_replaces_every_duplicate_block() {
        let root = temp_dir("corpus-dups");
        let out = make_synthetic_corpus(&root);
        let snap = snapshot_dir(&root, "2026-12-09");
        let readme = root.join("README.md");
        let mut body = ko_readme();
        body.push_str("<!-- AUTO_CORPUS_REPORT_START -->\n낡은 사본\n<!-- AUTO_CORPUS_REPORT_END -->\n");
        fs::write(&readme, &body).unwrap();
        let updated = plan_ko_corpus(&readme, &snap, &out, Some("2026-12-12"), None)
            .unwrap()
            .unwrap();
        assert_eq!(updated.matches("<!-- AUTO_CORPUS_REPORT_START -->").count(), 2);
        assert!(!updated.contains("낡은 사본"), "중복 블록이 낡은 채 남음");
        assert_eq!(updated.matches("입력 스냅샷: **2026-12-09**").count(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corpus_writes_ko_and_en_together_or_not_at_all() {
        let root = temp_dir("corpus-pair");
        let out = make_synthetic_corpus(&root);
        let snap = snapshot_dir(&root, "2026-12-09");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        let before = ko_readme();
        fs::write(&ko, &before).unwrap();
        // 영어 README 에 자동 표지가 없다.
        fs::write(&en, "## English\n").unwrap();
        let code = run_corpus(&[
            "--snapshot".into(),
            snap.to_string_lossy().into_owned(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
            "--readme".into(),
            ko.to_string_lossy().into_owned(),
            "--readme-en".into(),
            en.to_string_lossy().into_owned(),
            "--completed-date".into(),
            "2026-12-12".into(),
        ]);
        assert_eq!(code, 1);
        assert_eq!(
            fs::read_to_string(&ko).unwrap(),
            before,
            "영어 갱신이 실패하면 한국어 README 도 바뀌지 않아야 한다"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn metrics_reject_silent_zero_and_impossible_percentages() {
        let root = temp_dir("metrics-bad");
        let out = root.join("out");
        for name in ["law", "ordin"] {
            fs::create_dir_all(out.join(name)).unwrap();
            fs::write(out.join(name).join("summary.json"), r#"{"laws":-3}"#).unwrap();
            fs::write(out.join(name).join("coverage.json"), r#"{"units":1,"parsed":1}"#).unwrap();
        }
        // 음수·문자열은 조용히 0 이 되지 않는다.
        assert!(load_corpus_metrics(&out, "law").is_err());
        fs::write(out.join("law").join("summary.json"), r#"{"laws":"많음"}"#).unwrap();
        assert!(load_corpus_metrics(&out, "law").is_err());
        // coverage.json 이 없으면 오류
        fs::write(out.join("law").join("summary.json"), r#"{"laws":3}"#).unwrap();
        fs::remove_file(out.join("law").join("coverage.json")).unwrap();
        assert!(load_corpus_metrics(&out, "law")
            .unwrap_err()
            .contains("coverage.json"));
        // 분자가 분모보다 크면 표로 만들지 않는다
        fs::write(out.join("law").join("coverage.json"), r#"{"units":100,"parsed":120}"#).unwrap();
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        assert!(check_metrics("law", &m).is_err());
        // 법령 0건인데 단위가 있으면 표로 만들지 않는다
        fs::write(out.join("law").join("coverage.json"), r#"{"units":100,"parsed":90}"#).unwrap();
        fs::write(out.join("law").join("summary.json"), r#"{"laws":0}"#).unwrap();
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        assert!(check_metrics("law", &m).is_err());
        // 양성 대조(BLK-1): 충돌 후보 0건이어도 해소 쌍·독립 검사기 충돌
        // (수치·정의·farkas)이 양수인 것은 정상 산출물이라 통과한다(INV-10).
        fs::write(out.join("law").join("summary.json"), r#"{"laws":3}"#).unwrap();
        for name in [
            "definition_conflicts.jsonl",
            "quantity_conflicts.jsonl",
            "farkas_conflicts.jsonl",
            "resolved.jsonl",
        ] {
            fs::write(out.join("law").join(name), "{\"i\":0}\n").unwrap();
        }
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        assert_eq!(m.conflicts, 0);
        assert!(check_metrics("law", &m).is_ok());
        for name in [
            "quantity_conflicts.jsonl",
            "farkas_conflicts.jsonl",
            "resolved.jsonl",
        ] {
            fs::remove_file(out.join("law").join(name)).unwrap();
        }
        // 법령 0건인데 충돌 후보·해소 쌍이 있으면 표로 만들지 않는다(#789 NB-1)
        fs::remove_file(out.join("law").join("definition_conflicts.jsonl")).unwrap();
        fs::write(
            out.join("law").join("coverage.json"),
            r#"{"units":0,"parsed":0}"#,
        )
        .unwrap();
        fs::write(out.join("law").join("summary.json"), r#"{"laws":0}"#).unwrap();
        fs::write(out.join("law").join("conflicts.jsonl"), "{\"i\":0}\n").unwrap();
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        let err = check_metrics("law", &m).unwrap_err();
        assert!(err.contains("법령 0건"), "{err}");
        fs::remove_file(out.join("law").join("conflicts.jsonl")).unwrap();
        fs::write(out.join("law").join("resolved.jsonl"), "{\"i\":0}\n").unwrap();
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        assert!(check_metrics("law", &m).is_err());
        // 음성 대조(NB-1): 법령 0건인데 파생 결함·후보·독립 충돌만 양수여도
        // 침묵 통과하지 않는다(INV-03·INV-10).
        fs::remove_file(out.join("law").join("resolved.jsonl")).unwrap();
        for name in [
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "farkas_conflicts.jsonl",
            "typing.jsonl",
        ] {
            fs::write(out.join("law").join(name), "{\"i\":0}\n").unwrap();
            let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
            let err = check_metrics("law", &m).unwrap_err();
            assert!(err.contains("법령 0건"), "{name}: {err}");
            fs::remove_file(out.join("law").join(name)).unwrap();
        }
        for summary in [
            r#"{"laws":0,"faults":{"A/structural":1}}"#,
            r#"{"laws":0,"faults":{"M/delegationUnreceived":1}}"#,
        ] {
            fs::write(out.join("law").join("summary.json"), summary).unwrap();
            let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
            let err = check_metrics("law", &m).unwrap_err();
            assert!(err.contains("법령 0건"), "{summary}: {err}");
        }
        // 음성 대조(NB-1): 법령 0건인데 인용만 양수여도(단위·왕복 0)
        // 침묵 통과하지 않는다(INV-03·INV-10).
        fs::write(
            out.join("law").join("summary.json"),
            r#"{"laws":0,"refs":1,"refs_ok":1}"#,
        )
        .unwrap();
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        assert_eq!((m.laws, m.units, m.roundtrip_checked), (0, 0, 0));
        assert_eq!(m.refs, 1);
        let err = check_metrics("law", &m).unwrap_err();
        assert!(err.contains("법령 0건"), "{err}");
        // 음성 대조(NB-1): 법령 0건인데 원문 왕복만 양수여도(단위·인용 0)
        // 침묵 통과하지 않는다(INV-03·INV-10).
        fs::write(
            out.join("law").join("summary.json"),
            r#"{"laws":0,"roundtrip_checked":1,"roundtrip_ok":1}"#,
        )
        .unwrap();
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        assert_eq!((m.laws, m.units, m.refs), (0, 0, 0));
        assert_eq!(m.roundtrip_checked, 1);
        let err = check_metrics("law", &m).unwrap_err();
        assert!(err.contains("법령 0건"), "{err}");
        // 양성 대조(INV-10): 법령이 있고 인용·왕복이 양수인 정상 산출물은 통과한다.
        fs::write(
            out.join("law").join("summary.json"),
            r#"{"laws":1,"refs":1,"refs_ok":1,"roundtrip_checked":1,"roundtrip_ok":1}"#,
        )
        .unwrap();
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        assert!(check_metrics("law", &m).is_ok());
        // 양성 대조(BLK-1): 법령·단위가 있고 충돌 후보만 0건인 채 해소 쌍이
        // 양수면 전건 해소된 정상 산출물이라 통과한다(INV-10).
        fs::write(out.join("law").join("summary.json"), r#"{"laws":3}"#).unwrap();
        fs::write(
            out.join("law").join("coverage.json"),
            r#"{"units":100,"parsed":90}"#,
        )
        .unwrap();
        fs::write(out.join("law").join("resolved.jsonl"), "{\"i\":0}\n").unwrap();
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        assert_eq!(m.conflicts, 0);
        assert!(check_metrics("law", &m).is_ok());
        // 양성 대조: 충돌 후보와 해소 쌍이 함께 있어도 통과한다(INV-10)
        fs::write(out.join("law").join("conflicts.jsonl"), "{\"i\":0}\n").unwrap();
        let m = load_corpus_metrics(&out, "law").unwrap().unwrap();
        assert!(check_metrics("law", &m).is_ok());
        // 양성 대조(BLK-1): DOC_SCOPES 범주(판례)에서도 충돌 후보 0건 +
        // 해소 쌍·독립 충돌 양수가 corpus 표 생성을 통과한다(INV-10).
        let prec = out.join("prec");
        fs::create_dir_all(&prec).unwrap();
        fs::write(
            prec.join("summary.json"),
            r#"{"doc":"prec","laws":3,"refs":2,"refs_ok":2}"#,
        )
        .unwrap();
        fs::write(prec.join("coverage.json"), r#"{"units":100,"parsed":90}"#).unwrap();
        for name in [
            "resolved.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "farkas_conflicts.jsonl",
        ] {
            fs::write(prec.join(name), "{\"i\":0}\n").unwrap();
        }
        let table = format_doc_kinds_ko(&out).unwrap();
        assert!(table.contains("판례"), "{table}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_status_must_be_ok_and_from_the_same_snapshot() {
        let root = temp_dir("build-status");
        let out = make_synthetic_corpus(&root);
        let snap = snapshot_dir(&root, "2026-12-09");
        let readme = root.join("README.md");
        fs::write(&readme, ko_readme()).unwrap();
        // 빌드가 실패로 끝난 산출물은 README 에 적지 않는다.
        fs::write(
            out.join("build_status.json"),
            serde_json::json!({"result": "failed", "snap": snap.to_string_lossy()}).to_string(),
        )
        .unwrap();
        assert!(plan_ko_corpus(&readme, &snap, &out, Some("2026-12-12"), None).is_err());
        // 다른 스냅샷으로 만든 지표를 이 스냅샷 이름으로 적지 않는다.
        fs::write(
            out.join("build_status.json"),
            serde_json::json!({"result": "ok", "snap": "/var/lib/klaw/snap/2026-12-01"}).to_string(),
        )
        .unwrap();
        let err = plan_ko_corpus(&readme, &snap, &out, Some("2026-12-12"), None).unwrap_err();
        assert!(err.contains("2026-12-01"), "{err}");
        // 같은 스냅샷으로 만든 성공 산출물은 통과한다.
        fs::write(
            out.join("build_status.json"),
            serde_json::json!({"result": "ok", "snap": snap.to_string_lossy()}).to_string(),
        )
        .unwrap();
        assert!(plan_ko_corpus(&readme, &snap, &out, Some("2026-12-12"), None)
            .unwrap()
            .is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn jsonl_counts_valid_unique_rows_only() {
        let dir = temp_dir("jsonl");
        let p = dir.join("conflicts.jsonl");
        fs::write(&p, "{\"a\":1}\n{\"a\":1}\n\n{\"b\":2}\n").unwrap();
        assert_eq!(count_jsonl(&p).unwrap(), 2);
        fs::write(&p, "{\"a\":1}\n깨진 줄\n").unwrap();
        assert!(count_jsonl(&p).is_err());
        fs::write(&p, "").unwrap();
        assert_eq!(count_jsonl(&p).unwrap(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shard_detection_sorts_numerically_and_ignores_backup_dirs() {
        let root = temp_dir("shard-order");
        let law = root.join("law_admrul");
        for n in 2..=10u64 {
            let s = law.join(format!("p{n}"));
            fs::create_dir_all(&s).unwrap();
            fs::write(
                s.join("summary.json"),
                format!("{{\"laws\":1,\"refs\":{n},\"refs_ok\":0,\"roundtrip_checked\":0,\"roundtrip_ok\":0}}"),
            )
            .unwrap();
            fs::write(s.join("coverage.json"), r#"{"units":1,"parsed":1}"#).unwrap();
        }
        // `p2026` 백업 디렉터리는 샤드가 아니다(합산 대상이 아님).
        fs::create_dir_all(law.join("p2026")).unwrap();
        fs::write(law.join("p2026/summary.json"), "{\"laws\":999,\"refs\":999}").unwrap();
        // 상위를 가리키는 심볼릭 링크는 따라가지 않는다.
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&law, law.join("p11"));
        let dirs = shard_dirs(&law).unwrap();
        let names: Vec<String> = dirs
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        // 문자열 순서가 아니라 숫자 순서다(p2 가 p10 보다 앞).
        assert_eq!(
            names,
            (2..=10).map(|n| format!("p{n}")).collect::<Vec<String>>()
        );
        // 번호가 이어지지 않으면 합산하지 않는다.
        fs::create_dir_all(law.join("p20")).unwrap();
        assert!(shard_dirs(&law).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn shard_metrics_sum_laws_and_fail_on_missing_shard_summary() {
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
        let m = load_corpus_metrics(&root, "law").unwrap().unwrap();
        // 샤드는 법령을 나눠 맡으므로 법령 수도 합한다.
        assert_eq!(m.laws, 18);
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
        fs::write(law.join("p01/conflicts.jsonl"), "{\"i\":1}\n{\"i\":2}\n").unwrap();
        let m2 = load_corpus_metrics(&root, "law").unwrap().unwrap();
        assert_eq!(m2.laws, 18);
        assert_eq!(m2.roundtrip_checked, 14);
        assert_eq!(m2.roundtrip_ok, 12);
        assert_eq!(m2.conflicts, 3);
        assert_eq!(m2.audit_declarations, 24);
        // summary.json 이 없는 샤드는 합산하지 않고 실패한다.
        fs::create_dir_all(law.join("p02")).unwrap();
        assert!(load_corpus_metrics(&root, "law").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_label_needs_a_real_path_and_a_calendar_date() {
        let root = temp_dir("snap-label");
        assert_eq!(
            snapshot_label(&snapshot_dir(&root, "2026-12-14")).unwrap(),
            "2026-12-14"
        );
        // 날짜처럼 생긴 첫 부분이 아니라, 달력 날짜로 읽히는 마지막 부분을 쓴다.
        assert_eq!(
            snapshot_label(&snapshot_dir(&root, "backup20260101-snap-2026-12-14")).unwrap(),
            "2026-12-14"
        );
        assert!(snapshot_label(Path::new("/no/such/2026-12-14")).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn audit_count_uses_newest_log_and_counts_a_file_once() {
        let dir = temp_dir("audit-count");
        fs::write(dir.join("lake.log"), "axiom audit ok: 5 declarations\n").unwrap();
        fs::create_dir_all(dir.join("lean")).unwrap();
        // 더 새로운 로그가 있으면 낡은 로그 값을 쓰지 않는다.
        fs::write(dir.join("lean/lake.log"), "axiom audit ok: 9 declarations\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("lake.log"), "axiom audit ok: 5 declarations\n").unwrap();
        assert_eq!(audit_count(&dir).unwrap(), 5);
        // 같은 파일을 다른 표기로 두 번 세지 않는다.
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(dir.join("lake.log"), dir.join("audit.log"));
        assert_eq!(audit_count(&dir).unwrap(), 5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_log_audits_are_assigned_by_scope_not_by_order() {
        let dir = temp_dir("audit-scope");
        let log = dir.join("kbuild.log");
        fs::write(
            &log,
            "[kbuild] lake build ordin: start\naxiom audit ok: 40 declarations\n\
             [kbuild] lake build law: start\naxiom audit ok: 7 declarations\n",
        )
        .unwrap();
        let audits = extract_build_log_audits(Some(&log)).unwrap();
        assert_eq!(first_scope_audit(&audits, "law"), Some(7));
        assert_eq!(sum_scope_audits(&audits, "ordin"), (40, 1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_audit_rejects_table_breaking_codes_and_impossible_counts() {
        let root = temp_dir("source-audit");
        let mut cats = Map::new();
        cats.insert(
            "law|x".to_string(),
            serde_json::json!({
                "catalog_records": 1,
                "body": {"files": 1, "xml_valid": 1, "text_characters": 1},
                "list": {"files": 0, "xml_valid": 0, "text_characters": 0},
            }),
        );
        let audit = serde_json::json!({"semantic_scope": ["law+admrul"], "categories": cats});
        let obj = audit.as_object().unwrap().clone();
        assert!(format_source_audit(&obj, &[], false).is_err());

        let mut cats = Map::new();
        cats.insert(
            "law".to_string(),
            serde_json::json!({
                "catalog_records": 1,
                "body": {"files": 1, "xml_valid": 2, "text_characters": 1},
                "list": {"files": 0, "xml_valid": 0, "text_characters": 0},
            }),
        );
        let audit = serde_json::json!({"semantic_scope": ["law+admrul"], "categories": cats});
        let obj = audit.as_object().unwrap().clone();
        assert!(format_source_audit(&obj, &[], false).is_err());

        let mut cats = Map::new();
        cats.insert(
            "law".to_string(),
            serde_json::json!({
                "catalog_records": 1,
                "body_missing_records": 5,
                "body": {"files": 1, "xml_valid": 1, "text_characters": 1},
                "list": {"files": 0, "xml_valid": 0, "text_characters": 0},
            }),
        );
        let audit = serde_json::json!({"semantic_scope": ["law+admrul"], "categories": cats});
        let obj = audit.as_object().unwrap().clone();
        assert!(format_source_audit(&obj, &[], false).is_err());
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
        let snap = snapshot_dir(&root, "2026-12-09");
        let readme_en = root.join("README.en.md");
        fs::write(&readme_en, en_readme()).unwrap();
        let log = root.join("check.log");
        fs::write(
            &log,
            "PASS: a\nPASS: b\n총 실행 시간: 140s\ninfo: axiom audit ok: 837 declarations\nlean warnings: 3\nCHECK OK\n",
        )
        .unwrap();

        assert!(update_readme_en_corpus(&readme_en, &snap, &out, Some("2026-12-12"), None).unwrap());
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
    fn slugs_handle_duplicates_titles_links_and_setext() {
        assert_eq!(github_slug("소개"), "소개");
        assert_eq!(github_slug("[링크](https://example.com/x) 제목"), "링크-제목");
        assert_eq!(
            heading_slugs("# 소개\n\n## 소개\n\n## 소개\n"),
            vec!["소개".to_string(), "소개-1".into(), "소개-2".into()]
        );
        assert_eq!(heading_slugs("밑줄 제목\n=====\n\n본문\n"), vec!["밑줄-제목"]);
        assert_eq!(
            heading_slugs("## 설계 원칙과 등급 체계\n"),
            vec!["설계-원칙과-등급-체계"]
        );
        // 펜스 안의 `# 제목` 은 제목이 아니다.
        assert!(heading_slugs("```\n# 제목\n```\n").is_empty());
        // 들여쓰기 4칸과 info string 안 백틱은 펜스가 아니므로 뒤쪽 제목이 코드로 숨지 않는다 (#912).
        assert!(without_fences_and_comments("    ```\n# 제목\n").contains("# 제목"));
        assert!(without_fences_and_comments("```rust `x`\n# 제목\n").contains("# 제목"));
        assert!(!without_fences_and_comments("```rust\n# 제목\n```\n").contains("# 제목"));
        assert!(
            without_fences_and_comments("<!--\n```\n-->\n# 제목\n").contains("# 제목"),
            "HTML 주석 안의 ``` 가 닫히지 않은 펜스를 열면 안 된다"
        );
    }

    #[test]
    fn check_rejects_inverted_duplicate_markers_and_invalid_dates() {
        let dir = temp_dir("check-markers");
        let ko = dir.join("README.md");
        let en = dir.join("README.en.md");
        fs::write(
            &ko,
            "<!-- AUTO_KPI_END -->\n<!-- AUTO_KPI_START -->\n\
             > 실행일 <!-- AUTO_BUILD_DATE -->2026-99-99<!-- /AUTO_BUILD_DATE -->\n\
             <!-- AUTO_CORPUS_REPORT_START -->\n입력 스냅샷: **2026-99-99** · 코퍼스 재분석 완료: **2026-99-99**\n\
             | 검증 대상 코퍼스 | 법령 | 유효 인용 | 원문 왕복 | IR 파싱 | Lean 감사 |\n\
             <!-- AUTO_CORPUS_REPORT_END -->\n\
             > [!WARNING]\n### 최근 전체 빌드 결과\n---\n### 한계\n### 다음\n\
             <!-- AUTO_CORPUS_REPORT_START -->\n또 하나\n<!-- AUTO_CORPUS_REPORT_END -->\n",
        )
        .unwrap();
        fs::write(
            &en,
            "<!-- AUTO_KPI_START -->\n<!-- AUTO_KPI_END -->\n\
             <!-- AUTO_BUILD_DATE -->2026-12-14<!-- /AUTO_BUILD_DATE -->\n\
             <!-- AUTO_CORPUS_REPORT_START -->\nInput snapshot: **2026-99-99** · Corpus reanalysis completed: **2026-12-14**\n<!-- AUTO_CORPUS_REPORT_END -->\n\
             <!-- AUTO_BUILD_REPORT_START -->\n<!-- AUTO_BUILD_REPORT_END -->\n",
        )
        .unwrap();
        let errs = check_repo(&dir);
        assert!(
            errs.iter()
                .any(|e| e.contains("AUTO_KPI 시작 표지가 끝 표지보다 뒤")),
            "{errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("AUTO_CORPUS_REPORT 시작 표지가 2개")),
            "{errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("AUTO_BUILD_DATE 안 값이 달력 날짜가 아님")),
            "{errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("입력 스냅샷 날짜가 달력 날짜가 아님")),
            "{errs:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_links_cover_schemes_absolute_escapes_percent_and_fragments() {
        let dir = temp_dir("check-links");
        fs::create_dir_all(dir.join("docs")).unwrap();
        fs::write(dir.join("docs/x.md"), "# 제목\n\n## 세부\n").unwrap();
        fs::write(dir.join("docs/한글.md"), "# 한글\n").unwrap();
        let ko = dir.join("README.md");
        let en = dir.join("README.en.md");
        let body = "[절대](/etc/passwd) [밖](../secret) [스킴](HTTPS://example.com) [전화](tel:120) \
                    [한글](docs/%ED%95%9C%EA%B8%80.md) [조각](docs/x.md#세부) [없는조각](docs/x.md#없음) \
                    [참조][ref1] <a href=\"docs/no_such.md\">html</a> `[코드](docs/없음.md)`\n\n[ref1]: docs/also_missing.md\n";
        fs::write(&ko, body).unwrap();
        fs::write(&en, body).unwrap();
        let errs = check_repo(&dir);
        assert!(
            errs.iter().any(|e| e.contains("저장소 밖 절대 경로 링크 /etc/passwd")),
            "{errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("저장소 밖으로 나가는 상대 경로 링크 ../secret")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("docs/x.md 에 없는 조각 #없음")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("없는 상대 경로 링크 docs/no_such.md")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("없는 상대 경로 링크 docs/also_missing.md")),
            "{errs:?}"
        );
        // 외부 스킴·tel·퍼센트 인코딩한 한글 경로·있는 조각·코드 안 링크는 문제가 아니다.
        for good in [
            "HTTPS://example.com",
            "tel:120",
            "docs/%ED%95%9C%EA%B8%80.md",
            "docs/x.md#세부",
            "docs/없음.md",
        ] {
            assert!(
                !errs.iter().any(|e| e.contains(good)),
                "{good} => {errs:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_value_words_and_emoji_skip_code_and_quotes() {
        let dir = temp_dir("check-words");
        let ko = dir.join("README.md");
        let en = dir.join("README.en.md");
        let body = "`부당하다`\n> 허점\n\n## ⭐ 제목\n\n## 정상 제목\n";
        fs::write(&ko, body).unwrap();
        fs::write(&en, "## Normal\n").unwrap();
        let errs = check_repo(&dir);
        assert!(
            errs.iter().any(|e| e.contains("제목에 이모지 포함")),
            "{errs:?}"
        );
        // 코드·인용 안의 판단어는 세지 않는다.
        assert!(
            !errs.iter().any(|e| e.contains("가치 판단어")),
            "{errs:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_repo_readmes_pass_check_and_survive_roundtrip_sync() {
        let _sg_iso = crate::sensitive_guard::isolate_local_patterns();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let errs = check_repo(&repo);
        assert!(errs.is_empty(), "check_repo errors: {errs:?}");

        let tmp = temp_dir("real-roundtrip");
        let out = make_synthetic_corpus(&tmp);
        let snap = snapshot_dir(&tmp, "2026-12-14");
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

        assert!(update_readme_ko_corpus(&ko_copy, &snap, &out, Some("2026-12-14"), None).unwrap());
        assert!(update_readme_ko_build(&ko_copy, &log, 10.0, Some("2026-12-14")).unwrap());
        assert!(update_readme_en_corpus(&en_copy, &snap, &out, Some("2026-12-14"), None).unwrap());
        assert!(update_readme_en_build(&en_copy, &log, 10.0, Some("2026-12-14")).unwrap());

        let ko_after = fs::read_to_string(&ko_copy).unwrap();
        assert!(ko_after.contains("입력 스냅샷: **2026-12-14**"));
        assert!(ko_after.contains("<h3>20건</h3>"));
        assert!(ko_after.contains("전체 코드 검증 실행일: **2026-12-14**"));
        assert!(ko_after.contains("837개 선언 통과"));
        assert!(ko_after.contains("Axioms_Audited_law%2Badmrul-12-blueviolet.svg"));
        assert!(!ko_after.contains("독립 Python/분석 시험"));
        assert!(ko_after.contains("<!-- AUTO_CORPUS_REPORT_END -->\n\n> [!WARNING]"));
        assert!(ko_after.contains("\n### 한계\n"));

        let en_after = fs::read_to_string(&en_copy).unwrap();
        assert!(en_after.contains("<h3>20</h3>"));
        assert!(en_after.contains("- **Run Date:** 2026-12-14"));
        assert!(en_after.contains("837 declarations passed (0 Lean warnings)"));
        assert!(en_after.contains("Axioms_Audited_law%2Badmrul-12-blueviolet.svg"));
        assert!(!en_after.contains("Python / Analysis Suites"));

        let mut post_errs = Vec::new();
        for (name, body) in [("README.md", &ko_after), ("README.en.md", &en_after)] {
            let kpi = marker_region(
                body,
                name,
                "AUTO_KPI",
                "<!-- AUTO_KPI_START -->",
                "<!-- AUTO_KPI_END -->",
                &mut post_errs,
            );
            let corp = marker_region(
                body,
                name,
                "AUTO_CORPUS_REPORT",
                "<!-- AUTO_CORPUS_REPORT_START -->",
                "<!-- AUTO_CORPUS_REPORT_END -->",
                &mut post_errs,
            );
            let res = results_region_for(name, body, &mut post_errs);
            check_corpus_consistency(
                name,
                body,
                kpi.as_deref(),
                corp.as_deref(),
                res.as_deref(),
                &mut post_errs,
            );
        }
        assert!(post_errs.is_empty(), "post-roundtrip consistency errors: {post_errs:?}");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn corpus_sync_preserves_out_of_block_495_notes_1010() {
        // Positive 1: 실제 KO·EN README는 495 NOTE와 배지 수치 설명을 생성 블록 밖에 둔다.
        // 날짜·수치 리터럴이 아니라 고정 문구의 위치로 단언해 코퍼스 재분석 뒤에도 불변식을 지킨다.
        // (실제 파일에는 구 details 슬롯이 없어 생성기 왕복은 합성 fixture로 검증한다.)
        let _sg_iso = crate::sensitive_guard::isolate_local_patterns();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ko = fs::read_to_string(repo.join("README.md")).unwrap();
        let ko_start = ko.find("<!-- AUTO_CORPUS_REPORT_START -->").unwrap();
        let ko_end = ko.find("<!-- AUTO_CORPUS_REPORT_END -->").unwrap();
        assert!(ko_start < ko_end, "KO report markers out of order");
        let ko_block = &ko[ko_start..ko_end];
        let ko_note = ko
            .find("코퍼스 재분석 기준입니다.")
            .expect("KO 495 NOTE lead sentence missing");
        assert!(
            ko_end < ko_note,
            "KO 495 NOTE must stay outside the generated block"
        );
        assert!(
            !ko_block.contains("코퍼스 재분석 기준입니다."),
            "KO generated block must not carry the hand-written 495 note"
        );
        let ko_badge = ko
            .find("상단 배지의 ")
            .expect("KO badge explanation missing");
        assert!(
            ko_end < ko_badge,
            "KO badge explanation must stay outside the generated block"
        );
        assert!(
            !ko_block.contains("상단 배지의 "),
            "KO generated block must not carry the hand-written badge explanation"
        );

        let en = fs::read_to_string(repo.join("README.en.md")).unwrap();
        let en_start = en.find("<!-- AUTO_CORPUS_REPORT_START -->").unwrap();
        let en_end = en.find("<!-- AUTO_CORPUS_REPORT_END -->").unwrap();
        assert!(en_start < en_end, "EN report markers out of order");
        let en_block = &en[en_start..en_end];
        let en_note = en
            .find("> The figures below are as of the ")
            .expect("EN 495 NOTE lead sentence missing");
        assert!(
            en_end < en_note,
            "EN 495 NOTE must stay outside the generated block"
        );
        assert!(
            !en_block.contains("> The figures below are as of the "),
            "EN generated block must not carry the hand-written 495 note"
        );
        let en_badge = en.find("The top badge ").expect("EN badge explanation missing");
        assert!(
            en_end < en_badge,
            "EN badge explanation must stay outside the generated block"
        );
        assert!(
            !en_block.contains("The top badge "),
            "EN generated block must not carry the hand-written badge explanation"
        );

        // Positive 2: 블록 밖에 둔 NOTE(배지 설명 포함)는 sync 후에도 그대로 남고,
        // 같은 입력으로 다시 재생성하면 내용이 같아 diff가 비어 있다.
        let root = temp_dir("1010-positive");
        let out = make_synthetic_corpus(&root);
        let snap = snapshot_dir(&root, "2026-12-09");

        let en_path = root.join("README.en.md");
        let en_note_text = "The figures below are as of the 2026-12-12 corpus reanalysis. The top badge `350,952` reflects statutes &amp; administrative rules, while `1,697,751` adds `1,346,799` across sharded ordinance runs. The 495-item gap reflects duplicate-ID skips (`duplicate_skipped`).";
        let en_fixture = en_readme().replace(
            "<!-- AUTO_CORPUS_REPORT_END -->\n",
            &format!("<!-- AUTO_CORPUS_REPORT_END -->\n\n> [!NOTE]\n> {en_note_text}\n"),
        );
        assert!(
            en_fixture.contains(en_note_text),
            "EN NOTE fixture was not injected"
        );
        fs::write(&en_path, en_fixture).unwrap();
        assert!(update_readme_en_corpus(&en_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        let en_got = fs::read_to_string(&en_path).unwrap();
        assert!(
            en_got.contains("The top badge `350,952` reflects statutes &amp; administrative rules"),
            "EN badge explanation outside the block must survive sync"
        );
        assert!(
            en_got.contains("The 495-item gap reflects duplicate-ID skips (`duplicate_skipped`)."),
            "EN NOTE outside the block must survive sync"
        );
        let en_got_end = en_got.find("<!-- AUTO_CORPUS_REPORT_END -->").unwrap();
        assert!(en_got_end < en_got.find("The top badge ").unwrap());
        assert!(en_got_end < en_got.find("The 495-item gap").unwrap());
        assert!(update_readme_en_corpus(&en_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        assert_eq!(
            en_got,
            fs::read_to_string(&en_path).unwrap(),
            "regenerating the same EN fixture must leave an empty diff"
        );

        let ko_path = root.join("README.md");
        let ko_note_text = "아래 수치는 2026-12-12 코퍼스 재분석 기준입니다. 상단 배지의 `350,952`는 법령·행정규칙 몫이고, `1,697,751`은 자치법규 분할 실행 감사분이다. 495건 차이는 `duplicate_skipped` 때문이다.";
        let ko_fixture = ko_readme().replace(
            "<!-- AUTO_CORPUS_REPORT_END -->\n",
            &format!("<!-- AUTO_CORPUS_REPORT_END -->\n\n> [!NOTE]\n> {ko_note_text}\n"),
        );
        assert!(
            ko_fixture.contains(ko_note_text),
            "KO NOTE fixture was not injected"
        );
        fs::write(&ko_path, ko_fixture).unwrap();
        assert!(update_readme_ko_corpus(&ko_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        let ko_got = fs::read_to_string(&ko_path).unwrap();
        assert!(
            ko_got.contains("상단 배지의 `350,952`는 법령·행정규칙 몫"),
            "KO badge explanation outside the block must survive sync"
        );
        assert!(
            ko_got.contains("495건 차이는 `duplicate_skipped` 때문"),
            "KO NOTE outside the block must survive sync"
        );
        let ko_got_end = ko_got.find("<!-- AUTO_CORPUS_REPORT_END -->").unwrap();
        assert!(ko_got_end < ko_got.find("상단 배지의 ").unwrap());
        assert!(ko_got_end < ko_got.find("495건 차이").unwrap());
        assert!(update_readme_ko_corpus(&ko_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        assert_eq!(
            ko_got,
            fs::read_to_string(&ko_path).unwrap(),
            "regenerating the same KO fixture must leave an empty diff"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn real_readmes_have_resolution_details_slot_and_roundtrip_1031() {
        // #1031: 실제 README.md·README.en.md에 해소 세부 내역 슬롯이 있어야 하고,
        // 합성 입력으로 재생성하면 슬롯이 세부 내역으로 채워지고 다시 실행하면 diff가 비어 있어야 한다.
        let _sg_iso = crate::sensitive_guard::isolate_local_patterns();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ko = fs::read_to_string(repo.join("README.md")).unwrap();
        let en = fs::read_to_string(repo.join("README.en.md")).unwrap();
        assert!(
            ko.contains("<summary><b>법령·행정규칙의 논리·배타 조건 해소 세부 내역"),
            "KO README is missing the resolution details slot"
        );
        assert!(
            en.contains("<summary><b>Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules"),
            "EN README is missing the resolution details slot"
        );
        // #1050: 슬롯이 AUTO_CORPUS_REPORT_END와 WARNING 상자 사이에 끼면
        // check_repo의 인접 계약(warn_adj_rx)이 깨져 develop이 자기 게이트에 걸린다.
        // 생성기는 슬롯을 summary 줄로 찾으므로 위치는 WARNING/NOTE 뒤여도 된다.
        assert!(
            ko.contains("<!-- AUTO_CORPUS_REPORT_END -->\n\n> [!WARNING]\n"),
            "KO README must keep the WARNING box immediately after AUTO_CORPUS_REPORT_END"
        );

        // 슬롯 총합은 생성기가 채우는 법령·행정규칙(law) 범위 해소 쌍 수와 같아야 한다.
        // 자치법규 해소 쌍까지 더한 전체 합계를 적으면 다음 재분석에서 조용히 교체된다(INV-02).
        fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
            let rest = text
                .split_once(start)
                .unwrap_or_else(|| panic!("missing marker: {start}"))
                .1;
            rest.split_once(end)
                .unwrap_or_else(|| panic!("missing end marker: {end}"))
                .0
        }
        let ko_law_row = ko
            .lines()
            .find(|l| l.contains("**법령·행정규칙 통합"))
            .expect("KO law summary row");
        assert_eq!(
            between(&ko, "해소 세부 내역 (", "건)"),
            between(ko_law_row, "해소 **", "**"),
            "KO details slot total must equal the law-scope resolved count"
        );
        let en_law_row = en
            .lines()
            .find(|l| l.contains("**Statutes &amp; Administrative Rules"))
            .expect("EN law summary row");
        assert_eq!(
            between(&en, "for Statutes &amp; Rules (", " resolved pairs)"),
            between(en_law_row, "Resolved **", "**"),
            "EN details slot total must equal the law-scope resolved count"
        );
        // 플레이스홀더가 인용하는 명령은 실재해야 한다(INV-09): readme-sync는 klaw-tools 하위 명령이다.
        assert!(
            !ko.contains("klaw-gov readme-sync") && !en.contains("klaw-gov readme-sync"),
            "placeholder must not cite the non-existent klaw-gov readme-sync command"
        );

        let root = temp_dir("1031-roundtrip");
        let out = make_synthetic_corpus(&root);
        let snap = snapshot_dir(&root, "2026-12-09");

        let ko_path = root.join("README.md");
        fs::copy(repo.join("README.md"), &ko_path).unwrap();
        assert!(update_readme_ko_corpus(&ko_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        let ko_got = fs::read_to_string(&ko_path).unwrap();
        assert!(
            ko_got.contains("법령·행정규칙의 논리·배타 조건 해소 세부 내역 (2건)"),
            "KO details slot was not filled by sync"
        );
        assert!(update_readme_ko_corpus(&ko_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        assert_eq!(
            ko_got,
            fs::read_to_string(&ko_path).unwrap(),
            "regenerating the real KO README must leave an empty diff"
        );

        let en_path = root.join("README.en.md");
        fs::copy(repo.join("README.en.md"), &en_path).unwrap();
        assert!(update_readme_en_corpus(&en_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        let en_got = fs::read_to_string(&en_path).unwrap();
        assert!(
            en_got.contains("Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules (2 resolved pairs)"),
            "EN details slot was not filled by sync"
        );
        assert!(update_readme_en_corpus(&en_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        assert_eq!(
            en_got,
            fs::read_to_string(&en_path).unwrap(),
            "regenerating the real EN README must leave an empty diff"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corpus_sync_drops_handwritten_sentences_inside_report_block_1010() {
        // Negative: 생성 블록 안에 수기 문장을 넣으면 재생성에서 사라지고 템플릿 문장만 남는다.
        let root = temp_dir("1010-negative");
        let out = make_synthetic_corpus(&root);
        let snap = snapshot_dir(&root, "2026-12-09");

        let en_path = root.join("README.en.md");
        let en_manual = "The 495-item gap between analyzed statutes and catalog items reflects duplicate-ID skips.";
        let en_fixture = en_readme().replace(
            "<!-- AUTO_CORPUS_REPORT_START -->\nold\n<!-- AUTO_CORPUS_REPORT_END -->",
            &format!("<!-- AUTO_CORPUS_REPORT_START -->\n{en_manual}\n<!-- AUTO_CORPUS_REPORT_END -->"),
        );
        // 사전조건: 수기 문장이 실제로 생성 블록 안에 들어갔는지 확인한다(치환 no-op의 공허 통과 방지).
        let en_start = en_fixture.find("<!-- AUTO_CORPUS_REPORT_START -->").unwrap();
        let en_manual_at = en_fixture
            .find(en_manual)
            .expect("EN handwritten sentence was not injected");
        let en_end = en_fixture.find("<!-- AUTO_CORPUS_REPORT_END -->").unwrap();
        assert!(en_start < en_manual_at && en_manual_at < en_end);
        fs::write(&en_path, en_fixture).unwrap();
        assert!(update_readme_en_corpus(&en_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        let en_got = fs::read_to_string(&en_path).unwrap();
        assert!(
            !en_got.contains("495-item gap"),
            "hand-written EN sentence must be regenerated away"
        );
        assert!(en_got.contains("Unfulfilled delegation and statutory-reservation counts are mechanical candidates, not legal defects."));

        let ko_path = root.join("README.md");
        let ko_manual = "수기 문장: 495건 차이는 duplicate_skipped 때문이며, 상단 배지의 `350,952`는 법령·행정규칙 몫이다.";
        let ko_fixture = ko_readme().replace(
            "<!-- AUTO_CORPUS_REPORT_START -->\nold\n<!-- AUTO_CORPUS_REPORT_END -->",
            &format!("<!-- AUTO_CORPUS_REPORT_START -->\n{ko_manual}\n<!-- AUTO_CORPUS_REPORT_END -->"),
        );
        let ko_start = ko_fixture.find("<!-- AUTO_CORPUS_REPORT_START -->").unwrap();
        let ko_manual_at = ko_fixture
            .find(ko_manual)
            .expect("KO handwritten sentence was not injected");
        let ko_end = ko_fixture.find("<!-- AUTO_CORPUS_REPORT_END -->").unwrap();
        assert!(ko_start < ko_manual_at && ko_manual_at < ko_end);
        fs::write(&ko_path, ko_fixture).unwrap();
        assert!(update_readme_ko_corpus(&ko_path, &snap, &out, Some("2026-12-12"), None).unwrap());
        let ko_got = fs::read_to_string(&ko_path).unwrap();
        assert!(
            !ko_got.contains("수기 문장"),
            "hand-written KO sentence must be regenerated away"
        );
        assert!(!ko_got.contains("495건 차이"));
        assert!(ko_got.contains(
            "위임 미이행과 법률유보 수치는 기계적 후보이며, 법령상 결함으로 단정하지 않습니다."
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "monorepo-only test; feature moved to split repo"]
    fn check_rejects_context_inflated_ordinances_and_scope_mismatch_785() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ko = fs::read_to_string(repo.join("README.md")).unwrap();
        let inflated = ko
            .replace("| 자치법규 | 162,348 |", "| 자치법규 | 167,988 |")
            .replace("자치법규 162,348</sub>", "자치법규 167,988</sub>")
            .replace("<h3>191,860건</h3>", "<h3>197,500건</h3>")
            .replace("| 779,521,388 | 규범 분석 |", "| 779,521,388 | XML 구조·본문 점검 |");
        let mut errs = Vec::new();
        let kpi = marker_region(
            &inflated,
            "README.md",
            "AUTO_KPI",
            "<!-- AUTO_KPI_START -->",
            "<!-- AUTO_KPI_END -->",
            &mut errs,
        );
        let corp = marker_region(
            &inflated,
            "README.md",
            "AUTO_CORPUS_REPORT",
            "<!-- AUTO_CORPUS_REPORT_START -->",
            "<!-- AUTO_CORPUS_REPORT_END -->",
            &mut errs,
        );
        let res = results_region_for("README.md", &inflated, &mut errs);
        check_corpus_consistency("README.md", &inflated, kpi.as_deref(), corp.as_deref(), res.as_deref(), &mut errs);
        assert!(
            errs.iter().any(|e| e.contains("자치법규 분석 건수(167988)가 정상 본문 XML(162348)")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("원문 분류 처리 범위가 'XML 구조·본문 점검'")),
            "{errs:?}"
        );

        // ordin summary.json 에 context_laws 또는 law_articles 가 있으면 문맥 법령 수를 뺀다.
        let dir = temp_dir("ctx-laws-785");
        let ord = dir.join("ordin");
        fs::create_dir_all(&ord).unwrap();
        fs::write(
            ord.join("summary.json"),
            r#"{"laws":167988,"context_laws":5640,"refs":10,"refs_ok":9,"roundtrip_checked":5,"roundtrip_ok":5,"faults":{}}"#,
        )
        .unwrap();
        fs::write(ord.join("coverage.json"), r#"{"units":10,"parsed":9}"#).unwrap();
        let m = load_corpus_metrics(&dir, "ordin").unwrap().unwrap();
        assert_eq!(m.laws, 162_348);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_readme_en_fails_and_check_catches_broken_links_and_emoji() {
        let tmp = temp_dir("659");
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ko = tmp.join("README.md");
        let en = tmp.join("README.en.md");
        fs::copy(repo.join("README.md"), &ko).unwrap();
        fs::copy(repo.join("README.en.md"), &en).unwrap();
        let log = tmp.join("check.log");
        fs::write(&log, "PASS: a\n총 실행 시간: 1s\ninfo: axiom audit ok: 1 declarations\nCHECK OK\n").unwrap();
        let out = make_synthetic_corpus(&tmp);
        let snap = snapshot_dir(&tmp, "2026-12-14");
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
                snap.to_string_lossy().into_owned(),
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
        assert!(
            errs.iter().any(|e| e.contains("없는 상대 경로 링크 docs/no_such_file.md")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("깨진 내부 앵커 #no-such-anchor")),
            "{errs:?}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    #[ignore = "monorepo-only test; feature moved to split repo"]
    fn check_and_target_laws_reject_silent_parse_skips_overflow_and_invalid_context() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ko = fs::read_to_string(repo.join("README.md")).unwrap();

        // 1) 코퍼스 행 삭제 또는 수치 손상 시 침묵 통과하지 않고 오류를 내야 한다.
        let missing_row = ko.replace("| 자치법규 | 162,348 |", "| 기타코퍼스 | 깨진값 |");
        let mut errs = Vec::new();
        let kpi = marker_region(
            &missing_row,
            "README.md",
            "AUTO_KPI",
            "<!-- AUTO_KPI_START -->",
            "<!-- AUTO_KPI_END -->",
            &mut errs,
        );
        let corp = marker_region(
            &missing_row,
            "README.md",
            "AUTO_CORPUS_REPORT",
            "<!-- AUTO_CORPUS_REPORT_START -->",
            "<!-- AUTO_CORPUS_REPORT_END -->",
            &mut errs,
        );
        let res = results_region_for("README.md", &missing_row, &mut errs);
        check_corpus_consistency("README.md", &missing_row, kpi.as_deref(), corp.as_deref(), res.as_deref(), &mut errs);
        assert!(
            errs.iter().any(|e| e.contains("형식이 올바르지 않음")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("집계 행이 없음")),
            "{errs:?}"
        );

        // 2) u64::MAX 근처 덧셈 오버플로 시 패닉이나 랩어라운드 통과 없이 명시 오류를 내야 한다.
        let overflow_kpi = ko
            .replace("법령·행정규칙 29,512 + 자치법규 162,348", "법령·행정규칙 18,446,744,073,709,551,615 + 자치법규 10");
        let mut ov_errs = Vec::new();
        let ov_k = marker_region(
            &overflow_kpi,
            "README.md",
            "AUTO_KPI",
            "<!-- AUTO_KPI_START -->",
            "<!-- AUTO_KPI_END -->",
            &mut ov_errs,
        );
        let ov_c = marker_region(
            &overflow_kpi,
            "README.md",
            "AUTO_CORPUS_REPORT",
            "<!-- AUTO_CORPUS_REPORT_START -->",
            "<!-- AUTO_CORPUS_REPORT_END -->",
            &mut ov_errs,
        );
        let ov_r = results_region_for("README.md", &overflow_kpi, &mut ov_errs);
        check_corpus_consistency("README.md", &overflow_kpi, ov_k.as_deref(), ov_c.as_deref(), ov_r.as_deref(), &mut ov_errs);
        assert!(
            ov_errs.iter().any(|e| e.contains("u64 범위를 초과함")),
            "{ov_errs:?}"
        );

        // 3) context_laws > laws, 잘못된 타입의 context_laws / law_articles 는 침묵 변환 대신 오류여야 한다.
        let dir = temp_dir("ctx-bounds-785");
        let ord = dir.join("ordin");
        fs::create_dir_all(&ord).unwrap();
        fs::write(ord.join("coverage.json"), r#"{"units":10,"parsed":9}"#).unwrap();

        fs::write(
            ord.join("summary.json"),
            r#"{"laws":10,"context_laws":20,"refs":1,"refs_ok":1,"roundtrip_checked":1,"roundtrip_ok":1,"faults":{}}"#,
        )
        .unwrap();
        assert!(load_corpus_metrics(&dir, "ordin").unwrap_err().contains("context_laws(20)가 laws(10)보다 큼"));

        fs::write(
            ord.join("summary.json"),
            r#"{"laws":10,"context_laws":"bad","refs":1,"refs_ok":1,"roundtrip_checked":1,"roundtrip_ok":1,"faults":{}}"#,
        )
        .unwrap();
        assert!(load_corpus_metrics(&dir, "ordin").unwrap_err().contains("'context_laws' 가 0 이상의 정수가 아님"));

        fs::write(
            ord.join("summary.json"),
            r#"{"laws":1,"law_articles":{"A":1,"B":2},"refs":1,"refs_ok":1,"roundtrip_checked":1,"roundtrip_ok":1,"faults":{}}"#,
        )
        .unwrap();
        assert!(load_corpus_metrics(&dir, "ordin").unwrap_err().contains("law_articles 개수(2)가 laws(1)보다 큼"));

        // 4) 빈 law_articles는 laws>0이면 대상 0으로 접히지 않고 오류여야 한다.
        fs::write(
            ord.join("summary.json"),
            r#"{"laws":10,"law_articles":{},"refs":1,"refs_ok":1,"roundtrip_checked":1,"roundtrip_ok":1,"faults":{}}"#,
        )
        .unwrap();
        assert!(load_corpus_metrics(&dir, "ordin")
            .unwrap_err()
            .contains("law_articles가 비어 있는데"));


        // 5) 전체 원문 줄과 원문 분류 표(7열)를 함께 지워도 검사가 사라지지 않아야 한다.
        let stripped: String = ko
            .lines()
            .filter(|l| {
                !(l.contains("전체 원문") && l.contains("개 유형")) && l.matches('|').count() != 8
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut s_errs = Vec::new();
        let s_k = marker_region(
            &stripped,
            "README.md",
            "AUTO_KPI",
            "<!-- AUTO_KPI_START -->",
            "<!-- AUTO_KPI_END -->",
            &mut s_errs,
        );
        let s_c = marker_region(
            &stripped,
            "README.md",
            "AUTO_CORPUS_REPORT",
            "<!-- AUTO_CORPUS_REPORT_START -->",
            "<!-- AUTO_CORPUS_REPORT_END -->",
            &mut s_errs,
        );
        let s_r = results_region_for("README.md", &stripped, &mut s_errs);
        check_corpus_consistency("README.md", &stripped, s_k.as_deref(), s_c.as_deref(), s_r.as_deref(), &mut s_errs);
        assert!(
            s_errs.iter().any(|e| e.contains("전체 원문 분류 합계")),
            "{s_errs:?}"
        );
        assert!(
            s_errs.iter().any(|e| e.contains("필수 행")),
            "{s_errs:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_today_uses_kst_day_not_utc_day_929() {
        // 2026-12-14 14:59:59 UTC = KST 12-14 23:59:59
        assert_eq!(kst_date_from_epoch(1_797_260_399), "2026-12-14");
        // 2026-12-14 15:00:00 UTC = KST 12-15 00:00:00
        assert_eq!(kst_date_from_epoch(1_797_260_400), "2026-12-15");
        assert_eq!(kst_date_from_epoch(1_797_292_799), "2026-12-15");
        assert_eq!(kst_date_from_epoch(1_797_292_800), "2026-12-15");
        // 2026-12-15 15:00:00 UTC = KST 12-16 00:00:00
        assert_eq!(kst_date_from_epoch(1_797_346_800), "2026-12-16");
        assert_eq!(kst_date_from_epoch(0), "1970-01-01");
        // epoch 이전 시계는 침묵 대체가 아니라 오류다(#992 리뷰 차단).
        let pre = UNIX_EPOCH - std::time::Duration::from_secs(1);
        assert!(kst_today_from(pre).is_err());
        assert_eq!(kst_today_from(UNIX_EPOCH).unwrap(), "1970-01-01");
    }

    /// klaw-results 블록 한 개(P0-1·P0-2 시험용).
    fn results_block(status_label: &str, res_snap: &str, res_law: u64, res_ordin: u64) -> String {
        let running = status_label.contains("진행 중") || status_label.eq_ignore_ascii_case("running");
        let qualifier = if running {
            "\n> 빌드 진행 중이므로 아래 수치는 1차 확정치 기준이며, 빌드 완료 후 최종 수치로 갱신됩니다.\n"
        } else {
            "\n> 코퍼스 빌드가 완료되어 아래 수치는 최종 수치입니다.\n"
        };
        let note = if running { "1차 확정치" } else { "최종 확정치" };
        format!(
            "<!-- klaw-results:start -->\n\
             ## 빌드·분석 결과 (자동 갱신)\n\n\
             입력 스냅샷 기준일: **{res_snap}** · 상태: **{status_label}** · 지표 갱신: 2026-12-25\n\
             {qualifier}\
             ### 문서 종류별 건수\n\n\
             | 종류 | 건수 | coverage | 비고 |\n\
             |---|---:|---:|---|\n\
             | 법령·행정규칙 (law) | {res_law} | 0.9981 | {note} |\n\
             | 자치법규 (ordin) | {res_ordin} | 0.9996 | {note} |\n\
             <!-- klaw-results:end -->"
        )
    }

    /// check_repo 가 빈 오류를 내는 최소 README.md. AUTO_KPI 스냅샷은 2026-12-09,
    /// 법령 20·자치법규 10 고정이고 klaw-results 블록만 바꿔 넣는다.
    fn results_fixture_ko(status_label: &str, res_snap: &str, res_law: u64, res_ordin: u64) -> String {
        let results = results_block(status_label, res_snap, res_law, res_ordin);
        let template = "[![Axioms Audited](https://img.shields.io/badge/Axioms_Audited-10-blueviolet.svg)](https://example.com)\n\n\
             ## 핵심 검증 결과\n\n\
             <!-- AUTO_KPI_START -->\n\
             <table>\n<tr><td>\n\
             <h3>30건</h3>\n\
             <strong>규범 분석 완료 법령</strong><br />\n\
             <sub>법령·행정규칙 20 + 자치법규 10</sub>\n\
             </td><td>\n\
             <h3>15선언</h3>\n\
             <strong>Lean 4 공리 감사 통과</strong><br />\n\
             <sub>실행 합계 · sorry 0 · native_decide 0 · LLM 0</sub>\n\
             </td></tr>\n</table>\n\n\
             > 입력 스냅샷 기준일: **2026-12-09** · 코퍼스 재분석 완료: **2026-12-12**  \n\
             > 전체 원문 3개 유형 **30건**, 총 **1,000자(약 0.00억 자)** XML 구조·본문 점검 완료.\n\
             <!-- AUTO_KPI_END -->\n\n\
             __KLAW_RESULTS__\n\n\
             ## 전체 코퍼스 상세 통계\n\n\
             <details>\n<summary><b>상세 통계</b></summary>\n\n\
             <!-- AUTO_CORPUS_REPORT_START -->\n\
             ### 최신 전체 코퍼스 빌드\n\n\
             입력 스냅샷: **2026-12-09** · 코퍼스 재분석 완료: **2026-12-12**\n\n\
             | 코퍼스 | 법령 | 유효 인용 / 전체 | 원문 왕복 | IR 파싱 | 구조 신호(A) | 충돌 후보 | 해소 쌍 | 수치 충돌 | 정의 충돌 | 위임 미이행 후보(M) | 법률유보 후보 | Lean 감사 선언(실행 합계) |\n\
             |---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n\
             | 법령·행정규칙 | 20 | 9/10 (90.00%) | 9/10 (90.000%) | 9/10 (90.00%) | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 10 |\n\
             | 자치법규 | 10 | 9/10 (90.00%) | 9/10 (90.000%) | 9/10 (90.00%) | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 5 |\n\n\
             | 원문 유형 | 카탈로그 항목 | 본문 XML 정상/전체 | 목록 XML 정상/전체 | 본문 미확보 추정 | XML 텍스트 문자 | 처리 범위 |\n\
             |---|---:|---:|---:|---:|---:|---|\n\
             | 법령 | 10 | 10/10 | 1/1 | 0 | 500 | 규범 분석 |\n\
             | 행정규칙 | 10 | 10/10 | 1/1 | 0 | 300 | 규범 분석 |\n\
             | 자치법규 | 10 | 10/10 | 1/1 | 0 | 200 | 규범 분석 |\n\
             <!-- AUTO_CORPUS_REPORT_END -->\n\n\
             > [!WARNING]\n> 경고 문구\n\n\
             </details>\n\n\
             ### 최근 전체 빌드 결과\n\n\
             전체 코드 검증 실행일: **<!-- AUTO_BUILD_DATE -->2026-12-14<!-- /AUTO_BUILD_DATE -->**\n\n\
             ---\n\n\
             ### 한계\n\n내용\n\n### 다음\n\n내용\n";
        template.replace("__KLAW_RESULTS__", &results)
    }

    /// check_repo 가 빈 오류를 내는 최소 README.en.md. klaw-results 블록은 선택이다.
    fn results_fixture_en(with_results: Option<&str>) -> String {
        let template = "[![Axioms Audited](https://img.shields.io/badge/Axioms_Audited-10-blueviolet.svg)](https://example.com)\n\n\
             ## Key Verification Results\n\n\
             <!-- AUTO_KPI_START -->\n\
             <table>\n<tr><td>\n\
             <h3>30</h3>\n\
             <strong>Norm-Analyzed Laws</strong><br />\n\
             <sub>Statutes &amp; Rules 20 + Ordinances 10</sub>\n\
             </td><td>\n\
             <h3>15</h3>\n\
             <strong>Lean 4 Axiom Audits Passed</strong><br />\n\
             <sub>Sum across runs · sorry 0 · native_decide 0 · LLM 0</sub>\n\
             </td></tr>\n</table>\n\n\
             > **Input Snapshot:** 2026-12-09 · **Corpus Reanalysis Completed:** 2026-12-12  \n\
             > **Full 3-Category Source Audit:** **30** catalog items, totaling **1,000** XML text characters.\n\
             <!-- AUTO_KPI_END -->\n\n\
             __KLAW_RESULTS__\n\n\
             <!-- AUTO_CORPUS_REPORT_START -->\n\
             ### Latest Full Corpus Build\n\n\
             Input snapshot: **2026-12-09** · Corpus reanalysis completed: **2026-12-12**\n\n\
             | Corpus | Laws | Valid Citations / Total | Round-Trip | IR Parsing | Structural Signals (A) | Conflict Candidates | Resolved Pairs | Numeric Conflicts | Definition Conflicts | Unfulfilled Delegation (M) | Reservation Candidates | Lean Audited Declarations (Sum) |\n\
             |---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n\
             | Statutes &amp; Admin. Rules | 20 | 9/10 (90.00%) | 9/10 (90.000%) | 9/10 (90.00%) | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 10 |\n\
             | Local Ordinances | 10 | 9/10 (90.00%) | 9/10 (90.000%) | 9/10 (90.00%) | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 5 |\n\n\
             | Source Category | Catalog Items | Body XML Valid/All | List XML Valid/All | Body Missing (est.) | XML Text Characters | Processing Scope |\n\
             |---|---:|---:|---:|---:|---:|---|\n\
             | Statutes (Acts &amp; Decrees) | 10 | 10/10 | 1/1 | 0 | 500 | Normative analysis |\n\
             | Administrative Rules | 10 | 10/10 | 1/1 | 0 | 300 | Normative analysis |\n\
             | Local Ordinances | 10 | 10/10 | 1/1 | 0 | 200 | Normative analysis |\n\
             <!-- AUTO_CORPUS_REPORT_END -->\n\n\
             <!-- AUTO_BUILD_REPORT_START -->\n\
             Full code verification (`scripts/check.sh`) run: **<!-- AUTO_BUILD_DATE -->2026-12-14<!-- /AUTO_BUILD_DATE -->**\n\
             <!-- AUTO_BUILD_REPORT_END -->\n";
        template.replace("__KLAW_RESULTS__", with_results.unwrap_or(""))
    }

    #[test]
    fn klaw_results_completed_requires_exact_date_and_counts() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-completed");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        fs::write(&en, results_fixture_en(None)).unwrap();

        // 양성: completed + AUTO_KPI 스냅샷·수치 완전 일치 → 오류 없음
        let ok = results_fixture_ko("코퍼스 빌드 완료", "2026-12-09", 20, 10);
        fs::write(&ko, &ok).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "positive fixture errors: {errs:?}");

        // 양성: completed 인데 AUTO_KPI보다 새 스냅샷 → 오류 없음(#1203, 기준일 명시)
        let newer = results_fixture_ko("코퍼스 빌드 완료", "2026-12-18", 21, 11);
        fs::write(&ko, &newer).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "newer completed errors: {errs:?}");

        // 음성: completed 인데 AUTO_KPI보다 오래된 스냅샷 → 실패, 두 날짜 모두 에러에 포함
        let bad_date = ok.replace(
            "입력 스냅샷 기준일: **2026-12-09** · 상태: **코퍼스 빌드 완료**",
            "입력 스냅샷 기준일: **2026-12-08** · 상태: **코퍼스 빌드 완료**",
        );
        assert_ne!(bad_date, ok);
        fs::write(&ko, &bad_date).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("klaw-results 스냅샷(2026-12-08)")
                && e.contains("AUTO_KPI 스냅샷(2026-12-09)")
                && e.contains("보다 오래됨")),
            "{errs:?}"
        );

        // 음성: completed 인데 law 수치 불일치 → 실패
        let bad_law = ok.replace(
            "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |",
            "| 법령·행정규칙 (law) | 21 | 0.9981 | 최종 확정치 |",
        );
        assert_ne!(bad_law, ok);
        fs::write(&ko, &bad_law).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("klaw-results 법령·행정규칙 수(21)·자치법규 수(10)")),
            "{errs:?}"
        );

        // 음성: completed 인데 ordin 수치 불일치 → 실패
        let bad_ord = ok.replace(
            "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |",
            "| 자치법규 (ordin) | 11 | 0.9996 | 최종 확정치 |",
        );
        assert_ne!(bad_ord, ok);
        fs::write(&ko, &bad_ord).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("klaw-results 법령·행정규칙 수(20)·자치법규 수(11)")),
            "{errs:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn klaw_results_running_requires_newer_snapshot_and_qualifiers() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-running");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        fs::write(&en, results_fixture_en(None)).unwrap();

        // 양성: running + 최신 기준일(2026-12-18 > AUTO_KPI 2026-12-09) + 한정어 → 오류 없음.
        // running 에서는 수치가 AUTO_KPI 와 달라도 된다(현행 develop 의 2026-12-18/2026-12-09 처럼).
        let ok = results_fixture_ko("코퍼스 빌드 진행 중", "2026-12-18", 21, 11);
        fs::write(&ko, &ok).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "positive running errors: {errs:?}");

        // 같은 날짜는 running 에서 허용(오래되지 않음)
        let equal = results_fixture_ko("코퍼스 빌드 진행 중", "2026-12-09", 21, 11);
        fs::write(&ko, &equal).unwrap();
        assert!(check_repo(&root).is_empty(), "equal-date running must pass");

        // 음성(a): klaw-results 기준일이 AUTO_KPI 스냅샷보다 오래됨 → 두 날짜 병기
        let stale = results_fixture_ko("코퍼스 빌드 진행 중", "2026-12-08", 21, 11);
        fs::write(&ko, &stale).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("klaw-results 스냅샷(2026-12-08)")
                && e.contains("AUTO_KPI 스냅샷(2026-12-09)")
                && e.contains("보다 오래됨")),
            "{errs:?}"
        );

        // 음성(b1): running 인데 '1차 확정치' 한정어 누락 → 실패
        let no_qual = ok.replace("1차 확정치", "확정치");
        assert_ne!(no_qual, ok);
        fs::write(&ko, &no_qual).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("'1차 확정치' 한정어가 없음")),
            "{errs:?}"
        );

        // 음성(b2): 상태가 생성기 정확 라벨이 아닌 영문 running → 상태 오류로 닫힘(Blk2)
        let no_label = ok.replace("상태: **코퍼스 빌드 진행 중**", "상태: **running**");
        assert_ne!(no_label, ok);
        fs::write(&ko, &no_label).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("상태가 생성기 정확 라벨")),
            "{errs:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn klaw_results_markers_strict_single_pair_and_en_optional() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-markers");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");

        // README.en.md 는 klaw-results 블록 부재 허용
        let ok = results_fixture_ko("코퍼스 빌드 진행 중", "2026-12-18", 21, 11);
        fs::write(&ko, &ok).unwrap();
        fs::write(&en, results_fixture_en(None)).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "EN without results block errors: {errs:?}");

        // README.en.md 에 존재하면 같은 규칙: 유효 1쌍은 통과
        let en_block = results_block("코퍼스 빌드 진행 중", "2026-12-18", 20, 10);
        fs::write(&en, results_fixture_en(Some(&en_block))).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "valid EN results block errors: {errs:?}");

        // README.en.md 두 개 → 실패(같은 규칙)
        let en_dup = format!("{en_block}\n\n{en_block}");
        fs::write(&en, results_fixture_en(Some(&en_dup))).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("README.en.md: klaw-results 시작 표지가 2개")),
            "{errs:?}"
        );
        // README.en.md 에 존재하지만 completed 날짜 불일치 → 실패
        let en_bad = results_block("코퍼스 빌드 완료", "2026-12-08", 20, 10);
        fs::write(&en, results_fixture_en(Some(&en_bad))).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("README.en.md: klaw-results 스냅샷(2026-12-08)")
                && e.contains("AUTO_KPI 스냅샷(2026-12-09)")),
            "{errs:?}"
        );
        fs::write(&en, results_fixture_en(None)).unwrap();

        // README.md: 0개 → 실패
        let block = results_block("코퍼스 빌드 진행 중", "2026-12-18", 21, 11);
        let zero = ok.replace(&block, "");
        assert_ne!(zero, ok);
        fs::write(&ko, &zero).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("README.md: klaw-results 시작 표지가 0개임")),
            "{errs:?}"
        );

        // README.md: 2개 → 실패
        let dup = format!("{ok}\n\n{block}\n");
        fs::write(&ko, &dup).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("README.md: klaw-results 시작 표지가 2개임")),
            "{errs:?}"
        );

        // README.md: 순서 뒤바뀜 → 실패
        let reversed = ok
            .replace("<!-- klaw-results:start -->", "<!-- TMP_SWAP -->")
            .replace("<!-- klaw-results:end -->", "<!-- klaw-results:start -->")
            .replace("<!-- TMP_SWAP -->", "<!-- klaw-results:end -->");
        assert_ne!(reversed, ok);
        fs::write(&ko, &reversed).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter().any(|e| e.contains("README.md: klaw-results 시작 표지가 끝 표지보다 뒤에 있음")),
            "{errs:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn klaw_results_status_requires_exact_generator_labels() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-status-label");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        fs::write(&en, results_fixture_en(None)).unwrap();

        // 양성 대조: 생성기 정확 라벨 2종은 각각 통과한다.
        let done = results_fixture_ko("코퍼스 빌드 완료", "2026-12-09", 20, 10);
        fs::write(&ko, &done).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "exact completed label must pass: {errs:?}");
        let running = results_fixture_ko("코퍼스 빌드 진행 중", "2026-12-18", 21, 11);
        fs::write(&ko, &running).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "exact running label must pass: {errs:?}");

        // 음성: 부분 문자열·부정·예정·영문 라벨은 모두 오류로 닫힌다(Blk2).
        for bad in [
            "미완료",
            "완료 예정 · 진행 중",
            "완료 아님",
            "completed",
            "running",
            "빌드 상태 미확인",
        ] {
            let mutated = done.replace(
                "상태: **코퍼스 빌드 완료**",
                &format!("상태: **{bad}**"),
            );
            assert_ne!(mutated, done, "{bad}");
            fs::write(&ko, &mutated).unwrap();
            let errs = check_repo(&root);
            assert!(
                errs.iter()
                    .any(|e| e.contains("상태가 생성기 정확 라벨") && e.contains(bad)),
                "bad status {bad:?} errors: {errs:?}"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn klaw_results_duplicate_law_ordin_rows_rejected() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-duplicate-rows");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        fs::write(&en, results_fixture_en(None)).unwrap();

        // 양성 대조: law·ordin 행이 하나씩이면 통과.
        let ok = results_fixture_ko("코퍼스 빌드 완료", "2026-12-09", 20, 10);
        fs::write(&ko, &ok).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "single rows must pass: {errs:?}");

        // 음성: law 행 중복(999 뒤 20 — 마지막 행이 앞 행을 덮던 경우) → 오류.
        let dup_law = ok.replace(
            "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |\n",
            "| 법령·행정규칙 (law) | 999 | 0.9981 | 최종 확정치 |\n| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |\n",
        );
        assert_ne!(dup_law, ok);
        fs::write(&ko, &dup_law).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("법령·행정규칙 (law) 행이 2개로 중복됨")),
            "{errs:?}"
        );

        // 음성: ordin 행 중복 → 오류.
        let dup_ordin = ok.replace(
            "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |\n",
            "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |\n| 자치법규 (ordin) | 11 | 0.9996 | 최종 확정치 |\n",
        );
        assert_ne!(dup_ordin, ok);
        fs::write(&ko, &dup_ordin).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("자치법규 (ordin) 행이 2개로 중복됨")),
            "{errs:?}"
        );

        // 음성: 유사 라벨(가짜 (law)) → 정확 라벨 행이 없어 오류.
        let fake_law = ok.replace("법령·행정규칙 (law)", "가짜 (law)");
        assert_ne!(fake_law, ok);
        fs::write(&ko, &fake_law).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("법령·행정규칙 (law) 건수를 읽지 못함")),
            "{errs:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn klaw_results_running_rejects_future_snapshot() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-future-snapshot");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        fs::write(&en, results_fixture_en(None)).unwrap();

        // 양성 대조: 과거(2026-12-18)와 오늘(KST)은 통과.
        let ok = results_fixture_ko("코퍼스 빌드 진행 중", "2026-12-18", 21, 11);
        fs::write(&ko, &ok).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "past running snapshot must pass: {errs:?}");

        let today = default_today().unwrap();
        let today_fixture = results_fixture_ko("코퍼스 빌드 진행 중", &today, 21, 11);
        fs::write(&ko, &today_fixture).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.is_empty(),
            "today(KST) running snapshot must pass: {errs:?}"
        );

        // 음성: 9999-12-31(고정 미래) → 미래 오류.
        let far = results_fixture_ko("코퍼스 빌드 진행 중", "9999-12-31", 21, 11);
        fs::write(&ko, &far).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("스냅샷(9999-12-31)") && e.contains("미래")),
            "{errs:?}"
        );

        // 음성: today + 30일(동적 미래) → 미래 오류.
        let today_plus_30 = (chrono::NaiveDate::parse_from_str(&today, "%Y-%m-%d").unwrap()
            + chrono::Duration::days(30))
        .format("%Y-%m-%d")
        .to_string();
        let future = results_fixture_ko("코퍼스 빌드 진행 중", &today_plus_30, 21, 11);
        fs::write(&ko, &future).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains(&today_plus_30) && e.contains("미래")),
            "{errs:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corpus_sync_checks_klaw_results_before_writing() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-sync");
        let out = make_synthetic_corpus(&root); // law 15, ordin 5
        let snap = snapshot_dir(&root, "2026-12-14");
        let ko = root.join("README.md");
        let base = ko_readme();
        let block_start = base
            .find("<!-- klaw-results:start -->")
            .expect("ko_readme fixture results start");
        let block_end = base
            .find("<!-- klaw-results:end -->")
            .expect("ko_readme fixture results end")
            + "<!-- klaw-results:end -->".len();
        let with_block = |block: &str| {
            format!("{}{block}{}", &base[..block_start], &base[block_end..])
        };

        // 양성: running 2026-12-18(새 AUTO_KPI 2026-12-14보다 최신) → 성공, klaw-results 는 그대로
        let ok_block = results_block("코퍼스 빌드 진행 중", "2026-12-18", 29_546, 168_111);
        let ok_text = with_block(&ok_block);
        fs::write(&ko, &ok_text).unwrap();
        let planned = plan_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None)
            .unwrap()
            .expect("positive plan");
        assert!(planned.contains("입력 스냅샷: **2026-12-14**"), "AUTO_CORPUS_REPORT must update");
        assert!(planned.contains(&ok_block), "klaw-results block must stay untouched");
        assert!(!ok_block.contains("2026-12-14"));
        let mut post = Vec::new();
        let kpi = marker_region(&planned, "README.md", "AUTO_KPI", "<!-- AUTO_KPI_START -->", "<!-- AUTO_KPI_END -->", &mut post);
        let corp = marker_region(&planned, "README.md", "AUTO_CORPUS_REPORT", "<!-- AUTO_CORPUS_REPORT_START -->", "<!-- AUTO_CORPUS_REPORT_END -->", &mut post);
        let res = results_region_for("README.md", &planned, &mut post);
        check_corpus_consistency("README.md", &planned, kpi.as_deref(), corp.as_deref(), res.as_deref(), &mut post);
        assert!(post.is_empty(), "post-sync errors: {post:?}");

        // 양성: completed + 새 AUTO_KPI 와 스냅샷·수치 모두 일치 → 성공
        let done_block = results_block("코퍼스 빌드 완료", "2026-12-14", 15, 5);
        fs::write(&ko, with_block(&done_block)).unwrap();
        let planned = plan_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None)
            .unwrap()
            .expect("completed matching plan");
        assert!(planned.contains(&done_block));

        // 음성: running 인데 새 AUTO_KPI(2026-12-14)보다 오래됨 → 쓰기 전 Err + 파일 그대로
        let stale_block = results_block("코퍼스 빌드 진행 중", "2026-12-10", 29_546, 168_111);
        let stale_text = with_block(&stale_block);
        fs::write(&ko, &stale_text).unwrap();
        let err = update_readme_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None).unwrap_err();
        assert!(err.contains("2026-12-10") && err.contains("2026-12-14") && err.contains("오래됨"), "{err}");
        assert_eq!(fs::read_to_string(&ko).unwrap(), stale_text, "stale sync must not write");

        // 양성 대조(validNB-1): running 오늘(KST) 스냅샷은 미래가 아니므로 corpus sync 허용
        let today = default_today().unwrap();
        let today_block = results_block("코퍼스 빌드 진행 중", &today, 29_546, 168_111);
        fs::write(&ko, with_block(&today_block)).unwrap();
        let planned_today = plan_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None)
            .unwrap()
            .expect("today(KST) running snapshot must allow corpus sync");
        assert!(planned_today.contains(&today_block));

        // 음성(validNB-1): running 미래 스냅샷(9999-12-31·today+30일) → corpus sync 도 쓰기 전 Err + 파일 그대로
        let today_plus_30 = (chrono::NaiveDate::parse_from_str(&today, "%Y-%m-%d").unwrap()
            + chrono::Duration::days(30))
        .format("%Y-%m-%d")
        .to_string();
        for future_date in ["9999-12-31", today_plus_30.as_str()] {
            let future_block = results_block("코퍼스 빌드 진행 중", future_date, 29_546, 168_111);
            let future_text = with_block(&future_block);
            fs::write(&ko, &future_text).unwrap();
            let err =
                update_readme_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None).unwrap_err();
            assert!(
                err.contains(future_date) && err.contains("미래") && err.contains("쓰지 않음"),
                "{err}"
            );
            assert_eq!(
                fs::read_to_string(&ko).unwrap(),
                future_text,
                "future running snapshot sync must not write"
            );
        }

        // 음성: completed 인데 스냅샷 날짜 불일치 → 두 날짜 병기 Err + 파일 그대로
        let bad_date = results_block("코퍼스 빌드 완료", "2026-12-13", 15, 5);
        let bad_date_text = with_block(&bad_date);
        fs::write(&ko, &bad_date_text).unwrap();
        let err = update_readme_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None).unwrap_err();
        assert!(err.contains("2026-12-13") && err.contains("2026-12-14"), "{err}");
        assert_eq!(fs::read_to_string(&ko).unwrap(), bad_date_text);

        // 음성: completed 인데 수치 불일치 → Err + 파일 그대로
        let bad_counts = results_block("코퍼스 빌드 완료", "2026-12-14", 16, 4);
        let bad_counts_text = with_block(&bad_counts);
        fs::write(&ko, &bad_counts_text).unwrap();
        let err = update_readme_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None).unwrap_err();
        assert!(err.contains("16·4") && err.contains("15·5"), "{err}");
        assert_eq!(fs::read_to_string(&ko).unwrap(), bad_counts_text);

        // 음성: 슬롯 누락(자치법규 행 없음) → Err + 파일 그대로
        let missing_row = ok_block.replace("| 자치법규 (ordin) | 168111 | 0.9996 | 1차 확정치 |\n", "");
        assert_ne!(missing_row, ok_block);
        let missing_text = with_block(&missing_row);
        fs::write(&ko, &missing_text).unwrap();
        let err = update_readme_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None).unwrap_err();
        assert!(err.contains("자치법규 (ordin) 건수를 읽지 못함"), "{err}");
        assert_eq!(fs::read_to_string(&ko).unwrap(), missing_text);

        // 음성: 표지 중복·짝 없음 → Err + 파일 그대로
        let dup = format!("{ok_block}\n\n{ok_block}");
        let dup_text = with_block(&dup);
        fs::write(&ko, &dup_text).unwrap();
        let err = update_readme_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None).unwrap_err();
        assert!(err.contains("한 쌍(1개씩)이 아니어서"), "{err}");
        assert_eq!(fs::read_to_string(&ko).unwrap(), dup_text);
        let only_start = ok_block.replace("<!-- klaw-results:end -->", "");
        let only_start_text = with_block(&only_start);
        fs::write(&ko, &only_start_text).unwrap();
        let err = update_readme_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None).unwrap_err();
        assert!(err.contains("한 쌍(1개씩)이 아니어서"), "{err}");
        assert_eq!(fs::read_to_string(&ko).unwrap(), only_start_text);

        // 음성: README.md 에서 klaw-results 블록 전체가 없으면 corpus sync 는 쓰지 않는다(validNB-1)
        let no_block = with_block("");
        fs::write(&ko, &no_block).unwrap();
        let err = update_readme_ko_corpus(&ko, &snap, &out, Some("2026-12-14"), None).unwrap_err();
        assert!(err.contains("klaw-results 표지가 없어"), "{err}");
        assert_eq!(fs::read_to_string(&ko).unwrap(), no_block);
        assert!(
            check_results_ready_for_corpus_sync("README.md", "표지 없음\n", "2026-12-14", 15, 5).is_err()
        );
        // 양성 대조: README.en.md 부재는 기존대로 허용
        assert!(
            check_results_ready_for_corpus_sync("README.en.md", "표지 없음\n", "2026-12-14", 15, 5).is_ok()
        );

        // README.en.md: 부재 허용, 존재하면 같은 규칙
        let en = root.join("README.en.md");
        fs::write(&en, en_readme()).unwrap();
        assert!(plan_en_corpus(&en, &snap, &out, Some("2026-12-14"), None).unwrap().is_some());
        let en_ok = en_readme().replace(
            "<!-- AUTO_CORPUS_REPORT_START -->",
            &format!("{ok_block}\n\n<!-- AUTO_CORPUS_REPORT_START -->"),
        );
        fs::write(&en, &en_ok).unwrap();
        assert!(plan_en_corpus(&en, &snap, &out, Some("2026-12-14"), None).unwrap().is_some());
        let en_stale = en_readme().replace(
            "<!-- AUTO_CORPUS_REPORT_START -->",
            &format!("{stale_block}\n\n<!-- AUTO_CORPUS_REPORT_START -->"),
        );
        fs::write(&en, &en_stale).unwrap();
        let err = plan_en_corpus(&en, &snap, &out, Some("2026-12-14"), None).unwrap_err();
        assert!(err.contains("README.en.md") && err.contains("2026-12-10") && err.contains("2026-12-14"), "{err}");
        assert_eq!(fs::read_to_string(&en).unwrap(), en_stale);
        let en_future_block = results_block("코퍼스 빌드 진행 중", &today_plus_30, 29_546, 168_111);
        let en_future = en_readme().replace(
            "<!-- AUTO_CORPUS_REPORT_START -->",
            &format!("{en_future_block}\n\n<!-- AUTO_CORPUS_REPORT_START -->"),
        );
        fs::write(&en, &en_future).unwrap();
        let err = plan_en_corpus(&en, &snap, &out, Some("2026-12-14"), None).unwrap_err();
        assert!(
            err.contains("README.en.md") && err.contains(&today_plus_30) && err.contains("미래"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&en).unwrap(), en_future);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn split_md_cells_and_klaw_results_respect_gfm_escaped_pipes() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        // INV-10 (validNB-3): 홀수 연속 역슬래시 뒤 `\|`·`\\\|`는 셀 내부 리터럴 파이프로 보존한다.
        assert_eq!(
            split_md_cells(r"| 법령·행정규칙 (law) | 29,546 | 0.9981 | 1차 확정치 \| 스냅샷 |"),
            Some(vec![
                "법령·행정규칙 (law)",
                "29,546",
                "0.9981",
                r"1차 확정치 \| 스냅샷"
            ])
        );
        assert_eq!(
            split_md_cells(r"| 자치법규 (ordin) | 168,111 | 0.9996 | 비고 \\\| 값 |"),
            Some(vec![
                "자치법규 (ordin)",
                "168,111",
                "0.9996",
                r"비고 \\\| 값"
            ])
        );
        assert_eq!(split_md_cells(r"| a\|| b |"), Some(vec![r"a\|", "b"]));
        // 음성 대조: 짝수 역슬래시 뒤 `\\|`는 이스케이프된 역슬래시 + 비이스케이프 셀 구분자이므로 5열로 분할된다.
        assert_eq!(
            split_md_cells(r"| 법령·행정규칙 (law) | 29,546 | 0.9981 | 1차 확정치 \\| 추가열 |"),
            Some(vec![
                "법령·행정규칙 (law)",
                "29,546",
                "0.9981",
                r"1차 확정치 \\",
                "추가열"
            ])
        );
        // 닫는 `|` 자체가 `\|`로 이스케이프된 줄은 유효한 표 행이 아니며, `\\|`는 닫는 파이프로 인정한다.
        assert_eq!(split_md_cells(r"| a | b \|"), None);
        assert_eq!(split_md_cells(r"| a | b \\|"), Some(vec!["a", r"b \\"]));

        // 통합 양성: render_readme_results.py esc() 출력(`\|`, `\\\|`)이 비고 열에 있어도 4열로 정상 검증된다.
        let root = temp_dir("results-escaped-pipe");
        let ko = root.join("README.md");
        fs::write(&root.join("README.en.md"), results_fixture_en(None)).unwrap();
        let base_ok = results_fixture_ko("코퍼스 빌드 완료", "2026-12-09", 20, 10);
        let escaped_note_ok = base_ok
            .replace(
                "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |",
                r"| 법령·행정규칙 (law) | 20 | 0.9981 | 확정치 \| 스냅샷 대조 |",
            )
            .replace(
                "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |",
                r"| 자치법규 (ordin) | 10 | 0.9996 | 확정치 \\\| 원문 |",
            );
        assert_ne!(escaped_note_ok, base_ok);
        fs::write(&ko, &escaped_note_ok).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "escaped pipe in note must pass: {errs:?}");
        assert!(check_results_ready_for_corpus_sync(
            "README.md",
            &escaped_note_ok,
            "2026-12-09",
            20,
            10
        )
        .is_ok());

        // 통합 음성 1: 비고에 `\|`를 넣어 5열 오분할로 중복 행 검사를 우회하던 경로를 차단한다.
        let smuggled_dup = escaped_note_ok.replace(
            r"| 법령·행정규칙 (law) | 20 | 0.9981 | 확정치 \| 스냅샷 대조 |",
            "| 법령·행정규칙 (law) | 20 | 0.9981 | 확정치 |\n| 법령·행정규칙 (law) | 999 | 0.9981 | 우회 \\| 시도 |",
        );
        fs::write(&ko, &smuggled_dup).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("법령·행정규칙 (law) 행이 2개로 중복됨")),
            "{errs:?}"
        );

        // 통합 음성 2: 짝수 역슬래시 뒤 비이스케이프 파이프(`\\|`)는 5열이므로 fail-closed 거부된다.
        let unescaped_pipe = base_ok.replace(
            "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |",
            r"| 법령·행정규칙 (law) | 20 | 0.9981 | 확정치 \\| 다섯째열 |",
        );
        assert_ne!(unescaped_pipe, base_ok);
        fs::write(&ko, &unescaped_pipe).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("법령·행정규칙 (law) 건수를 읽지 못함")),
            "{errs:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn klaw_results_completed_rejects_future_snapshot() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-completed-future");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        fs::write(&en, results_fixture_en(None)).unwrap();

        // 양성 대조: completed 오늘(KST) — AUTO_KPI 스냅샷도 오늘로 맞추면 통과(경계).
        let today = default_today().unwrap();
        let today_fixture =
            results_fixture_ko("코퍼스 빌드 완료", &today, 20, 10).replace("2026-12-09", &today);
        fs::write(&ko, &today_fixture).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "completed today(KST) must pass: {errs:?}");

        // 음성: klaw-results 와 AUTO_KPI 스냅샷이 둘 다 미래(9999-12-31·today+30일)면
        // 동일성만으로 통과하지 않고 미래 오류로 닫힌다(validNB-1).
        let today_plus_30 = (chrono::NaiveDate::parse_from_str(&today, "%Y-%m-%d").unwrap()
            + chrono::Duration::days(30))
        .format("%Y-%m-%d")
        .to_string();
        for future_date in ["9999-12-31", today_plus_30.as_str()] {
            let future = results_fixture_ko("코퍼스 빌드 완료", future_date, 20, 10)
                .replace("2026-12-09", future_date);
            fs::write(&ko, &future).unwrap();
            let errs = check_repo(&root);
            assert!(
                errs.iter()
                    .any(|e| e.contains(&format!("스냅샷({future_date})")) && e.contains("미래")),
                "completed future {future_date} errors: {errs:?}"
            );
        }

        // corpus sync 도 completed 미래 스냅샷(둘 다 9999-12-31)을 쓰기 전에 Err 로 닫는다.
        let future_block = results_block("코퍼스 빌드 완료", "9999-12-31", 20, 10);
        let err =
            check_results_ready_for_corpus_sync("README.md", &future_block, "9999-12-31", 20, 10)
                .unwrap_err();
        assert!(
            err.contains("스냅샷(9999-12-31)") && err.contains("미래") && err.contains("쓰지 않음"),
            "{err}"
        );
        // 양성 대조: completed 오늘(KST)은 corpus sync 도 허용.
        let today_block = results_block("코퍼스 빌드 완료", &today, 20, 10);
        assert!(
            check_results_ready_for_corpus_sync("README.md", &today_block, &today, 20, 10).is_ok()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn klaw_results_duplicate_metadata_lines_rejected() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-duplicate-meta");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        fs::write(&en, results_fixture_en(None)).unwrap();

        // 양성 대조: 단일 메타 줄은 기존대로 통과.
        let ok = results_fixture_ko("코퍼스 빌드 완료", "2026-12-09", 20, 10);
        fs::write(&ko, &ok).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "single meta line must pass: {errs:?}");

        let meta = "입력 스냅샷 기준일: **2026-12-09** · 상태: **코퍼스 빌드 완료** · 지표 갱신: 2026-12-25\n";
        assert!(ok.contains(meta));
        let cases = [
            (
                "snapshot-contradictory",
                "입력 스냅샷 기준일: **2026-12-10** · 상태: **코퍼스 빌드 완료** · 지표 갱신: 2026-12-25\n",
                "입력 스냅샷 기준일이 2개로 중복됨",
            ),
            (
                "snapshot-identical",
                meta,
                "입력 스냅샷 기준일이 2개로 중복됨",
            ),
            (
                "status-contradictory",
                "입력 스냅샷 기준일: **2026-12-09** · 상태: **코퍼스 빌드 진행 중** · 지표 갱신: 2026-12-25\n",
                "상태가 2개로 중복됨",
            ),
            (
                "updated-contradictory",
                "입력 스냅샷 기준일: **2026-12-09** · 상태: **코퍼스 빌드 완료** · 지표 갱신: 2026-02-30\n",
                "지표 갱신일이 2개로 중복됨",
            ),
            (
                "inline-contradictory",
                " · 입력 스냅샷 기준일: **2026-12-10**\n",
                "입력 스냅샷 기준일이 2개로 중복됨",
            ),
        ];
        for (label, extra, needle) in cases {
            let mutated = if label == "inline-contradictory" {
                ok.replace(meta, &format!("{}{extra}", meta.trim_end()))
            } else {
                ok.replace(meta, &format!("{meta}{extra}"))
            };
            assert_ne!(mutated, ok, "{label}");
            fs::write(&ko, &mutated).unwrap();
            let errs = check_repo(&root);
            assert!(errs.iter().any(|e| e.contains(needle)), "{label}: {errs:?}");
        }

        // corpus sync 경로도 같은 중복 메타를 쓰기 전에 Err 로 닫는다.
        let dup = ok.replace(meta, &format!("{meta}{meta}"));
        let err = check_results_ready_for_corpus_sync("README.md", &dup, "2026-12-09", 20, 10)
            .unwrap_err();
        assert!(err.contains("입력 스냅샷 기준일이 2개로 중복됨"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn klaw_results_overwide_duplicate_rows_rejected() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        let root = temp_dir("results-overwide-dup");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        fs::write(&en, results_fixture_en(None)).unwrap();

        // 양성 대조: 정확히 4열인 law·ordin 행은 기존대로 통과.
        let ok = results_fixture_ko("코퍼스 빌드 완료", "2026-12-09", 20, 10);
        fs::write(&ko, &ok).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "well-formed rows must pass: {errs:?}");

        // 음성: 비고에 비이스케이프 `|` 가 들어가 5열로 갈라진 중복 law 행(validNB-3).
        // GFM 은 초과 셀을 잘라 4열 중복 행으로 렌더하므로 행 수에서 빠지면 안 된다.
        let dup_law = ok.replace(
            "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |\n",
            "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |\n| 법령·행정규칙 (law) | 999 | 0.9981 | 우회 | 시도 |\n",
        );
        assert_ne!(dup_law, ok);
        fs::write(&ko, &dup_law).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("법령·행정규칙 (law) 행이 2개로 중복됨")),
            "{errs:?}"
        );

        // 음성: 5열로 갈라진 중복 ordin 행.
        let dup_ordin = ok.replace(
            "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |\n",
            "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |\n| 자치법규 (ordin) | 777 | 0.9996 | 우회 | 시도 |\n",
        );
        assert_ne!(dup_ordin, ok);
        fs::write(&ko, &dup_ordin).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("자치법규 (ordin) 행이 2개로 중복됨")),
            "{errs:?}"
        );

        // 음성: 5열 행이 정상 4열 행보다 먼저 와도 두 행을 모두 세어 중복으로 닫는다.
        let overwide_first = ok.replace(
            "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |\n",
            "| 법령·행정규칙 (law) | 999 | 0.9981 | 우회 | 시도 |\n| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |\n",
        );
        assert_ne!(overwide_first, ok);
        fs::write(&ko, &overwide_first).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("법령·행정규칙 (law) 행이 2개로 중복됨")),
            "{errs:?}"
        );

        // 음성: 유일한 law 행 자체가 5열이면 값은 읽지 않아 건수 미확인으로 닫힌다(기존 계약).
        let single_overwide = ok.replace(
            "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |",
            "| 법령·행정규칙 (law) | 20 | 0.9981 | 우회 | 시도 |",
        );
        assert_ne!(single_overwide, ok);
        fs::write(&ko, &single_overwide).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.iter()
                .any(|e| e.contains("법령·행정규칙 (law) 건수를 읽지 못함")),
            "{errs:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn klaw_results_omitted_edge_pipe_duplicate_rows_rejected() {
        let _sg = crate::sensitive_guard::isolate_local_patterns();
        // INV-10 (validNB-1): GFM 표는 행 앞뒤 파이프가 선택 사항이므로, 생략된 행도 같은 셀로 읽는다.
        let law_cells = vec!["법령·행정규칙 (law)", "999", "0.9981", "우회"];
        for line in [
            "| 법령·행정규칙 (law) | 999 | 0.9981 | 우회 |",
            "| 법령·행정규칙 (law) | 999 | 0.9981 | 우회",
            "법령·행정규칙 (law) | 999 | 0.9981 | 우회 |",
            "법령·행정규칙 (law) | 999 | 0.9981 | 우회",
        ] {
            assert_eq!(split_md_cells(line), Some(law_cells.clone()), "{line}");
        }
        // 양성/음성 대조: 파이프가 없는 일반 문장과 이스케이프된 `\|`만 있는 줄은 표 행이 아니다.
        assert_eq!(split_md_cells("법령·행정규칙 (law) 999 0.9981 우회"), None);
        assert_eq!(split_md_cells("일반 산문 문장에는 표 구분자가 없다."), None);
        assert_eq!(
            split_md_cells(r"법령·행정규칙 (law) \| 999 \| 0.9981"),
            None
        );
        // 구분선은 앞뒤 파이프가 생략돼도 행이 아니다.
        assert_eq!(split_md_cells("---|---:|---:|---"), None);

        let root = temp_dir("results-omitted-pipe-dup");
        let ko = root.join("README.md");
        let en = root.join("README.en.md");
        fs::write(&en, results_fixture_en(None)).unwrap();

        // 양성 대조: 정확 형식 단일 행은 통과하고, 파이프 없는 일반 문장이 블록에 있어도 오탐하지 않는다.
        let ok = results_fixture_ko("코퍼스 빌드 완료", "2026-12-09", 20, 10);
        fs::write(&ko, &ok).unwrap();
        let errs = check_repo(&root);
        assert!(errs.is_empty(), "well-formed rows must pass: {errs:?}");
        let prose = ok.replace(
            "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |",
            "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |\n법령·행정규칙 (law) 999 0.9981 우회",
        );
        assert_ne!(prose, ok);
        fs::write(&ko, &prose).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.is_empty(),
            "pipe-free prose must not be counted: {errs:?}"
        );

        // 양성 대조: 양쪽 파이프를 모두 생략한 단일 law·ordin 행도 4열 값으로 읽힌다.
        let omitted_single = ok
            .replace(
                "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |",
                "법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치",
            )
            .replace(
                "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |",
                "자치법규 (ordin) | 10 | 0.9996 | 최종 확정치",
            );
        assert_ne!(omitted_single, ok);
        fs::write(&ko, &omitted_single).unwrap();
        let errs = check_repo(&root);
        assert!(
            errs.is_empty(),
            "omitted edge pipe single rows must pass: {errs:?}"
        );

        // 음성: law·ordin 각각 끝·앞·앞뒤 파이프 생략 중복 행을 중복으로 닫는다.
        let cases = [
            (
                "law-trailing",
                "법령·행정규칙 (law) 행이 2개로 중복됨",
                "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |\n",
                "| 법령·행정규칙 (law) | 999 | 0.9981 | 우회\n",
            ),
            (
                "law-leading",
                "법령·행정규칙 (law) 행이 2개로 중복됨",
                "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |\n",
                "법령·행정규칙 (law) | 999 | 0.9981 | 우회 |\n",
            ),
            (
                "law-both",
                "법령·행정규칙 (law) 행이 2개로 중복됨",
                "| 법령·행정규칙 (law) | 20 | 0.9981 | 최종 확정치 |\n",
                "법령·행정규칙 (law) | 999 | 0.9981 | 우회\n",
            ),
            (
                "ordin-trailing",
                "자치법규 (ordin) 행이 2개로 중복됨",
                "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |\n",
                "| 자치법규 (ordin) | 777 | 0.9996 | 우회\n",
            ),
            (
                "ordin-leading",
                "자치법규 (ordin) 행이 2개로 중복됨",
                "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |\n",
                "자치법규 (ordin) | 777 | 0.9996 | 우회 |\n",
            ),
            (
                "ordin-both",
                "자치법규 (ordin) 행이 2개로 중복됨",
                "| 자치법규 (ordin) | 10 | 0.9996 | 최종 확정치 |\n",
                "자치법규 (ordin) | 777 | 0.9996 | 우회\n",
            ),
        ];
        for (label, needle, base_line, dup_line) in cases {
            let mutated = ok.replace(base_line, &format!("{base_line}{dup_line}"));
            assert_ne!(mutated, ok, "{label}");
            fs::write(&ko, &mutated).unwrap();
            let errs = check_repo(&root);
            assert!(errs.iter().any(|e| e.contains(needle)), "{label}: {errs:?}");
            // corpus sync 경로도 같은 중복을 쓰기 전에 Err 로 닫는다.
            let err =
                check_results_ready_for_corpus_sync("README.md", &mutated, "2026-12-09", 20, 10)
                    .unwrap_err();
            assert!(err.contains(needle), "{label} sync: {err}");
        }
        let _ = fs::remove_dir_all(&root);
    }
}

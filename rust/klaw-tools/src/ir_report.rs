//! 사람이 읽는 현황 보고서(IR 보고서) 생성기 (`scripts/ir_report.py` Rust 포팅, #285, #366).
//!
//! 사용:
//!   klaw-tools ir-report github --out github.json [--repo owner/repo]
//!   klaw-tools ir-report apply DIR FILE.json...
//!   klaw-tools ir-report render DIR [--date YYYY-MM-DD] [--days 7] [--github FILE] [--findings FILE] [--comment-file FILE]
//!   klaw-tools ir-report guard DIR
//!   klaw-tools ir-report comment REPORT.md

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::{ir_findings, ir_metrics as M, sensitive_guard};

const REPO: &str = "klaw-lean4/klaw-lean4";
const URL: &str = "https://github.com/klaw-lean4/klaw-lean4";
const START: &str = "<!-- 코멘트 시작: 이 줄과 끝 줄 사이만 사람이 고칩니다 -->";
const END: &str = "<!-- 코멘트 끝 -->";
const GRADE_NOTE: &str = "A 구조 결함(커널 확인), B 모든 상황에서 충돌, C 증인이 있거나 읽기에 따라 충돌, M 기계적 신호";
const BUG_LABELS: &[&str] = &["bug", "false-positive"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct DocGroup {
    order: u8,
    id: &'static str,
    name: &'static str,
    expanded: bool,
}

fn doc_group(c: &str) -> DocGroup {
    match c {
        "law" | "law_admrul" | "admrul" => DocGroup {
            order: 0,
            id: "core_law",
            name: "법령·행정규칙",
            expanded: false,
        },
        "ordin" => DocGroup {
            order: 1,
            id: "core_ordin",
            name: "자치법규",
            expanded: false,
        },
        "detc" => DocGroup {
            order: 2,
            id: "detc",
            name: "헌재결정례",
            expanded: true,
        },
        "prec" => DocGroup {
            order: 3,
            id: "prec",
            name: "판례",
            expanded: true,
        },
        "expc" => DocGroup {
            order: 4,
            id: "expc",
            name: "법령해석례(법제처)",
            expanded: true,
        },
        k if k.ends_with("CgmExpc") => DocGroup {
            order: 5,
            id: "cgm_expc",
            name: "부처별 법령해석",
            expanded: true,
        },
        "acr" | "ecc" | "eiac" | "fsc" | "ftc" | "iaciac" | "kcc" | "nhrck" | "nlrc" | "oclt"
        | "ppc" | "sfc" => DocGroup {
            order: 6,
            id: "committee",
            name: "위원회 결정문·의결서",
            expanded: true,
        },
        "baiPvcs" => DocGroup {
            order: 7,
            id: "bai",
            name: "감사원 사전컨설팅",
            expanded: true,
        },
        "decc" => DocGroup {
            order: 8,
            id: "decc",
            name: "행정심판례",
            expanded: true,
        },
        "acrSpecialDecc" | "adapSpecialDecc" | "kmstSpecialDecc" | "ttSpecialDecc" => DocGroup {
            order: 9,
            id: "special_decc",
            name: "특별행정심판례",
            expanded: true,
        },
        "school" | "public" | "pi" => DocGroup {
            order: 10,
            id: "institution",
            name: "학칙·공단·공공기관 규정",
            expanded: true,
        },
        "licbyl" | "admbyl" | "ordinbyl" => DocGroup {
            order: 11,
            id: "annex",
            name: "별표·서식",
            expanded: true,
        },
        "trty" => DocGroup {
            order: 12,
            id: "trty",
            name: "조약",
            expanded: true,
        },
        "eflaw_current" | "eflaw_upcoming" | "eflaw_history" | "elaw" => DocGroup {
            order: 13,
            id: "eflaw",
            name: "시행일·영문 법령",
            expanded: true,
        },
        "oldAndNew" | "admrulOldAndNew" | "thdCmp_cite" | "thdCmp_deleg" | "lsDelegated"
        | "lsRlt" | "lsStmd" => DocGroup {
            order: 14,
            id: "relation",
            name: "신구법·삼단비교·위임·체계도",
            expanded: true,
        },
        "lstrm" | "lstrmRlt" | "lstrmRltJo" | "dlytrmRlt" | "delHst" | "drlaw" | "lnkLs"
        | "lnkOrd" | "lsAbrv" | "oneview" | "lstrmAI" | "dlytrm" => DocGroup {
            order: 15,
            id: "term_catalog",
            name: "법령·일상용어 및 목록",
            expanded: true,
        },
        _ => DocGroup {
            order: 99,
            id: "other",
            name: "기타 문서",
            expanded: true,
        },
    }
}

/// 구조 검사별 신호 표(코퍼스 > 6)에서 쓸 대분류 인덱스:
/// 0 법령·자치법규, 1 결정·판례·해석·심판, 2 기관·별표·조약, 3 시행일·관계·용어
fn macro_bucket(c: &str) -> usize {
    match doc_group(c).order {
        0 | 1 => 0,
        2..=9 => 1,
        10..=12 => 2,
        _ => 3,
    }
}

fn is_core_corpus(c: &str) -> bool {
    matches!(c, "law" | "law_admrul" | "ordin" | "admrul")
}

fn corpus_sort_key(c: &str) -> (u8, u8, &str) {
    let sub = match c {
        "law" | "law_admrul" => 0,
        "admrul" => 1,
        _ => 0,
    };
    (doc_group(c).order, sub, c)
}

fn corpus_name(c: &str) -> &str {
    match c {
        "law" | "law_admrul" => "법령·행정규칙",
        "ordin" => "자치법규",
        "admrul" => "행정규칙",
        "licbyl" => "별표·서식 목록",
        other => {
            let k = klaw_xml::kdocs::kind_name(other);
            if !k.is_empty() { k } else { other }
        }
    }
}

fn source_name(k: &str) -> &str {
    match k {
        "law" => "법령(법률·시행령·시행규칙)",
        "admrul" => "행정규칙",
        "ordin" => "자치법규",
        "detc" => "헌재결정례",
        "decc" => "행정심판례",
        "expc" => "법령해석례",
        "licbyl" => "별표·서식",
        "prec" => "판례",
        "trty" => "조약",
        other => {
            let n = klaw_xml::kdocs::kind_name(other);
            if !n.is_empty() { n } else { other }
        }
    }
}

fn level_name(k: &str) -> &str {
    match k {
        "0" => "헌법",
        "1" => "법률",
        "2" => "대통령령",
        "3" => "총리령·부령",
        "4" => "행정규칙",
        "5" => "조례",
        "6" => "규칙",
        "9" => "부속·기타 문서",
        other => other,
    }
}

fn reason_name(k: &str) -> &str {
    match k {
        "unknownPredicate" => "모르는 술어",
        "grammar" => "문법에 맞는 읽기가 없음",
        "tooLong" => "문장이 너무 김",
        "itemGrammar" => "각 호의 문법",
        other => other,
    }
}

fn kind_name(k: &str) -> &str {
    match k {
        "danglingArticle" => "없는 조 인용",
        "danglingPara" => "없는 항 인용",
        "danglingItem" => "없는 호 인용",
        "danglingMok" => "없는 목 인용",
        "danglingAnnex" => "없는 별표·서식 인용",
        "deletedArticle" => "삭제된 조 인용",
        "deletedPara" => "삭제된 항 인용",
        "deletedItem" => "삭제된 호 인용",
        "deletedMok" => "삭제된 목 인용",
        "duplicateArticle" => "같은 조 번호가 둘",
        "addendumDangling" => "부칙의 없는 조 인용",
        "addendumDateClash" => "부칙 시행일 충돌 후보",
        "delegationUnreceived" => "위임 미이행 후보",
        "junyongCycle" => "준용 순환",
        "unconstitutionalInForce" => "위헌 결정 조문이 남음",
        "unconstitutionalAmendedAfter" => "위헌 결정 뒤 개정됨",
        "itemJump" => "호 번호 건너뜀",
        "paraJump" => "항 번호 건너뜀",
        "effectiveDate" => "시행일 불일치 후보",
        "citeOrder" => "인용 순서 역전",
        "provisionExpired" => "시효 만료 조문",
        "validityExpired" => "유효기간 만료 조문",
        "invalidDate" => "유효하지 않은 날짜",
        "repeatedWord" => "단어 반복",
        other => other,
    }
}

fn fault_grade_rank(label: &str) -> u8 {
    match label.chars().next().unwrap_or('Z') {
        'A' => 0,
        'B' => 1,
        'C' => 2,
        'M' => 3,
        _ => 4,
    }
}

struct CorpusDet {
    refs: i64,
    refs_ok: i64,
    has_refs: bool,
    units: i64,
    parsed: i64,
    has_parse: bool,
    a: Option<i64>,
    b: Option<i64>,
    c: Option<i64>,
    m: Option<i64>,
    conflicts: i64,
    qty_conflicts: i64,
    def_conflicts: i64,
    farkas_conflicts: i64,
    /// `(rank, label, count)` 목록 (구조 결함 + 충돌·수치·정의·기한)
    breakdown: Vec<(u8, String, i64)>,
}

impl CorpusDet {
    fn total_signals(&self) -> i64 {
        // 등급 합계(A·B·C·M)에는 충돌·수치·정의·기한 기록이 이미 등급으로
        // 포함돼 있어 둘을 더하면 충돌이 두 번 세어진다. 등급이 측정되지
        // 않은 코퍼스에서는 충돌 쪽 합계만으로 세고, 두 값이 어긋나는
        // 손상 입력에서는 큰 쪽을 써서 검출을 깨끗한 것으로 접지 않는다.
        let grades = self.a.unwrap_or(0)
            + self.b.unwrap_or(0)
            + self.c.unwrap_or(0)
            + self.m.unwrap_or(0);
        let semantic = self.conflicts
            + self.qty_conflicts
            + self.def_conflicts
            + self.farkas_conflicts;
        grades.max(semantic)
    }
}

fn corpus_detection(
    c: &str,
    metrics_corps: Option<&serde_json::Map<String, Value>>,
    build_faults: Option<&serde_json::Map<String, Value>>,
) -> CorpusDet {
    let m = metrics_corps.and_then(|mc| mc.get(c)).and_then(Value::as_object);
    let fm = build_faults.and_then(|bf| bf.get(c)).and_then(Value::as_object);

    let (refs_ok, refs, has_refs) = match (
        m.and_then(|o| o.get("refs_ok")).and_then(Value::as_i64),
        m.and_then(|o| o.get("refs")).and_then(Value::as_i64),
    ) {
        (Some(ok), Some(tot)) => (ok, tot, true),
        _ => (0, 0, false),
    };
    let (parsed, units, has_parse) = match (
        m.and_then(|o| o.get("parsed")).and_then(Value::as_i64),
        m.and_then(|o| o.get("units")).and_then(Value::as_i64),
    ) {
        (Some(ok), Some(tot)) => (ok, tot, true),
        _ => (0, 0, false),
    };

    let mut fault_a = 0i64;
    let mut fault_m = 0i64;
    let mut breakdown: Vec<(u8, String, i64)> = Vec::new();
    if let Some(fmap) = fm {
        for (k, v) in fmap {
            let n = v.as_i64().unwrap_or(0);
            if n == 0 {
                continue;
            }
            let mut sp = k.splitn(2, '/');
            let gr = sp.next().unwrap_or("");
            let nm = sp.next().unwrap_or(k);
            if gr == "A" {
                fault_a += n;
            } else if gr == "M" {
                fault_m += n;
            }
            breakdown.push((fault_grade_rank(gr), format!("{gr} {}", kind_name(nm)), n));
        }
    }

    let a = m
        .and_then(|o| o.get("grade_a"))
        .and_then(Value::as_i64)
        .or_else(|| fm.map(|_| fault_a));
    let b = m.and_then(|o| o.get("grade_b")).and_then(Value::as_i64);
    let c_gr = m.and_then(|o| o.get("grade_c")).and_then(Value::as_i64);
    let m_gr = m
        .and_then(|o| o.get("grade_m"))
        .and_then(Value::as_i64)
        .or_else(|| fm.map(|_| fault_m));

    let conflicts = m
        .and_then(|o| o.get("conflicts"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let qty_conflicts = m
        .and_then(|o| o.get("quantity_conflicts"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let def_conflicts = m
        .and_then(|o| o.get("definition_conflicts"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let farkas_conflicts = m
        .and_then(|o| o.get("farkas_conflicts"))
        .and_then(Value::as_i64)
        .unwrap_or(0);

    if conflicts > 0 {
        breakdown.push((1, "규범 충돌".into(), conflicts));
    }
    if qty_conflicts > 0 {
        breakdown.push((2, "수치 불일치".into(), qty_conflicts));
    }
    if def_conflicts > 0 {
        breakdown.push((3, "정의 불일치".into(), def_conflicts));
    }
    if farkas_conflicts > 0 {
        breakdown.push((4, "기한 모순".into(), farkas_conflicts));
    }
    breakdown.sort_by(|x, y| x.0.cmp(&y.0).then_with(|| y.2.cmp(&x.2)).then_with(|| x.1.cmp(&y.1)));

    CorpusDet {
        refs,
        refs_ok,
        has_refs,
        units,
        parsed,
        has_parse,
        a,
        b,
        c: c_gr,
        m: m_gr,
        conflicts,
        qty_conflicts,
        def_conflicts,
        farkas_conflicts,
        breakdown,
    }
}

fn fmt_breakdown(items: &[(u8, String, i64)], limit: usize) -> String {
    if items.is_empty() {
        return "없음".into();
    }
    let mut parts: Vec<String> = items
        .iter()
        .take(limit)
        .map(|(_, label, n)| format!("{}({})", esc(label), fmt_comma(*n)))
        .collect();
    if items.len() > limit {
        parts.push(format!("외 {}종", items.len() - limit));
    }
    parts.join(", ")
}

fn render_doc_group_summary(
    all_corpora: &[String],
    metrics_corps: Option<&serde_json::Map<String, Value>>,
    build_faults: Option<&serde_json::Map<String, Value>>,
) -> Option<String> {
    if all_corpora.is_empty() {
        return None;
    }
    let mut groups: BTreeMap<DocGroup, Vec<&String>> = BTreeMap::new();
    for c in all_corpora {
        groups.entry(doc_group(c)).or_default().push(c);
    }
    let mut rows = Vec::new();
    for (g, cs) in groups {
        let mut refs = 0i64;
        let mut refs_ok = 0i64;
        let mut has_refs = false;
        let mut units = 0i64;
        let mut parsed = 0i64;
        let mut has_parse = false;
        let mut ga: Option<i64> = None;
        let mut gb: Option<i64> = None;
        let mut gc: Option<i64> = None;
        let mut gm: Option<i64> = None;
        let mut sem_tot = 0i64;
        let mut det_corps = 0usize;
        let mut kinds: BTreeMap<(u8, String), i64> = BTreeMap::new();

        for c in &cs {
            let d = corpus_detection(c, metrics_corps, build_faults);
            if d.has_refs {
                refs += d.refs;
                refs_ok += d.refs_ok;
                has_refs = true;
            }
            if d.has_parse {
                units += d.units;
                parsed += d.parsed;
                has_parse = true;
            }
            if let Some(v) = d.a {
                ga = Some(ga.unwrap_or(0) + v);
            }
            if let Some(v) = d.b {
                gb = Some(gb.unwrap_or(0) + v);
            }
            if let Some(v) = d.c {
                gc = Some(gc.unwrap_or(0) + v);
            }
            if let Some(v) = d.m {
                gm = Some(gm.unwrap_or(0) + v);
            }
            sem_tot += d.conflicts + d.qty_conflicts + d.def_conflicts + d.farkas_conflicts;
            if d.total_signals() > 0 {
                det_corps += 1;
            }
            for (rk, label, n) in d.breakdown {
                *kinds.entry((rk, label)).or_insert(0) += n;
            }
        }
        let mut bk: Vec<(u8, String, i64)> = kinds
            .into_iter()
            .map(|((rk, label), n)| (rk, label, n))
            .collect();
        bk.sort_by(|x, y| x.0.cmp(&y.0).then_with(|| y.2.cmp(&x.2)).then_with(|| x.1.cmp(&y.1)));

        rows.push(vec![
            g.name.into(),
            fmt_comma(cs.len() as i64),
            format!("{}/{}", fmt_comma(det_corps as i64), fmt_comma(cs.len() as i64)),
            if has_refs { p2(pct(Some(refs_ok), Some(refs))) } else { "모름".into() },
            if has_parse { p2(pct(Some(parsed), Some(units))) } else { "미측정".into() },
            fmt_opt(ga),
            gb.map(fmt_comma).unwrap_or_else(|| "-".into()),
            gc.map(fmt_comma).unwrap_or_else(|| "-".into()),
            fmt_opt(gm),
            fmt_comma(sem_tot),
            fmt_breakdown(&bk, 3),
        ]);
    }
    Some(format!(
        "### 문서 종류별 검출 요약\n\n{}",
        table(
            &[
                "문서 종류", "코퍼스", "검출 코퍼스", "유효 인용률", "IR 파싱률",
                "A", "B", "C", "M", "충돌·불일치", "주요 검출 유형",
            ],
            &rows,
            &[1, 2, 3, 4, 5, 6, 7, 8, 9],
        )
    ))
}

fn render_expanded_detections(
    all_corpora: &[String],
    metrics_corps: Option<&serde_json::Map<String, Value>>,
    build_faults: Option<&serde_json::Map<String, Value>>,
) -> Option<String> {
    let expanded: Vec<&String> = all_corpora
        .iter()
        .filter(|c| doc_group(c).expanded)
        .collect();
    if expanded.is_empty() {
        return None;
    }
    let mut rows = Vec::new();
    let mut clean_by_group: BTreeMap<DocGroup, Vec<String>> = BTreeMap::new();
    for c in expanded {
        let g = doc_group(c);
        let d = corpus_detection(c, metrics_corps, build_faults);
        if d.total_signals() == 0 {
            clean_by_group.entry(g).or_default().push(corpus_name(c).to_string());
            continue;
        }
        rows.push(vec![
            g.name.into(),
            esc(corpus_name(c)),
            fmt_opt(d.a),
            d.b.map(fmt_comma).unwrap_or_else(|| "-".into()),
            d.c.map(fmt_comma).unwrap_or_else(|| "-".into()),
            fmt_opt(d.m),
            fmt_comma(d.conflicts),
            fmt_comma(d.qty_conflicts),
            fmt_comma(d.def_conflicts),
            fmt_comma(d.farkas_conflicts),
            fmt_breakdown(&d.breakdown, 6),
        ]);
    }
    let mut out = vec!["### 확장 문서 종류별 검출 상세".to_string()];
    if rows.is_empty() {
        out.push("확장 문서 종류에서 검출된 신호가 없습니다.".into());
    } else {
        out.push(table(
            &[
                "문서 종류", "코퍼스", "A", "B", "C", "M", "충돌", "수치", "정의", "기한",
                "검출 결함 내역",
            ],
            &rows,
            &[2, 3, 4, 5, 6, 7, 8, 9],
        ));
    }
    if !clean_by_group.is_empty() {
        let parts: Vec<String> = clean_by_group
            .into_iter()
            .map(|(g, names)| {
                let total = names.len();
                let preview = if total <= 6 {
                    names.join(", ")
                } else {
                    format!("{} 외 {}종", names[..5].join(", "), total - 5)
                };
                format!("{} {}종({})", g.name, total, esc(&preview))
            })
            .collect();
        out.push(format!("검출 0건 확장 코퍼스: {}.", parts.join(" · ")));
    }
    Some(out.join("\n\n"))
}

fn render_expanded_samples(
    build_samples: Option<&serde_json::Map<String, Value>>,
) -> Option<String> {
    let smap = build_samples?;
    let mut by_group: BTreeMap<DocGroup, Vec<(&String, Vec<&Value>)>> = BTreeMap::new();
    let mut keys: Vec<&String> = smap
        .keys()
        .filter(|c| doc_group(c).expanded)
        .collect();
    keys.sort_by(|a, b| corpus_sort_key(a).cmp(&corpus_sort_key(b)));
    for c in keys {
        let Some(arr) = smap[c].as_array() else { continue };
        if arr.is_empty() {
            continue;
        }
        let items: Vec<&Value> = arr.iter().collect();
        by_group.entry(doc_group(c)).or_default().push((c, items));
    }
    if by_group.is_empty() {
        return None;
    }

    const MAX_PER_GROUP: usize = 8;
    let mut out = vec![
        "### 확장 문서 종류별 검출 후보 사례".to_string(),
        "빌드 출력(`faults.jsonl`, `*conflicts.jsonl`)에서 등급 우선(A → B → C → M)으로 결정적으로 추린 **대조 전 기계 후보**입니다. 원문 XML과 대조해 확인된 발견은 4절에만 싣습니다.[^b]".to_string(),
    ];
    for (g, mut corp_lists) in by_group {
        // 높은 등급 후보가 있는 코퍼스를 먼저 배치해 라운드로빈으로 골고루 보여 준다.
        corp_lists.sort_by(|a, b| {
            let ra = a.1.first()
                .and_then(|v| v.get("grade").and_then(Value::as_str))
                .map(fault_grade_rank)
                .unwrap_or(9);
            let rb = b.1.first()
                .and_then(|v| v.get("grade").and_then(Value::as_str))
                .map(fault_grade_rank)
                .unwrap_or(9);
            ra.cmp(&rb).then_with(|| corpus_sort_key(a.0).cmp(&corpus_sort_key(b.0)))
        });

        let mut picked: Vec<(&String, &Value)> = Vec::new();
        let mut picked_keys: BTreeSet<(String, String, String)> = BTreeSet::new();
        let max_len = corp_lists.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
        for round in 0..max_len {
            if picked.len() >= MAX_PER_GROUP {
                break;
            }
            for (c, items) in &corp_lists {
                if picked.len() >= MAX_PER_GROUP {
                    break;
                }
                if let Some(item) = items.get(round) {
                    // 같은 법령·종류·위치 후보는 코퍼스가 달라도 한 번만 싣는다.
                    let key = (
                        value_text(item.get("law")),
                        value_text(item.get("kind")),
                        value_text(item.get("art")),
                    );
                    if picked_keys.insert(key) {
                        picked.push((c, item));
                    }
                }
            }
        }
        if picked.is_empty() {
            continue;
        }
        picked.sort_by(|a, b| {
            let ra = a.1.get("grade").and_then(Value::as_str).map(fault_grade_rank).unwrap_or(9);
            let rb = b.1.get("grade").and_then(Value::as_str).map(fault_grade_rank).unwrap_or(9);
            ra.cmp(&rb).then_with(|| corpus_sort_key(a.0).cmp(&corpus_sort_key(b.0)))
        });

        let mut rows = Vec::new();
        for (c, item) in picked {
            let grade = value_text(item.get("grade"));
            let grade = if grade.is_empty() { "-".to_string() } else { grade };
            let kind_raw = value_text(item.get("kind"));
            let law = value_text(item.get("law"));
            let art = value_text(item.get("art"));
            let summary = value_text(item.get("summary"));
            let loc = if art.is_empty() {
                esc(&law)
            } else {
                format!("{} · {}", esc(&law), esc(&art))
            };
            rows.push(vec![
                esc(corpus_name(c)),
                esc(&grade),
                esc(kind_name(&kind_raw)),
                loc,
                esc(&summary),
            ]);
        }
        out.push(format!("#### {}", g.name));
        out.push(table(
            &["코퍼스", "등급", "검사", "문서 · 위치", "검출 내용"],
            &rows,
            &[],
        ));
    }
    Some(out.join("\n\n"))
}

pub fn esc(s: &str) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len());
    for c in collapsed.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '|' => out.push_str("&#124;"),
            '{' => out.push_str("&#123;"),
            '}' => out.push_str("&#125;"),
            '[' => out.push_str("&#91;"),
            ']' => out.push_str("&#93;"),
            '*' => out.push_str("&#42;"),
            '`' => out.push_str("&#96;"),
            '@' => out.push_str("&#64;"),
            '_' => out.push_str("&#95;"),
            '#' => out.push_str("&#35;"),
            '-' => out.push_str("&#45;"),
            '!' => out.push_str("&#33;"),
            '\\' => out.push_str("&#92;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            '(' => out.push_str("&#40;"),
            ')' => out.push_str("&#41;"),
            _ => out.push(c),
        }
    }
    out
}

fn fmt_comma(v: i64) -> String {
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

fn fmt_opt(v: Option<i64>) -> String {
    v.map(fmt_comma).unwrap_or_else(|| "모름".into())
}

fn pct(a: Option<i64>, b: Option<i64>) -> Option<f64> {
    let (a, b) = (a?, b?);
    // 음수 개수는 손상 입력이다. 양의 비율로 접히지 않게 모름으로 두고,
    // 분자가 분모보다 큰 경우(100% 초과)는 p2가 범위 오류로 드러낸다.
    if b <= 0 || a < 0 {
        None
    } else {
        Some(100.0 * (a as f64) / (b as f64))
    }
}

fn p2(v: Option<f64>) -> String {
    match v {
        None => "모름".into(),
        Some(x) if !x.is_finite() || x < 0.0 || x > 100.0 + 1e-9 => {
            format!("범위 오류({x:.2}%)")
        }
        Some(x) => {
            // 100% 미만인데 반올림으로 100.00%가 되는 것만 99.99%로 막는다.
            let capped = if (x - 100.0).abs() < 1e-12 { 100.0 } else { x.min(99.99) };
            format!("{capped:.2}%")
        }
    }
}

/// 문자열이 아닌 JSON 값(숫자 조 코드 등)도 빈 문자열로 접지 않고 적는다.
fn value_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn diff_f64(new: Option<f64>, old: Option<f64>, is_pct: bool) -> String {
    let (Some(n), Some(o)) = (new, old) else {
        return "비교할 값 없음".into();
    };
    let d = n - o;
    if is_pct {
        if (d * 100.0).round() == 0.0 {
            "변화 없음".into()
        } else {
            format!("{d:+.2}%p")
        }
    } else {
        let di = d.round() as i64;
        if di == 0 {
            "변화 없음".into()
        } else if di > 0 {
            format!("+{}", fmt_comma(di))
        } else {
            fmt_comma(di)
        }
    }
}

fn table(head: &[&str], rows: &[Vec<String>], right: &[usize]) -> String {
    let mut lines = Vec::with_capacity(rows.len() + 2);
    lines.push(format!("| {} |", head.join(" | ")));
    let sep: Vec<&str> = (0..head.len())
        .map(|i| if right.contains(&i) { "---:" } else { "---" })
        .collect();
    lines.push(format!("|{}|", sep.join("|")));
    for r in rows {
        lines.push(format!("| {} |", r.join(" | ")));
    }
    lines.join("\n")
}

fn commit_link(sha: &str) -> String {
    let short: String = sha.chars().take(7).collect();
    format!("[`{short}`]({URL}/commit/{sha})")
}

fn issue_link(n: i64, pr: bool) -> String {
    if n < 1 {
        return format!("번호 오류(#{n})");
    }
    let seg = if pr { "pull" } else { "issues" };
    format!("[#{n}]({URL}/{seg}/{n})")
}

fn parse_dt(s: Option<&str>) -> Option<DateTime<chrono::FixedOffset>> {
    let raw = s?;
    DateTime::parse_from_rfc3339(raw).ok()
}

fn has_bug_label(item: &Value) -> bool {
    item.get("labels")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .any(|lb| BUG_LABELS.contains(&lb))
        })
        .unwrap_or(false)
}

/// GitHub 항목의 닫힘 상태. `closed`가 없거나 깨진 값이면 열린 것으로
/// 접지 않고 `Broken`으로 구분한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClosedState {
    Open,
    Closed(DateTime<chrono::FixedOffset>),
    Broken,
}

fn closed_state(item: &Value) -> ClosedState {
    match item.get("closed") {
        Some(Value::Null) => ClosedState::Open,
        Some(Value::String(s)) => match parse_dt(Some(s)) {
            Some(dt) => ClosedState::Closed(dt),
            None => ClosedState::Broken,
        },
        _ => ClosedState::Broken,
    }
}

fn open_at<'a>(items: &'a [Value], t: DateTime<chrono::FixedOffset>, bug_only: bool) -> Vec<&'a Value> {
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    items
        .iter()
        .filter(|x| {
            if x.get("pr").and_then(Value::as_bool).unwrap_or(false) {
                return false;
            }
            if bug_only && !has_bug_label(x) {
                return false;
            }
            // 같은 번호가 두 번 있어도 한 번만 센다.
            match x.get("number").and_then(Value::as_i64) {
                Some(n) if n >= 1 => {
                    if !seen.insert(n) {
                        return false;
                    }
                }
                _ => return false,
            }
            let Some(created) = parse_dt(x.get("created").and_then(Value::as_str)) else {
                return false;
            };
            if created >= t {
                return false;
            }
            match closed_state(x) {
                ClosedState::Open => true,
                ClosedState::Closed(closed) => closed >= t,
                ClosedState::Broken => false,
            }
        })
        .collect()
}

fn within<'a>(
    items: &'a [Value],
    key: &str,
    pr: bool,
    start: DateTime<chrono::FixedOffset>,
    end: DateTime<chrono::FixedOffset>,
) -> Vec<&'a Value> {
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    items
        .iter()
        .filter(|x| {
            if x.get("pr").and_then(Value::as_bool).unwrap_or(false) != pr {
                return false;
            }
            match x.get("number").and_then(Value::as_i64) {
                Some(n) if n >= 1 => {
                    if !seen.insert(n) {
                        return false;
                    }
                }
                _ => return false,
            }
            match parse_dt(x.get(key).and_then(Value::as_str)) {
                Some(dt) => dt >= start && dt < end,
                None => false,
            }
        })
        .collect()
}

/// 보고서에 쓰기 전 GitHub 항목 꼴 검사. 깨진 항목을 열린 이슈 등으로
/// 접지 않고 오류로 돌려준다.
fn validate_github_items(items: &[Value]) -> Result<(), String> {
    for (i, x) in items.iter().enumerate() {
        let who = format!("GitHub 항목 {}번째", i + 1);
        match x.get("number").and_then(Value::as_i64) {
            Some(n) if n >= 1 => {}
            _ => return Err(format!("{who}: number가 양의 정수가 아님")),
        }
        if parse_dt(x.get("created").and_then(Value::as_str)).is_none() {
            return Err(format!("{who}: created가 시각이 아님"));
        }
        if closed_state(x) == ClosedState::Broken {
            return Err(format!("{who}: closed가 null도 시각도 아님"));
        }
        match x.get("merged") {
            None | Some(Value::Null) => {}
            Some(Value::String(m)) if parse_dt(Some(m)).is_some() => {}
            _ => return Err(format!("{who}: merged가 null도 시각도 아님")),
        }
        if let Some(pr) = x.get("pr") {
            if !pr.is_boolean() {
                return Err(format!("{who}: pr가 참·거짓이 아님"));
            }
        }
        if let Some(labels) = x.get("labels") {
            let ok = labels
                .as_array()
                .map(|a| a.iter().all(Value::is_string))
                .unwrap_or(false);
            if !ok {
                return Err(format!("{who}: labels가 문자열 목록이 아님"));
            }
        }
    }
    Ok(())
}

fn gh_failed(gh: &Value) -> String {
    let at = gh.get("at").and_then(Value::as_str).unwrap_or("없음");
    let at_short = char_slice(at, 0, 16).replace('T', " ");
    let err = gh.get("error").and_then(Value::as_str).unwrap_or("읽지 못함");
    format!("갱신 실패({at_short}: {})", esc(err))
}

/// `owner/repo` 꼴만 허용한다. API 경로 조작(`../` 등)을 막는다.
fn valid_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let ok_part = |t: &str| {
        !t.is_empty()
            && t != "."
            && t != ".."
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    ok_part(owner) && ok_part(name)
}

const GH_PAGE_CAP: usize = 100;
const GH_TIMEOUT_SECS: u64 = 60;

/// `gh api` 한 번 실행. 시간 상한을 넘으면 자식 프로세스를 죽이고 실패로 본다.
fn run_gh_api(path: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = Command::new("gh")
        .args(["api", path])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(GH_TIMEOUT_SECS)) {
        Ok(buf) => {
            let status = child.wait().ok()?;
            if status.success() {
                Some(buf)
            } else {
                None
            }
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

pub fn fetch_github(repo: &str) -> Value {
    let at = Utc::now().with_timezone(&M::kst()).format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    if !valid_repo(repo) {
        return json!({"at": at, "error": "저장소 이름이 owner/repo 꼴이 아님"});
    }
    let mut items = Vec::new();
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    let mut page = 1usize;
    loop {
        if page > GH_PAGE_CAP {
            return json!({"at": at, "error": "GitHub API 페이지 상한 초과"});
        }
        let Some(stdout) = run_gh_api(&format!(
            "repos/{repo}/issues?state=all&per_page=100&page={page}"
        )) else {
            return json!({"at": at, "error": "GitHub API 를 읽지 못함"});
        };
        let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&stdout) else {
            return json!({"at": at, "error": "GitHub API 를 읽지 못함"});
        };
        let count = arr.len();
        for x in arr {
            // 꼴이 깨진 항목은 조용히 접지 않고 조회 실패로 본다.
            let number = x.get("number").and_then(Value::as_i64);
            let created_ok = parse_dt(x.get("created_at").and_then(Value::as_str)).is_some();
            let closed_ok = matches!(x.get("closed_at"), None | Some(Value::Null))
                || parse_dt(x.get("closed_at").and_then(Value::as_str)).is_some();
            if !matches!(number, Some(n) if n >= 1) || !created_ok || !closed_ok {
                return json!({"at": at, "error": "GitHub API 항목 꼴이 깨짐"});
            }
            let number = number.unwrap();
            if !seen.insert(number) {
                continue;
            }
            let mut labels: Vec<String> = x
                .get("labels")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|lb| lb.get("name").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            labels.sort();
            items.push(json!({
                "number": x.get("number").cloned().unwrap_or(Value::Null),
                "title": x.get("title").cloned().unwrap_or(Value::Null),
                "created": x.get("created_at").cloned().unwrap_or(Value::Null),
                "closed": x.get("closed_at").cloned().unwrap_or(Value::Null),
                "pr": x.get("pull_request").is_some(),
                "merged": x.get("pull_request").and_then(|p| p.get("merged_at")).cloned().unwrap_or(Value::Null),
                "labels": labels,
                "milestone": x.get("milestone").and_then(|m| m.get("title")).cloned().unwrap_or(Value::Null),
            }));
        }
        if count < 100 {
            items.sort_by_key(|x| x.get("number").and_then(Value::as_i64).unwrap_or(0));
            return json!({"at": at, "items": items});
        }
        page += 1;
    }
}

#[allow(dead_code)]
pub fn chart(title: &str, points: &BTreeMap<String, Vec<Option<f64>>>, labels: &[String], is_pct: bool) -> String {
    let ordered: Vec<(String, Vec<Option<f64>>)> = points
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    chart_ordered(title, &ordered, labels, is_pct)
}

fn chart_ordered(title: &str, points: &[(String, Vec<Option<f64>>)], labels: &[String], is_pct: bool) -> String {
    let (w, left, right, bottom) = (720.0_f64, 72.0_f64, 130.0_f64, 40.0_f64);
    // 범례가 한 줄을 넘으면 줄을 바꿔 그리고, 늘어난 만큼 그림 높이를 키운다.
    let legend_rows = if points.len() > 1 {
        let mut rows = 1usize;
        let mut lx = 16.0_f64;
        for (name, _) in points {
            let width = 40.0 + 13.0 * (name.chars().count() as f64);
            if lx > 16.0 && lx + width > w - 16.0 {
                rows += 1;
                lx = 16.0;
            }
            lx += width;
        }
        rows
    } else {
        1
    };
    let top = 64.0 + 16.0 * ((legend_rows - 1) as f64);
    let h = 280.0 + 16.0 * ((legend_rows - 1) as f64);
    let series_colors = ["#257de0", "#f47230", "#00b894", "#f2a600"];
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for (_, vs) in points {
        for v in vs.iter().flatten() {
            if v.is_finite() {
                lo = lo.min(*v);
                hi = hi.max(*v);
            }
        }
    }
    if !lo.is_finite() {
        lo = 0.0;
        hi = 1.0;
    }
    let pad = if (hi - lo) > 0.0 {
        (hi - lo) * 0.15
    } else if hi.abs() > 0.0 {
        hi.abs() * 0.01
    } else {
        1.0
    };
    lo = if lo >= 0.0 { (lo - pad).max(0.0) } else { lo - pad };
    hi += pad;
    let k = (labels.len().saturating_sub(1)).max(1) as f64;
    let x_pos = |i: usize| {
        left + (w - left - right) * if labels.len() > 1 { i as f64 / k } else { 0.5 }
    };
    let y_pos = |v: f64| h - bottom - (h - top - bottom) * (v - lo) / (hi - lo);
    let fmt = |v: f64| {
        if is_pct {
            format!("{v:.2}%")
        } else {
            fmt_comma(v.round() as i64)
        }
    };

    let mut o = vec![
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img" aria-label="{}" font-family="system-ui, sans-serif">"##,
            esc(title)
        ),
        format!(r##"<rect width="{w}" height="{h}" fill="#ffffff"/>"##),
        format!(
            r##"<text x="16.0" y="24.0" fill="#191919" font-size="15" text-anchor="start" font-weight="600">{}</text>"##,
            esc(title)
        ),
    ];
    for i in 0..4 {
        let v = lo + (hi - lo) * (i as f64) / 3.0;
        let y = y_pos(v);
        o.push(format!(
            r##"<line x1="{left}" x2="{}" y1="{y:.1}" y2="{y:.1}" stroke="#e4e4e4"/>"##,
            w - right
        ));
        o.push(format!(
            r##"<text x="{:.1}" y="{:.1}" fill="#666666" font-size="12" text-anchor="end">{}</text>"##,
            left - 8.0,
            y + 4.0,
            esc(&fmt(v))
        ));
    }
    let step = labels.len().div_ceil(6).max(1);
    for (i, s) in labels.iter().enumerate() {
        if (labels.len() - 1 - i) % step == 0 {
            o.push(format!(
                r##"<text x="{:.1}" y="{:.1}" fill="#666666" font-size="12" text-anchor="middle">{}</text>"##,
                x_pos(i),
                h - 14.0,
                esc(s)
            ));
        }
    }
    let mut ends: Vec<(f64, f64, String)> = Vec::new();
    let mut lx = 16.0;
    let mut ly = 36.0_f64;
    for (j, (s, vs)) in points.iter().enumerate() {
        let c = series_colors[j % series_colors.len()];
        if points.len() > 1 {
            let width = 40.0 + 13.0 * (s.chars().count() as f64);
            if lx > 16.0 && lx + width > w - 16.0 {
                lx = 16.0;
                ly += 16.0;
            }
            o.push(format!(r##"<rect x="{lx}" y="{ly}" width="10" height="10" rx="2" fill="{c}"/>"##));
            o.push(format!(
                r##"<text x="{:.1}" y="{:.1}" fill="#666666" font-size="12" text-anchor="start">{}</text>"##,
                lx + 16.0,
                ly + 9.0,
                esc(s)
            ));
            lx += width;
        }
        let mut run = Vec::new();
        for (i, v) in vs.iter().enumerate() {
            if let Some(val) = v.filter(|x| x.is_finite()) {
                run.push(format!("{:.1},{:.1}", x_pos(i), y_pos(val)));
            } else {
                if run.len() > 1 {
                    o.push(format!(
                        r##"<polyline points="{}" fill="none" stroke="{c}" stroke-width="2"/>"##,
                        run.join(" ")
                    ));
                }
                run.clear();
            }
        }
        if run.len() > 1 {
            o.push(format!(
                r##"<polyline points="{}" fill="none" stroke="{c}" stroke-width="2"/>"##,
                run.join(" ")
            ));
        }
        let mut last_known = None;
        for (i, v) in vs.iter().enumerate() {
            if let Some(val) = v.filter(|x| x.is_finite()) {
                o.push(format!(
                    r##"<circle cx="{:.1}" cy="{:.1}" r="4" fill="{c}" stroke="#ffffff" stroke-width="2"/>"##,
                    x_pos(i),
                    y_pos(val)
                ));
                last_known = Some((i, val));
            }
        }
        if let Some((i, val)) = last_known {
            ends.push((y_pos(val) + 4.0, x_pos(i) + 10.0, fmt(val)));
        }
    }
    ends.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut prev: Option<f64> = None;
    for (mut y, x, lbl) in ends {
        if let Some(py) = prev {
            y = y.max(py + 15.0);
        }
        prev = Some(y);
        let x = x.min(w - 8.0 - 8.0 * (lbl.chars().count() as f64));
        o.push(format!(
            r##"<text x="{x:.1}" y="{y:.1}" fill="#191919" font-size="13" text-anchor="start">{}</text>"##,
            esc(&lbl)
        ));
    }
    o.push("</svg>".into());
    o.join("\n") + "\n"
}

pub fn read_comment(path: &Path) -> Result<Option<String>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    // 표지는 줄 전체가 표지일 때만 인정한다. 본문 속 표지 문자열을
    // 코멘트 경계로 오인해 사람이 쓴 글을 잘라 내지 않기 위해서다.
    let lines: Vec<&str> = text.lines().collect();
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, ln)| ln.trim() == START)
        .map(|(i, _)| i)
        .collect();
    let ends: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, ln)| ln.trim() == END)
        .map(|(i, _)| i)
        .collect();
    if starts.len() != 1 || ends.len() != 1 {
        return Err(format!(
            "{}: 코멘트의 시작·끝 줄이 없거나 여러 번 나옴. 사람이 쓴 글을 잃지 않게 멈춤",
            path.display()
        ));
    }
    if starts[0] > ends[0] {
        return Err(format!("{}: 코멘트 시작·끝 순서 오류", path.display()));
    }
    Ok(Some(lines[starts[0] + 1..ends[0]].join("\n")))
}

/// 여러 파일을 한 묶음으로 쓴다. 중간에 실패하면 이미 쓴 파일을
/// 원래 내용(없었으면 없음)으로 되돌려 반쯤 갱신된 상태를 남기지 않는다.
fn write_all_atomic(files: &[(PathBuf, String)]) -> Result<(), String> {
    let mut backups: Vec<Option<Vec<u8>>> = Vec::with_capacity(files.len());
    for (path, _) in files {
        match fs::read(path) {
            Ok(bytes) => backups.push(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => backups.push(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    for (i, (path, text)) in files.iter().enumerate() {
        if let Err(e) = M::write_atomic(path, text) {
            let mut msg = format!("{}: {e}", path.display());
            for (j, (p2, _)) in files.iter().enumerate().take(i + 1) {
                let restored = match &backups[j] {
                    Some(bytes) => fs::write(p2, bytes).is_ok(),
                    None => fs::remove_file(p2).is_ok() || !p2.exists(),
                };
                if !restored {
                    msg.push_str(&format!("; {} 되돌리기 실패", p2.display()));
                }
            }
            return Err(msg);
        }
    }
    Ok(())
}

/// 지표 파일이 아직 없는 최초 상태는 빈 목록으로, 있는 파일이
/// 손상됐으면 오류로 구분한다.
fn read_metrics_rows(path: &Path) -> Result<Vec<Value>, String> {
    if path.exists() {
        M::read_rows(path)
    } else {
        Ok(Vec::new())
    }
}

pub fn apply(dir: &Path, items: &[Value]) -> Result<(), String> {
    if items.is_empty() {
        return Err("적용할 기록이 없음".into());
    }
    let data = dir.join("data");
    // 1) 쓰기 전에 모든 항목과 기존 파일을 먼저 검사한다. 뒤 항목이
    //    잘못돼 앞 항목만 반영되는 부분 상태를 만들지 않기 위해서다.
    let existing_rows = read_metrics_rows(&data.join("metrics.jsonl"))?;
    let existing_failures = M::records_checked(&data.join("failures.jsonl"))?
        .unwrap_or_default();
    let mut build_items: Vec<&Value> = Vec::new();
    let mut failure_items: Vec<&Value> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let who = format!("{}번째 기록", i + 1);
        match it.get("type").and_then(Value::as_str) {
            Some("build") => {
                let row = it.get("row").ok_or_else(|| format!("{who}: row 없음"))?;
                let errs = M::check_row(row);
                if !errs.is_empty() {
                    return Err(format!("{who}: {}", errs.join("; ")));
                }
                // detail이 없으면 이전 build.json을 빈 객체로 덮게 되므로 거부한다.
                if !it.get("detail").map(Value::is_object).unwrap_or(false) {
                    return Err(format!("{who}: detail 객체가 없음"));
                }
                if let Some(fib) = it.get("findings_in_build") {
                    if !fib.is_object() {
                        return Err(format!("{who}: findings_in_build가 객체가 아님"));
                    }
                }
                build_items.push(it);
            }
            Some("failure") => {
                if !M::is_sha40(it.get("commit").and_then(Value::as_str).unwrap_or("")) {
                    return Err(format!("{who}: commit이 40자 해시가 아님"));
                }
                if parse_dt(it.get("at").and_then(Value::as_str)).is_none() {
                    return Err(format!("{who}: at이 시각이 아님"));
                }
                match it.get("snapshot") {
                    None | Some(Value::Null) | Some(Value::String(_)) => {}
                    _ => return Err(format!("{who}: snapshot이 문자열도 null도 아님")),
                }
                failure_items.push(it);
            }
            _ => return Err(format!("{who}: 빌드 기록의 꼴이 아님")),
        }
    }

    let mut writes: Vec<(PathBuf, String)> = Vec::new();

    if !build_items.is_empty() {
        // 가장 최근 빌드를 정한다. 세부 기록(build.json)은 그 빌드의
        // 것만 남으므로, 기존 기록보다 오래된 빌드만 적용하면 세부
        // 기록이 조용히 버려지는 대신 오류로 알린다.
        let finished_ts = |r: &Value| {
            parse_dt(r.get("finished").and_then(Value::as_str))
                .map(|dt| dt.timestamp())
                .unwrap_or(i64::MIN)
        };
        let mut candidates: Vec<(i64, (String, Option<String>))> = existing_rows
            .iter()
            .map(|r| (finished_ts(r), M::row_key(r)))
            .collect();
        for it in &build_items {
            let row = it.get("row").unwrap();
            candidates.push((finished_ts(row), M::row_key(row)));
        }
        let max_ts = candidates.iter().map(|c| c.0).max().unwrap_or(i64::MIN);
        let mut last_keys: Vec<&(String, Option<String>)> = candidates
            .iter()
            .filter(|c| c.0 == max_ts)
            .map(|c| &c.1)
            .collect();
        last_keys.sort();
        last_keys.dedup();
        if last_keys.len() > 1 {
            return Err("같은 시각에 끝난 빌드가 여럿이라 가장 최근 빌드를 정할 수 없음".into());
        }
        let last_key = last_keys[0].clone();
        let last_build = build_items
            .iter()
            .rev()
            .find(|it| M::row_key(it.get("row").unwrap()) == last_key);
        let Some(last_build) = last_build else {
            return Err(
                "가장 최근 빌드가 아닌 기록이라 세부 기록을 적용할 수 없음".into(),
            );
        };

        // metrics.jsonl: 기존 줄은 그대로 두고 같은 키의 줄만 교체한다.
        let metrics_path = data.join("metrics.jsonl");
        let old_text = match fs::read_to_string(&metrics_path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{}: {e}", metrics_path.display())),
        };
        let replaced: BTreeSet<(String, Option<String>)> = build_items
            .iter()
            .map(|it| M::row_key(it.get("row").unwrap()))
            .collect();
        let mut lines: Vec<String> = old_text
            .lines()
            .filter(|ln| !ln.trim().is_empty())
            .filter(|ln| {
                serde_json::from_str::<Value>(ln)
                    .map(|v| !replaced.contains(&M::row_key(&v)))
                    .unwrap_or(false)
            })
            .map(str::to_string)
            .collect();
        for it in &build_items {
            lines.push(
                serde_json::to_string(it.get("row").unwrap())
                    .map_err(|e| e.to_string())?,
            );
        }
        writes.push((metrics_path, lines.join("\n") + "\n"));

        let mut b = last_build
            .get("detail")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        b.insert(
            "commit".into(),
            last_build
                .get("row")
                .and_then(|r| r.get("commit"))
                .cloned()
                .unwrap_or(Value::Null),
        );
        b.insert(
            "findings_in_build".into(),
            last_build
                .get("findings_in_build")
                .cloned()
                .unwrap_or(json!({})),
        );
        let txt = serde_json::to_string_pretty(&Value::Object(b)).unwrap_or_default() + "\n";
        writes.push((data.join("build.json"), txt));
    }

    if !failure_items.is_empty() {
        // 손상된 failures.jsonl은 위 records_checked에서 이미 오류가 된다.
        let mut old = existing_failures;
        let mut changed = false;
        for it in &failure_items {
            let f = json!({
                "at": it.get("at").cloned().unwrap_or(Value::Null),
                "commit": it.get("commit").cloned().unwrap_or(Value::Null),
                "snapshot": it.get("snapshot").cloned().unwrap_or(Value::Null),
            });
            if !old.contains(&f) {
                old.push(f);
                changed = true;
            }
        }
        if changed {
            old.sort_by(|a, b| {
                a.get("at")
                    .and_then(Value::as_str)
                    .cmp(&b.get("at").and_then(Value::as_str))
            });
            let body = old
                .iter()
                .map(|x| serde_json::to_string(x).unwrap_or_default() + "\n")
                .collect::<String>();
            writes.push((data.join("failures.jsonl"), body));
        }
    }

    write_all_atomic(&writes)
}

pub fn guard_dir(dir: &Path) -> Vec<String> {
    const MAX_DEPTH: usize = 64;
    const MAX_ENTRIES: usize = 200_000;
    let mut hits = Vec::new();
    // 없는 폴더·파일을 검사 통과로 처리하지 않는다.
    match fs::metadata(dir) {
        Ok(md) if md.is_dir() => {}
        Ok(_) => {
            hits.push(format!("{}: 폴더가 아님", dir.display()));
            return hits;
        }
        Err(e) => {
            hits.push(format!("{}: 읽을 수 없음: {e}", dir.display()));
            return hits;
        }
    }
    fn walk(
        root: &Path,
        cur: &Path,
        depth: usize,
        visited: &mut BTreeSet<PathBuf>,
        count: &mut usize,
        hits: &mut Vec<String>,
    ) {
        if depth > MAX_DEPTH {
            hits.push(format!("{}: 폴더 깊이 상한 초과", cur.display()));
            return;
        }
        // 심볼릭 링크 순환·중복 방문을 막는다.
        match fs::canonicalize(cur) {
            Ok(canon) => {
                if !visited.insert(canon) {
                    hits.push(format!(
                        "{}: 이미 방문한 폴더(심볼릭 링크 순환 의심)",
                        cur.display()
                    ));
                    return;
                }
            }
            Err(e) => {
                hits.push(format!("{}: 읽을 수 없음: {e}", cur.display()));
                return;
            }
        }
        let rd = match fs::read_dir(cur) {
            Ok(rd) => rd,
            Err(e) => {
                hits.push(format!("{}: 읽을 수 없음: {e}", cur.display()));
                return;
            }
        };
        let mut ents: Vec<PathBuf> = Vec::new();
        for ent in rd {
            match ent {
                Ok(ent) => ents.push(ent.path()),
                Err(e) => hits.push(format!("{}: 항목을 읽을 수 없음: {e}", cur.display())),
            }
        }
        ents.sort();
        for p in ents {
            *count += 1;
            if *count > MAX_ENTRIES {
                hits.push(format!("{}: 항목 수 상한 초과", root.display()));
                return;
            }
            // .git은 뿌리 폴더의 것만 건너뛴다. 안쪽 .git은 검사한다.
            if depth == 0 && p.file_name().and_then(|s| s.to_str()) == Some(".git") {
                continue;
            }
            let md = match fs::metadata(&p) {
                Ok(md) => md,
                Err(e) => {
                    hits.push(format!("{}: 읽을 수 없음: {e}", p.display()));
                    continue;
                }
            };
            if md.is_dir() {
                walk(root, &p, depth + 1, visited, count, hits);
            } else if md.is_file() {
                match fs::read(&p) {
                    Ok(bytes) => {
                        let text = String::from_utf8_lossy(&bytes);
                        let found = sensitive_guard::check_text(&text);
                        let rel = p.strip_prefix(root).unwrap_or(&p).display();
                        for lbl in found {
                            hits.push(format!("{rel}: {lbl}"));
                        }
                    }
                    Err(e) => hits.push(format!("{}: 읽을 수 없음: {e}", p.display())),
                }
            } else {
                hits.push(format!("{}: 일반 파일도 폴더도 아님", p.display()));
            }
        }
    }
    let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
    let mut count = 0usize;
    walk(dir, dir, 0, &mut visited, &mut count, &mut hits);
    hits
}

fn known_limits(readme: &str) -> Result<String, String> {
    let mut out = Vec::new();
    static RX_LIM: OnceLock<Regex> = OnceLock::new();
    static RX_WARN: OnceLock<Regex> = OnceLock::new();
    static RX_ANCHOR: OnceLock<Regex> = OnceLock::new();
    static RX_LINK: OnceLock<Regex> = OnceLock::new();
    static RX_ISSUE: OnceLock<Regex> = OnceLock::new();
    let rx_lim = RX_LIM.get_or_init(|| Regex::new(r"(?ms)^### 한계\n(.*?)(?:^#|\z)").unwrap());
    let rx_warn = RX_WARN.get_or_init(|| {
        Regex::new(r"(?m)<!-- AUTO_CORPUS_REPORT_END -->\s*> \[!WARNING\]\n((?:>.*\n?)+)").unwrap()
    });
    let rx_anchor = RX_ANCHOR.get_or_init(|| Regex::new(r"\]\(#[^)]*\)").unwrap());
    let rx_link = RX_LINK.get_or_init(|| Regex::new(r"\]\(([^)\s]+)\)").unwrap());
    let rx_issue = RX_ISSUE.get_or_init(|| Regex::new(r"(^|[^\w\[/&])#(\d+)").unwrap());
    if let Some(c) = rx_lim.captures(readme) {
        out.push(c[1].trim().to_string());
    }
    if let Some(c) = rx_warn.captures(readme) {
        let block = c[1]
            .lines()
            .map(|ln| {
                let s = ln.strip_prefix('>').unwrap_or(ln);
                s.strip_prefix(' ').unwrap_or(s)
            })
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string();
        if !block.is_empty() {
            out.push(block);
        }
    }
    if out.is_empty() {
        return Err("README에서 한계 절을 찾지 못함".into());
    }
    let text = out.join("\n\n");
    let text = rx_anchor
        .replace_all(&text, format!("]({URL}/blob/develop/README.md)"))
        .into_owned();
    let text = rx_link
        .replace_all(&text, |c: &regex::Captures| {
            let target = &c[1];
            if target.starts_with("http://")
                || target.starts_with("https://")
                || target.starts_with("mailto:")
                || target.starts_with('#')
                || target.starts_with('/')
            {
                // 절대 경로는 저장소 안 경로로 단정할 수 없어 그대로 둔다.
                return c[0].to_string();
            }
            // 조각(#…)·질의(?…)는 떼어 두고 경로 부분만 정규화한다.
            let cut = target.find(['#', '?']).unwrap_or(target.len());
            let (path_part, suffix) = target.split_at(cut);
            let mut segs: Vec<&str> = Vec::new();
            for seg in path_part.split('/') {
                match seg {
                    "" | "." => {}
                    ".." => {
                        if segs.pop().is_none() {
                            // 저장소 밖으로 나가는 링크는 이어 붙이지 않는다.
                            return c[0].to_string();
                        }
                    }
                    other => segs.push(other),
                }
            }
            if segs.is_empty() {
                return c[0].to_string();
            }
            format!("]({URL}/blob/develop/{}{suffix})", segs.join("/"))
        })
        .into_owned();
    let text = rx_issue
        .replace_all(&text, |c: &regex::Captures| match c[2].parse::<i64>() {
            Ok(num) if num >= 1 => format!("{}{}", &c[1], issue_link(num, false)),
            _ => c[0].to_string(),
        })
        .into_owned();
    let text = text.replace("{{", "&#123;&#123;").replace("{%", "&#123;%");
    Ok(text
        .lines()
        .map(|ln| format!("> {ln}").trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n"))
}

fn char_slice(s: &str, start: usize, end: usize) -> String {
    if end <= start {
        return String::new();
    }
    s.chars().skip(start).take(end - start).collect()
}

fn agg_rate<F>(r: &Value, a: &str, b: &str, mut pred: F) -> (Option<f64>, usize, usize)
where
    F: FnMut(&str) -> bool,
{
    let Some(corps) = r.get("corpora").and_then(Value::as_object) else {
        return (None, 0, 0);
    };
    let mut sa = 0i64;
    let mut sb = 0i64;
    let mut covered = 0usize;
    let mut total = 0usize;
    for (name, m) in corps {
        if !pred(name) {
            continue;
        }
        total += 1;
        if let (Some(va), Some(vb)) = (
            m.get(a).and_then(Value::as_i64),
            m.get(b).and_then(Value::as_i64),
        ) {
            sa += va;
            sb += vb;
            covered += 1;
        }
    }
    if covered == 0 {
        (None, 0, total)
    } else {
        (pct(Some(sa), Some(sb)), covered, total)
    }
}

fn agg_total<F>(r: &Value, k: &str, mut pred: F) -> (Option<i64>, usize, usize)
where
    F: FnMut(&str) -> bool,
{
    let Some(corps) = r.get("corpora").and_then(Value::as_object) else {
        return (None, 0, 0);
    };
    let mut s = 0i64;
    let mut covered = 0usize;
    let mut total = 0usize;
    for (name, m) in corps {
        if !pred(name) {
            continue;
        }
        total += 1;
        if let Some(v) = m.get(k).and_then(Value::as_i64) {
            s += v;
            covered += 1;
        }
    }
    if covered == 0 {
        (None, 0, total)
    } else {
        (Some(s), covered, total)
    }
}

fn fmt_cov(val: String, covered: usize, total: usize) -> String {
    if total > 0 && covered > 0 && covered < total {
        format!("{val} ({covered}/{total} 코퍼스)")
    } else {
        val
    }
}

/// 작업 폴더의 파일(템플릿·README)을 먼저 찾고, 없으면 보고서 폴더에서
/// 찾는다. 둘 다 없으면 기본값으로 대체하지 않고 오류로 알린다.
fn read_repo_file(dir: &Path, rel: &str, fallback_name: &str) -> Result<String, String> {
    let cwd_path = Path::new(rel);
    if cwd_path.is_file() {
        return fs::read_to_string(cwd_path)
            .map_err(|e| format!("{}: {e}", cwd_path.display()));
    }
    let dir_path = dir.join(fallback_name);
    if dir_path.is_file() {
        return fs::read_to_string(&dir_path)
            .map_err(|e| format!("{}: {e}", dir_path.display()));
    }
    Err(format!("{rel} 파일이 없음"))
}

pub fn render(
    dir: &Path,
    day: NaiveDate,
    github: Option<Value>,
    findings: &[Value],
    days: i64,
    comment_override: Option<String>,
) -> Result<String, String> {
    if !(1..=36500).contains(&days) {
        return Err(format!("기간은 1일 이상이어야 함: {days}"));
    }
    if findings.is_empty() {
        return Err("발견 목록이 비어 있음".into());
    }
    let reports = dir.join("reports");
    let comment = match comment_override {
        Some(c) => c,
        None => read_comment(&reports.join("latest.md"))?.unwrap_or_default(),
    };
    let errs = ir_findings::check(findings);
    if !errs.is_empty() {
        return Err(format!("발견 목록 검사 실패: {}", errs.join("; ")));
    }
    // 템플릿·README는 쓰기 전에 읽어 둔다. 없으면 기본값으로 대체하지 않는다.
    let tpl = read_repo_file(dir, "docs/ir-report/template.md", "template.md")?;
    let readme = read_repo_file(dir, "README.md", "README.md")?;
    let limits_text = known_limits(&readme)?;

    let data = dir.join("data");
    // 손상된 build.json·failures.jsonl은 빈 값으로 접지 않는다.
    let build = M::load_obj_checked(&data.join("build.json"))?.unwrap_or_default();
    let known = match build.get("findings_in_build") {
        None => serde_json::Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => return Err("build.json: findings_in_build가 객체가 아님".into()),
    };
    let mut marked_items: Vec<Value> = Vec::with_capacity(findings.len());
    let mut marked = String::new();
    for f in findings {
        let mut obj = f.as_object().cloned().unwrap_or_default();
        let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
        obj.insert("in_build".into(), known.get(id).cloned().unwrap_or(Value::Null));
        let v = Value::Object(obj);
        marked.push_str(&serde_json::to_string(&v).unwrap_or_default());
        marked.push('\n');
        marked_items.push(v);
    }
    // findings.jsonl 쓰기는 다른 산출물과 함께 맨 끝에서 한 묶음으로 한다.

    let kst = M::kst();
    let next_day = day
        .checked_add_signed(Duration::days(1))
        .ok_or("날짜 범위 초과")?;
    let end_dt = kst
        .from_local_datetime(&next_day.and_hms_opt(0, 0, 0).unwrap())
        .unwrap();
    let start_dt = end_dt - Duration::days(days);
    let rows: Vec<Value> = read_metrics_rows(&data.join("metrics.jsonl"))?
        .into_iter()
        .filter(|r| {
            r.get("finished")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt < end_dt)
                .unwrap_or(false)
        })
        .collect();
    // build.json 세부 기록과 마지막 지표 줄의 커밋이 다르면 섞어 쓰지 않는다.
    if !build.is_empty() {
        let build_commit = build.get("commit").and_then(Value::as_str).unwrap_or("");
        if !M::is_sha40(build_commit) {
            return Err("build.json: commit이 40자 해시가 아님".into());
        }
        match rows.last().and_then(|r| r.get("commit")).and_then(Value::as_str) {
            Some(last_commit) if last_commit == build_commit => {}
            Some(last_commit) => {
                return Err(format!(
                    "build.json 커밋({})과 마지막 지표 줄 커밋({})이 다름",
                    char_slice(build_commit, 0, 7),
                    char_slice(last_commit, 0, 7)
                ));
            }
            None => {
                return Err("build.json은 있는데 지표 줄이 없음".into());
            }
        }
    }
    let failures = M::records_checked(&data.join("failures.jsonl"))?.unwrap_or_default();
    let gh = github.unwrap_or_else(|| json!({"at": null, "error": "읽지 않음"}));
    if let Some(items) = gh.get("items") {
        let arr = items
            .as_array()
            .ok_or("github 기록: items가 목록이 아님")?;
        validate_github_items(arr)?;
    }
    let gh_items = gh.get("items").and_then(Value::as_array);
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut charts: BTreeMap<String, String> = BTreeMap::new();

    let build_line = if let Some(r) = rows.last() {
        used.insert("m");
        let fin = r.get("finished").and_then(Value::as_str).unwrap_or("");
        let commit = r.get("commit").and_then(Value::as_str).unwrap_or("");
        let sdate = r
            .get("snapshot")
            .and_then(|s| s.get("date"))
            .and_then(Value::as_str)
            .unwrap_or("날짜 모름");
        format!(
            "빌드 지표는 {}에 끝난 전체 빌드(커밋 {}, 법령 스냅샷 {sdate})의 값입니다.[^m]",
            char_slice(fin, 0, 10),
            commit_link(commit)
        )
    } else {
        "아직 기록된 전체 빌드가 없습니다.".into()
    };

    // 1. 한 쪽 요약
    let last_r = rows.last();
    let prev_r = if rows.len() > 1 { Some(&rows[rows.len() - 2]) } else { None };
    let since = prev_r
        .and_then(|p| p.get("finished").and_then(Value::as_str))
        .map(|s| format!("앞 빌드({})", char_slice(s, 0, 10)))
        .unwrap_or_default();
    let begin = format!("기간 시작({})", start_dt.date_naive());
    used.insert("m");
    used.insert("f");
    used.insert("g");

    let (v_core_refs, core_rc, core_rt) = last_r
        .map(|r| agg_rate(r, "refs_ok", "refs", is_core_corpus))
        .unwrap_or((None, 0, 0));
    let (p_core_refs, _, _) = prev_r
        .map(|r| agg_rate(r, "refs_ok", "refs", is_core_corpus))
        .unwrap_or((None, 0, 0));
    let (v_refs, all_rc, all_rt) = last_r
        .map(|r| agg_rate(r, "refs_ok", "refs", |_| true))
        .unwrap_or((None, 0, 0));
    let (p_refs, _, _) = prev_r
        .map(|r| agg_rate(r, "refs_ok", "refs", |_| true))
        .unwrap_or((None, 0, 0));
    let (v_parse, pc, pt) = last_r
        .map(|r| agg_rate(r, "parsed", "units", |_| true))
        .unwrap_or((None, 0, 0));
    let (p_parse, _, _) = prev_r
        .map(|r| agg_rate(r, "parsed", "units", |_| true))
        .unwrap_or((None, 0, 0));
    let (v_audit, ac, at) = last_r
        .map(|r| agg_total(r, "audit_declarations", |_| true))
        .unwrap_or((None, 0, 0));
    let (p_audit, _, _) = prev_r
        .map(|r| agg_total(r, "audit_declarations", |_| true))
        .unwrap_or((None, 0, 0));

    let confirmed: Vec<&Value> = marked_items
        .iter()
        .filter(|f| {
            f.get("verdict").and_then(Value::as_str) == Some("확인")
                && f.get("in_build").and_then(Value::as_bool) == Some(true)
        })
        .collect();
    let start_day_str = start_dt.date_naive().to_string();
    let conf_now = confirmed.len() as i64;
    let conf_then = confirmed
        .iter()
        .filter(|f| {
            f.get("checked")
                .and_then(Value::as_str)
                .map(|c| c < start_day_str.as_str())
                .unwrap_or(false)
        })
        .count() as i64;

    let mut sum_rows: Vec<Vec<String>> = Vec::new();
    let has_non_core = all_rt > core_rt && core_rt > 0;
    if has_non_core {
        sum_rows.push(vec![
            "핵심 법령 유효 인용률".into(),
            fmt_cov(p2(v_core_refs), core_rc, core_rt),
            if prev_r.is_none() {
                "첫 보고".into()
            } else {
                format!("{} · {since}", diff_f64(v_core_refs, p_core_refs, true))
            },
            "[^m]".into(),
        ]);
    }
    sum_rows.push(vec![
        if has_non_core { "전체 유효 인용률".into() } else { "유효 인용률".into() },
        fmt_cov(p2(v_refs), all_rc, all_rt),
        if prev_r.is_none() {
            "첫 보고".into()
        } else {
            format!("{} · {since}", diff_f64(v_refs, p_refs, true))
        },
        "[^m]".into(),
    ]);
    sum_rows.push(vec![
        "IR 파싱률".into(),
        fmt_cov(p2(v_parse), pc, pt),
        if prev_r.is_none() {
            "첫 보고".into()
        } else {
            format!("{} · {since}", diff_f64(v_parse, p_parse, true))
        },
        "[^m]".into(),
    ]);
    sum_rows.push(vec![
        "원문 대조가 끝난 발견".into(),
        fmt_comma(conf_now),
        format!("{} · {begin}", diff_f64(Some(conf_now as f64), Some(conf_then as f64), false)),
        "[^f]".into(),
    ]);
    sum_rows.push(vec![
        "공리 감사를 통과한 Lean 선언".into(),
        fmt_cov(fmt_opt(v_audit), ac, at),
        if prev_r.is_none() {
            "첫 보고".into()
        } else {
            format!(
                "{} · {since}",
                diff_f64(v_audit.map(|x| x as f64), p_audit.map(|x| x as f64), false)
            )
        },
        "[^m]".into(),
    ]);
    if let Some(items) = gh_items {
        let a = open_at(items, end_dt, true).len() as i64;
        let b = open_at(items, start_dt, true).len() as i64;
        sum_rows.push(vec![
            "열린 버그 이슈".into(),
            fmt_comma(a),
            format!("{} · {begin}", diff_f64(Some(a as f64), Some(b as f64), false)),
            "[^g]".into(),
        ]);
    } else {
        sum_rows.push(vec!["열린 버그 이슈".into(), gh_failed(&gh), String::new(), "[^g]".into()]);
    }
    let summary = format!(
        "{}\n\n유효 인용률은 인용한 조·항·호가 실제로 있는 비율이고, IR 파싱률은 문장을 규범 형식으로 읽은 비율입니다. 공리 감사 선언 수는 빌드 실행마다 센 수의 합이라 고유한 선언의 수보다 큽니다.",
        table(&["지표", "값", "증감 · 비교한 때", "출처"], &sum_rows, &[1])
    );

    // 2. 빌드별 지표
    let series = if rows.is_empty() {
        "기록된 전체 빌드가 없습니다.".into()
    } else {
        let slice = &rows[rows.len().saturating_sub(12)..];
        let labels: Vec<String> = slice
            .iter()
            .map(|r| {
                let s = r.get("finished").and_then(Value::as_str).unwrap_or("");
                if s.chars().count() >= 10 {
                    char_slice(s, 5, 10)
                } else {
                    s.to_string()
                }
            })
            .collect();
        let mut corp_names: Vec<String> = Vec::new();
        for r in slice {
            if let Some(cs) = r.get("corpora").and_then(Value::as_object) {
                for k in cs.keys() {
                    if !corp_names.contains(k) {
                        corp_names.push(k.clone());
                    }
                }
            }
        }
        corp_names.sort_by(|a, b| corpus_sort_key(a).cmp(&corpus_sort_key(b)));

        let mut out_parts = Vec::new();
        let cap_series = corp_names.len() > 4;
        for (slug, title, is_pct) in [
            ("refs", "유효 인용률 (%)", true),
            ("parse", "IR 파싱률 (%)", true),
            ("audit", "공리 감사를 통과한 Lean 선언 수", false),
        ] {
            let mut pts: Vec<(String, Vec<Option<f64>>)> = Vec::new();
            let mut any = false;
            if cap_series {
                // 코퍼스가 많을 때는 핵심 법령(법령·행정규칙, 자치법규)과 전체 합산만 그려 차트 겹침을 막는다.
                for c in corp_names.iter().filter(|c| is_core_corpus(c)) {
                    let vs: Vec<Option<f64>> = slice
                        .iter()
                        .map(|r| {
                            let m = r.get("corpora")?.get(c)?;
                            match slug {
                                "refs" => pct(m.get("refs_ok").and_then(Value::as_i64), m.get("refs").and_then(Value::as_i64)),
                                "parse" => pct(m.get("parsed").and_then(Value::as_i64), m.get("units").and_then(Value::as_i64)),
                                _ => m.get("audit_declarations").and_then(Value::as_i64).map(|x| x as f64),
                            }
                        })
                        .collect();
                    if vs.iter().any(Option::is_some) {
                        any = true;
                        pts.push((corpus_name(c).to_string(), vs));
                    }
                }
                let all_vs: Vec<Option<f64>> = slice
                    .iter()
                    .map(|r| match slug {
                        "refs" => agg_rate(r, "refs_ok", "refs", |_| true).0,
                        "parse" => agg_rate(r, "parsed", "units", |_| true).0,
                        _ => agg_total(r, "audit_declarations", |_| true).0.map(|x| x as f64),
                    })
                    .collect();
                if all_vs.iter().any(Option::is_some) {
                    any = true;
                    pts.push(("전체(측정 코퍼스)".into(), all_vs));
                }
            } else {
                for c in &corp_names {
                    let vs: Vec<Option<f64>> = slice
                        .iter()
                        .map(|r| {
                            let m = r.get("corpora")?.get(c)?;
                            match slug {
                                "refs" => pct(m.get("refs_ok").and_then(Value::as_i64), m.get("refs").and_then(Value::as_i64)),
                                "parse" => pct(m.get("parsed").and_then(Value::as_i64), m.get("units").and_then(Value::as_i64)),
                                _ => m.get("audit_declarations").and_then(Value::as_i64).map(|x| x as f64),
                            }
                        })
                        .collect();
                    if vs.iter().any(Option::is_some) {
                        any = true;
                    }
                    pts.push((corpus_name(c).to_string(), vs));
                }
            }
            if any {
                charts.insert(format!("{slug}.svg"), chart_ordered(title, &pts, &labels, is_pct));
                out_parts.push(format!("![빌드별 {title}](charts/{day}/{slug}.svg)"));
            }
        }

        // 코퍼스별 상세 지표 표
        let mut body = Vec::new();
        let many_corpora = corp_names.len() > 10;
        for (idx, r) in slice.iter().rev().enumerate() {
            let fin = char_slice(r.get("finished").and_then(Value::as_str).unwrap_or(""), 0, 10);
            let commit = commit_link(r.get("commit").and_then(Value::as_str).unwrap_or(""));
            if let Some(cs) = r.get("corpora").and_then(Value::as_object) {
                let mut keys: Vec<&String> = cs.keys().collect();
                keys.sort_by(|a, b| corpus_sort_key(a).cmp(&corpus_sort_key(b)));
                for c in keys {
                    if many_corpora && idx > 0 && !is_core_corpus(c) {
                        continue;
                    }
                    let m = &cs[c];
                    body.push(vec![
                        fin.clone(),
                        commit.clone(),
                        corpus_name(c).into(),
                        fmt_opt(m.get("laws").and_then(Value::as_i64)),
                        p2(pct(
                            m.get("refs_ok").and_then(Value::as_i64),
                            m.get("refs").and_then(Value::as_i64),
                        )),
                        p2(pct(
                            m.get("roundtrip_ok").and_then(Value::as_i64),
                            m.get("roundtrip_checked").and_then(Value::as_i64),
                        )),
                        p2(pct(
                            m.get("parsed").and_then(Value::as_i64),
                            m.get("units").and_then(Value::as_i64),
                        )),
                        fmt_opt(m.get("grade_a").and_then(Value::as_i64)),
                        fmt_opt(m.get("grade_b").and_then(Value::as_i64)),
                        fmt_opt(m.get("grade_c").and_then(Value::as_i64)),
                        fmt_opt(m.get("grade_m").and_then(Value::as_i64)),
                        fmt_opt(m.get("conflicts").and_then(Value::as_i64)),
                        fmt_opt(m.get("resolved").and_then(Value::as_i64)),
                        fmt_opt(m.get("audit_declarations").and_then(Value::as_i64)),
                    ]);
                }
            }
        }
        let right_cols: Vec<usize> = (3..14).collect();
        out_parts.push(table(
            &[
                "빌드", "커밋", "코퍼스", "법령 수", "유효 인용률", "원문 왕복률", "IR 파싱률",
                "A", "B", "C", "M", "충돌 후보", "해소 쌍", "공리 감사 선언",
            ],
            &body,
            &right_cols,
        ));

        // 빌드 시간·최고 메모리 표
        let cost: Vec<Vec<String>> = slice
            .iter()
            .rev()
            .map(|r| {
                let fin = char_slice(r.get("finished").and_then(Value::as_str).unwrap_or(""), 0, 10);
                let commit = commit_link(r.get("commit").and_then(Value::as_str).unwrap_or(""));
                let sec = r
                    .get("build")
                    .and_then(|b| b.get("seconds"))
                    .and_then(Value::as_f64)
                    .map(|s| format!("{:.1}시간", s / 3600.0))
                    .unwrap_or_else(|| "모름".into());
                let mem = r
                    .get("build")
                    .and_then(|b| b.get("peak_bytes"))
                    .and_then(Value::as_f64)
                    .map(|b| format!("{:.1}GiB", b / (1024.0 * 1024.0 * 1024.0)))
                    .unwrap_or_else(|| "모름".into());
                vec![fin, commit, sec, mem]
            })
            .collect();
        out_parts.push(table(&["빌드", "커밋", "빌드 시간", "최고 메모리"], &cost, &[2, 3]));
        out_parts.push(format!(
            "등급: {GRADE_NOTE}. A와 M은 후보를 센 수이고 링커·파서의 오탐이 들어 있습니다(5절). 원문과 대조한 것은 4절에만 싣습니다.[^m]"
        ));
        out_parts.join("\n\n")
    };

    // 3. 분야별 현황
    let fields = {
        let last_corps = rows
            .last()
            .and_then(|r| r.get("corpora"))
            .and_then(Value::as_object);
        let build_faults = build.get("faults").and_then(Value::as_object);
        let build_samples = build.get("samples").and_then(Value::as_object);
        let mut all_corpora: Vec<String> = Vec::new();
        if let Some(mc) = last_corps {
            for k in mc.keys() {
                if !all_corpora.contains(k) {
                    all_corpora.push(k.clone());
                }
            }
        }
        if let Some(bf) = build_faults {
            for k in bf.keys() {
                if !all_corpora.contains(k) {
                    all_corpora.push(k.clone());
                }
            }
        }
        if let Some(lv) = build.get("levels").and_then(Value::as_object) {
            for k in lv.keys() {
                if !all_corpora.contains(k) {
                    all_corpora.push(k.clone());
                }
            }
        }
        all_corpora.sort_by(|a, b| corpus_sort_key(a).cmp(&corpus_sort_key(b)));

        if build.is_empty() && all_corpora.is_empty() {
            "빌드의 세부 기록이 없습니다.".into()
        } else {
            if !build.is_empty() {
                used.insert("b");
            }
            if last_corps.is_some() {
                used.insert("m");
            }
            let mut out_parts = Vec::new();

            if let Some(sec) = render_doc_group_summary(&all_corpora, last_corps, build_faults) {
                out_parts.push(sec);
            }
            if let Some(sec) = render_expanded_detections(&all_corpora, last_corps, build_faults) {
                out_parts.push(sec);
            }
            if let Some(sec) = render_expanded_samples(build_samples) {
                out_parts.push(sec);
            }

            if let Some(faults) = build_faults {
                let mut cs: Vec<&String> = faults.keys().collect();
                cs.sort_by(|a, b| corpus_sort_key(a).cmp(&corpus_sort_key(b)));
                let mut kind_totals: BTreeMap<String, i64> = BTreeMap::new();
                for c in &cs {
                    if let Some(fm) = faults[*c].as_object() {
                        for (k, v) in fm {
                            *kind_totals.entry(k.clone()).or_insert(0) += v.as_i64().unwrap_or(0);
                        }
                    }
                }
                let mut kinds: Vec<(String, i64)> = kind_totals.into_iter().collect();
                kinds.sort_by(|a, b| {
                    let ga = a.0.chars().next().unwrap_or('Z');
                    let gb = b.0.chars().next().unwrap_or('Z');
                    ga.cmp(&gb).then_with(|| b.1.cmp(&a.1)).then_with(|| a.0.cmp(&b.0))
                });
                out_parts.push("### 구조 검사별 신호 수".into());
                if cs.len() <= 6 {
                    let mut head: Vec<String> = vec!["등급".into(), "검사".into()];
                    for c in &cs {
                        head.push(corpus_name(c).into());
                    }
                    let head_refs: Vec<&str> = head.iter().map(String::as_str).collect();
                    let mut frows = Vec::new();
                    for (k, _) in &kinds {
                        let mut sp = k.splitn(2, '/');
                        let gr = sp.next().unwrap_or("");
                        let nm = sp.next().unwrap_or(k);
                        let mut row = vec![gr.to_string(), kind_name(nm).to_string()];
                        for c in &cs {
                            let n = faults[*c]
                                .as_object()
                                .and_then(|m| m.get(k))
                                .and_then(Value::as_i64)
                                .unwrap_or(0);
                            row.push(fmt_comma(n));
                        }
                        frows.push(row);
                    }
                    let right: Vec<usize> = (2..2 + cs.len()).collect();
                    out_parts.push(table(&head_refs, &frows, &right));
                } else {
                    // 코퍼스가 많을 때는 문서 대분류 4열 + 합계로 묶어 가로 폭발을 막는다.
                    let mut frows = Vec::new();
                    for (k, tot) in &kinds {
                        let mut sp = k.splitn(2, '/');
                        let gr = sp.next().unwrap_or("");
                        let nm = sp.next().unwrap_or(k);
                        let mut buckets = [0i64; 4];
                        for c in &cs {
                            let n = faults[*c]
                                .as_object()
                                .and_then(|m| m.get(k))
                                .and_then(Value::as_i64)
                                .unwrap_or(0);
                            buckets[macro_bucket(c)] += n;
                        }
                        frows.push(vec![
                            gr.to_string(),
                            kind_name(nm).to_string(),
                            fmt_comma(buckets[0]),
                            fmt_comma(buckets[1]),
                            fmt_comma(buckets[2]),
                            fmt_comma(buckets[3]),
                            fmt_comma(*tot),
                        ]);
                    }
                    out_parts.push(table(
                        &[
                            "등급", "검사", "법령·자치법규", "결정·판례·해석·심판",
                            "기관·별표·조약", "시행일·관계·용어", "합계",
                        ],
                        &frows,
                        &[2, 3, 4, 5, 6],
                    ));
                }
            }

            if let Some(levels) = build.get("levels").and_then(Value::as_object) {
                let mut body = Vec::new();
                let mut cs: Vec<&String> = levels.keys().collect();
                cs.sort_by(|a, b| corpus_sort_key(a).cmp(&corpus_sort_key(b)));
                for c in cs {
                    if let Some(lvo) = levels[c].as_object() {
                        let mut ks: Vec<&String> = lvo.keys().collect();
                        ks.sort();
                        for k in ks {
                            let v = &lvo[k];
                            let ok = v.get("ok").and_then(Value::as_i64).unwrap_or(0);
                            let fail = v.get("fail").and_then(Value::as_i64).unwrap_or(0);
                            body.push(vec![
                                corpus_name(c).into(),
                                level_name(k).into(),
                                fmt_comma(ok + fail),
                                p2(pct(Some(ok), Some(ok + fail))),
                            ]);
                        }
                    }
                }
                if !body.is_empty() {
                    out_parts.push("### 법령 위계별 파싱".into());
                    out_parts.push(table(&["코퍼스", "위계", "문장 단위", "IR 파싱률"], &body, &[2, 3]));
                }
            }

            if let Some(srcs) = build.get("sources").and_then(Value::as_object) {
                if !srcs.is_empty() {
                    let mut ks: Vec<&String> = srcs.keys().collect();
                    ks.sort();
                    let srows: Vec<Vec<String>> = ks
                        .into_iter()
                        .map(|k| {
                            let v = &srcs[k];
                            vec![
                                source_name(k).into(),
                                fmt_opt(v.get("catalog").and_then(Value::as_i64)),
                                fmt_opt(v.get("valid").and_then(Value::as_i64)),
                                fmt_opt(v.get("files").and_then(Value::as_i64)),
                            ]
                        })
                        .collect();
                    out_parts.push("### 원문 유형별 입력".into());
                    out_parts.push(table(
                        &["유형", "목록의 항목", "읽은 본문 XML", "본문 XML"],
                        &srows,
                        &[1, 2, 3],
                    ));
                }
            }
            if !build.is_empty() {
                out_parts.push("신호 수는 대조하지 않은 후보입니다.[^b]".into());
            }
            out_parts.join("\n\n")
        }
    };

    // 4. 원문과 대조가 끝난 발견
    let mut find_parts = Vec::new();
    if confirmed.is_empty() {
        find_parts.push("대조 끝난 발견 없음[^f]".into());
    } else {
        let mut sorted_conf = confirmed.clone();
        sorted_conf.sort_by(|a, b| {
            let ga = a.get("grade").and_then(Value::as_str).unwrap_or("Z");
            let gb = b.get("grade").and_then(Value::as_str).unwrap_or("Z");
            let ra = "ABCM".find(ga).unwrap_or(9);
            let rb = "ABCM".find(gb).unwrap_or(9);
            let ia = a.get("id").and_then(Value::as_str).unwrap_or("");
            let ib = b.get("id").and_then(Value::as_str).unwrap_or("");
            ra.cmp(&rb).then_with(|| ia.cmp(ib))
        });
        for f in sorted_conf {
            let grade = f.get("grade").and_then(Value::as_str).unwrap_or("");
            let kind = f.get("kind").and_then(Value::as_str).unwrap_or("");
            let places = f.get("places").and_then(Value::as_array);
            let first_law = places
                .and_then(|ps| ps.first())
                .and_then(|p| p.get("law"))
                .and_then(Value::as_str)
                .unwrap_or("");
            find_parts.push(format!(
                "### {} · {} · {}",
                esc(grade),
                esc(kind_name(kind)),
                esc(first_law)
            ));
            find_parts.push(esc(f.get("fact").and_then(Value::as_str).unwrap_or("")));
            if let Some(ps) = places {
                let q = ps
                    .iter()
                    .map(|p| {
                        let l = esc(&value_text(p.get("law")));
                        let a = esc(&value_text(p.get("art")));
                        let qt = esc(&value_text(p.get("quote")));
                        format!("> **{l} {a}**: {qt}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n>\n");
                find_parts.push(q);
            }
            let checked = f.get("checked").and_then(Value::as_str).unwrap_or("");
            let checked_by = esc(f.get("checked_by").and_then(Value::as_str).unwrap_or(""));
            let snap = f.get("snapshot").and_then(Value::as_str).unwrap_or("");
            let iss = f
                .get("issue")
                .and_then(Value::as_i64)
                .map(|n| format!(" · {}", issue_link(n, false)))
                .unwrap_or_default();
            find_parts.push(format!("대조 {checked}, {checked_by}, 스냅샷 {snap}{iss}[^f]"));
        }
    }
    let yes = marked_items
        .iter()
        .filter(|f| f.get("verdict").and_then(Value::as_str) == Some("확인"))
        .count();
    let no = marked_items
        .iter()
        .filter(|f| f.get("verdict").and_then(Value::as_str) == Some("거짓"))
        .count();
    let gone = marked_items
        .iter()
        .filter(|f| {
            f.get("verdict").and_then(Value::as_str) == Some("확인")
                && f.get("in_build").and_then(Value::as_bool) == Some(false)
        })
        .count();
    let wait = marked_items
        .iter()
        .filter(|f| {
            f.get("verdict").and_then(Value::as_str) == Some("확인")
                && f.get("in_build").map_or(true, Value::is_null)
        })
        .count();
    if yes + no > 0 {
        let false_pct = (100.0 * (no as f64) / ((yes + no) as f64)).round() as i64;
        find_parts.push(format!(
            "목록에는 확인 {yes}건, 거짓 {no}건이 있습니다(거짓 {false_pct}%). 무작위로 뽑은 표본이 아니라서 전체 오탐률로 읽을 수 없습니다.[^f]"
        ));
    }
    if gone > 0 || wait > 0 {
        find_parts.push(format!(
            "확인된 것 가운데 마지막 빌드에 없는 {gone}건과 아직 빌드와 맞춰 보지 않은 {wait}건은 싣지 않았습니다.[^f]"
        ));
    }
    let finding_section = find_parts.join("\n\n");

    // 5. 한계, 리스크, 버그
    let mut lim_parts = vec!["### 형식화하지 못한 문장".to_string()];
    let mut fail_body = Vec::new();
    if let Some(fr) = build.get("fail_reason").and_then(Value::as_object) {
        let mut cs: Vec<&String> = fr.keys().collect();
        cs.sort_by(|a, b| corpus_sort_key(a).cmp(&corpus_sort_key(b)));
        let ut = build.get("unknown_tails").and_then(Value::as_object);
        for c in cs {
            let Some(rs) = fr[c].as_object() else { continue };
            let tot: i64 = rs.values().filter_map(Value::as_i64).sum();
            if tot == 0 {
                continue;
            }
            let tails = ut
                .and_then(|u| u.get(c))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|pair| {
                            let a = pair.as_array()?;
                            let t = a.first()?.as_str()?;
                            let k = a.get(1)?.as_i64()?;
                            Some(format!("{}({})", esc(t), fmt_comma(k)))
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let mut items: Vec<(&String, i64)> = rs
                .iter()
                .filter_map(|(k, v)| {
                    let n = v.as_i64()?;
                    if n > 0 { Some((k, n)) } else { None }
                })
                .collect();
            items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            for (k, v) in items {
                fail_body.push(vec![
                    corpus_name(c).into(),
                    reason_name(k).into(),
                    fmt_comma(v),
                    p2(pct(Some(v), Some(tot))),
                    if k == "unknownPredicate" { tails.clone() } else { String::new() },
                ]);
            }
        }
    }
    if fail_body.is_empty() {
        lim_parts.push("빌드의 세부 기록이 없습니다.".into());
    } else {
        used.insert("b");
        lim_parts.push(format!(
            "{}\n\n출처[^b]",
            table(
                &["코퍼스", "원인", "문장 단위", "비중", "많이 나온 끝말"],
                &fail_body,
                &[2, 3],
            )
        ));
    }

    lim_parts.push("### 열린 버그".into());
    if let Some(items) = gh_items {
        let mut xs = open_at(items, end_dt, true);
        xs.sort_by(|a, b| {
            let ra = !a
                .get("labels")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().any(|v| v.as_str() == Some("release-blocker")))
                .unwrap_or(false);
            let rb = !b
                .get("labels")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().any(|v| v.as_str() == Some("release-blocker")))
                .unwrap_or(false);
            let ma = a.get("milestone").and_then(Value::as_str);
            let mb = b.get("milestone").and_then(Value::as_str);
            let na = a.get("number").and_then(Value::as_i64).unwrap_or(0);
            let nb = b.get("number").and_then(Value::as_i64).unwrap_or(0);
            ra.cmp(&rb)
                .then_with(|| ma.is_none().cmp(&mb.is_none()))
                .then_with(|| ma.unwrap_or("").cmp(mb.unwrap_or("")))
                .then_with(|| na.cmp(&nb))
        });
        if xs.is_empty() {
            lim_parts.push("열린 버그 이슈가 없습니다.".into());
        } else {
            let brows: Vec<Vec<String>> = xs
                .iter()
                .take(10)
                .map(|x| {
                    let num = x.get("number").and_then(Value::as_i64).unwrap_or(0);
                    let title = esc(x.get("title").and_then(Value::as_str).unwrap_or(""));
                    let ms = esc(x.get("milestone").and_then(Value::as_str).unwrap_or("없음"));
                    let lbs = x
                        .get("labels")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                        .unwrap_or_default();
                    vec![issue_link(num, false), title, ms, esc(&lbs)]
                })
                .collect();
            lim_parts.push(table(&["이슈", "제목", "마일스톤", "라벨"], &brows, &[]));
        }
        lim_parts.push(format!(
            "전체 {}건 가운데 앞의 {}건입니다. 릴리스를 막는 것, 마일스톤이 있는 것 순서입니다.[^g]",
            xs.len(),
            xs.len().min(10)
        ));
    } else {
        lim_parts.push(format!("{}[^g]", gh_failed(&gh)));
    }

    used.insert("l");
    lim_parts.push("### 알려진 한계".into());
    lim_parts.push("klaw-lean4 README의 글입니다.[^l]".into());
    lim_parts.push(limits_text.clone());
    let limits = lim_parts.join("\n\n");

    // 6. 진행 상황
    let mut prog_parts = Vec::new();
    let last_dt = rows
        .last()
        .and_then(|r| parse_dt(r.get("finished").and_then(Value::as_str)));
    let bad: Vec<&Value> = failures
        .iter()
        .filter(|f| {
            let Some(at) = parse_dt(f.get("at").and_then(Value::as_str)) else {
                return false;
            };
            at < end_dt && last_dt.map(|l| at > l).unwrap_or(true)
        })
        .collect();
    if !bad.is_empty() {
        used.insert("x");
        let lines = bad
            .iter()
            .map(|f| {
                let at = char_slice(f.get("at").and_then(Value::as_str).unwrap_or(""), 0, 16)
                    .replace('T', " ");
                let commit = commit_link(f.get("commit").and_then(Value::as_str).unwrap_or(""));
                format!("- **전체 빌드 실패**: {at}, 커밋 {commit}. 지표는 앞 빌드의 값입니다.[^x]")
            })
            .collect::<Vec<_>>()
            .join("\n");
        prog_parts.push(lines);
    }
    if let Some(items) = gh_items {
        let mut ms: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        let mut ms_seen: BTreeSet<i64> = BTreeSet::new();
        for x in items {
            match x.get("number").and_then(Value::as_i64) {
                Some(n) if n >= 1 => {
                    if !ms_seen.insert(n) {
                        continue;
                    }
                }
                _ => continue,
            }
            if x.get("pr").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let Some(mname) = x.get("milestone").and_then(Value::as_str) else {
                continue;
            };
            let Some(created) = parse_dt(x.get("created").and_then(Value::as_str)) else {
                continue;
            };
            if created >= end_dt {
                continue;
            }
            let done = match closed_state(x) {
                ClosedState::Closed(c) => c < end_dt,
                ClosedState::Open => false,
                // 깨진 closed는 validate_github_items에서 이미 오류가 된다.
                ClosedState::Broken => continue,
            };
            let e = ms.entry(mname.to_string()).or_insert((0, 0));
            if done {
                e.1 += 1;
            } else {
                e.0 += 1;
            }
        }
        prog_parts.push("### 마일스톤".into());
        if ms.is_empty() {
            prog_parts.push("마일스톤이 붙은 이슈가 없습니다.".into());
        } else {
            let mrows: Vec<Vec<String>> = ms
                .iter()
                .map(|(k, (open, closed))| {
                    let pct_done = if open + closed == 0 {
                        0
                    } else {
                        ((100.0 * (*closed as f64) / ((open + closed) as f64)).round()) as i64
                    };
                    vec![esc(k), fmt_comma(*closed), fmt_comma(*open), format!("{pct_done}%")]
                })
                .collect();
            prog_parts.push(table(&["마일스톤", "닫힌 이슈", "열린 이슈", "진척"], &mrows, &[1, 2, 3]));
        }
        for (title, key, pr, none) in [
            ("머지된 PR", "merged", true, "이 기간에 머지된 PR이 없습니다."),
            ("닫힌 이슈", "closed", false, "이 기간에 닫힌 이슈가 없습니다."),
        ] {
            let mut xs = within(items, key, pr, start_dt, end_dt);
            xs.sort_by(|a, b| {
                let ta = a.get(key).and_then(Value::as_str).unwrap_or("");
                let tb = b.get(key).and_then(Value::as_str).unwrap_or("");
                let na = a.get("number").and_then(Value::as_i64).unwrap_or(0);
                let nb = b.get("number").and_then(Value::as_i64).unwrap_or(0);
                tb.cmp(ta).then_with(|| nb.cmp(&na))
            });
            prog_parts.push(if xs.is_empty() {
                format!("### {title}")
            } else {
                format!("### {title} {}건", xs.len())
            });
            if xs.is_empty() {
                prog_parts.push(none.into());
            } else {
                let list = xs
                    .iter()
                    .take(20)
                    .map(|x| {
                        let num = x.get("number").and_then(Value::as_i64).unwrap_or(0);
                        let t = esc(x.get("title").and_then(Value::as_str).unwrap_or(""));
                        format!("- {} {t}", issue_link(num, pr))
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                prog_parts.push(list);
                if xs.len() > 20 {
                    let seg = if pr { "pulls" } else { "issues" };
                    prog_parts.push(format!(
                        "나머지 {}건은 [GitHub]({URL}/{seg}?q=is%3Aclosed)에 있습니다.",
                        xs.len() - 20
                    ));
                }
            }
        }
        prog_parts.push("이 절의 수는 GitHub 기록에서 셌습니다.[^g]".into());
    } else {
        prog_parts.push(format!("{}[^g]", gh_failed(&gh)));
    }
    let progress = prog_parts.join("\n\n");

    let last_sha = rows
        .last()
        .and_then(|r| r.get("commit"))
        .and_then(Value::as_str);
    let build_sha = build.get("commit").and_then(Value::as_str);
    let gh_at = char_slice(gh.get("at").and_then(Value::as_str).unwrap_or("없음"), 0, 16)
        .replace('T', " ");
    let mut source_lines = Vec::new();
    for k in ["m", "b", "f", "g", "l", "x"] {
        if !used.contains(k) {
            continue;
        }
        let desc = match k {
            "m" => {
                let tail = last_sha
                    .map(|s| format!(", 마지막 줄의 커밋 {}", commit_link(s)))
                    .unwrap_or_default();
                format!("이 보고서 레포의 `data/metrics.jsonl`{tail}")
            }
            "b" => {
                let tail = build_sha
                    .map(|s| format!(", 커밋 {}", commit_link(s)))
                    .unwrap_or_default();
                format!("이 보고서 레포의 `data/build.json`{tail}")
            }
            "f" => format!(
                "klaw-lean4의 [`docs/ir-report/findings.jsonl`]({URL}/blob/develop/docs/ir-report/findings.jsonl). 마지막 빌드와 맞춰 본 결과는 이 보고서 레포의 `data/findings.jsonl`"
            ),
            "g" => format!("[{REPO}]({URL}) 의 이슈와 PR, 읽은 때 {gh_at}"),
            "l" => format!("klaw-lean4의 [`README.md`]({URL}/blob/develop/README.md) \"한계\" 절과 코퍼스 표 아래 주의"),
            "x" => "이 보고서 레포의 `data/failures.jsonl`".to_string(),
            _ => continue,
        };
        source_lines.push(format!("[^{k}]: {desc}"));
    }
    let sources = source_lines.join("\n");

    let mut parts_map = BTreeMap::new();
    parts_map.insert("date", day.to_string());
    parts_map.insert("period", format!("{}부터 {day}까지 {days}일", start_dt.date_naive()));
    parts_map.insert("build_line", build_line);
    parts_map.insert("summary", summary);
    parts_map.insert("series", series);
    parts_map.insert("fields", fields);
    parts_map.insert("findings", finding_section);
    parts_map.insert("limits", limits);
    parts_map.insert("progress", progress);
    parts_map.insert("comment", format!("{START}\n{comment}\n{END}"));
    parts_map.insert("sources", sources);

    static RX_VAR: OnceLock<Regex> = OnceLock::new();
    let rx_var = RX_VAR.get_or_init(|| Regex::new(r"\{\{(\w+)\}\}").unwrap());
    // 모르는 변수는 빈 문자열로 접지 않고, 빠진 절도 조용히 버리지 않는다.
    let mut tpl_vars: BTreeSet<String> = BTreeSet::new();
    for c in rx_var.captures_iter(&tpl) {
        tpl_vars.insert(c[1].to_string());
    }
    let unknown: Vec<&String> = tpl_vars
        .iter()
        .filter(|v| !parts_map.contains_key(v.as_str()))
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "템플릿에 모르는 변수: {}",
            unknown
                .iter()
                .map(|v| format!("{{{{{v}}}}}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let missing: Vec<&str> = parts_map
        .keys()
        .copied()
        .filter(|k| !tpl_vars.contains(*k))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "템플릿에 빠진 변수: {}",
            missing
                .iter()
                .map(|v| format!("{{{{{v}}}}}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let text = rx_var
        .replace_all(&tpl, |c: &regex::Captures| {
            parts_map.get(&c[1]).cloned().unwrap_or_default()
        })
        .into_owned();

    // 기존 보고서 날짜를 먼저 읽는다. 읽을 수 없으면 빈 목록으로 접지 않는다.
    let mut past: Vec<String> = Vec::new();
    match fs::read_dir(&reports) {
        Ok(rd) => {
            for ent in rd {
                let ent = ent.map_err(|e| format!("{}: {e}", reports.display()))?;
                let name = ent.file_name().to_string_lossy().to_string();
                if let Some(stem) = name.strip_suffix(".md") {
                    if NaiveDate::parse_from_str(stem, "%Y-%m-%d").is_ok() {
                        past.push(stem.to_string());
                    }
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", reports.display())),
    }
    // 과거 날짜 보고서는 latest.md를 덮어쓰지 않는다.
    let newest_existing = past.iter().max().cloned();
    let update_latest = match &newest_existing {
        None => true,
        Some(max_day) => day.to_string().as_str() >= max_day.as_str(),
    };
    if !past.contains(&day.to_string()) {
        past.push(day.to_string());
    }
    past.sort();
    past.reverse();
    let index_md = format!(
        "# klaw-lean4 보고서\n\n[가장 최근 보고서](reports/latest.md)\n\n{}\n\n이 레포의 글과 그림은 [klaw-lean4]({URL})의 `klaw-tools ir-report`가 만듭니다. 사람은 `reports/latest.md`의 코멘트 칸만 고칩니다.\n",
        past.iter()
            .map(|p| format!("- [{p}](reports/{p}.md)"))
            .collect::<Vec<_>>()
            .join("\n")
    );

    // 차트·보고서·색인·발견 기록을 한 묶음으로 쓴다. 부분 실패 시 되돌린다.
    let mut writes: Vec<(PathBuf, String)> = Vec::new();
    writes.push((data.join("findings.jsonl"), marked));
    for (fname, svg) in charts {
        writes.push((reports.join("charts").join(day.to_string()).join(fname), svg));
    }
    writes.push((reports.join(format!("{day}.md")), text.clone()));
    if update_latest {
        writes.push((reports.join("latest.md"), text.clone()));
    }
    writes.push((dir.join("index.md"), index_md));
    if !dir.join("_config.yml").exists() {
        writes.push((
            dir.join("_config.yml"),
            "title: klaw-lean4 보고서\nlang: ko\ntheme: jekyll-theme-primer\n".into(),
        ));
    }
    write_all_atomic(&writes)?;
    Ok(text)
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools ir-report <github|apply|render|guard|comment> [options]");
        // 도움말 뒤 여분 인자는 조용히 무시하지 않는다.
        return if args.len() == 1 && args[0] != "" && args[0].starts_with('-') {
            0
        } else {
            2
        };
    }
    let cmd = args[0].as_str();
    match cmd {
        "github" => {
            let mut repo = REPO.to_string();
            let mut out: Option<PathBuf> = None;
            let mut seen_opts: BTreeSet<&str> = BTreeSet::new();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    opt @ ("--repo" | "--out") if i + 1 < args.len() => {
                        if !seen_opts.insert(opt) {
                            eprintln!("ir-report github: 중복 옵션: {opt}");
                            return 2;
                        }
                        if opt == "--repo" {
                            repo = args[i + 1].clone();
                        } else {
                            out = Some(PathBuf::from(&args[i + 1]));
                        }
                        i += 2;
                    }
                    other => { eprintln!("ir-report github: 알 수 없는 인자: {other}"); return 2; }
                }
            }
            let Some(out_path) = out else { eprintln!("--out 필요"); return 2; };
            if !valid_repo(&repo) {
                eprintln!("ir-report github: 저장소 이름이 owner/repo 꼴이 아님: {repo}");
                return 2;
            }
            let got = fetch_github(&repo);
            if let Some(err) = got.get("error").and_then(Value::as_str) {
                // 조회 실패 시 이전의 정상 기록을 오류 JSON으로 덮지 않는다.
                // 이전 기록이 없을 때만 실패 사실을 남긴다.
                if !out_path.exists() {
                    let txt = serde_json::to_string_pretty(&got).unwrap_or_default() + "\n";
                    if let Err(e) = M::write_atomic(&out_path, &txt) {
                        eprintln!("ir-report: {e}");
                        return 1;
                    }
                }
                eprintln!("{err}");
                return 1;
            }
            let txt = serde_json::to_string_pretty(&got).unwrap_or_default() + "\n";
            if let Err(e) = M::write_atomic(&out_path, &txt) {
                eprintln!("ir-report: {e}");
                return 1;
            }
            0
        }
        "apply" => {
            if args.len() < 3 {
                eprintln!("usage: klaw-tools ir-report apply DIR FILE.json...");
                return 2;
            }
            let dir = Path::new(&args[1]);
            let mut items = Vec::new();
            for p in &args[2..] {
                match fs::read_to_string(p).and_then(|s| {
                    serde_json::from_str::<Value>(&s)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                }) {
                    Ok(v) => items.push(v),
                    Err(e) => { eprintln!("ir-report: {p}: {e}"); return 1; }
                }
            }
            if let Err(e) = apply(dir, &items) {
                eprintln!("ir-report: {e}");
                return 1;
            }
            0
        }
        "render" => {
            if args.len() < 2 || args[1].starts_with("--") {
                eprintln!("usage: klaw-tools ir-report render DIR [--date YYYY-MM-DD] [--days 7] [--github FILE] [--findings FILE] [--comment-file FILE]");
                return 2;
            }
            let dir = PathBuf::from(&args[1]);
            let mut day = Utc::now().with_timezone(&M::kst()).date_naive();
            let mut days = 7i64;
            let mut github_path: Option<PathBuf> = None;
            let mut findings_path = PathBuf::from("docs/ir-report/findings.jsonl");
            let mut comment_file: Option<PathBuf> = None;
            let mut seen_opts: BTreeSet<&str> = BTreeSet::new();
            let mut i = 2;
            while i < args.len() {
                let opt = args[i].as_str();
                if !matches!(
                    opt,
                    "--date" | "--days" | "--github" | "--findings" | "--comment-file"
                ) || i + 1 >= args.len()
                {
                    eprintln!("ir-report render: 알 수 없는 인자: {opt}");
                    return 2;
                }
                if !seen_opts.insert(opt) {
                    eprintln!("ir-report render: 중복 옵션: {opt}");
                    return 2;
                }
                let val = &args[i + 1];
                match opt {
                    "--date" => match NaiveDate::parse_from_str(val, "%Y-%m-%d") {
                        Ok(d) => day = d,
                        Err(e) => { eprintln!("--date 오류: {e}"); return 2; }
                    },
                    "--days" => match val.parse::<i64>() {
                        Ok(d) if (1..=36500).contains(&d) => days = d,
                        _ => {
                            eprintln!("--days 오류: 1 이상의 정수여야 함: {val}");
                            return 2;
                        }
                    },
                    "--github" => github_path = Some(PathBuf::from(val)),
                    "--findings" => findings_path = PathBuf::from(val),
                    "--comment-file" => comment_file = Some(PathBuf::from(val)),
                    _ => unreachable!(),
                }
                i += 2;
            }
            // 지정한 파일이 없거나 손상됐으면 빈 값으로 대체하지 않는다.
            let gh = match github_path {
                None => None,
                Some(p) => match fs::read_to_string(&p)
                    .map_err(|e| format!("{}: {e}", p.display()))
                    .and_then(|t| {
                        serde_json::from_str::<Value>(&t)
                            .map_err(|e| format!("{}: JSON 파싱 실패: {e}", p.display()))
                    }) {
                    Ok(v) => Some(v),
                    Err(e) => { eprintln!("ir-report: {e}"); return 1; }
                },
            };
            let findings = match ir_findings::load(&findings_path) {
                Ok(f) => f,
                Err(e) => { eprintln!("ir-report: {e}"); return 1; }
            };
            let comment = match comment_file {
                None => None,
                Some(p) => match fs::read_to_string(&p) {
                    Ok(t) => Some(t.trim_matches('\n').to_string()),
                    Err(e) => {
                        eprintln!("ir-report: {}: {e}", p.display());
                        return 1;
                    }
                },
            };
            match render(&dir, day, gh, &findings, days, comment) {
                Ok(_) => { println!("reports/{day}.md"); 0 }
                Err(e) => { eprintln!("ir-report: {e}"); 1 }
            }
        }
        "guard" => {
            if args.len() != 2 {
                eprintln!("usage: klaw-tools ir-report guard DIR");
                return 2;
            }
            let d = &args[1];
            let hits = guard_dir(Path::new(d));
            if !hits.is_empty() {
                eprintln!("민감 정보로 보이는 것이 있음:\n{}", hits.join("\n"));
                return 2;
            }
            println!("민감 정보 검사 통과");
            0
        }
        "comment" => {
            if args.len() != 2 {
                eprintln!("usage: klaw-tools ir-report comment FILE");
                return 2;
            }
            let f = &args[1];
            if !Path::new(f).is_file() {
                eprintln!("ir-report: {f}: 파일이 없음");
                return 1;
            }
            match read_comment(Path::new(f)) {
                Ok(c) => { println!("{}", c.unwrap_or_default()); 0 }
                Err(e) => { eprintln!("ir-report: {e}"); 1 }
            }
        }
        other => {
            eprintln!("ir-report: 알 수 없는 명령: {other}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_report_fixtures(dir: &Path) {
        fs::write(
            dir.join("template.md"),
            "# 보고서 {{date}}\n\n{{period}}\n\n{{build_line}}\n\n{{summary}}\n\n{{series}}\n\n{{fields}}\n\n{{findings}}\n\n{{limits}}\n\n{{progress}}\n\n{{comment}}\n\n{{sources}}\n",
        )
        .unwrap();
        fs::write(dir.join("README.md"), "# 시험\n\n### 한계\n\n시험용 한계입니다.\n").unwrap();
    }

    fn sample_finding() -> Value {
        json!({
            "id": "danglingArticle:000001:제1조",
            "grade": "A",
            "kind": "danglingArticle",
            "verdict": "보류",
            "snapshot": "2026-12-14",
            "checked": "2026-12-15",
            "checked_by": "test",
            "places": [{"law": "가상법", "law_id": "000001", "art": "제1조", "quote": "제99조에 따른다"}],
            "fact": "가상법 제1조가 없는 제99조를 인용한다."
        })
    }

    #[test]
    fn chart_generates_svg_and_escapes() {
        let mut pts = BTreeMap::new();
        pts.insert("법령".into(), vec![Some(90.5), Some(92.1)]);
        let svg = chart("유효 인용률 (%)", &pts, &["12-10".into(), "12-14".into()], true);
        assert!(svg.starts_with("<svg ") && svg.contains("polyline") && svg.contains("92.10%"));
    }

    #[test]
    fn esc_neutralizes_markdown_and_liquid() {
        assert_eq!(esc("a|b<c>{{x}}@u"), "a&#124;b&lt;c&gt;&#123;&#123;x&#125;&#125;&#64;u");
    }

    #[test]
    fn char_slice_and_render_handle_non_ascii_timestamps_without_panic() {
        assert_eq!(char_slice("2026-12-15T09:00:00+09:00", 5, 10), "12-15");
        assert_eq!(char_slice("2026년12월15일", 0, 10), "2026년12월15");
        assert_eq!(char_slice("2026년12월15일", 5, 10), "12월15");
        assert_eq!(char_slice("짧음", 0, 10), "짧음");

        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_utf8_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        fs::write(
            dir.join("data/metrics.jsonl"),
            "{\"schema\":1,\"finished\":\"2026-12-14T12:00:00+09:00\",\"commit\":\"624477f93a0c70630ffc9a602e28c9d19f12b674\",\"snapshot\":{\"date\":\"2026-12-14\",\"sha256\":null},\"corpora\":{\"law\":{\"laws\":10,\"refs\":20,\"refs_ok\":19,\"units\":10,\"parsed\":10,\"audit_declarations\":100}},\"build\":{\"seconds\":60,\"peak_bytes\":null}}\n",
        )
        .unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let _ = render(&dir, day, None, &[], 7, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn level_name_maps_level_9_and_render_avoids_null_cascade_and_caps_svg() {
        assert_eq!(level_name("9"), "부속·기타 문서");
        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_full_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        write_report_fixtures(&dir);

        let metrics_row = json!({
            "schema": 1,
            "finished": "2026-12-15T09:00:00+09:00",
            "commit": "624477f93a0c70630ffc9a602e28c9d19f12b674",
            "snapshot": {"date": "2026-12-14", "sha256": null},
            "corpora": {
                "law": {"laws": 100, "refs": 1000, "refs_ok": 990, "roundtrip_checked": 100, "roundtrip_ok": 100, "units": 500, "parsed": 495, "grade_a": 10, "grade_b": 0, "grade_c": 2, "grade_m": 5, "conflicts": 2, "resolved": 1, "audit_declarations": 1000},
                "ordin": {"laws": 200, "refs": 1000, "refs_ok": 970, "roundtrip_checked": 200, "roundtrip_ok": 200, "units": 500, "parsed": 490, "grade_a": 20, "grade_b": 0, "grade_c": 3, "grade_m": 8, "conflicts": 3, "resolved": 2, "audit_declarations": 2000},
                "prec": {"laws": 50, "refs": 100, "refs_ok": 90, "roundtrip_checked": 50, "roundtrip_ok": 50, "units": null, "parsed": null, "grade_a": 1, "grade_b": null, "grade_c": null, "grade_m": 0, "conflicts": null, "resolved": null, "audit_declarations": null},
                "decc": {"laws": 40, "refs": 100, "refs_ok": 80, "roundtrip_checked": 40, "roundtrip_ok": 40, "units": 100, "parsed": 90, "grade_a": 2, "grade_b": 0, "grade_c": 0, "grade_m": 1, "conflicts": 0, "resolved": 0, "audit_declarations": null},
                "expc": {"laws": 30, "refs": 100, "refs_ok": 85, "roundtrip_checked": 30, "roundtrip_ok": 30, "units": null, "parsed": null, "grade_a": 0, "grade_b": null, "grade_c": null, "grade_m": 0, "conflicts": null, "resolved": null, "audit_declarations": null}
            },
            "build": {"seconds": 3600, "peak_bytes": 2147483648i64}
        });
        fs::write(
            dir.join("data/metrics.jsonl"),
            format!("{}\n", serde_json::to_string(&metrics_row).unwrap()),
        )
        .unwrap();

        let build_json = json!({
            "commit": "624477f93a0c70630ffc9a602e28c9d19f12b674",
            "levels": {
                "law": {"1": {"ok": 495, "fail": 5}},
                "decc": {"9": {"ok": 90, "fail": 10}}
            },
            "faults": {
                "law": {"A/danglingArticle": 10, "M/unconstitutionalInForce": 5},
                "ordin": {"A/danglingAnnex": 20}
            },
            "sources": {
                "law": {"catalog": 100, "valid": 100, "files": 100}
            },
            "fail_reason": {
                "law": {"unknownPredicate": 5, "tooLong": 0}
            },
            "unknown_tails": {
                "law": [["해당", 5]]
            },
            "findings_in_build": {
                "danglingArticle:000001:제1조": true
            }
        });
        fs::write(
            dir.join("data/build.json"),
            serde_json::to_string_pretty(&build_json).unwrap(),
        )
        .unwrap();

        let findings = vec![json!({
            "id": "danglingArticle:000001:제1조",
            "grade": "A",
            "kind": "danglingArticle",
            "verdict": "확인",
            "snapshot": "2026-12-14",
            "checked": "2026-12-15",
            "checked_by": "test",
            "places": [{"law": "가상법", "law_id": "000001", "art": "제1조", "quote": "제99조에 따른다"}],
            "fact": "가상법 제1조가 없는 제99조를 인용한다.",
            "issue": 485
        })];

        let gh = json!({
            "at": "2026-12-15T10:00:00+09:00",
            "items": [
                {"number": 485, "title": "IR 보고서 오류", "created": "2026-12-14T01:00:00+09:00", "closed": null, "pr": false, "merged": null, "labels": ["bug"], "milestone": "운영"},
                {"number": 478, "title": "장문 분할 보강", "created": "2026-12-14T02:00:00+09:00", "closed": "2026-12-15T05:00:00+09:00", "pr": true, "merged": "2026-12-15T05:00:00+09:00", "labels": [], "milestone": null}
            ]
        });

        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let out = render(&dir, day, Some(gh), &findings, 7, Some("메모".into())).unwrap();

        assert!(out.contains("핵심 법령 유효 인용률"));
        assert!(out.contains("전체 유효 인용률"));
        assert!(out.contains("98.00%"));
        assert!(out.contains("(3/5 코퍼스)"));
        assert!(out.contains("3,000 (2/5 코퍼스)"));
        assert!(out.contains("부속·기타 문서"));
        assert!(out.contains("### 구조 검사별 신호 수"));
        assert!(out.contains("### 원문 유형별 입력"));
        assert!(out.contains("### A · 없는 조 인용 · 가상법"));
        assert!(out.contains("### 형식화하지 못한 문장"));
        assert!(out.contains("모르는 술어"));
        assert!(out.contains("### 열린 버그"));
        assert!(out.contains("### 마일스톤"));
        assert!(out.contains("### 머지된 PR 1건"));
        assert!(out.contains("1.0시간"));
        assert!(out.contains("2.0GiB"));
        assert!(dir.join("index.md").is_file());
        assert!(dir.join("_config.yml").is_file());

        // SVG 계열은 5개 코퍼스 입력에도 핵심 + 전체(최대 3개)로 제한되어야 한다.
        let svg = fs::read_to_string(dir.join("reports/charts/2026-12-15/refs.svg")).unwrap();
        assert_eq!(svg.matches("<rect x=\"").count(), 3, "SVG 범례가 3개로 제한되지 않음: {svg}");
        assert!(svg.contains("전체&#40;측정 코퍼스&#41;"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn doc_group_covers_all_kdocs_kinds_without_fallback() {
        for &k in klaw_xml::kdocs::KINDS {
            let g = doc_group(k);
            assert_ne!(g.id, "other", "미분류 확장 문서 종류: {k}");
            assert!(g.expanded, "확장 문서 종류가 핵심으로 분류됨: {k}");
        }
        assert_eq!(doc_group("detc").name, "헌재결정례");
        assert_eq!(doc_group("prec").name, "판례");
        assert_eq!(doc_group("expc").name, "법령해석례(법제처)");
        assert_eq!(doc_group("mojCgmExpc").name, "부처별 법령해석");
        assert_eq!(doc_group("ftc").name, "위원회 결정문·의결서");
        assert_eq!(doc_group("baiPvcs").name, "감사원 사전컨설팅");
        assert_eq!(doc_group("decc").name, "행정심판례");
        assert_eq!(doc_group("ttSpecialDecc").name, "특별행정심판례");
        assert_eq!(kind_name("addendumDateClash"), "부칙 시행일 충돌 후보");
        assert_eq!(kind_name("validityExpired"), "유효기간 만료 조문");
    }

    #[test]
    fn render_shows_expanded_doc_groups_details_samples_and_clean_summary() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_expanded_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        write_report_fixtures(&dir);

        let metrics_row = json!({
            "schema": 1,
            "finished": "2026-12-15T09:00:00+09:00",
            "commit": "624477f93a0c70630ffc9a602e28c9d19f12b674",
            "snapshot": {"date": "2026-12-14", "sha256": null},
            "corpora": {
                "law": {"laws": 100, "refs": 1000, "refs_ok": 990, "units": 500, "parsed": 495, "grade_a": 10, "grade_b": 0, "grade_c": 2, "grade_m": 5, "conflicts": 2, "quantity_conflicts": 0, "definition_conflicts": 0},
                "detc": {"laws": 110, "refs": 50, "refs_ok": 48, "units": 100, "parsed": 95, "grade_a": 0, "grade_b": 0, "grade_c": 0, "grade_m": 1, "conflicts": 0, "quantity_conflicts": 0, "definition_conflicts": 0},
                "prec": {"laws": 120, "refs": 80, "refs_ok": 75, "units": 200, "parsed": 180, "grade_a": 2, "grade_b": 0, "grade_c": 1, "grade_m": 0, "conflicts": 0, "quantity_conflicts": 1, "definition_conflicts": 0},
                "expc": {"laws": 105, "refs": 30, "refs_ok": 30, "units": 50, "parsed": 49, "grade_a": 0, "grade_b": 0, "grade_c": 0, "grade_m": 1, "conflicts": 0, "quantity_conflicts": 0, "definition_conflicts": 0},
                "mndCgmExpc": {"laws": 102, "refs": 20, "refs_ok": 20, "units": 40, "parsed": 38, "grade_a": 0, "grade_b": 0, "grade_c": 2, "grade_m": 0, "conflicts": 2, "quantity_conflicts": 0, "definition_conflicts": 0},
                "ftc": {"laws": 101, "refs": 10, "refs_ok": 10, "units": 20, "parsed": 19, "grade_a": 0, "grade_b": 0, "grade_c": 1, "grade_m": 0, "conflicts": 0, "quantity_conflicts": 1, "definition_conflicts": 0},
                "nlrc": {"laws": 101, "refs": 10, "refs_ok": 10, "units": 20, "parsed": 19, "grade_a": 0, "grade_b": 0, "grade_c": 0, "grade_m": 0, "conflicts": 0, "quantity_conflicts": 0, "definition_conflicts": 0},
                "baiPvcs": {"laws": 101, "refs": 10, "refs_ok": 10, "units": 20, "parsed": 19, "grade_a": 0, "grade_b": 0, "grade_c": 0, "grade_m": 0, "conflicts": 0, "quantity_conflicts": 0, "definition_conflicts": 0},
                "ttSpecialDecc": {"laws": 103, "refs": 30, "refs_ok": 27, "units": 60, "parsed": 55, "grade_a": null, "grade_b": null, "grade_c": null, "grade_m": null, "conflicts": null, "quantity_conflicts": null, "definition_conflicts": null}
            },
            "build": {"seconds": 3600, "peak_bytes": 1073741824i64}
        });
        fs::write(
            dir.join("data/metrics.jsonl"),
            format!("{}\n", serde_json::to_string(&metrics_row).unwrap()),
        )
        .unwrap();

        let build_json = json!({
            "commit": "624477f93a0c70630ffc9a602e28c9d19f12b674",
            "levels": {"law": {"1": {"ok": 495, "fail": 5}}},
            "faults": {
                "law": {"A/danglingArticle": 10, "M/citeOrder": 5},
                "ordin": {"A/danglingAnnex": 1},
                "detc": {"M/invalidDate": 1},
                "prec": {"A/deletedArticle": 2},
                "expc": {"M/citeOrder": 1},
                "ftc": {"M/citeOrder": 1},
                "ttSpecialDecc": {"A/danglingItem": 3, "M/invalidDate": 2}
            },
            "samples": {
                "detc": [{"grade": "M", "kind": "invalidDate", "law": "2008헌가19", "art": "판시사항", "summary": "없는 날짜: 1975.2. 31."}],
                "prec": [{"grade": "A", "kind": "deletedArticle", "law": "2026도100088", "art": "판결요지", "summary": "가상법 제10조(삭제) 인용"}],
                "mndCgmExpc": [{"grade": "C", "kind": "normConflict", "law": "국방부 해석사례", "art": "회답", "summary": "의무 ↔ 금지 (가상행위)"}],
                "ftc": [{"grade": "C", "kind": "quantityConflict", "law": "공정위 의결서", "art": "이유", "summary": "수치 구간 불일치: 10일 ↔ 30일"}],
                "ttSpecialDecc": [{"grade": "A", "kind": "danglingItem", "law": "조심2024전0001", "art": "결정요지", "summary": "가상법 제5조 제99호(없는 호)"}]
            }
        });
        fs::write(
            dir.join("data/build.json"),
            serde_json::to_string_pretty(&build_json).unwrap(),
        )
        .unwrap();

        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let out = render(&dir, day, None, &[sample_finding()], 7, None).unwrap();

        assert!(out.contains("### 문서 종류별 검출 요약"));
        assert!(out.contains("### 확장 문서 종류별 검출 상세"));
        assert!(out.contains("### 확장 문서 종류별 검출 후보 사례"));
        assert!(out.contains("| 헌재결정례 |"));
        assert!(out.contains("| 판례 |"));
        assert!(out.contains("| 법령해석례(법제처) |"));
        assert!(out.contains("| 부처별 법령해석 |"));
        assert!(out.contains("| 위원회 결정문·의결서 |"));
        assert!(out.contains("| 감사원 사전컨설팅 |"));
        assert!(out.contains("| 특별행정심판례 |"));
        // 구 metrics.jsonl 처럼 grade_a=null 인 코퍼스도 build.faults 폴백으로 3/2가 살아나야 한다.
        assert!(out.contains("조세심판원 특별행정심판례"));
        assert!(out.contains("A 없는 호 인용(3)"));
        // 검출 0건 확장 코퍼스 요약에 감사원 사전컨설팅과 중앙노동위원회가 표시되어야 한다.
        assert!(out.contains("검출 0건 확장 코퍼스:"));
        assert!(out.contains("감사원 사전컨설팅 1종"));
        assert!(out.contains("노동위원회 판정례"));
        // 대분류 4열 구조 검사 표 확인 (코퍼스 > 6)
        assert!(out.contains("| 법령·자치법규 | 결정·판례·해석·심판 | 기관·별표·조약 | 시행일·관계·용어 | 합계 |"));
        // 사례 표 확인
        assert!(out.contains("#### 헌재결정례"));
        assert!(out.contains("2008헌가19 · 판시사항"));
        assert!(out.contains("#### 위원회 결정문·의결서"));
        assert!(out.contains("#### 특별행정심판례"));
        // 민감정보 검사 통과 확인 (정상 보고서는 통과, 공용 IP 포함 파일은 탐지)
        assert!(guard_dir(&dir).is_empty());
        let leak_file = dir.join("reports/leak_check.md");
        fs::write(&leak_file, format!("host {}.{}.{}.{}", 203, 0, 113, 42)).unwrap();
        assert!(!guard_dir(&dir).is_empty(), "guard_dir가 공용 IP를 탐지해야 한다");
        let _ = fs::remove_file(&leak_file);

        // samples가 없는 구 build.json에서도 요약·상세는 출력되고 사례 절만 생략되어야 한다.
        let mut old_build = build_json.clone();
        old_build.as_object_mut().unwrap().remove("samples");
        fs::write(
            dir.join("data/build.json"),
            serde_json::to_string_pretty(&old_build).unwrap(),
        )
        .unwrap();
        let out_old = render(&dir, day, None, &[sample_finding()], 7, None).unwrap();
        assert!(out_old.contains("### 문서 종류별 검출 요약"));
        assert!(out_old.contains("### 확장 문서 종류별 검출 상세"));
        assert!(!out_old.contains("### 확장 문서 종류별 검출 후보 사례"));

        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn p2_flags_out_of_range_instead_of_clipping() {
        assert_eq!(p2(Some(150.0)), "범위 오류(150.00%)");
        assert_eq!(p2(Some(-5.0)), "범위 오류(-5.00%)");
        assert_eq!(p2(Some(99.996)), "99.99%");
        assert_eq!(p2(Some(100.0)), "100.00%");
        assert_eq!(pct(Some(-1), Some(10)), None);
        assert_eq!(pct(Some(15), Some(10)), Some(150.0));
    }

    #[test]
    fn total_signals_does_not_double_count_conflicts_and_counts_farkas() {
        let corps = json!({
            "prec": {"grade_a": 1, "grade_b": 0, "grade_c": 3, "grade_m": 0,
                     "conflicts": 2, "quantity_conflicts": 0,
                     "definition_conflicts": 0, "farkas_conflicts": 1}
        });
        let map = corps.as_object().unwrap();
        let d = corpus_detection("prec", Some(map), None);
        // 등급 합 4 안에 충돌 2·기한 1이 이미 들어 있어 7이 되면 안 된다.
        assert_eq!(d.total_signals(), 4);
        let expanded =
            render_expanded_detections(&["prec".to_string()], Some(map), None).unwrap();
        assert!(expanded.contains("| 기한 |"), "{expanded}");
        let summary =
            render_doc_group_summary(&["prec".to_string()], Some(map), None).unwrap();
        // 충돌·불일치 합 = 충돌 2 + 기한 1 = 3
        assert!(summary.contains("| 3 |"), "{summary}");
    }

    #[test]
    fn esc_covers_markdown_structure_chars_and_issue_link_rejects_negative() {
        assert_eq!(
            esc("_#-!\\\"'"),
            "&#95;&#35;&#45;&#33;&#92;&#34;&#39;"
        );
        assert!(!issue_link(-1, false).contains("]("));
        assert!(issue_link(3, false).contains("/issues/3"));
        assert_eq!(value_text(Some(&json!(5))), "5");
    }

    #[test]
    fn github_broken_closed_and_duplicates_are_not_counted_as_open() {
        let t = parse_dt(Some("2026-12-16T00:00:00+09:00")).unwrap();
        let items = vec![
            json!({"number": 1, "created": "2026-12-14T00:00:00+09:00", "closed": null, "pr": false, "labels": ["bug"]}),
            json!({"number": 1, "created": "2026-12-14T00:00:00+09:00", "closed": null, "pr": false, "labels": ["bug"]}),
            json!({"number": 2, "created": "2026-12-14T00:00:00+09:00", "closed": "깨짐", "pr": false, "labels": ["bug"]}),
            json!({"number": 3, "created": "2026-12-14T00:00:00+09:00", "pr": false, "labels": ["bug"]}),
        ];
        assert_eq!(open_at(&items, t, true).len(), 1);
        assert!(validate_github_items(&items).is_err());
        assert!(valid_repo("klaw-lean4/klaw-lean4"));
        assert!(!valid_repo("../outside"));
        assert!(!valid_repo("a/b/c"));
        assert!(!valid_repo("a b/c"));
    }

    #[test]
    fn apply_validates_all_items_before_writing() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_apply_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        let sha_a = "a".repeat(40);
        let sha_b = "b".repeat(40);
        let row = |sha: &str, fin: &str| {
            json!({"schema": 1, "finished": fin, "commit": sha,
                   "snapshot": {"date": "2026-12-14", "sha256": null},
                   "corpora": {"law": {"laws": 1}}, "build": {}})
        };
        let good_build = json!({"type": "build", "row": row(&sha_a, "2026-12-15T09:00:00+09:00"),
                                "detail": {"x": 1}, "findings_in_build": {}});
        let bad_failure = json!({"type": "failure", "at": "깨짐", "commit": sha_a, "snapshot": null});
        // 뒤 항목이 잘못되면 앞 항목도 반영되지 않아야 한다.
        assert!(apply(&dir, &[good_build.clone(), bad_failure]).is_err());
        assert!(!dir.join("data/metrics.jsonl").exists());
        assert!(!dir.join("data/build.json").exists());

        apply(&dir, &[good_build]).unwrap();
        let build_before = fs::read_to_string(dir.join("data/build.json")).unwrap();
        // detail 없는 빌드는 이전 build.json을 빈 객체로 덮지 않고 거부된다.
        let no_detail = json!({"type": "build", "row": row(&sha_b, "2026-12-16T09:00:00+09:00")});
        assert!(apply(&dir, &[no_detail]).is_err());
        assert_eq!(fs::read_to_string(dir.join("data/build.json")).unwrap(), build_before);
        // 가장 최근이 아닌 빌드의 세부 기록은 조용히 버려지지 않는다.
        let older = json!({"type": "build", "row": row(&sha_b, "2026-12-14T09:00:00+09:00"),
                           "detail": {"x": 2}});
        assert!(apply(&dir, &[older]).is_err());
        assert_eq!(fs::read_to_string(dir.join("data/build.json")).unwrap(), build_before);
        // 손상된 failures.jsonl은 빈 목록으로 접혀 덮이지 않는다.
        fs::write(dir.join("data/failures.jsonl"), "{깨짐\n").unwrap();
        let failure = json!({"type": "failure", "at": "2026-12-16T10:00:00+09:00",
                             "commit": sha_a, "snapshot": null});
        assert!(apply(&dir, &[failure]).is_err());
        assert_eq!(
            fs::read_to_string(dir.join("data/failures.jsonl")).unwrap(),
            "{깨짐\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn guard_reports_missing_dir_nested_git_and_symlink_cycle() {
        let missing = std::env::temp_dir().join(format!("klaw_ir_rep_nope_{}", std::process::id()));
        let _ = fs::remove_dir_all(&missing);
        assert!(!guard_dir(&missing).is_empty());

        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_guard_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub/.git")).unwrap();
        fs::write(
            dir.join("sub/.git/config"),
            format!("host {}.{}.{}.{}", 203, 0, 113, 42),
        )
        .unwrap();
        assert!(
            !guard_dir(&dir).is_empty(),
            "안쪽 .git도 검사해야 한다"
        );
        let _ = fs::remove_dir_all(&dir);

        #[cfg(unix)]
        {
            let dir = std::env::temp_dir()
                .join(format!("klaw_ir_rep_cycle_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            std::os::unix::fs::symlink(&dir, dir.join("loop")).unwrap();
            let hits = guard_dir(&dir);
            assert!(
                hits.iter().any(|h| h.contains("순환") || h.contains("상한")),
                "{hits:?}"
            );
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn render_rejects_bad_days_empty_findings_and_mismatched_build() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_bad_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        write_report_fixtures(&dir);
        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let finding = sample_finding();
        assert!(render(&dir, day, None, &[finding.clone()], 0, None).is_err());
        assert!(render(&dir, day, None, &[finding.clone()], -3, None).is_err());
        assert!(render(&dir, day, None, &[], 7, None).is_err());
        // 깨진 closed를 가진 GitHub 기록은 오류다.
        let gh = json!({"at": "2026-12-15T10:00:00+09:00", "items": [
            {"number": 1, "created": "2026-12-14T00:00:00+09:00", "closed": "깨짐",
             "pr": false, "labels": ["bug"]}
        ]});
        assert!(render(&dir, day, Some(gh), &[finding.clone()], 7, None).is_err());
        // build.json 커밋과 지표 줄 커밋이 다르면 섞어 쓰지 않는다.
        let sha_a = "a".repeat(40);
        let sha_b = "b".repeat(40);
        let row = json!({"schema": 1, "finished": "2026-12-15T09:00:00+09:00",
                         "commit": sha_a, "snapshot": {"date": "2026-12-14", "sha256": null},
                         "corpora": {"law": {"laws": 1}}, "build": {}});
        fs::write(
            dir.join("data/metrics.jsonl"),
            format!("{}\n", serde_json::to_string(&row).unwrap()),
        )
        .unwrap();
        fs::write(
            dir.join("data/build.json"),
            serde_json::to_string(&json!({"commit": sha_b})).unwrap(),
        )
        .unwrap();
        assert!(render(&dir, day, None, &[finding.clone()], 7, None).is_err());
        // 손상된 build.json도 빈 세부 기록으로 접히지 않는다.
        fs::write(dir.join("data/build.json"), "{깨짐").unwrap();
        assert!(render(&dir, day, None, &[finding.clone()], 7, None).is_err());
        // 모르는 템플릿 변수는 빈 문자열이 되지 않는다.
        fs::write(
            dir.join("data/build.json"),
            serde_json::to_string(&json!({"commit": sha_a})).unwrap(),
        )
        .unwrap();
        let tpl = fs::read_to_string(dir.join("template.md")).unwrap();
        fs::write(dir.join("template.md"), format!("{tpl}{{{{모르는변수}}}}\n")).unwrap();
        assert!(render(&dir, day, None, &[finding], 7, None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_past_date_does_not_overwrite_latest() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_past_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        write_report_fixtures(&dir);
        let finding = sample_finding();
        let newer = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let older = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        render(&dir, newer, None, &[finding.clone()], 7, Some("메모".into())).unwrap();
        let latest_before = fs::read_to_string(dir.join("reports/latest.md")).unwrap();
        render(&dir, older, None, &[finding], 7, Some("메모".into())).unwrap();
        assert!(dir.join("reports/2026-12-14.md").is_file());
        assert_eq!(
            fs::read_to_string(dir.join("reports/latest.md")).unwrap(),
            latest_before
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn known_limits_errors_and_link_handling() {
        assert!(known_limits("# 제목\n\n한계 절이 없다.\n").is_err());
        let readme = "# 제목\n\n### 한계\n\n[밖](../outside.md) [안](docs/../README2.md) \
                      [절대](/etc/passwd) #99999999999999999999999 와 #12\n";
        let out = known_limits(readme).unwrap();
        assert!(out.contains("(../outside.md)"), "{out}");
        assert!(out.contains("/blob/develop/README2.md"), "{out}");
        assert!(out.contains("(/etc/passwd)"), "{out}");
        assert!(!out.contains("#0]"), "{out}");
        assert!(out.contains("/issues/12"), "{out}");
    }

    #[test]
    fn read_comment_requires_line_markers_and_chart_handles_negative_and_legend() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_cmt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("latest.md");
        fs::write(&f, format!("본문 {START} 같은 줄\n글\n{END}\n")).unwrap();
        assert!(read_comment(&f).is_err());
        fs::write(&f, format!("머리\n{START}\n사람 글\n{END}\n꼬리\n")).unwrap();
        assert_eq!(read_comment(&f).unwrap().as_deref(), Some("사람 글"));
        let _ = fs::remove_dir_all(&dir);

        let mut pts = BTreeMap::new();
        pts.insert("음수 계열".into(), vec![Some(-10.0), Some(5.0)]);
        let svg = chart("시험", &pts, &["a".into(), "b".into()], false);
        assert!(svg.contains("-"), "{svg}");
        // 긴 범례 이름이 여럿이면 줄을 바꿔 높이가 늘어난다.
        let mut many = BTreeMap::new();
        for i in 0..6 {
            many.insert(
                format!("아주 긴 범례 이름 {i}번 계열입니다"),
                vec![Some(1.0), Some(2.0)],
            );
        }
        let svg = chart("시험", &many, &["a".into(), "b".into()], false);
        assert!(!svg.contains("height=\"280\""), "{svg}");
    }

    #[test]
    fn run_rejects_strict_argument_errors() {
        assert_eq!(run(&["-h".into(), "여분".into()]), 2);
        assert_eq!(
            run(&[
                "render".into(),
                "/tmp".into(),
                "--days".into(),
                "abc".into()
            ]),
            2
        );
        assert_eq!(
            run(&[
                "render".into(),
                "/tmp".into(),
                "--days".into(),
                "-1".into()
            ]),
            2
        );
        assert_eq!(
            run(&[
                "github".into(),
                "--repo".into(),
                "../outside".into(),
                "--out".into(),
                "/tmp/x.json".into()
            ]),
            2
        );
        assert_eq!(
            run(&[
                "github".into(),
                "--out".into(),
                "/tmp/a.json".into(),
                "--out".into(),
                "/tmp/b.json".into()
            ]),
            2
        );
        assert_eq!(run(&["guard".into(), "/tmp".into(), "여분".into()]), 2);
        assert_eq!(
            run(&["comment".into(), "/tmp/klaw-없는파일-739.md".into()]),
            1
        );
        // 지정한 findings 파일이 없으면 빈 발견으로 대체하지 않는다.
        assert_eq!(
            run(&[
                "render".into(),
                "/tmp".into(),
                "--findings".into(),
                "/tmp/klaw-없는발견-739.jsonl".into()
            ]),
            1
        );
    }

}

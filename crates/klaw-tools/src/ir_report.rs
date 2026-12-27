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
const GRADE_NOTE: &str =
    "A 구조 결함(커널 확인), B 모든 상황에서 충돌, C 증인이 있거나 읽기에 따라 충돌, M 기계적 신호";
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
            if !k.is_empty() {
                k
            } else {
                other
            }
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
            if !n.is_empty() {
                n
            } else {
                other
            }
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
        // klaw-verify 교차 검증이 방출하는 kind: 대법원 위임입법 무효 판시(--prec)·
        // 유권해석↔현행 행정규칙 충돌(--expc, 해석일자 미상 포함).
        "ultraViresInForce" => "위임입법 무효 판시 조문이 남음",
        "ultraViresAmendedAfter" => "위임입법 무효 판시 뒤 개정됨",
        "expcConflictInForce" => "유권해석 충돌 조문이 남음",
        "expcConflictAmendedAfter" => "유권해석 충돌 뒤 개정됨",
        "expcConflictDateUnknown" => "유권해석 충돌(해석일자 미상)",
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

/// 등급을 판별할 수 없는 `faults` 항목의 분류 순위.
/// `fault_grade_rank` 의 미지 등급(4)이나 충돌 분류(1..=4)와 섞이지 않도록 맨 뒤에 둔다.
const FAULT_RANK_UNGRADED: u8 = 5;

/// `build.json` `faults` 집계 키 `등급/kind` 를 (등급, kind) 로 나눈다.
/// 등급이 `A`/`B`/`C`/`M` 이고 kind 가 비어 있지 않을 때만 나누며, 슬래시가 없거나
/// 형식이 어긋나면 등급 없음(`""`)으로 두고 키 전체를 kind 로 본다 (#1184 validNB-2).
/// 예전 `splitn(2, '/')` 는 슬래시 없는 키에서 키 전체를 등급과 kind 양쪽에 넣어
/// `등급 kind` 라벨을 중복시키고 rank 4 로 떨어뜨렸다.
/// 첫 슬래시에서만 나누므로(`split_once`) kind 에 슬래시가 남을 수 있다 — `A/sub/kind` 는
/// ("A", "sub/kind") 로 분리된다.
fn split_fault_key(k: &str) -> (&str, &str) {
    match k.split_once('/') {
        Some((gr, nm)) if matches!(gr, "A" | "B" | "C" | "M") && !nm.is_empty() => (gr, nm),
        _ => ("", k),
    }
}

/// `faults` 집계값을 (건수, 무효 사유) 로 분류한다 (#1184 validNB-1).
/// `build.json` 생산자 계약(`validate_count_map`)은 음이 아닌 정수만 허용한다.
/// - 양의 정수: 건수 그대로, 무효 사유 없음.
/// - 0: 결함 없음이므로 `None`(표시 제외).
/// - 음수(비양수): 0 과 구분해 무효 사유를 남기고 1건으로 센다.
/// - 정수가 아닌 값(문자열·실수·null·불리언·배열·객체): 0 으로 접지 않고 무효 사유를 남긴다.
///
/// 무효 항목을 조용히 버리면 `breakdown` 은 비고 `m = Some(0)`·`measured = true` 가 되어
/// "측정했는데 검출 0건"으로 위장된다. 무효 항목은 1건으로 세어 등급 합계(`a`/`b`/`c`/`m`)와
/// `breakdown` 합계가 서로 맞도록 한다.
fn fault_count(v: &Value) -> Option<(i64, Option<String>)> {
    match v.as_i64() {
        Some(n) if n > 0 => Some((n, None)),
        Some(0) => None,
        Some(n) => Some((1, Some(format!("비양수 집계값 {n}")))),
        None => Some((1, Some(format!("비정수 집계값 {v}")))),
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
    has_sem_metrics: bool,
    conflicts: i64,
    qty_conflicts: i64,
    def_conflicts: i64,
    farkas_conflicts: i64,
    /// 등급을 판별할 수 없는 `faults` 항목 건수. 등급 열(`a`..`m`)에는 넣지 않지만
    /// `total_signals` 에는 포함해 검출 0건으로 묻히지 않게 한다.
    unranked_faults: i64,
    /// `(rank, label, count)` 목록 (구조 결함 + 충돌·수치·정의·기한)
    breakdown: Vec<(u8, String, i64)>,
}

impl CorpusDet {
    /// 등급 지표나 충돌·불일치 지표가 하나라도 실제로 측정됐는가.
    /// 지표가 없거나 값이 모두 null 이면 미측정이다 (#912).
    fn detection_measured(&self) -> bool {
        self.a.is_some()
            || self.b.is_some()
            || self.c.is_some()
            || self.m.is_some()
            || self.has_sem_metrics
    }

    fn total_signals(&self) -> i64 {
        self.a.unwrap_or(0)
            + self.b.unwrap_or(0)
            + self.c.unwrap_or(0)
            + self.m.unwrap_or(0)
            + self.unranked_faults
            + self.conflicts
            + self.qty_conflicts
            + self.def_conflicts
            + self.farkas_conflicts
    }
}

/// 비객체 `faults` 값(코퍼스 값·루트)의 무효 라벨 (#1184 validNB-1 재검증).
/// breakdown·구조표·루트 섹션이 같은 문구를 써서 어느 쪽에서도 검출 0건으로
/// 위장되지 않게 한다.
fn faults_invalid_label(scope: &str, v: &Value) -> String {
    format!("faults {scope} 무효 (비객체 값 {v})")
}

fn corpus_detection(
    c: &str,
    metrics_corps: Option<&serde_json::Map<String, Value>>,
    build_faults: Option<&serde_json::Map<String, Value>>,
) -> CorpusDet {
    let m = metrics_corps
        .and_then(|mc| mc.get(c))
        .and_then(Value::as_object);
    let fm_raw = build_faults.and_then(|bf| bf.get(c));
    let fm = fm_raw.and_then(Value::as_object);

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
    let mut fault_b = 0i64;
    let mut fault_c = 0i64;
    let mut fault_m = 0i64;
    let mut fault_unranked = 0i64;
    let mut breakdown: Vec<(u8, String, i64)> = Vec::new();
    // 코퍼스 값이 객체가 아니면(문자열·배열·숫자·null 등) 침묵 탈락시키지 않는다
    // (#1184 validNB-1 재검증). 등급을 알 수 없으므로 unranked 무효 1건으로 세어
    // breakdown 비움 + total_signals=0 인 "검출 0건" 위장을 막는다.
    if let Some(v) = fm_raw.filter(|v| !v.is_object()) {
        fault_unranked += 1;
        breakdown.push((FAULT_RANK_UNGRADED, faults_invalid_label("코퍼스 값", v), 1));
    }
    if let Some(fmap) = fm {
        for (k, v) in fmap {
            let Some((n, invalid)) = fault_count(v) else {
                continue;
            };
            let (gr, nm) = split_fault_key(k);
            let (rank, base) = if gr.is_empty() {
                fault_unranked += n;
                (FAULT_RANK_UNGRADED, kind_name(nm).to_string())
            } else {
                if gr == "A" {
                    fault_a += n;
                } else if gr == "B" {
                    fault_b += n;
                } else if gr == "C" {
                    fault_c += n;
                } else if gr == "M" {
                    fault_m += n;
                }
                (fault_grade_rank(gr), format!("{gr} {}", kind_name(nm)))
            };
            let note = match (gr.is_empty(), invalid) {
                (true, Some(why)) => format!("등급 표기 없음, {why}"),
                (true, None) => "등급 표기 없음".to_string(),
                (false, Some(why)) => why,
                (false, None) => String::new(),
            };
            let label = if note.is_empty() {
                base
            } else {
                format!("{base} ({note})")
            };
            breakdown.push((rank, label, n));
        }
    }

    let a = m
        .and_then(|o| o.get("grade_a"))
        .and_then(Value::as_i64)
        .or_else(|| fm_raw.map(|_| fault_a));
    // B·C 등급도 A·M 과 같이 `faults` 집계로 폴백한다 (#1184 validNB-1).
    // metrics 행이 없거나 `grade_b`/`grade_c` 가 null 인 코퍼스에 `B/*`·`C/*` faults 만 있으면
    // b·c 가 None 으로 남아 breakdown 은 비지 않는데 total_signals()==0 이 되는 모순이 생긴다.
    let b = m
        .and_then(|o| o.get("grade_b"))
        .and_then(Value::as_i64)
        .or_else(|| fm_raw.map(|_| fault_b));
    let c_gr = m
        .and_then(|o| o.get("grade_c"))
        .and_then(Value::as_i64)
        .or_else(|| fm_raw.map(|_| fault_c));
    let m_gr = m
        .and_then(|o| o.get("grade_m"))
        .and_then(Value::as_i64)
        .or_else(|| fm_raw.map(|_| fault_m));

    let has_sem_metrics = [
        "conflicts",
        "quantity_conflicts",
        "definition_conflicts",
        "farkas_conflicts",
    ]
    .iter()
    .any(|k| m.and_then(|o| o.get(*k)).and_then(Value::as_i64).is_some());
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
    breakdown.sort_by(|x, y| {
        x.0.cmp(&y.0)
            .then_with(|| y.2.cmp(&x.2))
            .then_with(|| x.1.cmp(&y.1))
    });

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
        has_sem_metrics,
        conflicts,
        qty_conflicts,
        def_conflicts,
        farkas_conflicts,
        unranked_faults: fault_unranked,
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

fn fault_key_rank(k: &str) -> u8 {
    let (gr, _) = split_fault_key(k);
    if gr.is_empty() {
        FAULT_RANK_UNGRADED
    } else {
        fault_grade_rank(gr)
    }
}

/// "구조 검사별 신호 수" 표를 렌더링한다 (#1184 validNB-1).
///
/// `corpus_detection` 의 breakdown 과 같은 입력(`faults`)을 같은 규칙으로 읽어야 한다.
/// 예전 표는 `splitn(2, '/')` + `unwrap_or(0)` 를 따로 써서 슬래시 없는 키는 등급 열에
/// kind 원문이 중복되고, 비정수 집계값은 0 으로 침묵하고, 음수는 원문 그대로 표시되며
/// 합계에서 차감됐다. 이제 `split_fault_key` + `fault_count` 를 재사용해 등급 표기 없음·
/// 무효 사유 라벨과 건수(무효 항목 1건)를 breakdown 과 일치시킨다.
/// 코퍼스 수에 따라 열 구성만 달라지고(<=6: 코퍼스별 열, >6: 대분류 4열 + 합계)
/// 행 라벨·건수 규칙은 두 분기가 공유한다.
fn render_structure_fault_table(faults: &serde_json::Map<String, Value>) -> String {
    let mut cs: Vec<&String> = faults.keys().collect();
    cs.sort_by(|a, b| corpus_sort_key(a).cmp(&corpus_sort_key(b)));
    // kind별 합계와 무효 사유(중복 제거, 코퍼스 순서 유지).
    let mut kind_totals: BTreeMap<String, i64> = BTreeMap::new();
    let mut kind_notes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // 비객체 코퍼스 값은 breakdown 과 같은 무효 라벨 행으로 남긴다 (#1184 validNB-1
    // 재검증). 예전에는 해당 코퍼스 열이 전부 0으로만 보여 검출 0건으로 위장됐다.
    let invalid_corpora: Vec<(&String, &Value)> = cs
        .iter()
        .filter(|c| !faults[**c].is_object())
        .map(|c| (*c, &faults[*c]))
        .collect();
    for c in &cs {
        if let Some(fm) = faults[*c].as_object() {
            for (k, v) in fm {
                let Some((n, invalid)) = fault_count(v) else {
                    continue;
                };
                *kind_totals.entry(k.clone()).or_insert(0) += n;
                if let Some(why) = invalid {
                    let notes = kind_notes.entry(k.clone()).or_default();
                    if !notes.contains(&why) {
                        notes.push(why);
                    }
                }
            }
        }
    }
    let mut kinds: Vec<(String, i64)> = kind_totals.into_iter().collect();
    kinds.sort_by(|a, b| {
        fault_key_rank(&a.0)
            .cmp(&fault_key_rank(&b.0))
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    // (등급 열, 검사 열): breakdown 라벨과 같은 사유 표기를 쓴다.
    let label_of = |k: &String| -> (String, String) {
        let (gr, nm) = split_fault_key(k);
        let mut notes: Vec<String> = Vec::new();
        if gr.is_empty() {
            notes.push("등급 표기 없음".to_string());
        }
        if let Some(invalid) = kind_notes.get(k) {
            notes.extend(invalid.iter().cloned());
        }
        let base = kind_name(nm).to_string();
        let label = if notes.is_empty() {
            base
        } else {
            format!("{base} ({})", notes.join(", "))
        };
        (gr.to_string(), esc(&label))
    };
    let cell_of = |c: &String, k: &String| -> i64 {
        faults[c]
            .as_object()
            .and_then(|m| m.get(k))
            .and_then(|v| fault_count(v))
            .map(|(n, _)| n)
            .unwrap_or(0)
    };
    if cs.len() <= 6 {
        let mut head: Vec<String> = vec!["등급".into(), "검사".into()];
        for c in &cs {
            head.push(corpus_name(c).into());
        }
        let head_refs: Vec<&str> = head.iter().map(String::as_str).collect();
        let mut frows = Vec::new();
        for (k, _) in &kinds {
            let (gr, label) = label_of(k);
            let mut row = vec![gr, label];
            for c in &cs {
                row.push(fmt_comma(cell_of(c, k)));
            }
            frows.push(row);
        }
        for (c, v) in &invalid_corpora {
            let mut row = vec![String::new(), esc(&faults_invalid_label("코퍼스 값", v))];
            for col in &cs {
                row.push(fmt_comma(if col == c { 1 } else { 0 }));
            }
            frows.push(row);
        }
        let right: Vec<usize> = (2..2 + cs.len()).collect();
        table(&head_refs, &frows, &right)
    } else {
        // 코퍼스가 많을 때는 문서 대분류 4열 + 합계로 묶어 가로 폭발을 막는다.
        let mut frows = Vec::new();
        for (k, tot) in &kinds {
            let (gr, label) = label_of(k);
            let mut buckets = [0i64; 4];
            for c in &cs {
                buckets[macro_bucket(c)] += cell_of(c, k);
            }
            frows.push(vec![
                gr,
                label,
                fmt_comma(buckets[0]),
                fmt_comma(buckets[1]),
                fmt_comma(buckets[2]),
                fmt_comma(buckets[3]),
                fmt_comma(*tot),
            ]);
        }
        for (c, v) in &invalid_corpora {
            let mut buckets = [0i64; 4];
            buckets[macro_bucket(c)] = 1;
            frows.push(vec![
                String::new(),
                esc(&faults_invalid_label("코퍼스 값", v)),
                fmt_comma(buckets[0]),
                fmt_comma(buckets[1]),
                fmt_comma(buckets[2]),
                fmt_comma(buckets[3]),
                fmt_comma(1),
            ]);
        }
        table(
            &[
                "등급",
                "검사",
                "법령·자치법규",
                "결정·판례·해석·심판",
                "기관·별표·조약",
                "시행일·관계·용어",
                "합계",
            ],
            &frows,
            &[2, 3, 4, 5, 6],
        )
    }
}

/// "구조 검사별 신호 수" 섹션 (#1184 validNB-1 재검증).
/// `faults` 루트 자체가 객체가 아니면 섹션을 통째로 빼지 않고 무효 1건 행으로
/// 표시한다. 루트가 없으면(`None`) 기존처럼 섹션을 만들지 않는다.
fn render_faults_section(faults: Option<&Value>) -> Option<String> {
    match faults {
        None => None,
        Some(Value::Object(map)) => Some(format!(
            "### 구조 검사별 신호 수\n\n{}",
            render_structure_fault_table(map)
        )),
        Some(other) => {
            let label = faults_invalid_label("루트", other);
            Some(format!(
                "### 구조 검사별 신호 수\n\n{label} — 검출 건수를 셀 수 없어 무효 1건으로 표시한다. 위 검출 요약의 0건은 측정 결과가 아니다.\n\n{}",
                table(
                    &["등급", "검사", "합계"],
                    &[vec![String::new(), esc(&label), fmt_comma(1)]],
                    &[2],
                )
            ))
        }
    }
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
            // 그룹 합계가 유형별 내역(기한 모순 포함)과 합치하도록 farkas_conflicts 도 더한다 (#912).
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
        bk.sort_by(|x, y| {
            x.0.cmp(&y.0)
                .then_with(|| y.2.cmp(&x.2))
                .then_with(|| x.1.cmp(&y.1))
        });

        rows.push(vec![
            g.name.into(),
            fmt_comma(cs.len() as i64),
            format!(
                "{}/{}",
                fmt_comma(det_corps as i64),
                fmt_comma(cs.len() as i64)
            ),
            if has_refs {
                p2(pct(Some(refs_ok), Some(refs)))
            } else {
                "모름".into()
            },
            if has_parse {
                p2(pct(Some(parsed), Some(units)))
            } else {
                "미측정".into()
            },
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
                "문서 종류",
                "코퍼스",
                "검출 코퍼스",
                "유효 인용률",
                "IR 파싱률",
                "A",
                "B",
                "C",
                "M",
                "충돌·불일치",
                "주요 검출 유형",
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
    let mut unmeasured_by_group: BTreeMap<DocGroup, Vec<String>> = BTreeMap::new();
    for c in expanded {
        let g = doc_group(c);
        let d = corpus_detection(c, metrics_corps, build_faults);
        if !d.detection_measured() {
            unmeasured_by_group
                .entry(g)
                .or_default()
                .push(corpus_name(c).to_string());
            continue;
        }
        if d.total_signals() == 0 {
            clean_by_group
                .entry(g)
                .or_default()
                .push(corpus_name(c).to_string());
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
            fmt_breakdown(&d.breakdown, 6),
        ]);
    }
    let mut out = vec!["### 확장 문서 종류별 검출 상세".to_string()];
    if rows.is_empty() {
        out.push("확장 문서 종류에서 검출된 신호가 없습니다.".into());
    } else {
        out.push(table(
            &[
                "문서 종류",
                "코퍼스",
                "A",
                "B",
                "C",
                "M",
                "충돌",
                "수치",
                "정의",
                "검출 결함 내역",
            ],
            &rows,
            &[2, 3, 4, 5, 6, 7, 8],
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
    if !unmeasured_by_group.is_empty() {
        let parts: Vec<String> = unmeasured_by_group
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
        out.push(format!(
            "미측정 확장 코퍼스(검출 0건과 구분): {}.",
            parts.join(" · ")
        ));
    }
    Some(out.join("\n\n"))
}

fn render_expanded_samples(
    build_samples: Option<&serde_json::Map<String, Value>>,
) -> Option<String> {
    let smap = build_samples?;
    let mut by_group: BTreeMap<DocGroup, Vec<(&String, Vec<&Value>)>> = BTreeMap::new();
    let mut keys: Vec<&String> = smap.keys().filter(|c| doc_group(c).expanded).collect();
    keys.sort_by(|a, b| corpus_sort_key(a).cmp(&corpus_sort_key(b)));
    for c in keys {
        let Some(arr) = smap[c].as_array() else {
            continue;
        };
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
            let ra =
                a.1.first()
                .and_then(|v| v.get("grade").and_then(Value::as_str))
                .map(fault_grade_rank)
                .unwrap_or(9);
            let rb =
                b.1.first()
                .and_then(|v| v.get("grade").and_then(Value::as_str))
                .map(fault_grade_rank)
                .unwrap_or(9);
            ra.cmp(&rb)
                .then_with(|| corpus_sort_key(a.0).cmp(&corpus_sort_key(b.0)))
        });

        let mut picked: Vec<(&String, &Value)> = Vec::new();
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
                    picked.push((c, item));
                }
            }
        }
        if picked.is_empty() {
            continue;
        }
        picked.sort_by(|a, b| {
            let ra =
                a.1.get("grade")
                    .and_then(Value::as_str)
                    .map(fault_grade_rank)
                    .unwrap_or(9);
            let rb =
                b.1.get("grade")
                    .and_then(Value::as_str)
                    .map(fault_grade_rank)
                    .unwrap_or(9);
            ra.cmp(&rb)
                .then_with(|| corpus_sort_key(a.0).cmp(&corpus_sort_key(b.0)))
        });

        let mut rows = Vec::new();
        for (c, item) in picked {
            let grade = item.get("grade").and_then(Value::as_str).unwrap_or("-");
            let kind_raw = item.get("kind").and_then(Value::as_str).unwrap_or("");
            let law = item.get("law").and_then(Value::as_str).unwrap_or("");
            let art = item.get("art").and_then(Value::as_str).unwrap_or("");
            let summary = item.get("summary").and_then(Value::as_str).unwrap_or("");
            let loc = if art.is_empty() {
                esc(law)
            } else {
                format!("{} · {}", esc(law), esc(art))
            };
            rows.push(vec![
                esc(corpus_name(c)),
                esc(grade),
                esc(kind_name(kind_raw)),
                loc,
                esc(summary),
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
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

fn fmt_opt(v: Option<i64>) -> String {
    v.map(fmt_comma).unwrap_or_else(|| "모름".into())
}

fn pct(a: Option<i64>, b: Option<i64>) -> Option<f64> {
    let (a, b) = (a?, b?);
    if b == 0 {
        None
    } else {
        Some(100.0 * (a as f64) / (b as f64))
    }
}

fn p2(v: Option<f64>) -> String {
    match v {
        None => "모름".into(),
        Some(x) => {
            let capped = if (x - 100.0).abs() < 1e-12 {
                100.0
            } else {
                x.min(99.99)
            };
            format!("{capped:.2}%")
        }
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
    let seg = if pr { "pull" } else { "issues" };
    format!("[#{n}]({URL}/{seg}/{n})")
}

fn parse_dt(s: Option<&str>) -> Option<DateTime<chrono::FixedOffset>> {
    let raw = s?;
    DateTime::parse_from_rfc3339(raw).ok()
}

/// RFC3339 시각을 한국 시각 날짜(YYYY-MM-DD)로 바꾼다. 문자열 앞 10자만 자르면
/// `2026-12-14T20:00:00Z`(KST 12-15 05:00)가 12-14 로 찍혀 기간 경계와 어긋난다(#929).
fn kst_date_label(s: &str) -> String {
    match DateTime::parse_from_rfc3339(s) {
        Ok(dt) => dt.with_timezone(&M::kst()).format("%Y-%m-%d").to_string(),
        Err(_) => char_slice(s, 0, 10),
    }
}

/// RFC3339 시각을 한국 시각 월-일(MM-DD)로 바꾼다(차트 눈금).
fn kst_month_day_label(s: &str) -> String {
    match DateTime::parse_from_rfc3339(s) {
        Ok(dt) => dt.with_timezone(&M::kst()).format("%m-%d").to_string(),
        Err(_) => {
            if s.chars().count() >= 10 {
                char_slice(s, 5, 10)
            } else {
                s.to_string()
            }
        }
    }
}

/// RFC3339 시각을 한국 시각 일시(YYYY-MM-DD HH:MM)로 바꾼다(실패 기록·GitHub 읽은 때).
fn kst_datetime_label(s: &str) -> String {
    match DateTime::parse_from_rfc3339(s) {
        Ok(dt) => dt.with_timezone(&M::kst()).format("%Y-%m-%d %H:%M").to_string(),
        Err(_) => char_slice(s, 0, 16).replace('T', " "),
    }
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

fn open_at<'a>(
    items: &'a [Value],
    t: DateTime<chrono::FixedOffset>,
    bug_only: bool,
) -> Vec<&'a Value> {
    items
        .iter()
        .filter(|x| {
            if x.get("pr").and_then(Value::as_bool).unwrap_or(false) {
                return false;
            }
            if bug_only && !has_bug_label(x) {
                return false;
            }
            let Some(created) = parse_dt(x.get("created").and_then(Value::as_str)) else {
                return false;
            };
            if created >= t {
                return false;
            }
            match parse_dt(x.get("closed").and_then(Value::as_str)) {
                None => true,
                Some(closed) => closed >= t,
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
    items
        .iter()
        .filter(|x| {
            if x.get("pr").and_then(Value::as_bool).unwrap_or(false) != pr {
                return false;
            }
            match parse_dt(x.get(key).and_then(Value::as_str)) {
                Some(dt) => dt >= start && dt < end,
                None => false,
            }
        })
        .collect()
}

fn gh_failed(gh: &Value) -> String {
    let at = gh.get("at").and_then(Value::as_str).unwrap_or("없음");
    let at_short = char_slice(at, 0, 16).replace('T', " ");
    let err = gh
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("읽지 못함");
    format!("갱신 실패({at_short}: {})", esc(err))
}

pub fn fetch_github(repo: &str) -> Value {
    let at = Utc::now()
        .with_timezone(&M::kst())
        .format("%Y-%m-%dT%H:%M:%S%:z")
        .to_string();
    let mut items = Vec::new();
    let mut page = 1usize;
    loop {
        let out = Command::new("gh")
            .args([
                "api",
                &format!("repos/{repo}/issues?state=all&per_page=100&page={page}"),
            ])
            .output();
        let Ok(o) = out else {
            return json!({"at": at, "error": "GitHub API 를 읽지 못함"});
        };
        if !o.status.success() {
            return json!({"at": at, "error": "GitHub API 를 읽지 못함"});
        }
        let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&o.stdout) else {
            return json!({"at": at, "error": "GitHub API 를 읽지 못함"});
        };
        let count = arr.len();
        for x in arr {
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
pub fn chart(
    title: &str,
    points: &BTreeMap<String, Vec<Option<f64>>>,
    labels: &[String],
    is_pct: bool,
) -> String {
    let ordered: Vec<(String, Vec<Option<f64>>)> =
        points.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    chart_ordered(title, &ordered, labels, is_pct)
}

fn chart_ordered(
    title: &str,
    points: &[(String, Vec<Option<f64>>)],
    labels: &[String],
    is_pct: bool,
) -> String {
    let (w, h, left, right, top, bottom) = (
        720.0_f64, 280.0_f64, 72.0_f64, 130.0_f64, 64.0_f64, 40.0_f64,
    );
    let series_colors = ["#257de0", "#f47230", "#00b894", "#f2a600"];
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for (_, vs) in points {
        for v in vs.iter().flatten() {
            lo = lo.min(*v);
            hi = hi.max(*v);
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
    lo = (lo - pad).max(0.0);
    hi += pad;
    let k = (labels.len().saturating_sub(1)).max(1) as f64;
    let x_pos =
        |i: usize| left + (w - left - right) * if labels.len() > 1 { i as f64 / k } else { 0.5 };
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
    for (j, (s, vs)) in points.iter().enumerate() {
        let c = series_colors[j % series_colors.len()];
        if points.len() > 1 {
            o.push(format!(
                r##"<rect x="{lx}" y="36" width="10" height="10" rx="2" fill="{c}"/>"##
            ));
            o.push(format!(
                r##"<text x="{:.1}" y="45.0" fill="#666666" font-size="12" text-anchor="start">{}</text>"##,
                lx + 16.0,
                esc(s)
            ));
            lx += 40.0 + 13.0 * (s.chars().count() as f64);
        }
        let mut run = Vec::new();
        for (i, v) in vs.iter().enumerate() {
            if let Some(val) = v {
                run.push(format!("{:.1},{:.1}", x_pos(i), y_pos(*val)));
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
            if let Some(val) = v {
                o.push(format!(
                    r##"<circle cx="{:.1}" cy="{:.1}" r="4" fill="{c}" stroke="#ffffff" stroke-width="2"/>"##,
                    x_pos(i),
                    y_pos(*val)
                ));
                last_known = Some((i, *val));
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
    let sc = text.matches(START).count();
    let ec = text.matches(END).count();
    if sc != 1 || ec != 1 {
        return Err(format!(
            "{}: 코멘트의 시작·끝 줄이 없거나 여러 번 나옴. 사람이 쓴 글을 잃지 않게 멈춤",
            path.display()
        ));
    }
    let si = text.find(START).unwrap();
    let ei = text.find(END).unwrap();
    if si > ei {
        return Err(format!("{}: 코멘트 시작·끝 순서 오류", path.display()));
    }
    let inner = &text[si + START.len()..ei];
    Ok(Some(inner.trim_matches('\n').to_string()))
}

/// apply 가 받아들이는 항목인지 검사한다. 형식 오류 항목 하나가 배치 전체를 막고
/// 앞 항목만 부분 적용되던 문제를 막기 위해 반영 전에 모든 항목을 검사한다 (#915).
pub fn apply_item_problem(it: &Value) -> Option<String> {
    let Some(obj) = it.as_object() else {
        return Some("JSON 객체가 아님".into());
    };
    let typ = obj.get("type").and_then(Value::as_str).unwrap_or("");
    match typ {
        "build" => match obj.get("row") {
            Some(row) => {
                let errs = M::check_row(row);
                if errs.is_empty() {
                    None
                } else {
                    Some(format!("build 항목 row 형식 오류: {}", errs.join("; ")))
                }
            }
            None => Some("build 항목에 row 없음".into()),
        },
        "failure" => {
            let commit = obj.get("commit").and_then(Value::as_str).unwrap_or("");
            if M::is_sha40(commit) {
                None
            } else {
                Some("failure 항목의 commit 이 40자리 SHA 가 아님".into())
            }
        }
        "" => Some("type 없음".into()),
        other => Some(format!("알 수 없는 type: {other}")),
    }
}

pub fn apply(dir: &Path, items: &[Value]) -> Result<(), String> {
    // 형식 오류 항목이 하나라도 있으면 아무것도 반영하지 않는다 (#915).
    for (i, it) in items.iter().enumerate() {
        if let Some(why) = apply_item_problem(it) {
            return Err(format!("{}번째 항목: {why}", i + 1));
        }
    }
    let data = dir.join("data");
    for it in items {
        let typ = it.get("type").and_then(Value::as_str).unwrap_or("");
        if typ == "build" {
            let row = it.get("row").ok_or("row 없음")?;
            M::upsert(&data.join("metrics.jsonl"), row)?;
            let rows = M::read_rows(&data.join("metrics.jsonl"))?;
            if let Some(last) = rows.last() {
                if M::row_key(last) == M::row_key(row) {
                    let mut b = it
                        .get("detail")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    b.insert(
                        "commit".into(),
                        row.get("commit").cloned().unwrap_or(Value::Null),
                    );
                    b.insert(
                        "findings_in_build".into(),
                        it.get("findings_in_build").cloned().unwrap_or(json!({})),
                    );
                    let txt =
                        serde_json::to_string_pretty(&Value::Object(b)).unwrap_or_default() + "\n";
                    M::write_atomic(&data.join("build.json"), &txt)?;
                }
            }
        } else if typ == "failure" {
            let mut old = M::records(&data.join("failures.jsonl")).unwrap_or_default();
            let f = json!({
                "at": it.get("at").cloned().unwrap_or(Value::Null),
                "commit": it.get("commit").cloned().unwrap_or(Value::Null),
                "snapshot": it.get("snapshot").cloned().unwrap_or(Value::Null),
            });
            if !old.contains(&f) {
                old.push(f);
                old.sort_by(|a, b| {
                    a.get("at")
                        .and_then(Value::as_str)
                        .cmp(&b.get("at").and_then(Value::as_str))
                });
                let body = old
                    .iter()
                    .map(|x| serde_json::to_string(x).unwrap_or_default() + "\n")
                    .collect::<String>();
                M::write_atomic(&data.join("failures.jsonl"), &body)?;
            }
        } else {
            return Err("빌드 기록의 꼴이 아님".into());
        }
    }
    Ok(())
}

pub fn guard_dir(dir: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    fn walk(root: &Path, cur: &Path, hits: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(cur) else { return };
        let mut ents: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        ents.sort();
        for p in ents {
            if p.file_name().and_then(|s| s.to_str()) == Some(".git") {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, hits);
            } else if p.is_file() {
                if let Ok(bytes) = fs::read(&p) {
                    let text = String::from_utf8_lossy(&bytes);
                    let found = sensitive_guard::check_text(&text);
                    let rel = p.strip_prefix(root).unwrap_or(&p).display();
                    for lbl in found {
                        hits.push(format!("{rel}: {lbl}"));
                    }
                }
            }
        }
    }
    walk(dir, dir, &mut hits);
    hits
}

fn known_limits(readme: &str) -> String {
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
    let text = if out.is_empty() {
        "문서에서 한계 절을 찾지 못했습니다.".to_string()
    } else {
        out.join("\n\n")
    };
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
            {
                c[0].to_string()
            } else {
                format!("]({URL}/blob/develop/{target})")
            }
        })
        .into_owned();
    let text = rx_issue
        .replace_all(&text, |c: &regex::Captures| {
            let num = c[2].parse::<i64>().unwrap_or(0);
            format!("{}{}", &c[1], issue_link(num, false))
        })
        .into_owned();
    let text = text.replace("{{", "&#123;&#123;").replace("{%", "&#123;%");
    text.lines()
        .map(|ln| format!("> {ln}").trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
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

/// 작업 디렉터리의 템플릿을 먼저, 없으면 저장소 루트의 템플릿을 읽는다. 둘 다 없으면 오류다.
fn load_report_template(cwd_path: &Path, repo_path: &Path) -> Result<String, String> {
    let tpl = match fs::read_to_string(cwd_path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::read_to_string(repo_path)
            .map_err(|e2| {
                format!(
                    "보고서 템플릿을 읽지 못함 ({}: {e}; {}: {e2})",
                    cwd_path.display(),
                    repo_path.display()
                )
            })?,
        Err(e) => {
            return Err(format!(
                "보고서 템플릿을 읽지 못함 ({}): {e}",
                cwd_path.display()
            ))
        }
    };
    // 자리표시자 11개가 전부 있어야 하고, 모르는 자리표시자는 빈 문자열로
    // 삭제하지 않고 거부한다(사람 코멘트 유실 방지, #990 리뷰).
    const REQUIRED: &[&str] = &[
        "date",
        "period",
        "build_line",
        "summary",
        "series",
        "fields",
        "findings",
        "limits",
        "progress",
        "comment",
        "sources",
    ];
    let mut seen: Vec<String> = Vec::new();
    let mut rest = tpl.as_str();
    while let Some(start) = rest.find("{{") {
        let Some(end) = rest[start + 2..].find("}}") else {
            return Err("보고서 템플릿에 닫히지 않은 자리표시자가 있습니다".into());
    };
        seen.push(rest[start + 2..start + 2 + end].trim().to_string());
        rest = &rest[start + 2 + end + 2..];
    }
    for name in &seen {
        if !REQUIRED.contains(&name.as_str()) {
            return Err(format!(
                "보고서 템플릿에 모르는 자리표시자가 있습니다: {{{{{name}}}}}"
            ));
        }
    }
    let missing: Vec<&str> = REQUIRED
        .iter()
        .copied()
        .filter(|k| !seen.iter().any(|s| s == k))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "보고서 템플릿에 필수 자리표시자가 없습니다: {}",
            missing.join(", ")
        ));
    }
    Ok(tpl)
}

pub fn render(
    dir: &Path,
    day: NaiveDate,
    github: Option<Value>,
    findings: &[Value],
    days: i64,
    comment_override: Option<String>,
) -> Result<String, String> {
    if !(1..=36_500).contains(&days) {
        return Err(format!("--days 범위 오류: {days} (1~36500)"));
    }
    let kst = M::kst();
    let next_day = day
        .succ_opt()
        .ok_or_else(|| format!("--date 가 날짜 표현 범위를 넘음: {day}"))?;
    let end_dt = kst
        .from_local_datetime(&next_day.and_hms_opt(0, 0, 0).unwrap())
        .single()
        .ok_or_else(|| format!("날짜 경계를 계산할 수 없음: {day}"))?;
    let start_dt = end_dt
        .checked_sub_signed(Duration::days(days))
        .ok_or_else(|| format!("기간 시작을 계산할 수 없음: {day} - {days}일"))?;
    // 템플릿 검사를 데이터 쓰기 전에 끝낸다. 실패 시 부분 적용 상태를 남기지 않는다.
    let tpl_path = std::path::Path::new("docs/ir-report/template.md");
    let repo_tpl =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/ir-report/template.md");
    let tpl = load_report_template(tpl_path, &repo_tpl)?;
    let reports = dir.join("reports");
    let latest_path = reports.join("latest.md");
    let target_report = reports.join(format!("{day}.md"));
    // 더 새로운 날짜의 보고서가 이미 있으면 이 렌더는 과거 보고서를 고치는 것이다 (#915).
    // 디렉터리가 없는 첫 렌더만 false 로 보고, 나머지 읽기 오류는 실패로 닫는다.
    let has_newer = match fs::read_dir(&reports) {
        Ok(entries) => {
            let mut newer = false;
            for entry in entries {
                let entry = entry.map_err(|e| {
                    format!("보고서 디렉터리 항목 읽기 실패 {}: {e}", reports.display())
                })?;
                if entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.strip_suffix(".md"))
                    .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                    .is_some_and(|d| d > day)
                {
                    newer = true;
                }
            }
            newer
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(format!(
                "보고서 디렉터리 읽기 실패 {}: {e}",
                reports.display()
            ));
        }
    };
    let comment = match comment_override {
        Some(c) => c,
        None => {
            // 과거 보고서를 렌더할 때는 최신 보고서의 코멘트를 가져오지 않고
            // 그 날짜 보고서의 코멘트를 유지한다(대상 파일이 없으면 빈 코멘트) (#915).
            if has_newer {
                if target_report.is_file() {
                    read_comment(&target_report)?.unwrap_or_default()
                } else {
                    String::new()
                }
            } else {
                read_comment(&latest_path)?.unwrap_or_default()
            }
        }
    };
    let errs = ir_findings::check(findings);
    if !errs.is_empty() {
        return Err(format!("발견 목록 검사 실패: {}", errs.join("; ")));
    }
    let data = dir.join("data");
    let build = M::load_obj(&data.join("build.json")).unwrap_or_default();
    let known = build
        .get("findings_in_build")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut marked_items: Vec<Value> = Vec::with_capacity(findings.len());
    let mut marked = String::new();
    for f in findings {
        let mut obj = f.as_object().cloned().unwrap_or_default();
        let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
        obj.insert(
            "in_build".into(),
            known.get(id).cloned().unwrap_or(Value::Null),
        );
        let v = Value::Object(obj);
        marked.push_str(&serde_json::to_string(&v).unwrap_or_default());
        marked.push('\n');
        marked_items.push(v);
    }
    M::write_atomic(&data.join("findings.jsonl"), &marked)?;

    let rows: Vec<Value> = M::read_rows(&data.join("metrics.jsonl"))?
        .into_iter()
        .filter(|r| {
            r.get("finished")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt < end_dt)
                .unwrap_or(false)
        })
        .collect();
    let failures = M::records(&data.join("failures.jsonl")).unwrap_or_default();
    let gh = github.unwrap_or_else(|| json!({"at": null, "error": "읽지 않음"}));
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
            kst_date_label(fin),
            commit_link(commit)
        )
    } else {
        "아직 기록된 전체 빌드가 없습니다.".into()
    };

    // 1. 한 쪽 요약
    let last_r = rows.last();
    let prev_r = if rows.len() > 1 {
        Some(&rows[rows.len() - 2])
    } else {
        None
    };
    let since = prev_r
        .and_then(|p| p.get("finished").and_then(Value::as_str))
        .map(|s| format!("앞 빌드({})", kst_date_label(s)))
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
        if has_non_core {
            "전체 유효 인용률".into()
        } else {
            "유효 인용률".into()
        },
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
        format!(
            "{} · {begin}",
            diff_f64(Some(conf_now as f64), Some(conf_then as f64), false)
        ),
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
            format!(
                "{} · {begin}",
                diff_f64(Some(a as f64), Some(b as f64), false)
            ),
            "[^g]".into(),
        ]);
    } else {
        sum_rows.push(vec![
            "열린 버그 이슈".into(),
            gh_failed(&gh),
            String::new(),
            "[^g]".into(),
        ]);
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
                kst_month_day_label(s)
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
                                "refs" => pct(
                                    m.get("refs_ok").and_then(Value::as_i64),
                                    m.get("refs").and_then(Value::as_i64),
                                ),
                                "parse" => pct(
                                    m.get("parsed").and_then(Value::as_i64),
                                    m.get("units").and_then(Value::as_i64),
                                ),
                                _ => m
                                    .get("audit_declarations")
                                    .and_then(Value::as_i64)
                                    .map(|x| x as f64),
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
                        _ => agg_total(r, "audit_declarations", |_| true)
                            .0
                            .map(|x| x as f64),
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
                                "refs" => pct(
                                    m.get("refs_ok").and_then(Value::as_i64),
                                    m.get("refs").and_then(Value::as_i64),
                                ),
                                "parse" => pct(
                                    m.get("parsed").and_then(Value::as_i64),
                                    m.get("units").and_then(Value::as_i64),
                                ),
                                _ => m
                                    .get("audit_declarations")
                                    .and_then(Value::as_i64)
                                    .map(|x| x as f64),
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
                charts.insert(
                    format!("{slug}.svg"),
                    chart_ordered(title, &pts, &labels, is_pct),
                );
                out_parts.push(format!("![빌드별 {title}](charts/{day}/{slug}.svg)"));
            }
        }

        // 코퍼스별 상세 지표 표
        let mut body = Vec::new();
        let many_corpora = corp_names.len() > 10;
        for (idx, r) in slice.iter().rev().enumerate() {
            let fin = kst_date_label(r.get("finished").and_then(Value::as_str).unwrap_or(""));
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
                "빌드",
                "커밋",
                "코퍼스",
                "법령 수",
                "유효 인용률",
                "원문 왕복률",
                "IR 파싱률",
                "A",
                "B",
                "C",
                "M",
                "충돌 후보",
                "해소 쌍",
                "공리 감사 선언",
            ],
            &body,
            &right_cols,
        ));

        // 빌드 시간·최고 메모리 표
        let cost: Vec<Vec<String>> = slice
            .iter()
            .rev()
            .map(|r| {
                let fin = kst_date_label(r.get("finished").and_then(Value::as_str).unwrap_or(""));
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
        out_parts.push(table(
            &["빌드", "커밋", "빌드 시간", "최고 메모리"],
            &cost,
            &[2, 3],
        ));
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

            if let Some(sec) = render_faults_section(build.get("faults")) {
                out_parts.push(sec);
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
                    out_parts.push(table(
                        &["코퍼스", "위계", "문장 단위", "IR 파싱률"],
                        &body,
                        &[2, 3],
                    ));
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
                "### {grade} · {} · {}",
                kind_name(kind),
                esc(first_law)
            ));
            find_parts.push(esc(f.get("fact").and_then(Value::as_str).unwrap_or("")));
            if let Some(ps) = places {
                let q = ps
                    .iter()
                    .map(|p| {
                        let l = esc(p.get("law").and_then(Value::as_str).unwrap_or(""));
                        let a = esc(p.get("art").and_then(Value::as_str).unwrap_or(""));
                        let qt = esc(p.get("quote").and_then(Value::as_str).unwrap_or(""));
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
            find_parts.push(format!(
                "대조 {checked}, {checked_by}, 스냅샷 {snap}{iss}[^f]"
            ));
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
            let Some(rs) = fr[c].as_object() else {
                continue;
            };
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
                    if n > 0 {
                        Some((k, n))
                    } else {
                        None
                    }
                })
                .collect();
            items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            for (k, v) in items {
                fail_body.push(vec![
                    corpus_name(c).into(),
                    reason_name(k).into(),
                    fmt_comma(v),
                    p2(pct(Some(v), Some(tot))),
                    if k == "unknownPredicate" {
                        tails.clone()
                    } else {
                        String::new()
                    },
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
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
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

    let readme = fs::read_to_string("README.md").unwrap_or_default();
    used.insert("l");
    lim_parts.push("### 알려진 한계".into());
    lim_parts.push("klaw-lean4 README의 글입니다.[^l]".into());
    lim_parts.push(known_limits(&readme));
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
                let at = kst_datetime_label(f.get("at").and_then(Value::as_str).unwrap_or(""));
                let commit = commit_link(f.get("commit").and_then(Value::as_str).unwrap_or(""));
                format!("- **전체 빌드 실패**: {at}, 커밋 {commit}. 지표는 앞 빌드의 값입니다.[^x]")
            })
            .collect::<Vec<_>>()
            .join("\n");
        prog_parts.push(lines);
    }
    if let Some(items) = gh_items {
        let mut ms: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for x in items {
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
            let done = parse_dt(x.get("closed").and_then(Value::as_str))
                .map(|c| c < end_dt)
                .unwrap_or(false);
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
                    vec![
                        esc(k),
                        fmt_comma(*closed),
                        fmt_comma(*open),
                        format!("{pct_done}%"),
                    ]
                })
                .collect();
            prog_parts.push(table(
                &["마일스톤", "닫힌 이슈", "열린 이슈", "진척"],
                &mrows,
                &[1, 2, 3],
            ));
        }
        for (title, key, pr, none) in [
            (
                "머지된 PR",
                "merged",
                true,
                "이 기간에 머지된 PR이 없습니다.",
            ),
            (
                "닫힌 이슈",
                "closed",
                false,
                "이 기간에 닫힌 이슈가 없습니다.",
            ),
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
    let gh_at = kst_datetime_label(gh.get("at").and_then(Value::as_str).unwrap_or("없음"));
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
    parts_map.insert(
        "period",
        format!("{}부터 {day}까지 {days}일", start_dt.date_naive()),
    );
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
    let text = rx_var
        .replace_all(&tpl, |c: &regex::Captures| {
            parts_map.get(&c[1]).cloned().unwrap_or_default()
        })
        .into_owned();

    for (fname, svg) in charts {
        M::write_atomic(
            &reports.join("charts").join(day.to_string()).join(fname),
            &svg,
        )?;
    }
    M::write_atomic(&target_report, &text)?;
    // 과거 날짜 재렌더가 더 새로운 보고서를 가리키는 latest.md 를 되돌리지 않는다 (#915).
    if !has_newer {
        M::write_atomic(&latest_path, &text)?;
    }

    let mut past: Vec<String> = fs::read_dir(&reports)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let stem = name.strip_suffix(".md")?;
            if NaiveDate::parse_from_str(stem, "%Y-%m-%d").is_ok() {
                Some(stem.to_string())
            } else {
                None
            }
        })
        .collect();
    past.sort();
    past.reverse();
    let index_md = format!(
        "# klaw-lean4 보고서\n\n[가장 최근 보고서](reports/latest.md)\n\n{}\n\n이 레포의 글과 그림은 [klaw-lean4]({URL})의 `klaw-tools ir-report`가 만듭니다. 사람은 `reports/latest.md`의 코멘트 칸만 고칩니다.\n",
        past.iter()
            .map(|p| format!("- [{p}](reports/{p}.md)"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    M::write_atomic(&dir.join("index.md"), &index_md)?;
    if !dir.join("_config.yml").exists() {
        M::write_atomic(
            &dir.join("_config.yml"),
            "title: klaw-lean4 보고서\nlang: ko\ntheme: jekyll-theme-primer\n",
        )?;
    }
    Ok(text)
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools ir-report <github|apply|render|guard|comment> [options]");
        return if args.is_empty() { 2 } else { 0 };
    }
    let cmd = args[0].as_str();
    match cmd {
        "github" => {
            let take_val = |args: &[String], idx: usize, flag: &str| -> Result<String, i32> {
                match args.get(idx + 1) {
                    // 단일 대시 플래그(-h 등)도 옵션 값으로 흡수하지 않는다 (#904).
                    Some(v) if !v.is_empty() && !v.starts_with('-') => Ok(v.clone()),
                    _ => {
                        eprintln!("ir-report github: {flag} 뒤에 값이 필요합니다");
                        Err(2)
                    }
                }
            };
            let mut repo = REPO.to_string();
            let mut out: Option<PathBuf> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--repo" => {
                        repo = match take_val(args, i, "--repo") {
                            Ok(v) => v,
                            Err(c) => return c,
                        };
                        i += 2;
                    }
                    "--out" => {
                        out = match take_val(args, i, "--out") {
                            Ok(v) => Some(PathBuf::from(v)),
                            Err(c) => return c,
                        };
                        i += 2;
                    }
                    other => {
                        eprintln!("ir-report github: 알 수 없는 인자: {other}");
                        return 2;
                    }
                }
            }
            let Some(out_path) = out else {
                eprintln!("--out 필요");
                return 2;
            };
            let got = fetch_github(&repo);
            let txt = serde_json::to_string_pretty(&got).unwrap_or_default() + "\n";
            if let Err(e) = M::write_atomic(&out_path, &txt) {
                eprintln!("ir-report: {e}");
                return 1;
            }
            if let Some(err) = got.get("error").and_then(Value::as_str) {
                eprintln!("{err}");
                return 1;
            }
            0
        }
        "apply" => {
            if args.len() < 3 {
                eprintln!(
                    "usage: klaw-tools ir-report apply DIR [--reject-file FILE] FILE.json..."
                );
                return 2;
            }
            let dir = Path::new(&args[1]);
            let mut reject_path: Option<&str> = None;
            let mut files: Vec<&String> = Vec::new();
            let mut j = 2;
            while j < args.len() {
                if args[j] == "--reject-file" {
                    if j + 1 >= args.len() {
                        eprintln!("--reject-file 뒤에 경로가 필요합니다");
                        return 2;
                    }
                    reject_path = Some(&args[j + 1]);
                    j += 2;
                    continue;
                }
                files.push(&args[j]);
                j += 1;
            }
            let mut items = Vec::new();
            let mut rejected: Vec<Value> = Vec::new();
            for p in files {
                let parsed = fs::read_to_string(p).and_then(|s| {
                    serde_json::from_str::<Value>(&s)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                });
                let reason = match &parsed {
                    Err(e) => Some(format!("JSON 오류: {e}")),
                    Ok(v) => apply_item_problem(v),
                };
                match (parsed, reason) {
                    (Ok(v), None) => items.push(v),
                    (_, Some(why)) => {
                        // 형식 오류 항목은 격리 대상으로 알리고 나머지 정상 항목은 계속 반영한다 (#915).
                        eprintln!("ir-report: {p}: {why}");
                        rejected.push(json!({"path": p, "reason": why}));
                    }
                    (Err(_), None) => unreachable!(),
                }
            }
            if !items.is_empty() {
                if let Err(e) = apply(dir, &items) {
                    eprintln!("ir-report: {e}");
                    return 1;
                }
            }
            if let Some(rp) = reject_path {
                let body = serde_json::to_string_pretty(&json!({"rejected": rejected}))
                    .unwrap_or_default()
                    + "\n";
                if let Err(e) = fs::write(rp, body) {
                    eprintln!("ir-report: 격리 목록 쓰기 실패 ({rp}): {e}");
                    return 1;
                }
            }
            0
        }
        "render" => {
            if args.len() < 2 || args[1].is_empty() || args[1].starts_with('-') {
                eprintln!("usage: klaw-tools ir-report render DIR [--date YYYY-MM-DD] [--days 7] [--github FILE] [--findings FILE] [--comment-file FILE]");
                return 2;
            }
            let take_val = |args: &[String], idx: usize, flag: &str| -> Result<String, i32> {
                match args.get(idx + 1) {
                    // 단일 대시 플래그(-h 등)도 옵션 값으로 흡수하지 않는다 (#904).
                    Some(v) if !v.is_empty() && !v.starts_with('-') => Ok(v.clone()),
                    _ => {
                        eprintln!("ir-report render: {flag} 뒤에 값이 필요합니다");
                        Err(2)
                    }
                }
            };
            let dir = PathBuf::from(&args[1]);
            let mut day = Utc::now().with_timezone(&M::kst()).date_naive();
            let mut days = 7i64;
            let mut github_path: Option<PathBuf> = None;
            // 명시 여부를 구분한다: 생략 시 기본 경로가 없을 수 있는 CWD 에서도
            // 빈 발견 목록으로 렌더링되고, 명시한 경우에만 읽기 실패가 오류다 (#904).
            let mut findings_path: Option<PathBuf> = None;
            let mut seen_opts: Vec<&str> = Vec::new();
            let mut comment_file: Option<PathBuf> = None;
            let mut i = 2;
            while i < args.len() {
                if seen_opts.contains(&args[i].as_str()) {
                    eprintln!("ir-report render: {} 가 중복됐습니다", args[i]);
                    return 2;
                }
                seen_opts.push(match args[i].as_str() {
                    "--date" => "--date",
                    "--days" => "--days",
                    "--github" => "--github",
                    "--findings" => "--findings",
                    "--comment-file" => "--comment-file",
                    _ => "",
                });
                match args[i].as_str() {
                    "--date" => {
                        let raw = match take_val(args, i, "--date") {
                            Ok(v) => v,
                            Err(c) => return c,
                        };
                        match NaiveDate::parse_from_str(&raw, "%Y-%m-%d") {
                            Ok(d) => day = d,
                            Err(e) => {
                                eprintln!("--date 오류: {e}");
                                return 2;
                            }
                        }
                        i += 2;
                    }
                    "--days" => {
                        let raw = match take_val(args, i, "--days") {
                            Ok(v) => v,
                            Err(c) => return c,
                        };
                        // 숫자 오타를 조용히 7 로 바꾸지 않는다(#904).
                        days = match raw.parse::<i64>() {
                            Ok(d) if (1..=36_500).contains(&d) => d,
                            _ => {
                                eprintln!("--days 오류: {:?} (1~36500 정수)", raw);
                                return 2;
                            }
                        };
                        i += 2;
                    }
                    "--github" => {
                        let raw = match take_val(args, i, "--github") {
                            Ok(v) => v,
                            Err(c) => return c,
                        };
                        github_path = Some(PathBuf::from(raw));
                        i += 2;
                    }
                    "--findings" => {
                        let raw = match take_val(args, i, "--findings") {
                            Ok(v) => v,
                            Err(c) => return c,
                        };
                        findings_path = Some(PathBuf::from(raw));
                        i += 2;
                    }
                    "--comment-file" => {
                        let raw = match take_val(args, i, "--comment-file") {
                            Ok(v) => v,
                            Err(c) => return c,
                        };
                        comment_file = Some(PathBuf::from(raw));
                        i += 2;
                    }
                    other => {
                        eprintln!("ir-report render: 알 수 없는 인자: {other}");
                        return 2;
                    }
                }
            }
            // 명시한 입력을 읽지 못했으면 빈 값으로 보고서를 내지 않고 오류로 멈춘다(#904).
            let gh = match github_path {
                Some(p) => match fs::read_to_string(&p) {
                    Ok(s) => match serde_json::from_str::<Value>(&s) {
                        Ok(v) => Some(v),
                        Err(e) => {
                            eprintln!("ir-report render: --github {}: JSON 오류: {e}", p.display());
                            return 1;
                        }
                    },
                    Err(e) => {
                        eprintln!("ir-report render: --github {}: {e}", p.display());
                        return 1;
                    }
                },
                None => None,
            };
            let findings = match &findings_path {
                Some(p) => match ir_findings::load(p) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("ir-report render: findings: {e}");
                        return 1;
                    }
                },
                None => {
                    let default = PathBuf::from("docs/ir-report/findings.jsonl");
                    if default.exists() {
                        match ir_findings::load(&default) {
                            Ok(v) => v,
                            Err(e) => {
                                eprintln!("ir-report render: findings: {e}");
                                return 1;
                            }
                        }
                    } else {
                        Vec::new()
                    }
                }
            };
            let comment = match comment_file {
                Some(p) => match fs::read_to_string(&p) {
                    Ok(s) => Some(s.trim_matches('\n').to_string()),
                    Err(e) => {
                        eprintln!("ir-report render: --comment-file {}: {e}", p.display());
                        return 1;
                    }
                },
                None => None,
            };
            match render(&dir, day, gh, &findings, days, comment) {
                Ok(_) => {
                    println!("reports/{day}.md");
                    0
                }
                Err(e) => {
                    eprintln!("ir-report: {e}");
                    1
                }
            }
        }
        "guard" => {
            let Some(d) = args.get(1) else {
                eprintln!("usage: klaw-tools ir-report guard DIR");
                return 2;
            };
            let hits = guard_dir(Path::new(d));
            if !hits.is_empty() {
                eprintln!("민감 정보로 보이는 것이 있음:\n{}", hits.join("\n"));
                return 2;
            }
            println!("민감 정보 검사 통과");
            0
        }
        "comment" => {
            let Some(f) = args.get(1) else {
                eprintln!("usage: klaw-tools ir-report comment FILE");
                return 2;
            };
            match read_comment(Path::new(f)) {
                Ok(c) => {
                    println!("{}", c.unwrap_or_default());
                    0
                }
                Err(e) => {
                    eprintln!("ir-report: {e}");
                    1
                }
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

    #[test]
    fn chart_generates_svg_and_escapes() {
        let mut pts = BTreeMap::new();
        pts.insert("법령".into(), vec![Some(90.5), Some(92.1)]);
        let svg = chart(
            "유효 인용률 (%)",
            &pts,
            &["12-10".into(), "12-14".into()],
            true,
        );
        assert!(svg.starts_with("<svg ") && svg.contains("polyline") && svg.contains("92.10%"));
    }

    #[test]
    fn esc_neutralizes_markdown_and_liquid() {
        assert_eq!(
            esc("a|b<c>{{x}}@u"),
            "a&#124;b&lt;c&gt;&#123;&#123;x&#125;&#125;&#64;u"
        );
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
        assert_eq!(
            svg.matches("<rect x=\"").count(),
            3,
            "SVG 범례가 3개로 제한되지 않음: {svg}"
        );
        assert!(svg.contains("전체(측정 코퍼스)"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn farkas_counts_in_group_total_and_unmeasured_is_not_clean_912() {
        let all = vec!["ftc".to_string(), "baiPvcs".to_string(), "prec".to_string()];
        let corps = json!({
            "ftc": {"grade_a": 0, "grade_b": 0, "grade_c": 0, "grade_m": 0, "conflicts": 0, "quantity_conflicts": 0, "definition_conflicts": 0, "farkas_conflicts": 5},
            "baiPvcs": {"grade_a": null, "grade_b": null, "grade_c": null, "grade_m": null, "conflicts": null, "quantity_conflicts": null, "definition_conflicts": null, "farkas_conflicts": null}
        });
        let mc = corps.as_object().unwrap();
        let summary = render_doc_group_summary(&all, Some(mc), None).unwrap();
        // 위원회 결정문·의결서 그룹: 충돌·불일치 합계가 farkas 5 를 포함해야 한다.
        let row = summary
            .lines()
            .find(|l| l.contains("위원회 결정문·의결서"))
            .unwrap();
        let cells: Vec<&str> = row.trim_matches('|').split('|').map(str::trim).collect();
        assert_eq!(
            cells[9], "5",
            "그룹 합계에 기한 모순을 포함해야 한다: {row}"
        );
        assert!(cells[10].contains("기한 모순(5)"), "{row}");
        // 전부 null 인 baiPvcs 는 검출 0건이 아니라 미측정이다.
        let det = render_expanded_detections(&all, Some(mc), None).unwrap();
        assert!(det.contains("미측정 확장 코퍼스"), "{det}");
        let clean_line = det
            .lines()
            .find(|l| l.starts_with("검출 0건 확장 코퍼스"))
            .unwrap_or("");
        assert!(
            !clean_line.contains("감사원 사전컨설팅"),
            "미측정을 검출 0건으로 넣었다: {det}"
        );

        // 등급이 null 이어도 충돌·불일치 숫자가 측정되어 있으면 미측정으로 빠지지 않는다.
        let corps_sem_only = json!({
            "ftc": {"grade_a": null, "grade_b": null, "grade_c": null, "grade_m": null, "farkas_conflicts": 2}
        });
        let det_sem =
            render_expanded_detections(&["ftc".to_string()], corps_sem_only.as_object(), None)
        .unwrap();
        assert!(
            det_sem.contains("기한 모순(2)"),
            "충돌 지표가 있는 코퍼스가 누락됨: {det_sem}"
        );
        assert!(
            !det_sem.contains("미측정 확장 코퍼스"),
            "측정된 충돌 지표를 미측정으로 분류함: {det_sem}"
        );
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
    fn m2s3c_kind_name_syncs_ultra_vires_and_expc_conflict_kinds() {
        // klaw-verify#98 대법원 위임입법 무효 판시 계열과 #101 유권해석↔현행 행정규칙 충돌 계열
        // (해석일자 미상 포함)이 방출하는 kind 문자열. 표시 라벨이 없으면 보고서에 영문 원문이 노출된다.
        let cases = [
            ("ultraViresInForce", "위임입법 무효 판시 조문이 남음"),
            ("ultraViresAmendedAfter", "위임입법 무효 판시 뒤 개정됨"),
            ("expcConflictInForce", "유권해석 충돌 조문이 남음"),
            ("expcConflictAmendedAfter", "유권해석 충돌 뒤 개정됨"),
            ("expcConflictDateUnknown", "유권해석 충돌(해석일자 미상)"),
        ];
        for (raw, label) in cases {
            assert_eq!(kind_name(raw), label, "kind_name({raw})");
            assert_ne!(kind_name(raw), raw, "미매핑 kind가 원문 그대로 노출됨: {raw}");
        }
        // 음성 대조: 대소문자가 어긋난 kind 는 조용히 라벨로 덮지 않고 원문 폴백을 유지한다.
        assert_eq!(kind_name("ultraviresInForce"), "ultraviresInForce");
        assert_eq!(kind_name("expcConflictInforce"), "expcConflictInforce");
        assert_eq!(kind_name("ultraViresInForcex"), "ultraViresInForcex");
        // 기존 위헌 결정 계열 라벨은 그대로다.
        assert_eq!(kind_name("unconstitutionalInForce"), "위헌 결정 조문이 남음");
        assert_eq!(kind_name("unconstitutionalAmendedAfter"), "위헌 결정 뒤 개정됨");
    }

    #[test]
    fn m2s3c_corpus_detection_breakdown_uses_new_kind_labels() {
        // build.json faults 집계 키 `등급/kind` 가 보고서 분류표에서 한국어 라벨로 집계된다.
        let faults = json!({
            "M/ultraViresInForce": 2,
            "M/ultraViresAmendedAfter": 1,
            "M/expcConflictInForce": 3,
            "M/expcConflictAmendedAfter": 1,
            "M/expcConflictDateUnknown": 4,
        });
        let mut bf = serde_json::Map::new();
        bf.insert("prec".into(), faults.clone());
        bf.insert("expc".into(), faults);
        // 정확한 항목·순서·건수(INV-03, #1184 validNB-3): 모두 등급 M(rank 3),
        // 건수 내림차순, 동률은 라벨 오름차순.
        let expected: Vec<(u8, String, i64)> = vec![
            (3, "M 유권해석 충돌(해석일자 미상)".into(), 4),
            (3, "M 유권해석 충돌 조문이 남음".into(), 3),
            (3, "M 위임입법 무효 판시 조문이 남음".into(), 2),
            (3, "M 위임입법 무효 판시 뒤 개정됨".into(), 1),
            (3, "M 유권해석 충돌 뒤 개정됨".into(), 1),
        ];
        // prec·expc 두 코퍼스 모두 같은 집계가 나와야 한다(대조 쌍).
        for corpus in ["prec", "expc"] {
            let d = corpus_detection(corpus, None, Some(&bf));
            assert_eq!(d.breakdown.len(), 5, "{corpus}: 분류표 항목 수");
            assert_eq!(d.breakdown, expected, "{corpus}: 분류표 항목·순서·건수");
            assert!(
                !d.breakdown
                    .iter()
                    .any(|(_, l, _)| l.contains("ultraVires") || l.contains("expcConflict")),
                "{corpus}: 영문 kind 원문이 분류표에 노출됨: {:?}",
                d.breakdown
            );
            // 합계 보존(INV-02): 등급 M 합계는 11건이고 breakdown 합과 같다.
            assert_eq!(d.m, Some(11), "{corpus}: 등급 M 합계");
            assert_eq!(
                d.m,
                Some(d.breakdown.iter().map(|(_, _, n)| *n).sum::<i64>()),
                "{corpus}: m 집계와 breakdown 합 정합"
            );
            assert_eq!(d.a, Some(0), "{corpus}: 등급 A 는 없다");
            assert_eq!(d.total_signals(), 11, "{corpus}: 검출 신호 합");
        }
    }

    #[test]
    fn issue_1184_corpus_detection_breakdown_flags_invalid_fault_counts() {
        // #1184 validNB-1: 비정수·비양수 집계값을 `as_i64().unwrap_or(0)` + `n <= 0` 으로
        // 접어 버리면 breakdown 은 비고 m=Some(0)·measured=true 가 되어 "측정했는데 검출
        // 0건"으로 위장된다. 무효 값은 종류별 사유와 함께 1건으로 명시하고, m 합계와
        // breakdown 합을 서로 맞춘다.
        let mut bf = serde_json::Map::new();
        bf.insert(
            "prec".into(),
            json!({
                "M/ultraViresInForce": "2",        // 비정수: 문자열
                "M/ultraViresAmendedAfter": 1.5,  // 비정수: 실수
                "M/expcConflictInForce": -3,      // 비양수: 음수
                "M/expcConflictAmendedAfter": null, // 비정수: null
                "M/expcConflictDateUnknown": 0,   // 0 은 결함 없음(정상 제외)
            }),
        );
        let d = corpus_detection("prec", None, Some(&bf));
        assert!(d.detection_measured(), "faults 가 있으면 측정된 것이다");
        // 0 은 제외하고 무효 4건만 각 1건씩 명시적으로 남는다(모두 rank 3, 건수 1 → 라벨 오름차순).
        let expected: Vec<(u8, String, i64)> = vec![
            (
                3,
                "M 위임입법 무효 판시 뒤 개정됨 (비정수 집계값 1.5)".into(),
                1,
            ),
            (
                3,
                "M 위임입법 무효 판시 조문이 남음 (비정수 집계값 \"2\")".into(),
                1,
            ),
            (
                3,
                "M 유권해석 충돌 뒤 개정됨 (비정수 집계값 null)".into(),
                1,
            ),
            (
                3,
                "M 유권해석 충돌 조문이 남음 (비양수 집계값 -3)".into(),
                1,
            ),
        ];
        assert_eq!(d.breakdown.len(), 4, "{:?}", d.breakdown);
        assert_eq!(d.breakdown, expected);
        // m 집계·표시와 breakdown 합이 정합한다: 무효 항목도 건수 1 로 m 에 포함.
        assert_eq!(d.m, Some(4));
        assert_eq!(
            d.m,
            Some(d.breakdown.iter().map(|(_, _, n)| *n).sum::<i64>())
        );
        assert_eq!(d.total_signals(), 4, "검출 0건으로 묻히지 않는다");

        // 양성 대조: 정상 양의 정수만 있으면 기존처럼 건수를 그대로 쓴다.
        let mut ok = serde_json::Map::new();
        ok.insert(
            "prec".into(),
            json!({"M/ultraViresInForce": 2, "M/expcConflictInForce": 3}),
        );
        let d_ok = corpus_detection("prec", None, Some(&ok));
        assert_eq!(d_ok.breakdown.len(), 2);
        assert_eq!(d_ok.m, Some(5));
        assert_eq!(d_ok.total_signals(), 5);
    }

    #[test]
    fn issue_1184_corpus_detection_bc_grade_faults_fallback_without_metrics() {
        // #1184 validNB-1: `a`·`m` 만 faults 집계 폴백이 있고 `b`·`c` 에는 없으면, metrics 행이
        // 없거나 grade_b/grade_c 가 null 인 코퍼스에 `B/*`·`C/*` faults 만 있을 때 breakdown 은
        // 비어 있지 않은데 total_signals()==0 이 되는 모순이 생긴다. B·C 도 faults 집계로
        // 폴백해 breakdown 합과 total_signals() 가 서로 맞도록 한다(INV-10 음성 단언).
        let mut bf = serde_json::Map::new();
        bf.insert(
            "prec".into(),
            json!({
                "B/danglingArticle": 2,
                "B/deletedArticle": 1,
                "C/danglingPara": 3,
                "C/unconstitutionalInForce": 4,
            }),
        );
        let expected: Vec<(u8, String, i64)> = vec![
            (1, "B 없는 조 인용".into(), 2),
            (1, "B 삭제된 조 인용".into(), 1),
            (2, "C 위헌 결정 조문이 남음".into(), 4),
            (2, "C 없는 항 인용".into(), 3),
        ];
        let breakdown_sum: i64 = expected.iter().map(|(_, _, n)| *n).sum();
        assert_eq!(breakdown_sum, 10);

        // ① metrics 행 자체가 없는 코퍼스
        let d = corpus_detection("prec", None, Some(&bf));
        assert!(d.detection_measured(), "faults 가 있으면 측정된 것이다");
        assert_eq!(d.breakdown.len(), 4, "{:?}", d.breakdown);
        assert_eq!(d.breakdown, expected);
        assert_eq!(d.a, Some(0), "A/* 키가 없으면 0");
        assert_eq!(d.b, Some(3), "B 등급 합 = B/* faults 합");
        assert_eq!(d.c, Some(7), "C 등급 합 = C/* faults 합");
        assert_eq!(d.m, Some(0), "M/* 키가 없으면 0");
        assert_eq!(
            d.total_signals(),
            breakdown_sum,
            "총 신호 수 = breakdown 합"
        );
        assert!(
            d.total_signals() > 0,
            "breakdown 이 비지 않는데 0건이면 안 된다"
        );

        // ② metrics 행은 있으나 grade_b/grade_c 가 null 인 코퍼스 — 같은 폴백이 적용된다.
        let mut metrics_null = serde_json::Map::new();
        metrics_null.insert(
            "prec".into(),
            json!({
                "laws": 50,
                "refs": 100,
                "refs_ok": 90,
                "units": 20,
                "parsed": 18,
                "grade_a": null,
                "grade_b": null,
                "grade_c": null,
                "grade_m": null,
            }),
        );
        let d_null = corpus_detection("prec", Some(&metrics_null), Some(&bf));
        assert!(d_null.detection_measured());
        assert_eq!(d_null.breakdown, expected, "breakdown 은 ①과 같다");
        assert_eq!(d_null.a, Some(0));
        assert_eq!(d_null.b, Some(3), "grade_b null → faults B 합 폴백");
        assert_eq!(d_null.c, Some(7), "grade_c null → faults C 합 폴백");
        assert_eq!(d_null.m, Some(0));
        assert_eq!(d_null.total_signals(), breakdown_sum);
        assert!(
            d_null.has_refs && d_null.has_parse,
            "metrics 행의 refs·parse 지표도 읽힌다"
        );

        // ③ 양성 대조: metrics 의 grade_b/grade_c 가 숫자면 metrics 값이 우선한다.
        let mut metrics_full = serde_json::Map::new();
        metrics_full.insert(
            "prec".into(),
            json!({"grade_a": 0, "grade_b": 9, "grade_c": 11, "grade_m": 0}),
        );
        let d_full = corpus_detection("prec", Some(&metrics_full), Some(&bf));
        assert_eq!(d_full.b, Some(9), "metrics grade_b 우선");
        assert_eq!(d_full.c, Some(11), "metrics grade_c 우선");
        assert_eq!(d_full.total_signals(), 20, "metrics 값(9+11)이 신호 합이다");
    }

    #[test]
    fn issue_1184_corpus_detection_a_grade_invalid_fault_counts() {
        // #1184 validNB-2: 기존 NB1 테스트는 무효 집계값 fixture 가 모두 `M/*` 키뿐이라
        // `A/*` 키의 무효값 처리 변이(무효 A 값을 fault_a 누적에서 빼는 등)가 SURVIVED 했다.
        // A 등급의 비정수·비양수 집계값도 M 과 같은 사유 라벨로 1건씩 세어 `a` 합계와
        // breakdown 합, total_signals() 가 서로 맞는지 음성/양성 쌍으로 고정한다.
        let mut bf = serde_json::Map::new();
        bf.insert(
            "prec".into(),
            json!({
                "A/danglingArticle": "2",   // 비정수: 문자열
                "A/deletedArticle": 1.5,    // 비정수: 실수
                "A/danglingPara": -3,       // 비양수: 음수
                "A/danglingItem": null,     // 비정수: null
                "A/citeOrder": 0,           // 0 은 결함 없음(정상 제외)
            }),
        );
        let d = corpus_detection("prec", None, Some(&bf));
        assert!(d.detection_measured(), "faults 가 있으면 측정된 것이다");
        let expected: Vec<(u8, String, i64)> = vec![
            (0, "A 삭제된 조 인용 (비정수 집계값 1.5)".into(), 1),
            (0, "A 없는 조 인용 (비정수 집계값 \"2\")".into(), 1),
            (0, "A 없는 항 인용 (비양수 집계값 -3)".into(), 1),
            (0, "A 없는 호 인용 (비정수 집계값 null)".into(), 1),
        ];
        assert_eq!(d.breakdown.len(), 4, "{:?}", d.breakdown);
        assert_eq!(d.breakdown, expected);
        // 무효 A 값을 버리거나 fault_a 누적에서 빼면 여기서 깨진다.
        assert_eq!(d.a, Some(4), "무효 A 4건도 1건씩 a 에 포함");
        assert_eq!(
            d.a,
            Some(d.breakdown.iter().map(|(_, _, n)| *n).sum::<i64>()),
            "a 집계와 breakdown 합 정합"
        );
        assert_eq!(d.b, Some(0), "B/* 키가 없다");
        assert_eq!(d.c, Some(0), "C/* 키가 없다");
        assert_eq!(d.m, Some(0), "M/* 키가 없다");
        assert_eq!(d.unranked_faults, 0);
        assert_eq!(d.total_signals(), 4, "검출 0건으로 묻히지 않는다");
        assert!(
            d.breakdown
                .iter()
                .any(|(_, l, _)| l.contains("비정수 집계값")),
            "비정수 사유 라벨: {:?}",
            d.breakdown
        );
        assert!(
            d.breakdown
                .iter()
                .any(|(_, l, _)| l.contains("비양수 집계값")),
            "비양수 사유 라벨: {:?}",
            d.breakdown
        );

        // 양성 대조 ①: 정상 정수 A 값은 건수를 그대로 쓴다.
        let mut ok = serde_json::Map::new();
        ok.insert("prec".into(), json!({"A/danglingArticle": 3}));
        let d_ok = corpus_detection("prec", None, Some(&ok));
        assert_eq!(d_ok.breakdown, vec![(0, "A 없는 조 인용".to_string(), 3)]);
        assert_eq!(d_ok.a, Some(3));
        assert_eq!(d_ok.total_signals(), 3);

        // 양성 대조 ②: 정상 A 값과 무효 A 값이 섞여도 a = 정상 건수 + 무효 항목 수 로 정합한다.
        let mut mixed = serde_json::Map::new();
        mixed.insert(
            "prec".into(),
            json!({"A/danglingArticle": 3, "A/danglingPara": -1}),
        );
        let d_mixed = corpus_detection("prec", None, Some(&mixed));
        assert_eq!(
            d_mixed.breakdown,
            vec![
                (0, "A 없는 조 인용".to_string(), 3),
                (0, "A 없는 항 인용 (비양수 집계값 -1)".to_string(), 1),
            ]
        );
        assert_eq!(d_mixed.a, Some(4), "정상 3건 + 무효 1건");
        assert_eq!(d_mixed.total_signals(), 4);
    }

    #[test]
    fn issue_1184_corpus_detection_bc_grade_invalid_fault_counts() {
        // #1184 validNB-1: 기존 NB1 테스트의 무효 집계값 fixture 는 `M/*`, A 등급 테스트는
        // `A/*` 키뿐이라 `B/*`·`C/*` 키의 무효값 처리 변이(무효 항목을 fault_b/fault_c 누적에서
        // 빼는 등)가 SURVIVED 했다. B·C 등급도 M·A 와 같은 사유 라벨로 1건씩 세어 b·c 합계와
        // breakdown 합, total_signals() 가 서로 맞는지 음성/양성 쌍으로 고정한다.
        let mut bf = serde_json::Map::new();
        bf.insert(
            "prec".into(),
            json!({
                "B/danglingArticle": "2",       // 비정수: 문자열
                "B/deletedArticle": 1.5,        // 비정수: 실수
                "B/danglingPara": -3,           // 비양수: 음수
                "C/danglingPara": null,         // 비정수: null
                "C/unconstitutionalInForce": 0, // 0 은 결함 없음(정상 제외)
            }),
        );
        let d = corpus_detection("prec", None, Some(&bf));
        assert!(d.detection_measured(), "faults 가 있으면 측정된 것이다");
        // 0 은 제외하고 무효 4건만 각 1건씩 명시적으로 남는다(rank 1 B 3건 → 라벨 오름차순, rank 2 C 1건).
        let expected: Vec<(u8, String, i64)> = vec![
            (1, "B 삭제된 조 인용 (비정수 집계값 1.5)".into(), 1),
            (1, "B 없는 조 인용 (비정수 집계값 \"2\")".into(), 1),
            (1, "B 없는 항 인용 (비양수 집계값 -3)".into(), 1),
            (2, "C 없는 항 인용 (비정수 집계값 null)".into(), 1),
        ];
        assert_eq!(d.breakdown.len(), 4, "{:?}", d.breakdown);
        assert_eq!(d.breakdown, expected);
        // 무효 B/C 값을 버리거나 fault_b/fault_c 누적에서 빼면 여기서 깨진다.
        assert_eq!(d.b, Some(3), "무효 B 3건도 1건씩 b 에 포함");
        assert_eq!(d.c, Some(1), "무효 C 1건도 1건씩 c 에 포함");
        assert_eq!(
            d.b.unwrap_or(0) + d.c.unwrap_or(0),
            d.breakdown.iter().map(|(_, _, n)| *n).sum::<i64>(),
            "b·c 합계와 breakdown 합 정합"
        );
        assert_eq!(d.a, Some(0), "A/* 키가 없다");
        assert_eq!(d.m, Some(0), "M/* 키가 없다");
        assert_eq!(d.unranked_faults, 0);
        assert_eq!(d.total_signals(), 4, "검출 0건으로 묻히지 않는다");
        assert!(
            d.breakdown
                .iter()
                .any(|(_, l, _)| l.contains("비정수 집계값")),
            "비정수 사유 라벨: {:?}",
            d.breakdown
        );
        assert!(
            d.breakdown
                .iter()
                .any(|(_, l, _)| l.contains("비양수 집계값")),
            "비양수 사유 라벨: {:?}",
            d.breakdown
        );
        assert!(
            !d.breakdown
                .iter()
                .any(|(_, l, _)| l.contains("unconstitutionalInForce")),
            "0 은 결함 없음으로 제외: {:?}",
            d.breakdown
        );

        // 양성 대조 ①: 정상 정수 B·C 값은 건수를 그대로 쓴다.
        let mut ok = serde_json::Map::new();
        ok.insert(
            "prec".into(),
            json!({"B/danglingArticle": 2, "C/danglingPara": 3}),
        );
        let d_ok = corpus_detection("prec", None, Some(&ok));
        assert_eq!(
            d_ok.breakdown,
            vec![
                (1, "B 없는 조 인용".to_string(), 2),
                (2, "C 없는 항 인용".to_string(), 3),
            ]
        );
        assert_eq!(d_ok.b, Some(2));
        assert_eq!(d_ok.c, Some(3));
        assert_eq!(d_ok.a, Some(0));
        assert_eq!(d_ok.m, Some(0));
        assert_eq!(d_ok.total_signals(), 5);

        // 양성 대조 ②: 정상 B·C 값과 무효 B·C 값이 섞여도 b·c = 정상 건수 + 무효 항목 수 로 정합한다.
        let mut mixed = serde_json::Map::new();
        mixed.insert(
            "prec".into(),
            json!({
                "B/danglingArticle": 2,
                "B/danglingPara": -1,
                "C/danglingPara": 3,
                "C/unconstitutionalInForce": "4",
            }),
        );
        let d_mixed = corpus_detection("prec", None, Some(&mixed));
        assert_eq!(
            d_mixed.breakdown,
            vec![
                (1, "B 없는 조 인용".to_string(), 2),
                (1, "B 없는 항 인용 (비양수 집계값 -1)".to_string(), 1),
                (2, "C 없는 항 인용".to_string(), 3),
                (
                    2,
                    "C 위헌 결정 조문이 남음 (비정수 집계값 \"4\")".to_string(),
                    1
                ),
            ]
        );
        assert_eq!(d_mixed.b, Some(3), "정상 B 2건 + 무효 B 1건");
        assert_eq!(d_mixed.c, Some(4), "정상 C 3건 + 무효 C 1건");
        assert_eq!(d_mixed.total_signals(), 7);

        // 양성 대조 ③: metrics 의 grade_b/grade_c 가 숫자면 무효 faults 보다 metrics 값이 우선한다.
        let mut metrics_num = serde_json::Map::new();
        metrics_num.insert(
            "prec".into(),
            json!({"grade_a": 0, "grade_b": 9, "grade_c": 11, "grade_m": 0}),
        );
        let d_num = corpus_detection("prec", Some(&metrics_num), Some(&bf));
        assert_eq!(d_num.b, Some(9), "metrics grade_b 우선");
        assert_eq!(d_num.c, Some(11), "metrics grade_c 우선");
        assert_eq!(d_num.total_signals(), 20, "metrics 값(9+11)이 신호 합이다");
    }

    #[test]
    fn issue_1184_corpus_detection_slashless_fault_key_is_not_misread_as_grade() {
        // #1184 validNB-2: `splitn(2, '/')` 은 슬래시 없는 키의 전체 문자열을 등급과 kind
        // 양쪽에 넣어 `등급 kind` 라벨을 중복시키고 rank 4 로 떨어뜨렸다. `split_once('/')`
        // 로 안전 분리해 등급 없는 키는 종류 라벨만 쓰고 전용 순위(FAULT_RANK_UNGRADED)로 둔다.
        let mut bf = serde_json::Map::new();
        bf.insert(
            "prec".into(),
            json!({
                "M/ultraViresAmendedAfter": 1,     // 정상 키(양성 대조)
                "ultraViresInForce": 2,            // 슬래시 없음 → 등급 표기 없음
                "Q/expcConflictInForce": 3,        // 미지 등급 → 등급 표기 없음
                "A/": 4,                           // 빈 kind → 등급 표기 없음
                "expcConflictDateUnknown": true,   // 슬래시 없음 + 비정수 → 두 사유 표시
            }),
        );
        let d = corpus_detection("prec", None, Some(&bf));
        let expected: Vec<(u8, String, i64)> = vec![
            (3, "M 위임입법 무효 판시 뒤 개정됨".into(), 1),
            (FAULT_RANK_UNGRADED, "A/ (등급 표기 없음)".into(), 4),
            (
                FAULT_RANK_UNGRADED,
                "Q/expcConflictInForce (등급 표기 없음)".into(),
                3,
            ),
            (
                FAULT_RANK_UNGRADED,
                "위임입법 무효 판시 조문이 남음 (등급 표기 없음)".into(),
                2,
            ),
            (
                FAULT_RANK_UNGRADED,
                "유권해석 충돌(해석일자 미상) (등급 표기 없음, 비정수 집계값 true)".into(),
                1,
            ),
        ];
        assert_eq!(d.breakdown.len(), 5, "{:?}", d.breakdown);
        assert_eq!(d.breakdown, expected);
        // 등급 중복·rank 4 폴백이 없다.
        assert!(
            d.breakdown.iter().all(|(r, l, _)| *r == 3
                || *r == FAULT_RANK_UNGRADED && !l.starts_with("ultraViresInForce ")),
            "{:?}",
            d.breakdown
        );
        assert!(
            d.breakdown.iter().all(|(r, _, _)| *r != 4),
            "rank 4 폴백: {:?}",
            d.breakdown
        );
        // 등급 합계는 정상 등급 M 키만 센다(1). 등급 없는 10건은 unranked 로 분리하되
        // 검출 신호 합에는 포함해 "검출 0건"으로 묻히지 않게 한다.
        assert_eq!(d.m, Some(1));
        assert_eq!(d.a, Some(0));
        assert_eq!(d.unranked_faults, 10);
        assert_eq!(d.total_signals(), 11);

        // 슬래시 없는 키만 있는 코퍼스도 미측정/검출 0건으로 위장되지 않는다.
        let mut only = serde_json::Map::new();
        only.insert("prec".into(), json!({"danglingArticle": 2}));
        let d_only = corpus_detection("prec", None, Some(&only));
        assert!(d_only.detection_measured());
        assert_eq!(
            d_only.breakdown,
            vec![(
                FAULT_RANK_UNGRADED,
                "없는 조 인용 (등급 표기 없음)".to_string(),
                2
            )]
        );
        assert_eq!(d_only.m, Some(0));
        assert_eq!(d_only.a, Some(0));
        assert_eq!(d_only.total_signals(), 2);
    }

    #[test]
    fn issue_1184_split_fault_key_splits_only_on_first_slash() {
        // #1184 validNB-2: `split_fault_key` 는 `split_once('/')` 규약이라 첫 슬래시에서만
        // 나눈다. `A/sub/kind` 는 ("A", "sub/kind") 로 분리되어 등급 A 합계에 들어가고,
        // `rsplit_once('/')` 로 바꾸면 첫 조각이 "A/sub" 가 되어 등급을 못 알아보고
        // 등급 표기 없음·rank 5 로 떨어진다(변이 사살용 고정).
        assert_eq!(split_fault_key("A/sub/kind"), ("A", "sub/kind"));
        let mut bf = serde_json::Map::new();
        bf.insert(
            "prec".into(),
            json!({
                "A/sub/kind": 2,        // 다중 슬래시: 첫 슬래시에서만 분리
                "B/danglingArticle": 1, // 정상 키(양성 대조)
            }),
        );
        let d = corpus_detection("prec", None, Some(&bf));
        // rank 0(건수 2), rank 1(건수 1) 순.
        assert_eq!(
            d.breakdown,
            vec![
                (0, "A sub/kind".to_string(), 2),
                (1, "B 없는 조 인용".to_string(), 1),
            ]
        );
        assert_eq!(d.a, Some(2), "A/sub/kind 는 등급 A 합계에 포함");
        assert_eq!(d.b, Some(1));
        assert_eq!(d.unranked_faults, 0, "등급 없음으로 빠지지 않는다");
        assert_eq!(d.total_signals(), 3);
        assert!(d.detection_measured());
        // rank 5(등급 없음)·rank 4 폴백도 아니다.
        assert!(
            d.breakdown
                .iter()
                .all(|(r, _, _)| *r != FAULT_RANK_UNGRADED && *r != 4),
            "{:?}",
            d.breakdown
        );
        assert!(
            d.breakdown
                .iter()
                .all(|(_, l, _)| !l.contains("등급 표기 없음")),
            "{:?}",
            d.breakdown
        );

        // 음성 대조: 등급이 아닌 첫 조각(미지 등급)은 첫 슬래시 기준으로도 등급 없음이다.
        let mut unknown = serde_json::Map::new();
        unknown.insert("prec".into(), json!({"Q/sub/kind": 1}));
        let d_unknown = corpus_detection("prec", None, Some(&unknown));
        assert_eq!(d_unknown.unranked_faults, 1);
        assert_eq!(
            d_unknown.breakdown,
            vec![(
                FAULT_RANK_UNGRADED,
                "Q/sub/kind (등급 표기 없음)".to_string(),
                1
            )]
        );
    }

    #[test]
    fn issue_1184_structure_table_matches_breakdown_for_invalid_faults() {
        // #1184 validNB-1 (적대 검증 2/2) + 재검증 validNB-1/2:
        // "구조 검사별 신호 수" 표는 breakdown 과 같은 faults 입력을 같은 규칙으로 읽어야 한다.
        // 1) 슬래시 없는 키·비정수·음수에서 표 행이 breakdown 라벨·건수와 일치하고,
        // 2) 집계값 0 인 키(`fault_count == None`)는 breakdown 과 같이 표 행에서 제외되며(M10),
        // 3) 행 정렬 순서가 `A(0) -> B(1) -> C(2) -> M(3) -> 등급 표기 없음(5)` rank 순서를 따른다(M4/M9b).
        let prec_faults = json!({
            "M/ultraViresInForce": 1,
            "ultraViresAmendedAfter": 2,        // 슬래시 없음 (rank 5)
            "Q/expcConflictDateUnknown": 5,     // 미지 등급 (rank 5: M 보다 뒤, 사전순 Q 가 M 보다 뒤여도 A/C 와 섞이지 않음)
            "A/": 4,                            // 빈 kind (rank 5: 사전순 'A' 가 'M' 보다 앞이지만 rank 5 라 맨 뒤)
            "M/expcConflictInForce": "3",       // 비정수 (rank 3)
            "M/expcConflictAmendedAfter": -4,   // 음수 (rank 3)
            "M/unconstitutionalInForce": 0,     // 0 은 결함 없음(breakdown 과 동일하게 표 행 제외)
        });
        let mut bf = serde_json::Map::new();
        bf.insert("prec".into(), prec_faults.clone());
        let d = corpus_detection("prec", None, Some(&bf));
        assert!(d.breakdown.contains(&(
            3,
            "M 유권해석 충돌 조문이 남음 (비정수 집계값 \"3\")".to_string(),
            1
        )));
        assert!(d.breakdown.contains(&(
            3,
            "M 유권해석 충돌 뒤 개정됨 (비양수 집계값 -4)".to_string(),
            1
        )));
        assert!(d.breakdown.contains(&(
            FAULT_RANK_UNGRADED,
            "위임입법 무효 판시 뒤 개정됨 (등급 표기 없음)".to_string(),
            2
        )));
        assert!(
            !d.breakdown
                .iter()
                .any(|(_, l, _)| l.contains("위헌 결정 조문이 남음")),
            "0건 키는 breakdown 에서 제외됨: {:?}",
            d.breakdown
        );
        // <=6 코퍼스 분기: 0건 키 제외 + 정확한 행 순서(rank 3 M 3행 -> rank 5 등급 없음 3행).
        let table_small = render_structure_fault_table(&bf);
        let small_rows: Vec<&str> = table_small.lines().skip(2).collect();
        assert_eq!(
            small_rows,
            vec![
                "| M | 유권해석 충돌 뒤 개정됨 (비양수 집계값 -4) | 1 |",
                "| M | 유권해석 충돌 조문이 남음 (비정수 집계값 \"3\") | 1 |",
                "| M | 위임입법 무효 판시 조문이 남음 | 1 |",
                "|  | Q/expcConflictDateUnknown (등급 표기 없음) | 5 |",
                "|  | A/ (등급 표기 없음) | 4 |",
                "|  | 위임입법 무효 판시 뒤 개정됨 (등급 표기 없음) | 2 |",
            ],
            "<=6 분기 정확한 행 순서·0건 제외 단언: {table_small}"
        );
        assert!(
            !table_small.contains("위헌 결정 조문이 남음"),
            "0건 키가 구조 검사 표에 0행으로 노출되면 안 된다: {table_small}"
        );
        assert!(
            !table_small.contains("ultraViresAmendedAfter"),
            "kind 원문이 등급 열에 중복됨: {table_small}"
        );
        assert!(!table_small.contains("| -4 |"), "{table_small}");
        // 표 건수 합 == breakdown 합 (INV-02 정합).
        let table_sum: i64 = small_rows
            .iter()
            .filter_map(|l| l.rsplit('|').nth(1))
            .filter_map(|c| c.trim().parse::<i64>().ok())
            .sum();
        assert_eq!(
            table_sum,
            d.breakdown.iter().map(|(_, _, n)| *n).sum::<i64>(),
            "{table_small}"
        );
        // 미지 등급 rank 4 키와의 순서 구분(M4 사살): 비표준 rank 4 와 등급 없음(rank 5)이 섞이지 않고,
        // A(0) -> B(1) -> C(2) -> M(3) -> 등급 없음(5) 순서가 >6 코퍼스 분기에서도 그대로 유지된다.
        let mut bf_many = bf.clone();
        for c in ["law", "ordin", "admrul"] {
            bf_many.insert(c.into(), json!({"A/danglingArticle": 1, "C/citeOrder": 0}));
        }
        for c in ["detc", "expc", "decc"] {
            bf_many.insert(c.into(), json!({"B/deletedArticle": 1}));
        }
        let table_big = render_structure_fault_table(&bf_many);
        let big_rows: Vec<&str> = table_big.lines().skip(2).collect();
        assert_eq!(
            big_rows,
            vec![
                "| A | 없는 조 인용 | 3 | 0 | 0 | 0 | 3 |",
                "| B | 삭제된 조 인용 | 0 | 3 | 0 | 0 | 3 |",
                "| M | 유권해석 충돌 뒤 개정됨 (비양수 집계값 -4) | 0 | 1 | 0 | 0 | 1 |",
                "| M | 유권해석 충돌 조문이 남음 (비정수 집계값 \"3\") | 0 | 1 | 0 | 0 | 1 |",
                "| M | 위임입법 무효 판시 조문이 남음 | 0 | 1 | 0 | 0 | 1 |",
                "|  | Q/expcConflictDateUnknown (등급 표기 없음) | 0 | 5 | 0 | 0 | 5 |",
                "|  | A/ (등급 표기 없음) | 0 | 4 | 0 | 0 | 4 |",
                "|  | 위임입법 무효 판시 뒤 개정됨 (등급 표기 없음) | 0 | 2 | 0 | 0 | 2 |",
            ],
            ">6 분기 정확한 행 순서·0건 제외 단언: {table_big}"
        );
        assert!(
            !table_big.contains("인용 순서 역전") && !table_big.contains("위헌 결정 조문이 남음"),
            "0건 키는 >6 분기에서도 제외되어야 한다: {table_big}"
        );
        assert!(!table_big.contains("ultraViresAmendedAfter"), "{table_big}");

        assert_eq!(fault_key_rank("A/danglingArticle"), 0);
        assert_eq!(fault_key_rank("B/deletedArticle"), 1);
        assert_eq!(fault_key_rank("C/citeOrder"), 2);
        assert_eq!(fault_key_rank("M/ultraViresInForce"), 3);
        assert_eq!(
            fault_key_rank("ultraViresAmendedAfter"),
            FAULT_RANK_UNGRADED,
            "슬래시 없는 키는 rank 4 폴백이 아니라 전용 FAULT_RANK_UNGRADED(5)"
        );
        assert_eq!(
            fault_key_rank("Q/expcConflictDateUnknown"),
            FAULT_RANK_UNGRADED,
            "미지 등급 키는 rank 4 폴백이 아니라 전용 FAULT_RANK_UNGRADED(5)"
        );
        assert_eq!(
            fault_key_rank("A/"),
            FAULT_RANK_UNGRADED,
            "빈 kind 키는 rank 4 폴백이 아니라 전용 FAULT_RANK_UNGRADED(5)"
        );
        assert_ne!(
            fault_key_rank("ultraViresAmendedAfter"),
            fault_grade_rank("Z"),
            "rank 4(기한 모순/미지 등급)와 섞이지 않는다"
        );

        // 전부 0건인 코퍼스만 있으면 breakdown 과 같이 데이터 행이 0개다(양성/음성 대조).
        let mut bf_zero_only = serde_json::Map::new();
        bf_zero_only.insert("prec".into(), json!({"M/ultraViresInForce": 0}));
        let d_zero_only = corpus_detection("prec", None, Some(&bf_zero_only));
        assert!(d_zero_only.breakdown.is_empty());
        let table_zero_only = render_structure_fault_table(&bf_zero_only);
        assert_eq!(
            table_zero_only.lines().skip(2).count(),
            0,
            "전부 0건이면 구조 검사 표 데이터 행도 없어야 한다: {table_zero_only}"
        );
    }

    #[test]
    fn issue_1184_non_object_faults_corpus_and_root_are_invalid_not_zero() {
        // #1184 validNB-1 (distinct 재검증): 비객체 faults 코퍼스 값·루트가 침묵
        // 탈락해 breakdown 비움 + total 0 / 구조표 전부 0 으로 위장되면 안 된다.
        // INV-10 대조: 비객체(음성 입력) vs 정상 객체·빈 객체(양성 대조).
        // 1) 비객체 코퍼스 값: 문자열·배열·숫자·불리언·null 모두 무효 1건.
        for bad in [
            json!("broken"),
            json!(["x"]),
            json!(3),
            json!(true),
            json!(null),
        ] {
            let mut bf = serde_json::Map::new();
            bf.insert("law".into(), bad.clone());
            let d = corpus_detection("law", None, Some(&bf));
            assert_eq!(d.total_signals(), 1, "비객체 코퍼스 값 {bad}");
            assert_eq!(d.unranked_faults, 1, "비객체 코퍼스 값 {bad}");
            assert!(d.detection_measured(), "비객체 코퍼스 값 {bad}");
            assert_eq!(
                d.breakdown,
                vec![(
                    FAULT_RANK_UNGRADED,
                    faults_invalid_label("코퍼스 값", &bad),
                    1
                )],
                "비객체 코퍼스 값 {bad}"
            );
            let tbl = render_structure_fault_table(&bf);
            assert!(
                tbl.contains(&format!(
                    "|  | {} | 1 |",
                    esc(&faults_invalid_label("코퍼스 값", &bad))
                )),
                "구조표 무효 행 누락 {bad}: {tbl}"
            );
        }
        // 프로브 원형 {"law":"broken"}: 라벨 원문 고정.
        let mut bf = serde_json::Map::new();
        bf.insert("law".into(), json!("broken"));
        let d = corpus_detection("law", None, Some(&bf));
        assert_eq!(
            d.breakdown,
            vec![(
                FAULT_RANK_UNGRADED,
                "faults 코퍼스 값 무효 (비객체 값 \"broken\")".to_string(),
                1
            )]
        );
        // 혼합: 정상 코퍼스와 나란히 있어도 무효 행이 자기 열에만 1로 남는다.
        bf.insert("prec".into(), json!({"M/ultraViresInForce": 2}));
        let tbl = render_structure_fault_table(&bf);
        assert!(
            tbl.contains("|  | faults 코퍼스 값 무효 (비객체 값 \"broken\") | 1 | 0 |"),
            "혼합 구조표: {tbl}"
        );
        assert!(tbl.contains("위임입법 무효 판시 조문이 남음"), "{tbl}");
        // >6 코퍼스 분기에서도 무효 행이 합계 1로 남는다.
        let mut bf_many = bf.clone();
        for c in ["ordin", "admrul", "detc", "expc", "decc"] {
            bf_many.insert(c.into(), json!({"A/danglingArticle": 1}));
        }
        let tbl_many = render_structure_fault_table(&bf_many);
        assert!(
            tbl_many
                .lines()
                .any(|l| l.contains("faults 코퍼스 값 무효") && l.ends_with("| 1 |")),
            ">6 분기 무효 행: {tbl_many}"
        );

        // 2) faults 루트 비객체: 섹션이 사라지지 않고 무효 1건으로 표시된다.
        for bad in [json!("broken"), json!(["x"]), json!(null)] {
            let sec = render_faults_section(Some(&bad)).expect("루트 비객체 섹션");
            assert!(sec.contains("구조 검사별 신호 수"), "{sec}");
            assert!(
                sec.contains(&faults_invalid_label("루트", &bad)),
                "루트 무효 라벨 {bad}: {sec}"
            );
            assert!(sec.contains("무효 1건"), "{sec}");
            assert!(sec.contains("| 1 |"), "{sec}");
        }
        assert!(
            render_faults_section(None).is_none(),
            "루트 부재는 섹션 없음"
        );

        // 3) 양성 대조: 정상 객체는 기존 집계 그대로, 빈 객체는 정당한 0건.
        let mut ok = serde_json::Map::new();
        ok.insert("law".into(), json!({"M/ultraViresInForce": 2}));
        let d_ok = corpus_detection("law", None, Some(&ok));
        assert_eq!(d_ok.total_signals(), 2);
        assert_eq!(d_ok.unranked_faults, 0);
        assert_eq!(
            d_ok.breakdown,
            vec![(3, "M 위임입법 무효 판시 조문이 남음".to_string(), 2)]
        );
        let sec_ok = render_faults_section(Some(&Value::Object(ok.clone()))).unwrap();
        assert!(!sec_ok.contains("faults 코퍼스 값 무효"), "{sec_ok}");
        assert!(
            sec_ok.contains("| M | 위임입법 무효 판시 조문이 남음 | 2 |"),
            "{sec_ok}"
        );

        let mut empty = serde_json::Map::new();
        empty.insert("law".into(), json!({}));
        let d_empty = corpus_detection("law", None, Some(&empty));
        assert_eq!(d_empty.total_signals(), 0, "빈 객체는 정당한 검출 0건");
        assert!(d_empty.breakdown.is_empty());
        assert!(d_empty.detection_measured());
        assert!(!render_structure_fault_table(&empty).contains("faults 코퍼스 값 무효"));
    }

    #[test]
    fn render_shows_expanded_doc_groups_details_samples_and_clean_summary() {
        let _sg_iso = sensitive_guard::isolate_local_patterns();
        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_expanded_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();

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
        let out = render(&dir, day, None, &[], 7, None).unwrap();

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
        assert!(out.contains(
            "| 법령·자치법규 | 결정·판례·해석·심판 | 기관·별표·조약 | 시행일·관계·용어 | 합계 |"
        ));
        // 사례 표 확인
        assert!(out.contains("#### 헌재결정례"));
        assert!(out.contains("2008헌가19 · 판시사항"));
        assert!(out.contains("#### 위원회 결정문·의결서"));
        assert!(out.contains("#### 특별행정심판례"));
        // 민감정보 검사 통과 확인 (정상 보고서는 통과, 공용 IP 포함 파일은 탐지)
        assert!(guard_dir(&dir).is_empty());
        let leak_file = dir.join("reports/leak_check.md");
        fs::write(&leak_file, format!("host {}.{}.{}.{}", 203, 0, 113, 42)).unwrap();
        assert!(
            !guard_dir(&dir).is_empty(),
            "guard_dir가 공용 IP를 탐지해야 한다"
        );
        let _ = fs::remove_file(&leak_file);

        // samples가 없는 구 build.json에서도 요약·상세는 출력되고 사례 절만 생략되어야 한다.
        let mut old_build = build_json.clone();
        old_build.as_object_mut().unwrap().remove("samples");
        fs::write(
            dir.join("data/build.json"),
            serde_json::to_string_pretty(&old_build).unwrap(),
        )
        .unwrap();
        let out_old = render(&dir, day, None, &[], 7, None).unwrap();
        assert!(out_old.contains("### 문서 종류별 검출 요약"));
        assert!(out_old.contains("### 확장 문서 종류별 검출 상세"));
        assert!(!out_old.contains("### 확장 문서 종류별 검출 후보 사례"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// #915: 과거 날짜 보고서를 다시 렌더해도 최신 보고서를 가리키는 latest.md 를 되돌리지 않는다.
    /// 최신 날짜를 다시 렌더하면 latest.md 는 그 날짜 보고서로 갱신된다(양성 대조, INV-10).
    #[test]
    fn issue_915_render_past_date_keeps_latest_report() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_915_latest_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        let row = json!({
            "schema": 1,
            "finished": "2026-12-14T12:00:00+09:00",
            "commit": "624477f93a0c70630ffc9a602e28c9d19f12b674",
            "snapshot": {"date": "2026-12-14", "sha256": null},
            "corpora": {"law": {"laws": 10, "refs": 20, "refs_ok": 19, "units": 10, "parsed": 10, "audit_declarations": 100}},
            "build": {"seconds": 60, "peak_bytes": null}
        });
        fs::write(dir.join("data/metrics.jsonl"), format!("{}\n", row)).unwrap();
        let d1 = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let t1 = render(&dir, d1, None, &[], 7, None).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("reports/latest.md")).unwrap(),
            t1,
            "첫 보고서가 latest.md 가 되어야 한다"
        );
        let t2 = render(&dir, d2, None, &[], 7, None).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("reports/latest.md")).unwrap(),
            t2,
            "최신 날짜 보고서가 latest.md 가 되어야 한다"
        );
        // 사람이 latest.md 의 코멘트 칸만 고친 뒤 과거 날짜를 다시 렌더한다.
        let latest_path = dir.join("reports/latest.md");
        let edited = fs::read_to_string(&latest_path).unwrap().replacen(
            START,
            &format!("{START}\n최신 메모"),
            1,
        );
        fs::write(&latest_path, &edited).unwrap();
        let t1b = render(&dir, d1, None, &[], 7, None).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("reports/2026-12-14.md")).unwrap(),
            t1b
        );
        assert_eq!(
            fs::read_to_string(&latest_path).unwrap(),
            edited,
            "과거 날짜 재렌더가 최신 보고서인 latest.md 를 덮어썼다"
        );
        assert!(
            !t1b.contains("최신 메모"),
            "과거 날짜 보고서가 최신 보고서의 코멘트를 가져갔다"
        );
        // 대상 파일이 아직 없는 과거 날짜를 처음 렌더해도 latest.md 의 코멘트를 가져오지 않는다.
        let d0 = NaiveDate::from_ymd_opt(2026, 12, 13).unwrap();
        let t0 = render(&dir, d0, None, &[], 7, None).unwrap();
        assert!(
            !t0.contains("최신 메모"),
            "과거 날짜 최초 렌더가 최신 보고서의 코멘트를 가져갔다"
        );
        assert_eq!(
            fs::read_to_string(&latest_path).unwrap(),
            edited,
            "과거 날짜 최초 렌더가 latest.md 를 덮어썼다"
        );
        // 양성 대조: 최신 날짜를 다시 렌더하면 latest.md 가 그 날짜 보고서로 갱신된다.
        let t2b = render(&dir, d2, None, &[], 7, None).unwrap();
        assert_eq!(
            fs::read_to_string(&latest_path).unwrap(),
            t2b,
            "최신 날짜 재렌더는 latest.md 를 갱신해야 한다"
        );
        assert!(
            t2b.contains("최신 메모"),
            "최신 보고서 코멘트가 보존돼야 한다"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// #915: reports 경로 읽기 오류가 발생하면 has_newer=false 로 묵살하지 않고 실패로 닫는다.
    #[test]
    fn issue_915_render_fails_on_reports_read_error() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_915_err_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        fs::write(dir.join("reports"), "not a directory").unwrap();
        let d1 = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let err = render(&dir, d1, None, &[], 7, None).unwrap_err();
        assert!(
            err.contains("보고서 디렉터리 읽기 실패"),
            "예상하지 못한 오류 메시지: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// #915: 형식 오류 항목 하나가 앞의 정상 항목을 부분 적용시키고 배치 전체를 막지 않아야 한다.
    #[test]
    fn issue_915_apply_validates_all_items_before_writing() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_915_apply_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let good = json!({
            "type": "build",
            "row": {
                "schema": 1,
                "finished": "2026-12-14T12:00:00+09:00",
                "commit": "0123456789abcdef0123456789abcdef01234567",
                "snapshot": {"date": "2026-12-09", "sha256": null},
                "corpora": {"law": {"laws": 1}},
                "build": {}
            }
        });
        let bad = json!({"type": "unknown"});
        assert!(apply_item_problem(&good).is_none());
        assert!(apply_item_problem(&bad).unwrap().contains("unknown"));
        assert!(apply_item_problem(&json!({"row": {}}))
            .unwrap()
            .contains("type"));
        assert!(apply_item_problem(&json!({"type": "failure", "commit": "short"})).is_some());
        assert!(apply_item_problem(
            &json!({"type": "failure", "commit": "0123456789abcdef0123456789abcdef01234567"})
        )
        .is_none());

        // 뒤에 형식 오류 항목이 있으면 앞의 정상 항목도 반영하지 않는다(부분 적용 방지).
        let err = apply(&dir, &[good.clone(), bad]).unwrap_err();
        assert!(err.contains("2번째"), "{err}");
        assert!(
            !dir.join("data/metrics.jsonl").exists(),
            "형식 오류가 있으면 아무것도 쓰면 안 된다"
        );

        // 전부 정상이면 반영된다.
        apply(&dir, &[good]).unwrap();
        assert!(dir.join("data/metrics.jsonl").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    /// #915: CLI apply 는 형식 오류 파일을 --reject-file 로 알리고 정상 파일만 반영한다.
    #[test]
    fn issue_915_cli_apply_reports_rejected_file_and_applies_valid() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_915_cli_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let good_p = dir.join("good.json");
        let bad_p = dir.join("bad.json");
        fs::write(
            &good_p,
            json!({
            "type": "build",
            "row": {
                "schema": 1,
                "finished": "2026-12-14T12:00:00+09:00",
                "commit": "0123456789abcdef0123456789abcdef01234567",
                "snapshot": {"date": "2026-12-09", "sha256": null},
                "corpora": {"law": {"laws": 1}},
                "build": {}
            }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(&bad_p, r#"{"type":"unknown"}"#).unwrap();
        let rep_p = dir.join("rejected.json");
        let rc = run(&[
            "apply".into(),
            dir.to_string_lossy().into_owned(),
            "--reject-file".into(),
            rep_p.to_string_lossy().into_owned(),
            good_p.to_string_lossy().into_owned(),
            bad_p.to_string_lossy().into_owned(),
        ]);
        assert_eq!(
            rc, 0,
            "형식 오류 파일이 있어도 나머지는 반영하고 0 으로 끝나야 한다"
        );
        assert!(
            dir.join("data/metrics.jsonl").is_file(),
            "정상 항목이 반영되지 않았다"
        );
        let rep: Value = serde_json::from_str(&fs::read_to_string(&rep_p).unwrap()).unwrap();
        let rej = rep["rejected"].as_array().unwrap();
        assert_eq!(rej.len(), 1);
        assert!(rej[0]["path"].as_str().unwrap().ends_with("bad.json"));
        assert!(rej[0]["reason"].as_str().unwrap().contains("unknown"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// #904: `--days`·`--github`·`findings`·`--comment-file` 오류를 빈 값으로 숨기지 않는다.
    #[test]
    fn render_cli_rejects_bad_days_and_unreadable_inputs_904() {
        let d = std::env::temp_dir().join(format!("klaw_ir_904_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let dir = d.to_string_lossy().into_owned();
        let missing = d.join("missing.json").to_string_lossy().into_owned();

        assert_eq!(
            run(&["render".into(), dir.clone(), "--days".into(), "abc".into()]),
            2
        );
        assert_eq!(
            run(&["render".into(), dir.clone(), "--days".into(), "0".into()]),
            2
        );
        assert_eq!(run(&["render".into(), dir.clone(), "--days".into()]), 2);
        assert_eq!(
            run(&[
                "render".into(),
                dir.clone(),
                "--github".into(),
                "--findings".into(),
                missing.clone()
            ]),
            2
        );
        assert_eq!(run(&["render".into(), "--days".into(), "7".into()]), 2);
        assert_eq!(
            run(&[
                "render".into(),
                dir.clone(),
                "--github".into(),
                missing.clone()
            ]),
            1
        );
        assert_eq!(
            run(&[
                "render".into(),
                dir.clone(),
                "--findings".into(),
                missing.clone()
            ]),
            1
        );
        assert_eq!(
            run(&[
                "render".into(),
                dir.clone(),
                "--comment-file".into(),
                missing.clone()
            ]),
            1
        );
        // 단일 대시 플래그를 값으로 흡수하지 않고, 중복 지정도 거부한다 (#904).
        assert_eq!(
            run(&[
                "render".into(),
                dir.clone(),
                "--findings".into(),
                "-h".into()
            ]),
            2
        );
        assert_eq!(
            run(&[
                "render".into(),
                dir.clone(),
                "--days".into(),
                "7".into(),
                "--days".into(),
                "8".into()
            ]),
            2
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn kst_boundary_labels_use_kst_date_not_utc_string_prefix_929() {
        // UTC 12-14 20:00 은 KST 12-15 05:00 이라 12-15 보고서에 들어간다.
        assert_eq!(kst_date_label("2026-12-14T20:00:00Z"), "2026-12-15");
        assert_eq!(kst_month_day_label("2026-12-14T20:00:00Z"), "12-15");
        assert_eq!(kst_datetime_label("2026-12-14T20:00:00Z"), "2026-12-15 05:00");
        assert_eq!(kst_date_label("2026-12-14T12:00:00+09:00"), "2026-12-14");
        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_kst_929_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        let row = json!({
            "schema": 1,
            "finished": "2026-12-14T20:00:00Z",
            "commit": "624477f93a0c70630ffc9a602e28c9d19f12b674",
            "snapshot": {"date": "2026-12-14", "sha256": null},
            "corpora": {"law": {"laws": 10, "refs": 20, "refs_ok": 19, "units": 10, "parsed": 10, "audit_declarations": 100}},
            "build": {"seconds": 60, "peak_bytes": null}
        });
        fs::write(dir.join("data/metrics.jsonl"), format!("{}\n", row)).unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let out = render(&dir, day, None, &[], 7, None).unwrap();
        assert!(
            out.contains("빌드 지표는 2026-12-15에 끝난 전체 빌드"),
            "KST 날짜가 아닌 문자열 앞 10자가 찍혔다"
        );
        assert!(!out.contains("2026-12-14에 끝난 전체 빌드"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_rejects_date_overflow_and_out_of_range_days_instead_of_panicking_929() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_ovf_929_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        let err = render(&dir, NaiveDate::MAX, None, &[], 7, None).unwrap_err();
        assert!(err.contains("날짜") || err.contains("범위"), "{err}");
        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        assert!(render(&dir, day, None, &[], 0, None).is_err());
        assert!(render(&dir, day, None, &[], -3, None).is_err());
        assert!(render(&dir, day, None, &[], 40_000, None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_template_is_an_error_not_headingless_report_870() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_tpl870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 템플릿 파일이 없으면 대체 템플릿으로 성공하지 않고 오류를 낸다.
        let err = load_report_template(&dir.join("none1.md"), &dir.join("none2.md")).unwrap_err();
        assert!(err.contains("템플릿을 읽지 못함"), "{err}");
        // 자리표시자가 없는 템플릿도 거부한다.
        let bad = dir.join("bad.md");
        fs::write(&bad, "# 제목 없음\n").unwrap();
        assert!(load_report_template(&bad, &dir.join("none2.md")).is_err());
        // 저장소의 실제 템플릿은 읽히고 1~7절을 갖는다.
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/ir-report/template.md");
        let tpl = load_report_template(&dir.join("none1.md"), &repo).unwrap();
        assert!(tpl.contains("{{summary}}") && tpl.contains("{{findings}}"));
        assert!(
            tpl.contains("## 1") || tpl.contains("## 7") || tpl.contains("절"),
            "1~7절 제목이 있는 템플릿: {}",
            &tpl[..tpl.len().min(300)]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod review990_tests {
    use super::*;
    #[test]
    fn template_unknown_or_missing_placeholder_rejected_990() {
        let dir = std::env::temp_dir().join(format!("klaw_ir990_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let full = "{{date}}{{period}}{{build_line}}{{summary}}{{series}}{{fields}}{{findings}}{{limits}}{{progress}}{{comment}}{{sources}}";
        let ok = dir.join("ok.md");
        fs::write(&ok, full).unwrap();
        assert!(load_report_template(&ok, &dir.join("none.md")).is_ok());
        let unknown = dir.join("unknown.md");
        fs::write(&unknown, format!("{full}{{{{bogus}}}}")).unwrap();
        assert!(load_report_template(&unknown, &dir.join("none.md")).is_err());
        let missing = dir.join("missing.md");
        fs::write(&missing, full.replace("{{comment}}", "")).unwrap();
        assert!(load_report_template(&missing, &dir.join("none.md")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}

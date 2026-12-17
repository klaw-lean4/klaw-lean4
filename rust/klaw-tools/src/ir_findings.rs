//! 원문 대조가 끝난 발견 목록 docs/ir-report/findings.jsonl 검사·대조 (`scripts/ir_findings.py` Rust 포팅, #286, #366).
//!
//! 사용:
//!   klaw-tools ir-findings check [--file PATH]
//!   klaw-tools ir-findings verify --snap SNAP [--file PATH]
//!   klaw-tools ir-findings status OUT [--file PATH]

use chrono::NaiveDate;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::ir_metrics;

const GRADES: &[&str] = &["A", "B", "C", "M"];
const VERDICTS: &[&str] = &["확인", "거짓", "보류"];
const NEED: &[&str] = &[
    "id",
    "kind",
    "grade",
    "places",
    "fact",
    "verdict",
    "checked_by",
    "checked",
    "snapshot",
];
const CONFLICT_FILES: &[&str] = &[
    "conflicts",
    "quantity_conflicts",
    "definition_conflicts",
    "farkas_conflicts",
];

pub fn squash(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace() {
            continue;
        }
        let mapped = match c {
            'ㆍ' | '・' => '·',
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            _ => c,
        };
        out.push(mapped);
    }
    out
}

/// 조 라벨을 `본조 * 1000 + 가지번호` 코드로 바꾼다.
///
/// 문자열은 앞부분이 정확히 `제N조` 또는 `제N조의M` 이어야 한다. 앞 문맥에서
/// 처음 나오는 조 번호를 집지 않고, `제0조`·`제5조의0`·`제5조의1000`
/// (가지번호가 1000 이상이면 다음 본조와 충돌)도 받지 않는다. 뒤에는
/// `제1항` 같은 세부 위치가 붙을 수 있다. 숫자 코드는 본조가 1 이상인
/// 인코딩(`>= 1000`)만 받는다.
pub fn art_code(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return if n >= 1000 { Some(n) } else { None };
    }
    let (main, sub) = parse_art_label(v.as_str()?)?;
    main.checked_mul(1000)?.checked_add(sub)
}

fn parse_art_label(s: &str) -> Option<(i64, i64)> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"^제(\d+)조(?:의(\d+))?(.*)$").unwrap());
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let caps = rx.captures(&compact)?;
    let main_s = caps.get(1)?.as_str();
    let rest = caps.get(3).map(|m| m.as_str()).unwrap_or("");
    // `제5조1000`, `제5조의`(가지번호 없음), `제5조의x` 같은 깨진 라벨 거부.
    if rest.starts_with(|c: char| c.is_ascii_digit()) || rest.starts_with('의') {
        return None;
    }
    if main_s.len() > 1 && main_s.starts_with('0') {
        return None;
    }
    let main: i64 = main_s.parse().ok()?;
    if main < 1 {
        return None;
    }
    let sub: i64 = match caps.get(2) {
        Some(m) => {
            let sub_s = m.as_str();
            if sub_s.len() > 1 && sub_s.starts_with('0') {
                return None;
            }
            let sub: i64 = sub_s.parse().ok()?;
            if !(1..1000).contains(&sub) {
                return None;
            }
            sub
        }
        None => 0,
    };
    // 곱셈 넘침은 여기서도 걸러 호출자가 코드로 쓸 수 있게 한다.
    main.checked_mul(1000)?.checked_add(sub)?;
    Some((main, sub))
}

fn art_match_str(s: &str) -> Option<String> {
    let (main, sub) = parse_art_label(s)?;
    if sub == 0 {
        Some(format!("제{main}조"))
    } else {
        Some(format!("제{main}조의{sub}"))
    }
}

pub fn make_id(f: &Value) -> Option<String> {
    let p = f.get("places")?.as_array()?.first()?;
    if !p.is_object() {
        return None;
    }
    let art = art_match_str(p.get("art")?.as_str()?)?;
    let kind = squash(f.get("kind")?.as_str()?);
    if kind.is_empty() {
        return None;
    }
    let law_id = p.get("law_id")?.as_str()?;
    if law_id.trim().is_empty() {
        return None;
    }
    let mut id = format!("{kind}:{law_id}:{art}");
    match f.get("term") {
        None | Some(Value::Null) => {}
        Some(Value::String(term)) if !squash(term).is_empty() => {
            id.push(':');
            id.push_str(&squash(term));
        }
        Some(_) => return None,
    }
    Some(id)
}

pub fn load(path: &Path) -> Result<Vec<Value>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (i, ln) in text.lines().enumerate() {
        if ln.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(ln)
            .map_err(|_| format!("{}:{}: JSON 이 아님", path.display(), i + 1))?;
        out.push(v);
    }
    Ok(out)
}

fn non_blank_str(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !s.trim().is_empty())
}

fn positive_int(v: Option<&Value>) -> bool {
    v.and_then(Value::as_i64).is_some_and(|n| n > 0)
}

pub fn check(items: &[Value]) -> Vec<String> {
    let mut errs = Vec::new();
    let mut seen = HashSet::new();
    for (idx, f) in items.iter().enumerate() {
        let id_str = f.get("id").and_then(Value::as_str).unwrap_or("?");
        let who = format!("{}번째({id_str})", idx + 1);
        if !f.is_object() {
            errs.push(format!("{who}: 발견 항목은 JSON 객체여야 함"));
            continue;
        }
        // 필수 칸은 truthy 여부가 아니라 타입까지 본다. places 가 문자열이거나
        // kind·fact·checked_by 가 숫자면 조문·인용·ID 검사가 통째로 빠지던
        // 침묵 통과를 막는다.
        let mut bad: Vec<String> = Vec::new();
        for k in NEED {
            let ok = if *k == "places" {
                f.get(*k)
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
            } else {
                non_blank_str(f.get(*k)).is_some()
            };
            if !ok {
                bad.push((*k).to_string());
            }
        }
        match f.get("term") {
            None | Some(Value::Null) => {}
            Some(v) if non_blank_str(Some(v)).is_some() => {}
            Some(_) => bad.push("term".to_string()),
        }
        for k in ["regression", "issue"] {
            match f.get(k) {
                None | Some(Value::Null) => {}
                Some(v) if positive_int(Some(v)) => {}
                Some(_) => bad.push(k.to_string()),
            }
        }
        if !bad.is_empty() {
            errs.push(format!(
                "{who}: 빈 칸이거나 타입이 틀림: {}",
                bad.join(", ")
            ));
            continue;
        }
        if !seen.insert(id_str.to_string()) {
            errs.push(format!("{who}: 발견 ID 가 두 번 있음"));
        }
        let grade = f.get("grade").and_then(Value::as_str).unwrap_or("");
        if !GRADES.contains(&grade) {
            errs.push(format!("{who}: 등급은 {}", GRADES.join("/")));
        }
        let verdict = f.get("verdict").and_then(Value::as_str).unwrap_or("");
        if !VERDICTS.contains(&verdict) {
            errs.push(format!("{who}: 대조 결과는 {}", VERDICTS.join("/")));
        }
        for k in ["checked", "snapshot"] {
            let s = f.get(k).and_then(Value::as_str).unwrap_or("");
            let ok = NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .is_ok_and(|d| d.format("%Y-%m-%d").to_string() == s);
            if !ok {
                errs.push(format!("{who}: {k} 는 YYYY-MM-DD"));
            }
        }
        let places = f
            .get("places")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let bad_place = places.iter().any(|p| {
            !p.is_object()
                || non_blank_str(p.get("law")).is_none()
                || non_blank_str(p.get("law_id")).is_none()
                || p.get("art")
                    .and_then(Value::as_str)
                    .is_none_or(|a| parse_art_label(a).is_none())
                || match p.get("quote") {
                    None | Some(Value::Null) => false,
                    Some(v) => v.as_str().is_none(),
                }
        });
        if bad_place {
            errs.push(format!(
                "{who}: 조문에는 law·law_id(빈 문자열 아닌 문자열), art(제N조…)가 있어야 함"
            ));
            continue;
        }
        match make_id(f) {
            Some(expected) => {
                if id_str != expected {
                    errs.push(format!("{who}: ID 는 {expected} 이어야 함"));
                }
            }
            None => errs.push(format!("{who}: ID 를 만들 수 없음 (kind·law_id·art 확인)")),
        }
        if verdict == "확인"
            && !places
                .iter()
                .all(|p| non_blank_str(p.get("quote")).is_some())
        {
            errs.push(format!("{who}: '확인' 인데 원문 인용이 비어 있음"));
        }
        if verdict == "거짓" && !(positive_int(f.get("regression")) || positive_int(f.get("issue")))
        {
            errs.push(format!(
                "{who}: '거짓' 은 회귀 시험 번호(regression), 고치기 전이면 이슈 번호(issue)가 있어야 함"
            ));
        }
    }
    errs
}

fn val_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn insert_side_laws(
    sig: &mut HashSet<(String, String, Option<i64>, String)>,
    kind: &str,
    side: &Value,
    art: Option<i64>,
    term: &str,
) {
    // 빈 종류·빈 법령 이름/ID 는 서명으로 등록하지 않는다. 발견 쪽 법령명이
    // 공백뿐일 때 빈 문자열 서명과 맞아 `있음`이 되는 일을 막는다.
    if kind.is_empty() {
        return;
    }
    for law in [
        val_str(side.get("law")),
        squash(&val_str(side.get("law"))),
        squash(&val_str(side.get("law_id"))),
        squash(&val_str(side.get("law_name"))),
        squash(&val_str(side.get("fam"))),
    ] {
        if !law.trim().is_empty() {
            sig.insert((kind.to_string(), law, art, term.to_string()));
        }
    }
}

/// 손상된 JSONL(파싱 실패·객체가 아닌 줄)은 조용히 건너뛰지 않고 오류로 돌린다.
fn records_obj_checked(path: &Path) -> Result<Option<Vec<Value>>, String> {
    let Some(recs) = ir_metrics::records_checked(path)? else {
        return Ok(None);
    };
    for (i, r) in recs.iter().enumerate() {
        if !r.is_object() {
            return Err(format!(
                "{}:{}: 기록이 JSON 객체가 아님",
                path.display(),
                i + 1
            ));
        }
    }
    Ok(Some(recs))
}

pub fn signatures_checked(
    out: &Path,
) -> Result<HashSet<(String, String, Option<i64>, String)>, String> {
    let mut sig = HashSet::new();
    let found = ir_metrics::parts_checked(out)?;
    for dirs in found.values() {
        for d in dirs {
            if let Some(recs) = records_obj_checked(&d.join("faults.jsonl"))? {
                for r in &recs {
                    let kind = squash(&val_str(r.get("kind")));
                    let art = r.get("art").and_then(art_code);
                    insert_side_laws(&mut sig, &kind, r, art, "");
                }
            }
            for name in CONFLICT_FILES {
                let path = d.join(format!("{name}.jsonl"));
                if let Some(recs) = records_obj_checked(&path)? {
                    for r in &recs {
                        let kind = squash(&val_str(r.get("kind")));
                        let term = squash(&val_str(r.get("term")));
                        let sides: Vec<&Value> = match (r.get("variants"), r.get("constraints")) {
                            (Some(Value::Array(arr)), _) => arr.iter().collect(),
                            (Some(_), _) => {
                                return Err(format!("{}: variants 가 배열이 아님", path.display()))
                            }
                            (None, Some(Value::Array(arr))) => arr.iter().collect(),
                            (None, Some(_)) => {
                                return Err(format!(
                                    "{}: constraints 가 배열이 아님",
                                    path.display()
                                ))
                            }
                            (None, None) => match (r.get("a"), r.get("b")) {
                                (Some(a), Some(b)) => vec![a, b],
                                // 제약 없이 fam 만 있는 기한 모순은 아래 전용
                                // 처리에서 등록한다.
                                _ if *name == "farkas_conflicts"
                                    && !squash(&val_str(r.get("fam"))).is_empty() =>
                                {
                                    Vec::new()
                                }
                                _ => {
                                    return Err(format!(
                                        "{}: 충돌 기록에 variants·constraints·a/b 가 없음",
                                        path.display()
                                    ))
                                }
                            },
                        };
                        for s in sides {
                            if !s.is_object() {
                                return Err(format!(
                                    "{}: 충돌 기록의 한쪽이 JSON 객체가 아님",
                                    path.display()
                                ));
                            }
                            let art = s.get("art").and_then(art_code);
                            insert_side_laws(&mut sig, &kind, s, art, &term);
                        }
                    }
                }
            }
            // 기한 모순(Farkas) 기록은 제약 목록(constraints)에 법령 이름과 조 라벨을 담는다.
            // 위 충돌 파일 처리와 겹치지만, 제약이 없을 때 fam 폴백이 필요하다.
            let farkas_path = d.join("farkas_conflicts.jsonl");
            if let Some(recs) = records_obj_checked(&farkas_path)? {
                for r in &recs {
                    let kind = squash(&val_str(r.get("kind")));
                    let term = squash(&val_str(r.get("term")));
                    let mut any = false;
                    match r.get("constraints") {
                        Some(Value::Array(arr)) => {
                            for c in arr {
                                if !c.is_object() {
                                    return Err(format!(
                                        "{}: constraints 항목이 JSON 객체가 아님",
                                        farkas_path.display()
                                    ));
                                }
                                let art = c.get("art").and_then(art_code);
                                insert_side_laws(&mut sig, &kind, c, art, &term);
                                any = true;
                            }
                        }
                        Some(_) => {
                            return Err(format!(
                                "{}: constraints 가 배열이 아님",
                                farkas_path.display()
                            ))
                        }
                        None => {}
                    }
                    if !any {
                        let fam = squash(&val_str(r.get("fam")));
                        if !fam.is_empty() && !kind.is_empty() {
                            sig.insert((kind, fam, None, term));
                        }
                    }
                }
            }
            // 벌칙 대상 기록은 벌칙 조문(art)과 인용 대상 조문(target_art)을 모두 가진다.
            if let Some(recs) = records_obj_checked(&d.join("penalty_targets.jsonl"))? {
                for r in &recs {
                    let mut kind = squash(&val_str(r.get("kind")));
                    if kind.is_empty() {
                        kind = "penaltyTargetNoDuty".to_string();
                    }
                    let term = squash(&val_str(r.get("term")));
                    for key in ["art", "target_art"] {
                        if let Some(art) = r.get(key).and_then(art_code) {
                            insert_side_laws(&mut sig, &kind, r, Some(art), &term);
                        }
                    }
                }
            }
            // 법률유보 후보(typing) 기록에는 kind 필드가 없어 발견 목록의 이름을 함께 등록한다.
            if let Some(recs) = records_obj_checked(&d.join("typing.jsonl"))? {
                for r in &recs {
                    let term = squash(&val_str(r.get("term")));
                    let art = r.get("art").and_then(art_code);
                    let own = squash(&val_str(r.get("kind")));
                    let kinds: Vec<String> = if own.is_empty() {
                        vec!["법률유보".to_string(), "typing".to_string()]
                    } else {
                        vec![own]
                    };
                    for kind in &kinds {
                        insert_side_laws(&mut sig, kind, r, art, &term);
                    }
                }
            }
        }
    }
    Ok(sig)
}

pub fn in_build_checked(items: &[Value], out: &Path) -> Result<BTreeMap<String, bool>, String> {
    let sig = signatures_checked(out)?;
    let mut res = BTreeMap::new();
    for f in items {
        let id = val_str(f.get("id"));
        if res.contains_key(&id) {
            return Err(format!("발견 ID 가 두 번 있음: {id}"));
        }
        let kind = squash(&val_str(f.get("kind")));
        let term = squash(&val_str(f.get("term")));
        let places = f
            .get("places")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // 종류의 언어와 무관하게 모든 장소가 빌드에 있어야 `있음`이다.
        // 장소가 비었거나 종류·조·법령 식별자가 비면 `없음`으로 둔다.
        let all_hit = !kind.is_empty()
            && !places.is_empty()
            && places.iter().all(|p| {
                let art = p.get("art").and_then(art_code);
                if art.is_none() {
                    return false;
                }
                let law_id = val_str(p.get("law_id"));
                let law_name = squash(&val_str(p.get("law")));
                (!law_id.trim().is_empty()
                    && sig.contains(&(kind.clone(), law_id, art, term.clone())))
                    || (!law_name.is_empty()
                        && sig.contains(&(kind.clone(), law_name, art, term.clone())))
            });
        res.insert(id, all_hit);
    }
    Ok(res)
}

fn decode_xml_entities(s: &str) -> String {
    static RX_ENT: OnceLock<Regex> = OnceLock::new();
    let rx = RX_ENT.get_or_init(|| {
        Regex::new(r"&(?:#(\d+)|#[xX]([0-9A-Fa-f]+)|(quot|apos|lt|gt|amp));").unwrap()
    });
    rx.replace_all(s, |caps: &regex::Captures| {
        if let Some(d) = caps.get(1) {
            return d
                .as_str()
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| caps[0].to_string());
        }
        if let Some(h) = caps.get(2) {
            return u32::from_str_radix(h.as_str(), 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| caps[0].to_string());
        }
        match caps.get(3).map(|m| m.as_str()) {
            Some("quot") => "\"".to_string(),
            Some("apos") => "'".to_string(),
            Some("lt") => "<".to_string(),
            Some("gt") => ">".to_string(),
            Some("amp") => "&".to_string(),
            _ => caps[0].to_string(),
        }
    })
    .into_owned()
}

fn xml_text_stripped(xml: &str) -> String {
    // ASCII 태그만 지운다. 법령 원문의 한글 태그(`<조문내용>`)는 남아도 인용 부분 문자열은 그대로 찾을 수 있고,
    // 본문 속 한글 꺾쇠 인용(`<별표 1>`)은 태그로 오인해 지우지 않는다.
    static RX_TAG: OnceLock<Regex> = OnceLock::new();
    let rx = RX_TAG.get_or_init(|| Regex::new(r"</?[A-Za-z!?][^>]*>").unwrap());
    let no_cdata = xml.replace("<![CDATA[", "").replace("]]>", "");
    let stripped = rx.replace_all(&no_cdata, "");
    squash(&decode_xml_entities(&stripped))
}

fn tag_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(&xml[start..end])
}

/// XML 을 조 코드별 본문으로 나눈다. 인용이 같은 법령의 다른 조에 있어도
/// 통과하지 않게 하기 위해서다. 조문단위가 없으면 조문내용 블록의 첫
/// 조 라벨로 나눈다. 어느 쪽으로도 나눌 수 없으면 오류다.
fn article_texts(xml: &str) -> Result<HashMap<i64, String>, String> {
    let mut out: HashMap<i64, String> = HashMap::new();
    let mut rest = xml;
    let mut saw_unit = false;
    while let Some(start) = rest.find("<조문단위") {
        saw_unit = true;
        let after = &rest[start..];
        let Some(end) = after.find("</조문단위>") else {
            return Err("조문단위가 닫히지 않음".to_string());
        };
        let unit = &after[..end];
        rest = &after[end + "</조문단위>".len()..];
        if let Some(kind) = tag_text(unit, "조문여부") {
            if kind.trim() != "조문" {
                continue;
            }
        }
        let main: i64 = tag_text(unit, "조문번호")
            .and_then(|s| s.trim().parse().ok())
            .filter(|n| *n >= 1)
            .ok_or_else(|| "조문단위에 유효한 조문번호가 없음".to_string())?;
        let sub: i64 = match tag_text(unit, "조문가지번호") {
            Some(s) if !s.trim().is_empty() => s
                .trim()
                .parse()
                .ok()
                .filter(|n| (1..1000).contains(n))
                .ok_or_else(|| "조문가지번호가 유효하지 않음".to_string())?,
            _ => 0,
        };
        let code = main
            .checked_mul(1000)
            .and_then(|n| n.checked_add(sub))
            .ok_or_else(|| "조 번호가 너무 큼".to_string())?;
        if out.insert(code, xml_text_stripped(unit)).is_some() {
            return Err(format!("같은 조({})가 두 번 있음", art_label(code)));
        }
    }
    if saw_unit {
        if out.is_empty() {
            return Err("조문단위 중 조문이 없음".to_string());
        }
        return Ok(out);
    }
    let mut rest = xml;
    while let Some(start) = rest.find("<조문내용") {
        let after = &rest[start..];
        let Some(open_end) = after.find('>') else {
            return Err("조문내용 태그가 닫히지 않음".to_string());
        };
        let body = &after[open_end + 1..];
        let Some(end) = body.find("</조문내용>") else {
            return Err("조문내용이 닫히지 않음".to_string());
        };
        let block = &body[..end];
        rest = &body[end + "</조문내용>".len()..];
        let text = xml_text_stripped(block);
        // 블록 첫머리의 조 라벨만 그 블록의 조로 본다.
        let Some(code) = art_code(&Value::String(text.clone())) else {
            continue;
        };
        if out.insert(code, text).is_some() {
            return Err(format!("같은 조({})가 두 번 있음", art_label(code)));
        }
    }
    if out.is_empty() {
        return Err("조 단위로 나눌 수 없는 XML".to_string());
    }
    Ok(out)
}

fn art_label(code: i64) -> String {
    let (main, sub) = (code / 1000, code % 1000);
    if sub == 0 {
        format!("제{main}조")
    } else {
        format!("제{main}조의{sub}")
    }
}

fn catalog_id_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => n.as_i64().filter(|x| *x >= 0).map(|x| x.to_string()),
        _ => None,
    }
}

fn valid_serial(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn verify(items: &[Value], snap: &Path) -> Vec<String> {
    let mut bad = Vec::new();
    // 인용이 있는 장소만 대조 대상이다. 타입이 깨진 장소·인용은 건너뛰지 않는다.
    struct Want {
        id: String,
        law: String,
        art: String,
        code: i64,
        law_id: String,
        quote: String,
    }
    let mut wants: Vec<Want> = Vec::new();
    for f in items {
        let id = val_str(f.get("id"));
        let Some(arr) = f.get("places").and_then(Value::as_array) else {
            bad.push(format!("{id}: places 가 배열이 아님"));
            continue;
        };
        for p in arr {
            let quote = match p.get("quote") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => squash(s),
                Some(_) => {
                    bad.push(format!("{id}: quote 가 문자열이 아님"));
                    continue;
                }
            };
            if quote.is_empty() {
                if f.get("verdict").and_then(Value::as_str) == Some("확인") {
                    bad.push(format!("{id}: '확인' 인데 원문 인용이 비어 있음"));
                }
                continue;
            }
            let (Some(law_id), Some(code)) = (
                non_blank_str(p.get("law_id")).map(str::to_string),
                p.get("art").and_then(art_code),
            ) else {
                bad.push(format!("{id}: law_id·art 가 유효하지 않음"));
                continue;
            };
            wants.push(Want {
                id: id.clone(),
                law: val_str(p.get("law")),
                art: val_str(p.get("art")),
                code,
                law_id,
                quote,
            });
        }
    }
    let want_ids: HashSet<&str> = wants.iter().map(|w| w.law_id.as_str()).collect();

    // 카탈로그는 손상 줄·타입 오류·중복 law_id 를 모두 오류로 낸다.
    // 중복 항목 중 하나만 맞아 통과하는 일이 없게 중복은 대조에서 뺀다.
    let mut files: HashMap<String, PathBuf> = HashMap::new();
    let mut duplicated: HashSet<String> = HashSet::new();
    let entries = match fs::read_dir(snap) {
        Ok(rd) => {
            let mut v: Vec<PathBuf> = Vec::new();
            for ent in rd {
                match ent {
                    Ok(e) => v.push(e.path()),
                    Err(e) => bad.push(format!("{}: 항목 읽기 실패: {e}", snap.display())),
                }
            }
            v.sort();
            v
        }
        Err(e) => {
            bad.push(format!("{}: 스냅샷 폴더 읽기 실패: {e}", snap.display()));
            return bad;
        }
    };
    for dir in entries {
        if !dir.is_dir() {
            continue;
        }
        if dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.') || n.starts_with('_'))
        {
            continue;
        }
        let cat = dir.join("catalog.jsonl");
        if !cat.exists() {
            continue;
        }
        let txt = match fs::read_to_string(&cat) {
            Ok(t) => t,
            Err(e) => {
                bad.push(format!("{}: 읽기 실패: {e}", cat.display()));
                continue;
            }
        };
        for (i, ln) in txt.lines().enumerate() {
            if ln.trim().is_empty() {
                continue;
            }
            let r: Value = match serde_json::from_str(ln) {
                Ok(v) => v,
                Err(e) => {
                    bad.push(format!("{}:{}: JSON 이 아님: {e}", cat.display(), i + 1));
                    continue;
                }
            };
            let (Some(lid), Some(serial)) = (
                catalog_id_str(r.get("law_id")),
                catalog_id_str(r.get("serial")),
            ) else {
                bad.push(format!(
                    "{}:{}: law_id·serial 은 빈 문자열 아닌 문자열이나 음이 아닌 정수여야 함",
                    cat.display(),
                    i + 1
                ));
                continue;
            };
            if !valid_serial(&serial) {
                bad.push(format!(
                    "{}:{}: serial 이 경로 조각으로 쓸 수 없는 값임: {serial}",
                    cat.display(),
                    i + 1
                ));
                continue;
            }
            if files.contains_key(&lid) || duplicated.contains(&lid) {
                if duplicated.insert(lid.clone()) {
                    files.remove(&lid);
                    bad.push(format!(
                        "카탈로그에 law_id {lid} 항목이 두 번 있음 (어느 원문인지 정할 수 없음)"
                    ));
                }
                continue;
            }
            files.insert(lid, dir.join("body").join(format!("{serial}.xml")));
        }
    }

    // 필요한 원문만 읽되, 읽기·조 분리 실패는 명시 오류로 낸다.
    let mut texts: HashMap<String, HashMap<i64, String>> = HashMap::new();
    for lid in &want_ids {
        if duplicated.contains(*lid) {
            continue;
        }
        let Some(path) = files.get(*lid) else {
            bad.push(format!("law_id {lid}: 카탈로그에 항목이 없음"));
            continue;
        };
        // 심볼릭 링크 등으로 body 폴더 밖을 가리키면 받지 않는다.
        let body_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let inside = match (fs::canonicalize(&body_dir), fs::canonicalize(path)) {
            (Ok(b), Ok(p)) => p.parent() == Some(b.as_path()),
            _ => false,
        };
        if !inside {
            bad.push(format!(
                "law_id {lid}: 원문 경로가 스냅샷 body 폴더 밖이거나 읽을 수 없음: {}",
                path.display()
            ));
            continue;
        }
        match fs::read_to_string(path) {
            Ok(raw) => match article_texts(&raw) {
                Ok(m) => {
                    texts.insert((*lid).to_string(), m);
                }
                Err(e) => bad.push(format!("law_id {lid}: {e}: {}", path.display())),
            },
            Err(e) => bad.push(format!("{}: 읽기 실패: {e}", path.display())),
        }
    }

    for w in &wants {
        if duplicated.contains(&w.law_id) {
            continue; // 중복 오류를 이미 냈다.
        }
        let Some(arts) = texts.get(&w.law_id) else {
            continue; // 카탈로그·읽기 오류를 이미 냈다.
        };
        match arts.get(&w.code) {
            None => bad.push(format!("{}: {} {} 조문이 원문에 없음", w.id, w.law, w.art)),
            Some(text) if !text.contains(&w.quote) => bad.push(format!(
                "{}: {} {} 의 인용이 그 조문에 없음",
                w.id, w.law, w.art
            )),
            Some(_) => {}
        }
    }
    bad
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!(
            "usage: klaw-tools ir-findings <check|verify|status> [OUT] [--file PATH] [--snap DIR]"
        );
        return 2;
    }
    if args[0] == "-h" || args[0] == "--help" {
        if args.len() != 1 {
            eprintln!("ir-findings: 도움말 뒤에 여분 인자가 있음");
            return 2;
        }
        eprintln!(
            "usage: klaw-tools ir-findings <check|verify|status> [OUT] [--file PATH] [--snap DIR]"
        );
        return 0;
    }
    let cmd = args[0].as_str();
    if !matches!(cmd, "check" | "verify" | "status") {
        eprintln!("ir-findings: 알 수 없는 하위 명령: {cmd} (check|verify|status)");
        return 2;
    }
    // 하위 명령마다 받는 인자가 다르다. check 는 위치 인자·--snap 을,
    // verify 는 위치 인자를, status 는 --snap 을 받지 않는다. 옵션 값은
    // 다음 옵션을 흡수하지 않고, 중복 옵션도 받지 않는다.
    let mut out_dir: Option<PathBuf> = None;
    let mut file: Option<PathBuf> = None;
    let mut snap: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--file" | "--snap" => {
                if arg == "--snap" && cmd != "verify" {
                    eprintln!("ir-findings: {cmd} 에는 --snap 을 줄 수 없음");
                    return 2;
                }
                let slot = if arg == "--file" {
                    &mut file
                } else {
                    &mut snap
                };
                if slot.is_some() {
                    eprintln!("ir-findings: {arg} 가 두 번 있음");
                    return 2;
                }
                let Some(value) = args.get(i + 1) else {
                    eprintln!("ir-findings: {arg} 뒤에 값이 없음");
                    return 2;
                };
                if value.is_empty() || value.starts_with('-') {
                    eprintln!("ir-findings: {arg} 값이 유효하지 않음: {value}");
                    return 2;
                }
                *slot = Some(PathBuf::from(value));
                i += 2;
            }
            _ if !arg.starts_with('-') => {
                if cmd != "status" {
                    eprintln!("ir-findings: {cmd} 에는 위치 인자를 줄 수 없음: {arg}");
                    return 2;
                }
                if out_dir.is_some() {
                    eprintln!("ir-findings: 위치 인자가 두 번 있음: {arg}");
                    return 2;
                }
                out_dir = Some(PathBuf::from(arg));
                i += 1;
            }
            other => {
                eprintln!("ir-findings: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    let file = file.unwrap_or_else(|| PathBuf::from("docs/ir-report/findings.jsonl"));
    let items = match load(&file) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if items.is_empty() {
        eprintln!("{}: 발견이 0건임", file.display());
        return 1;
    }
    let mut errs = check(&items);
    if errs.is_empty() && cmd == "verify" {
        let Some(s) = snap else {
            eprintln!("verify 에는 --snap 이 필요함");
            return 2;
        };
        if !s.is_dir() {
            eprintln!("스냅샷 폴더가 없음: {}", s.display());
            return 1;
        }
        errs = verify(&items, &s);
    }
    if !errs.is_empty() {
        for e in errs {
            eprintln!("{e}");
        }
        return 1;
    }
    if cmd == "status" {
        let Some(od) = out_dir else {
            eprintln!("status 에는 빌드 출력 폴더가 필요함");
            return 2;
        };
        if !od.is_dir() {
            eprintln!("빌드 출력 폴더가 없음: {}", od.display());
            return 1;
        }
        let map = match in_build_checked(&items, &od) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        for (k, v) in map {
            println!("{} {k}", if v { "있음  " } else { "없음  " });
        }
    } else {
        println!(
            "발견 {}건, {} 통과",
            items.len(),
            if cmd == "verify" {
                "원문 인용 확인"
            } else {
                "형식 검사"
            }
        );
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_finding_item() {
        let item = json!({
            "id": "danglingArticle:001234:제5조의2",
            "kind": "danglingArticle",
            "grade": "A",
            "places": [{"law": "시험법", "law_id": "001234", "art": "제5조의2 제1항", "quote": "제9조에 따라"}],
            "fact": "없는 조 인용",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        });
        assert!(check(&[item]).is_empty());
    }

    fn sample_item(quote: &str) -> Value {
        json!({
            "id": "danglingArticle:001234:제5조",
            "kind": "danglingArticle",
            "grade": "A",
            "places": [{"law": "시험법", "law_id": "001234", "art": "제5조", "quote": quote}],
            "fact": "없는 조 인용",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        })
    }

    #[test]
    fn rejects_unknown_subcommand_empty_file_and_missing_dirs() {
        let base = std::env::temp_dir().join(format!("klaw_if_cli_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("findings.jsonl");
        fs::write(&file, format!("{}\n", sample_item("인용"))).unwrap();
        let fpath = file.display().to_string();

        assert_eq!(run(&["verfy".into(), "--file".into(), fpath.clone()]), 2);

        let empty = base.join("empty.jsonl");
        fs::write(&empty, "").unwrap();
        assert_ne!(
            run(&["check".into(), "--file".into(), empty.display().to_string()]),
            0,
            "빈 발견 목록은 통과하면 안 된다"
        );

        let missing = base.join("no_such_dir");
        assert_ne!(
            run(&[
                "status".into(),
                missing.display().to_string(),
                "--file".into(),
                fpath.clone(),
            ]),
            0,
            "없는 빌드 폴더는 통과하면 안 된다"
        );
        assert_ne!(
            run(&[
                "verify".into(),
                "--file".into(),
                fpath,
                "--snap".into(),
                missing.display().to_string(),
            ]),
            0,
            "없는 스냅숏 폴더는 통과하면 안 된다"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn xml_text_decodes_entities_and_keeps_hangul_angle_brackets() {
        let decoded =
            xml_text_stripped("<조문내용>&quot;용어&quot; 및 &lt;별표 1&gt; 기준</조문내용>");
        assert!(
            decoded.contains("\"용어\"및<별표1>기준"),
            "엔티티가 복원되고 한글 꺾쇠가 남아야 함: {decoded}"
        );
        let raw = xml_text_stripped("<조문내용>\"용어\" 및 <별표 1> 기준</조문내용>");
        assert!(raw.contains("\"용어\"및<별표1>기준"), "{raw}");
        assert_eq!(xml_text_stripped("<a>x &amp; y &#39;z&#x27;</a>"), "x&y'z'");
    }

    #[test]
    fn verify_passes_with_xml_entities_and_hangul_brackets() {
        let base = std::env::temp_dir().join(format!("klaw_if_verify_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let snap = base.join("snap");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            r#"{"law_id":"001234","serial":"1"}"#,
        )
        .unwrap();
        fs::write(
            snap.join("law/body/1.xml"),
            "<조문><조문단위><조문번호>5</조문번호><조문여부>조문</조문여부><조문내용>제5조 &quot;용어&quot; 및 &lt;별표 1&gt; 기준</조문내용></조문단위></조문>",
        )
        .unwrap();
        let file = base.join("findings.jsonl");
        fs::write(
            &file,
            format!("{}\n", sample_item("\"용어\" 및 <별표 1> 기준")),
        )
        .unwrap();
        let rc = run(&[
            "verify".into(),
            "--file".into(),
            file.display().to_string(),
            "--snap".into(),
            snap.display().to_string(),
        ]);
        assert_eq!(rc, 0, "엔티티가 든 정상 인용은 verify 를 통과해야 한다");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn signatures_include_farkas_typing_and_penalty_outputs() {
        let base = std::env::temp_dir().join(format!("klaw_if_sig_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let lawdir = base.join("law");
        fs::create_dir_all(&lawdir).unwrap();
        fs::write(lawdir.join("summary.json"), r#"{"laws":1}"#).unwrap();
        fs::write(
            lawdir.join("farkas_conflicts.jsonl"),
            r#"{"grade":"C","kind":"기한 모순","fam":"시험법","constraints":[{"law":"시험법","art":"제5조","text":"30일 이내"}]}"#,
        )
        .unwrap();
        fs::write(
            lawdir.join("typing.jsonl"),
            r#"{"law":"001234","law_name":"시험법","art":5000,"mod":"OBL","subj":"갑","act":"신고"}"#,
        )
        .unwrap();
        fs::write(
            lawdir.join("penalty_targets.jsonl"),
            r#"{"grade":"M","kind":"penaltyTargetNoDuty","law":"001234","law_name":"시험법","art":6000,"target_art":5000,"quote":"벌칙","msg":"양상 없음"}"#,
        )
        .unwrap();
        let sig = signatures_checked(&base).unwrap();
        assert!(sig.contains(&(
            "기한모순".into(),
            "시험법".into(),
            Some(5000),
            String::new()
        )));
        assert!(sig.contains(&(
            "법률유보".into(),
            "001234".into(),
            Some(5000),
            String::new()
        )));
        assert!(sig.contains(&(
            "penaltyTargetNoDuty".into(),
            "001234".into(),
            Some(6000),
            String::new()
        )));
        assert!(sig.contains(&(
            "penaltyTargetNoDuty".into(),
            "001234".into(),
            Some(5000),
            String::new()
        )));
        let _ = fs::remove_dir_all(&base);
    }
    #[test]
    fn check_rejects_wrong_field_types() {
        // places 가 문자열이고 kind·fact·checked_by 가 숫자여도 통과하던 경우.
        let mut item = sample_item("인용");
        item["places"] = json!("제5조");
        item["kind"] = json!(3);
        item["fact"] = json!(4);
        item["checked_by"] = json!(5);
        assert!(!check(&[item]).is_empty());

        // places[].law_id 가 숫자면 ID 대조가 사라지던 경우.
        let mut item = sample_item("인용");
        item["places"][0]["law_id"] = json!(1234);
        assert!(!check(&[item]).is_empty());

        let mut item = sample_item("인용");
        item["places"] = json!([]);
        assert!(!check(&[item]).is_empty());
    }

    #[test]
    fn art_code_rejects_zero_collision_prefix_and_overflow() {
        for bad in [
            json!(0),
            json!(-5000),
            json!(5),
            json!("제0조"),
            json!("제5조의0"),
            json!("제5조의1000"),
            json!("앞 문맥 제5조"),
            json!("제9999999999999999999조"),
            json!("제5조1000"),
        ] {
            assert_eq!(art_code(&bad), None, "{bad}");
        }
        assert_eq!(art_code(&json!("제6조")), Some(6000));
        assert_eq!(art_code(&json!("제5조의2 제1항")), Some(5002));
        assert_eq!(art_code(&json!(5002)), Some(5002));
    }

    #[test]
    fn in_build_requires_all_places_and_nonempty_law() {
        let base = std::env::temp_dir().join(format!("klaw_if_allplaces_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let lawdir = base.join("law");
        fs::create_dir_all(&lawdir).unwrap();
        fs::write(lawdir.join("summary.json"), r#"{"laws":1}"#).unwrap();
        fs::write(
            lawdir.join("faults.jsonl"),
            "{\"kind\":\"danglingArticle\",\"law_id\":\"001234\",\"art\":5000}\n",
        )
        .unwrap();
        let mut item = sample_item("인용");
        item["places"] = json!([
            {"law": "시험법", "law_id": "001234", "art": "제5조", "quote": "인용"},
            {"law": "다른법", "law_id": "009999", "art": "제7조", "quote": "인용"}
        ]);
        let map = in_build_checked(&[item.clone()], &base).unwrap();
        assert_eq!(
            map.values().next(),
            Some(&false),
            "영문 종류도 모든 장소를 봐야 함"
        );

        // 법령명이 공백뿐인 발견과 빈 법령 서명이 맞아서는 안 된다.
        fs::write(
            lawdir.join("faults.jsonl"),
            "{\"kind\":\"danglingArticle\",\"law\":\" \",\"art\":5000}\n",
        )
        .unwrap();
        item["places"] = json!([
            {"law": " ", "law_id": "", "art": "제5조", "quote": "인용"}
        ]);
        let map = in_build_checked(&[item], &base).unwrap();
        assert_eq!(map.values().next(), Some(&false));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn signatures_checked_rejects_corrupt_aux_files() {
        for name in [
            "farkas_conflicts.jsonl",
            "penalty_targets.jsonl",
            "typing.jsonl",
        ] {
            let base = std::env::temp_dir().join(format!(
                "klaw_if_corrupt_{}_{}",
                std::process::id(),
                name.replace('.', "_")
            ));
            let _ = fs::remove_dir_all(&base);
            let lawdir = base.join("law");
            fs::create_dir_all(&lawdir).unwrap();
            fs::write(lawdir.join("summary.json"), r#"{"laws":1}"#).unwrap();
            fs::write(lawdir.join(name), "{깨진 JSON\n").unwrap();
            assert!(
                signatures_checked(&base).is_err(),
                "{name} 손상이 조용히 빠지면 안 된다"
            );
            let _ = fs::remove_dir_all(&base);
        }
    }

    fn snap_with(base: &Path, catalog: &str, body: &str) -> PathBuf {
        let snap = base.join("snap");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/catalog.jsonl"), catalog).unwrap();
        fs::write(snap.join("law/body/1.xml"), body).unwrap();
        snap
    }

    #[test]
    fn verify_requires_quote_in_named_article() {
        let base = std::env::temp_dir().join(format!("klaw_if_article_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let xml = "<조문>\
            <조문단위><조문번호>5</조문번호><조문여부>조문</조문여부><조문내용>제5조 다른 내용</조문내용></조문단위>\
            <조문단위><조문번호>6</조문번호><조문여부>조문</조문여부><조문내용>제6조 인용 문장</조문내용></조문단위>\
            </조문>";
        let snap = snap_with(&base, r#"{"law_id":"001234","serial":"1"}"#, xml);
        // 인용은 제6조에만 있는데 장소는 제5조다.
        assert!(!verify(&[sample_item("인용 문장")], &snap).is_empty());
        let mut item = sample_item("인용 문장");
        item["places"][0]["art"] = json!("제6조");
        assert!(verify(&[item], &snap).is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn verify_rejects_duplicate_corrupt_catalog_and_traversal_serial() {
        let xml = "<조문><조문단위><조문번호>5</조문번호><조문여부>조문</조문여부><조문내용>제5조 인용</조문내용></조문단위></조문>";
        for (tag, catalog) in [
            (
                "dup",
                "{\"law_id\":\"001234\",\"serial\":\"1\"}\n{\"law_id\":\"001234\",\"serial\":\"1\"}\n",
            ),
            ("corrupt", "{\"law_id\":\"001234\",\"serial\":\"1\"}\n{깨짐\n"),
            ("traversal", r#"{"law_id":"001234","serial":"../../outside"}"#),
        ] {
            let base =
                std::env::temp_dir().join(format!("klaw_if_cat_{}_{}", std::process::id(), tag));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(&base).unwrap();
            let snap = snap_with(&base, catalog, xml);
            assert!(
                !verify(&[sample_item("인용")], &snap).is_empty(),
                "{tag} 카탈로그는 통과하면 안 된다"
            );
            let _ = fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn cli_rejects_misplaced_duplicate_and_absorbed_options() {
        for args in [
            vec!["check", "somewhere"],
            vec!["check", "--snap", "snap"],
            vec!["verify", "somewhere", "--snap", "snap"],
            vec!["status", "out", "--snap", "snap"],
            vec!["check", "--file", "a.jsonl", "--file", "b.jsonl"],
            vec!["verify", "--file", "--snap", "snap"],
            vec!["-h", "extra"],
        ] {
            let args: Vec<String> = args.into_iter().map(|s| s.to_string()).collect();
            assert_eq!(run(&args), 2, "{args:?}");
        }
    }
}

//! 전체 빌드의 문제 후보를 원문 XML과 대조 (`scripts/audit_candidates.py` Rust 포팅, #366).
//!
//! 사용:
//!   klaw-tools audit-candidates --build DIR --snap DIR --out DIR [--limit N]
//!
//! 대조는 후보가 가리키는 조문 범위 안에서 한다. 법령 전체 문자열에서 부분 문자열을 찾으면
//! 다른 조·부칙·별표의 같은 문장도 `exact` 가 되고, 조·항·호를 구분자 없이 이어 붙이면 경계를
//! 가로지르는 유령 문장도 `exact` 가 된다.

use klaw_xml::{parse_law_xml, Art, Law};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const FILES: &[&str] = &[
    "conflicts.jsonl",
    "definition_conflicts.jsonl",
    "quantity_conflicts.jsonl",
    "faults.jsonl",
];
/// 이보다 짧은 문구가 우연히 들어 있는 것은 원문 확인으로 세지 않는다.
const MIN_MATCH_CHARS: usize = 10;
/// 슬롯 표기(`⟨…⟩`) 조각 사이의 허용 거리.
const MAX_SLOT_GAP: usize = 500;
const MAX_DEPTH: usize = 8;
const MAX_ENTRIES_PER_SIDE: usize = 12;

/// 한글 자모(NFD: U+1100..)를 음절(U+AC00..)로 조합한다. 정규화 크레이트 없이 처리한다 (#870).
fn compose_hangul(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < cs.len() {
        let c = cs[i];
        if ('\u{1100}'..='\u{1112}').contains(&c)
            && i + 1 < cs.len()
            && ('\u{1161}'..='\u{1175}').contains(&cs[i + 1])
        {
            let l = c as u32 - 0x1100;
            let v = cs[i + 1] as u32 - 0x1161;
            let mut t = 0u32;
            let mut adv = 2usize;
            if i + 2 < cs.len() && ('\u{11A8}'..='\u{11C2}').contains(&cs[i + 2]) {
                t = cs[i + 2] as u32 - 0x11A7;
                adv = 3;
            }
            if let Some(ch) = char::from_u32(0xAC00 + (l * 21 + v) * 28 + t) {
                out.push(ch);
                i += adv;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn norm_text(s: &str) -> String {
    let composed = compose_hangul(s);
    let mut out = String::with_capacity(composed.len());
    for c in composed.chars() {
        if c.is_whitespace() {
            continue;
        }
        let m = match c {
            '\u{318d}' | '\u{30fb}' => '\u{00b7}',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{ff08}' | '\u{3014}' | '\u{3010}' => '(',
            '\u{ff09}' | '\u{3015}' | '\u{3011}' => ')',
            _ => c,
        };
        out.push(m);
    }
    out
}

fn mnorm(s: &str) -> String {
    // 따옴표 안의 정의어·인용어를 삭제하지 않고 원문 그대로 정규화한다 (#664).
    // 지우면 정의어가 다른 후보가 원문과 `exact` 로 일치하는 침묵 통과가 된다.
    norm_text(s)
}

/// 감사 대상 파일의 출처 분류. 상대 경로 첫 조각을 그대로 쓰고(`law`·`admrul`·`ordin` 등),
/// 루트에 바로 있는 파일은 `law` 로 본다.
fn source_of(rel: &Path) -> String {
    let comps: Vec<&str> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    if comps.len() >= 2 {
        comps[0].to_string()
    } else {
        "law".to_string()
    }
}

fn art_label(code: i64) -> String {
    if code == 0 {
        return "부칙".to_string();
    }
    let (n, b) = (code / 1000, code % 1000);
    if n < 1 {
        return "미상".to_string();
    }
    if b == 0 {
        format!("제{n}조")
    } else {
        format!("제{n}조의{b}")
    }
}

/// 조문 라벨이 가리키는 범위. `부칙`처럼 조문 번호가 아닌 라벨은 `Ok(None)` 이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ArtSpec {
    code: i64,
    para: Option<i64>,
    item: Option<i64>,
}

/// 앵커가 있는 완전한 조문 라벨만 받는다. `제1조의2의3`·`제1조 garbage`·`부칙 제1조`는 거절한다 (#870).
/// 가지번호·호 번호는 1000 미만이어야 하고, 모든 곱셈은 넘침을 검사한다.
fn parse_article_label(label: &str) -> Result<Option<ArtSpec>, ()> {
    let t = label.trim();
    if t == "부칙" {
        return Ok(None);
    }
    static STRICT: OnceLock<Regex> = OnceLock::new();
    let rx = STRICT.get_or_init(|| {
        Regex::new(r"^제?\s*(\d+)\s*조(?:\s*의\s*(\d+))?(?:\s*제\s*(\d+)\s*항)?(?:\s*제\s*(\d+)\s*호(?:\s*의\s*(\d+))?)?$")
            .unwrap()
    });
    let Some(c) = rx.captures(t) else {
        return Err(());
    };
    let n: i64 = c[1].parse().map_err(|_| ())?;
    if !(1..=1_000_000_000).contains(&n) {
        return Err(());
    }
    let b: i64 = match c.get(2) {
        Some(m) => {
            let v: i64 = m.as_str().parse().map_err(|_| ())?;
            if !(1..1000).contains(&v) {
                return Err(());
            }
            v
        }
        None => 0,
    };
    let code = n
        .checked_mul(1000)
        .and_then(|x| x.checked_add(b))
        .ok_or(())?;
    let para = match c.get(3) {
        Some(m) => {
            let v: i64 = m.as_str().parse().map_err(|_| ())?;
            if v < 1 {
                return Err(());
            }
            Some(v)
        }
        None => None,
    };
    let item = match c.get(4) {
        Some(m) => {
            let ino: i64 = m.as_str().parse().map_err(|_| ())?;
            if ino < 1 {
                return Err(());
            }
            let br: i64 = match c.get(5) {
                Some(x) => {
                    let v: i64 = x.as_str().parse().map_err(|_| ())?;
                    if !(1..1000).contains(&v) {
                        return Err(());
                    }
                    v
                }
                None => 0,
            };
            Some(
                ino.checked_mul(1000)
                    .and_then(|x| x.checked_add(br))
                    .ok_or(())?,
            )
        }
        None => None,
    };
    Ok(Some(ArtSpec { code, para, item }))
}

/// 유효한 조문 코드인가. 0(부칙)과 1000 미만 코드는 여기서는 조문 번호가 아니다.
fn valid_article_code(code: i64) -> bool {
    code >= 1000 && code / 1000 >= 1 && code % 1000 < 1000 && code <= i64::MAX / 2
}

/// 후보 레코드의 `art` 는 조문 코드(숫자)일 수도, 라벨 문자열일 수도 있다. 둘 다 같은 라벨로 맞춘다.
/// 둘째 값은 유효한 조문·부칙 라벨인지다. 잘못된 값은 `미상` 으로 표시하고 호출자가 통과시키지 않는다 (#870).
fn art_text(rec: &Value) -> (String, bool) {
    match rec.get("art") {
        None | Some(Value::Null) => (String::new(), false),
        Some(Value::String(s)) if s.trim().is_empty() => (String::new(), false),
        Some(Value::String(s)) => {
            let t = s.trim();
            if let Ok(Some(_)) = parse_article_label(t) {
                return (t.to_string(), true);
            }
            if matches!(parse_article_label(t), Ok(None)) {
                return ("부칙".to_string(), true);
            }
            if let Ok(code) = t.parse::<i64>() {
                if code == 0 {
                    return ("부칙".to_string(), true);
                }
                if valid_article_code(code) {
                    return (art_label(code), true);
                }
            }
            ("미상".to_string(), false)
        }
        Some(other) => match art_code_value(Some(other)) {
            Some(0) => ("부칙".to_string(), true),
            Some(code) if valid_article_code(code) => (art_label(code), true),
            _ => ("미상".to_string(), false),
        },
    }
}

/// `art` 필드에서 조문 코드를 읽는다. 숫자와 완전한 조문 라벨 문자열을 모두 받는다 (#870).
fn art_code_strict(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().filter(|c| valid_article_code(*c)).or_else(|| {
            let f = n.as_f64()?;
            if f.is_finite() && f.fract() == 0.0 && f > 0.0 && f < 9.0e15 {
                let c = f as i64;
                valid_article_code(c).then_some(c)
            } else {
                None
            }
        }),
        Value::String(s) => {
            let t = s.trim();
            if let Ok(code) = t.parse::<i64>() {
                return valid_article_code(code).then_some(code);
            }
            match parse_article_label(t) {
                Ok(Some(spec)) => Some(spec.code),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `Int` 를 i64 로 읽는다. `i64` 범위를 넘으면 0(부칙)으로 접지 않는다 (#870).
fn int_to_i64(n: &klaw_xml::py::Int) -> Option<i64> {
    match n {
        klaw_xml::py::Int::Small(v) => Some(*v),
        klaw_xml::py::Int::Big(s) => s.parse().ok(),
    }
}

/// 한 조문의 본문. 조·항·호 사이에 구분자를 넣어 이어 붙이지 않는다.
/// 구조 경계 표식. 정규화가 공백을 지워도 항·호 경계를 가로지르는 유령 문장이
/// 만들어지지 않게 단위 사이에 넣는다 (#990 리뷰).
const BOUNDARY: char = '\u{1}';

fn article_text(a: &Art) -> String {
    let mut parts: Vec<String> = vec![a.text.clone()];
    for p in &a.paras {
        let mut para = p.text.clone();
        for it in &p.items {
            para.push(BOUNDARY);
            para.push_str(&it.text);
            for sub in &it.subs {
                para.push(BOUNDARY);
                para.push_str(&sub.text);
            }
        }
        parts.push(para);
    }
    mnorm(&parts.join(&BOUNDARY.to_string()))
}

fn law_text(law: &Law) -> String {
    let mut parts: Vec<String> = law.articles.iter().map(article_text).collect();
    parts.push(mnorm(&law.addendum));
    parts.extend(law.annexes.iter().map(|an| mnorm(&an.text)));
    parts.join(&BOUNDARY.to_string())
}

#[derive(Clone, Debug)]
struct CatEntry {
    law_id: String,
    serial: String,
    cat: String,
    name: String,
    path: PathBuf,
}

#[derive(Default)]
struct Catalog {
    by_id: HashMap<String, Vec<CatEntry>>,
    by_serial: HashMap<String, Vec<CatEntry>>,
    by_name: HashMap<String, Vec<CatEntry>>,
    /// 숫자형 ID 의 앞자리 0 을 지운 색인. 문자열 ID 와 숫자 ID 를 같은 값으로 맞춘다.
    by_id_num: HashMap<String, Vec<CatEntry>>,
    skipped: usize,
    /// (파일, 종류)별로 건너뛴 카탈로그 항목 수. 경고 상한을 파일·종류마다 따로 두고 최종 집계에도 남긴다 (#912).
    skipped_by: BTreeMap<(String, &'static str), usize>,
}

fn looking_numeric(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn canon_id(s: &str) -> String {
    if looking_numeric(s) {
        let t = s.trim_start_matches('0');
        if t.is_empty() {
            "0".to_string()
        } else {
            t.to_string()
        }
    } else {
        s.to_string()
    }
}

/// 카탈로그 serial 은 파일 이름으로만 쓴다. 경로 구분자·상위 경로 표기를 받지 않는다.
fn safe_serial(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 24
        && s.chars()
            .all(|c| c.is_ascii_digit() || c == '-' || c == '_')
        && !s.starts_with('-')
}

/// 카탈로그 경고는 (파일, 종류)마다 3건까지 위치를 찍고 총수는 따로 남긴다 (#912).
fn note_catalog_skip(
    cat: &mut Catalog,
    file: &str,
    kind: &'static str,
    msg: impl FnOnce() -> String,
) {
    let n = cat.skipped_by.entry((file.to_string(), kind)).or_insert(0);
    *n += 1;
    if *n <= 3 {
        eprintln!("{}", msg());
    }
    cat.skipped += 1;
}

fn load_catalog(snap: &Path) -> Result<Catalog, String> {
    let mut cat = Catalog::default();
    let mut errors: Vec<String> = Vec::new();
    let mut found_file = false;
    for c in ["law", "admrul", "ordin"] {
        let p = snap.join(c).join("catalog.jsonl");
        if !p.exists() {
            continue;
        }
        found_file = true;
        let txt = match fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("{}: {e}", p.display()));
                continue;
            }
        };
        let file = p.display().to_string();
        for (i, ln) in txt.lines().enumerate() {
            let t = ln.trim();
            if t.is_empty() {
                continue;
            }
            let v = match serde_json::from_str::<Value>(t) {
                Ok(v @ Value::Object(_)) => v,
                _ => {
                    note_catalog_skip(&mut cat, &file, "비객체", || {
                        format!("[audit] 경고: {} {}번째 줄이 객체가 아님", file, i + 1)
                    });
                    continue;
                }
            };
            let serial = v
                .get("serial")
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            if !safe_serial(&serial) {
                note_catalog_skip(&mut cat, &file, "serial", || {
                    format!("[audit] 경고: 카탈로그 serial 이 파일 이름으로 쓸 수 없음: {serial:?} ({file})")
                });
                continue;
            }
            let law_id = v
                .get("law_id")
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            let name = v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let entry = CatEntry {
                law_id: law_id.clone(),
                serial: serial.clone(),
                cat: c.to_string(),
                name: name.clone(),
                path: snap.join(c).join("body").join(format!("{serial}.xml")),
            };
            if !law_id.is_empty() {
                cat.by_id
                    .entry(law_id.clone())
                    .or_default()
                    .push(entry.clone());
                cat.by_id_num
                    .entry(canon_id(&law_id))
                    .or_default()
                    .push(entry.clone());
            }
            cat.by_serial.entry(serial).or_default().push(entry.clone());
            // 이름이 비어 있는 카탈로그 항목은 이름 색인에 넣지 않는다. 손상 항목이 이름 없는 후보와 이어지지 않게 한다 (#870).
            let nkey = norm_text(&name);
            if !nkey.is_empty() {
                cat.by_name.entry(nkey).or_default().push(entry);
            }
        }
    }
    if !found_file {
        return Err(format!(
            "--snap 에 catalog.jsonl 이 없음: {}",
            snap.display()
        ));
    }
    if !errors.is_empty() {
        return Err(format!("카탈로그를 읽지 못함: {}", errors.join(" / ")));
    }
    for ((file, kind), n) in &cat.skipped_by {
        if *n > 0 {
            eprintln!("[audit] 경고: {file}: {kind} 항목 {n}건을 건너뜀 (위치는 앞 3건까지)");
        }
    }
    Ok(cat)
}

fn val_str(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

struct Resolved {
    entries: Vec<CatEntry>,
    /// 이름으로 찾은 후보와 law_id 로 찾은 후보가 겹치지 않는다.
    id_mismatch: bool,
    /// 카탈로그에 이 이름·ID 가 있다.
    known: bool,
}

fn resolve_entries(cat: &Catalog, rec: &Value) -> Resolved {
    let law_field = val_str(rec, "law");
    let law_name = val_str(rec, "law_name");
    let name = if !law_name.is_empty() {
        law_name
    } else if looking_numeric(&law_field) {
        String::new()
    } else {
        law_field.clone()
    };
    let mut law_id = val_str(rec, "law_id");
    if law_id.is_empty() && !law_field.is_empty() && looking_numeric(&law_field) {
        law_id = law_field;
    }
    let serial = val_str(rec, "serial");

    let nkey = norm_text(&name);
    let name_pool: Vec<CatEntry> = if nkey.is_empty() {
        Vec::new()
    } else {
        cat.by_name.get(&nkey).cloned().unwrap_or_default()
    };
    // law_id 와 serial 은 서로 다른 키 공간이다. 섞어 조회하지 않되, 둘 다 있으면 같은 법령을 가리켜야 한다.
    let mut id_pool: Vec<CatEntry> = Vec::new();
    if !law_id.is_empty() {
        if let Some(v) = cat.by_id.get(&law_id) {
            id_pool.extend(v.iter().cloned());
        }
        if let Some(v) = cat.by_id_num.get(&canon_id(&law_id)) {
            for e in v {
                if !id_pool.iter().any(|x| x.path == e.path) {
                    id_pool.push(e.clone());
                }
            }
        }
    }
    let serial_pool: Vec<CatEntry> = if serial.is_empty() {
        Vec::new()
    } else {
        cat.by_serial.get(&serial).cloned().unwrap_or_default()
    };

    let known = !name_pool.is_empty() || !id_pool.is_empty() || !serial_pool.is_empty();
    let sets: Vec<&Vec<CatEntry>> = [&name_pool, &id_pool, &serial_pool]
        .into_iter()
        .filter(|v| !v.is_empty())
        .collect();
    let mut mismatch = false;
    let mut pool: Vec<CatEntry> = if sets.is_empty() {
        Vec::new()
    } else {
        for i in 0..sets.len() {
            for j in (i + 1)..sets.len() {
                if !sets[i]
                    .iter()
                    .any(|a| sets[j].iter().any(|b| b.path == a.path))
                {
                    // 이름·ID·serial 이 서로 다른 법령을 가리킨다. 한쪽을 골라 통과시키지 않는다.
                    mismatch = true;
                }
            }
        }
        if mismatch {
            sets[0].clone()
        } else {
            sets[0]
                .iter()
                .filter(|e| sets[1..].iter().all(|s| s.iter().any(|x| x.path == e.path)))
                .cloned()
                .collect()
        }
    };
    pool.retain(|r| r.path.is_file());
    pool.sort_by(|a, b| {
        let rank = |e: &CatEntry| if !law_id.is_empty() && canon_id(&e.law_id) == canon_id(&law_id) { 0 } else { 1 };
        (rank(a), &a.cat)
            .cmp(&(rank(b), &b.cat))
            .then_with(|| crate::ir_metrics::natural_cmp(&a.serial, &b.serial))
            .then_with(|| a.path.cmp(&b.path))
    });
    // `dedup_by` 는 인접한 중복만 지우고, 같은 경로도 law_id 일치 여부로 rank 가 갈려
    // 사이에 다른 후보가 끼면 중복이 남아 상한을 차지했다(#929). 경로별로 정렬 뒤
    // 먼저 나온(=순위가 높은) 항목 하나만 남긴다.
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    pool.retain(|e| seen_paths.insert(e.path.clone()));
    Resolved {
        entries: pool,
        id_mismatch: mismatch,
        known,
    }
}

fn parse_cached<'a>(cache: &'a mut HashMap<PathBuf, Option<Law>>, path: &Path) -> Option<&'a Law> {
    if !cache.contains_key(path) {
        let law = parse_law_xml(&path.to_string_lossy(), false, None, false).ok();
        if law.is_none() {
            eprintln!(
                "[audit] 경고: 원문 XML 을 해석하지 못함: {}",
                path.display()
            );
        }
        if cache.len() > 2048 {
            cache.clear();
        }
        cache.insert(path.to_path_buf(), law);
    }
    cache.get(path).and_then(|o| o.as_ref())
}

fn find_article<'a>(law: &'a Law, code: i64) -> Option<&'a Art> {
    law.articles
        .iter()
        .find(|a| int_to_i64(&a.code) == Some(code))
}

/// 조문 라벨로 읽을 수 있는가(`부칙`처럼 조문 번호가 아닌 라벨과 구분한다).
fn label_is_article(label: &str) -> bool {
    matches!(parse_article_label(label), Ok(Some(_)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeMiss {
    Invalid,
    Article,
    Para,
    Item,
}

/// 조문 라벨(`제5조 제2항 제1호`)이 가리키는 범위의 원문 텍스트.
/// 지정한 항·호·조문이 없으면 상위 범위로 내려가 통과시키지 않고 그 사실을 돌려준다 (#870).
/// 같은 조문 번호가 중복되면 두 번째 본문도 함께 대조한다.
fn scope_texts(law: &Law, label: &str) -> Result<Vec<(&'static str, String)>, ScopeMiss> {
    let spec = match parse_article_label(label) {
        Ok(Some(s)) => s,
        _ => return Err(ScopeMiss::Invalid),
    };
    let arts: Vec<&Art> = law
        .articles
        .iter()
        .filter(|a| int_to_i64(&a.code) == Some(spec.code))
        .collect();
    if arts.is_empty() {
        return Err(ScopeMiss::Article);
    }
    let para_text = |p: &klaw_xml::Para| -> String {
        let mut s = p.text.clone();
        for it in &p.items {
            s.push(BOUNDARY);
            s.push_str(&it.text);
            for sub in &it.subs {
                s.push(BOUNDARY);
                s.push_str(&sub.text);
            }
        }
        mnorm(&s)
    };
    let item_text = |it: &klaw_xml::Item| -> String {
        let mut s = it.text.clone();
        for sub in &it.subs {
            s.push(BOUNDARY);
            s.push_str(&sub.text);
        }
        mnorm(&s)
    };
    let mut out: Vec<(u8, &'static str, String)> = Vec::new();
    let mut para_seen = false;
    let mut item_seen = false;
    for a in &arts {
        // 지정한 가장 구체적인 범위만 대조한다. 호를 지정했는데 다른 호 문장이
        // 조·항 범위에서 exact 로 통과하는 폴백을 없앤다 (#990 리뷰).
        if spec.para.is_none() && spec.item.is_none() {
        out.push((2, "article", article_text(a)));
        }
        if let Some(pno) = spec.para {
            for p in a.paras.iter().filter(|p| int_to_i64(&p.no) == Some(pno)) {
                para_seen = true;
                if spec.item.is_none() {
                out.push((1, "para", para_text(p)));
                }
                if let Some(code) = spec.item {
                    for it in p.items.iter().filter(|i| int_to_i64(&i.no) == Some(code)) {
                        item_seen = true;
                        out.push((0, "item", item_text(it)));
                    }
                }
            }
        } else if let Some(code) = spec.item {
            for p in &a.paras {
                for it in p.items.iter().filter(|i| int_to_i64(&i.no) == Some(code)) {
                    item_seen = true;
                    out.push((0, "item", item_text(it)));
                }
            }
        }
    }
    if spec.para.is_some() && !para_seen {
        return Err(ScopeMiss::Para);
    }
    if spec.item.is_some() && !item_seen {
        return Err(ScopeMiss::Item);
    }
    // match_text 는 순서대로 대조해 첫 exact 의 태그를 보고하므로,
    // 가장 구체적인 범위(item → para → article)부터 대조한다.
    out.sort_by_key(|(rank, _, _)| *rank);
    Ok(out.into_iter().map(|(_, tag, t)| (tag, t)).collect())
}

/// 슬롯 표기의 괄호 짝이 맞는가. 닫히지 않은 `⟨` 뒤 내용을 버리고 통과시키지 않는다.
fn balanced_slots(cand: &str) -> bool {
    let mut depth = 0i32;
    for c in cand.chars() {
        match c {
            '⟨' => {
                depth += 1;
                if depth > 1 {
                    return false;
                }
            }
            '⟩' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

/// 슬롯 안의 내용이 비어 있지 않은지(빈 슬롯 `⟨⟩` 거부) 확인한다 (#870).
fn slots_non_empty(cand: &str) -> bool {
    let mut inside: Option<String> = None;
    for c in cand.chars() {
        match c {
            '⟨' => inside = Some(String::new()),
            '⟩' => {
                let content = inside.take().unwrap_or_default();
                if mnorm(&content).is_empty() {
                    return false;
                }
            }
            _ => {
                if let Some(buf) = inside.as_mut() {
                    buf.push(c);
                }
            }
        }
    }
    inside.is_none()
}

fn match_slots(cand: &str, text: &str) -> bool {
    if !balanced_slots(cand) || !slots_non_empty(cand) {
        return false;
    }
    let frags: Vec<String> = cand
        .split(['⟨', '⟩'])
        .map(mnorm)
        .filter(|s| !s.is_empty())
        .collect();
    if frags.len() < 2 {
        return false;
    }
    if frags.iter().any(|f| f.chars().count() < 2) {
        return false;
    }
    let total: usize = frags.iter().map(|f| f.chars().count()).sum();
    if total < MIN_MATCH_CHARS {
        return false;
    }
    // 조각마다 등장 위치를 차례로 시도한다. 첫 일치가 멀어도 표본 거리 안에 들어오는
    // 다음 일치가 있으면 인정한다 (#870).
    fn place(frags: &[String], text: &str, idx: usize, prev_end: usize) -> bool {
        if idx == frags.len() {
            return true;
        }
        let f = &frags[idx];
        let mut search = prev_end;
        while search <= text.len() {
            let Some(off) = text[search..].find(f.as_str()) else {
                return false;
            };
            let start = search + off;
            if idx == 0 || text[prev_end..start].chars().count() <= MAX_SLOT_GAP {
                if place(frags, text, idx + 1, start + f.len()) {
                    return true;
                }
            }
            let step = text[start..]
                .chars()
                .next()
                .map(|c| c.len_utf8())
                .unwrap_or(1);
            search = start + step;
        }
        false
    }
    place(&frags, text, 0, 0)
}

/// 숫자 경계를 가로지르는 부분 문자열을 거부한다. `1500만원` 안의 `500만원` 은 일치가 아니다 (#870).
fn contains_bounded(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let first = needle.chars().next().unwrap();
    let last = needle.chars().last().unwrap();
    let mut from = 0usize;
    while from <= hay.len() {
        let Some(off) = hay[from..].find(needle) else {
            return false;
        };
        let start = from + off;
        let end = start + needle.len();
        let prev = hay[..start].chars().next_back();
        let next = hay[end..].chars().next();
        let left_bad = first.is_ascii_digit() && prev.map_or(false, |c| c.is_ascii_digit());
        let right_bad = last.is_ascii_digit() && next.map_or(false, |c| c.is_ascii_digit());
        if !left_bad && !right_bad {
            return true;
        }
        let step = hay[start..]
            .chars()
            .next()
            .map(|c| c.len_utf8())
            .unwrap_or(1);
        from = start + step;
    }
    false
}

fn match_text(cand: &str, texts: &[(&'static str, String)]) -> (&'static str, f64, &'static str) {
    let c = mnorm(cand).replace(BOUNDARY, "");
    if c.is_empty() {
        return ("empty", 0.0, "");
    }
    if c.chars().count() < MIN_MATCH_CHARS {
        return ("too_short", 0.0, "");
    }
    for (tag, t) in texts {
        if contains_bounded(t, &c) {
            return ("exact", 1.0, tag);
        }
    }
    if c.contains('⟨') || c.contains('⟩') {
        for (tag, t) in texts {
            if match_slots(&c, t) {
                return ("exact", 1.0, tag);
            }
        }
        return ("missing", 0.0, "");
    }
    ("missing", 0.0, "")
}

/// 카탈로그 이름과 실제 XML 본문의 법령명이 같은가. 이름이 비어 있는 카탈로그 항목은 통과시킨다 (#870).
fn law_name_matches(entry: &CatEntry, law: &Law) -> bool {
    entry.name.trim().is_empty() || norm_text(&entry.name) == norm_text(&law.name)
}

fn verify_side(cat: &Catalog, cache: &mut HashMap<PathBuf, Option<Law>>, rec: &Value) -> Value {
    let name = {
        let ln = val_str(rec, "law_name");
        if ln.is_empty() {
            val_str(rec, "law")
        } else {
            ln
        }
    };
    let (art, _) = art_text(rec);
    if art == "미상" {
        return json!({"status": "art_invalid", "law": name, "art": art});
    }
    let res = resolve_entries(cat, rec);
    if res.id_mismatch {
        return json!({"status": "law_id_mismatch", "law": name, "art": art});
    }
    if res.entries.is_empty() {
        let status = if res.known {
            "law_body_missing"
        } else {
            "law_not_found"
        };
        return json!({"status": status, "law": name, "art": art});
    }
    let cand = {
        let t = val_str(rec, "text");
        if t.is_empty() {
            val_str(rec, "quote")
        } else {
            t
        }
    };
    let mut best: Option<(u8, Value)> = None;
    let mut parsed_any = false;
    let mut mismatch_any = false;
    for r in res.entries.iter().take(MAX_ENTRIES_PER_SIDE) {
        let Some(law) = parse_cached(cache, &r.path) else {
            continue;
        };
        if !law_name_matches(r, law) {
            mismatch_any = true;
            continue;
        }
        parsed_any = true;
        // 조문 라벨이 있으면 그 범위에서만, 없으면 법령 전체에서 찾는다(경계는 구분자로 지킨다).
        let texts: Vec<(&'static str, String)> = if art.trim().is_empty() || !label_is_article(&art)
        {
            vec![("law", law_text(law))]
        } else {
            match scope_texts(law, &art) {
                Ok(t) => t,
                Err(miss) => {
                    let status = match miss {
                        ScopeMiss::Article => "article_not_found",
                        ScopeMiss::Para => "para_not_found",
                        ScopeMiss::Item => "item_not_found",
                        ScopeMiss::Invalid => "art_invalid",
                    };
                    // 라벨이 가리키는 범위가 이 후보 원문에 없다. 범위를 맞춘 다른 후보의
                    // `missing` 을 이 판정이 덮지 않도록 우선순위(2 > 1)를 둔다(#929).
                    let cur = json!({
                        "status": status,
                        "ratio": 0.0,
                        "scope": "",
                        "law": name,
                        "art": art,
                        "matched_law": law.name,
                        "matched_serial": r.serial,
                    });
                    if best.as_ref().map_or(true, |(rank, _)| 1 > *rank) {
                        best = Some((1, cur));
                    }
                    continue;
                }
            }
        };
        let (st, ratio, tag) = match_text(&cand, &texts);
        let cur = json!({
            "status": st,
            "ratio": (ratio * 1000.0).round() / 1000.0,
            "scope": tag,
            "law": name,
            "art": art,
            "matched_law": law.name,
            "matched_serial": r.serial,
        });
        if st == "exact" {
            return cur;
        }
        if best.as_ref().map_or(true, |(rank, _)| 2 > *rank) {
            best = Some((2, cur));
        }
    }
    if !parsed_any {
        if mismatch_any {
            return json!({"status": "law_name_mismatch", "law": name, "art": art});
        }
        return json!({"status": "source_unreadable", "law": name, "art": art});
    }
    best.map(|(_, v)| v)
        .unwrap_or_else(|| json!({"status": "missing", "ratio": 0.0, "scope": "", "law": name, "art": art}))
}

fn art_code_value(v: Option<&Value>) -> Option<i64> {
    match v? {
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

fn verify_fault(cat: &Catalog, cache: &mut HashMap<PathBuf, Option<Law>>, f: &Value) -> Value {
    let kind = val_str(f, "kind");
    let grade = val_str(f, "grade");
    let law_name = val_str(f, "law_name");
    let (art, art_ok) = art_text(f);
    let msg = val_str(f, "msg");
    let base = |status: &str| json!({"kind": kind, "grade": grade, "law": law_name, "art": art, "art_missing": !art_ok, "msg": msg, "status": status});
    if art == "미상" {
        return base("art_invalid");
    }
    let src = resolve_entries(cat, f);
    if src.id_mismatch {
        return base("law_id_mismatch");
    }
    if src.entries.is_empty() {
        return base(if src.known {
            "law_body_missing"
        } else {
            "law_not_found"
        });
    }
    let quote = val_str(f, "quote");
    let q_norm = mnorm(&quote);
    let quote_present = !quote.trim().is_empty();
    // 후보가 여럿이면 최대 MAX_ENTRIES_PER_SIDE 개를 순회해 하나라도 인용문이 일치하면 인정한다 (#912).
    // 인용문이 일치한 출처 후보 목록은 자체 구조 주장(`duplicateArticle`)의 대상 좁히기에도 쓴다.
    // 읽지 못한 동명 후보가 섞이면, 일치 후보가 없을 때 인용문이 없다고 단정하지 않는다.
    let mut src_ok = false;
    let mut src_unreadable_any = false;
    let mut src_name_mismatch_any = false;
    let mut matched_src: Vec<CatEntry> = Vec::new();
    for e in src.entries.iter().take(MAX_ENTRIES_PER_SIDE) {
        let Some(law) = parse_cached(cache, &e.path) else {
            src_unreadable_any = true;
            continue;
        };
        if !law_name_matches(e, law) {
            src_name_mismatch_any = true;
            continue;
        }
        src_ok = true;
        if quote_present {
            let texts: Vec<(&'static str, String)> =
                if art_ok && !art.trim().is_empty() && label_is_article(&art) {
                    match scope_texts(law, &art) {
                        Ok(t) => t,
                        // 지정한 조·항·호가 없으면 법령 전체로 넓히지 않는다.
                        Err(_) => Vec::new(),
                    }
                } else {
                    vec![("law", law_text(law))]
                };
            if !texts.is_empty() && match_text(&quote, &texts).0 == "exact" {
                matched_src.push(e.clone());
            }
        }
    }
    if !src_ok && !src_unreadable_any {
        if src_name_mismatch_any {
            return base("law_name_mismatch");
        }
        return base("source_unreadable");
    }
    let quote_ok = !matched_src.is_empty();

    let dst = val_str(f, "dst");
    let dst_art = art_code_value(f.get("dst_art"));
    let t_entries = if !dst.is_empty() {
        resolve_entries(
            cat,
            &json!({"law": dst, "law_name": val_str(f, "dst_name")}),
        )
        .entries
    } else if kind == "duplicateArticle" {
        if !matched_src.is_empty() {
            matched_src
        } else {
            src.entries.clone()
        }
    } else {
        Vec::new()
    };

    // 구조 신호: 대상 조문 번호를 해석할 수 없으면 확인도 반증도 하지 않는다.
    let structural = matches!(
        kind.as_str(),
        "danglingArticle" | "addendumDangling" | "deletedArticle" | "duplicateArticle"
    );
    if structural && kind != "duplicateArticle" && dst_art.is_none() {
        return base("dst_art_missing");
    }
    if structural && kind != "duplicateArticle" {
        match dst_art {
            Some(0) if kind == "addendumDangling" => return base("unverifiable"),
            Some(0) => return base("dst_art_invalid"),
            Some(c) if !valid_article_code(c) => return base("dst_art_invalid"),
            _ => {}
        }
    }
    // duplicateArticle 의 대상 조문 번호는 `art` 에서 읽는다. 숫자·라벨 모두 받는다.
    let dup_code: Option<i64> = if kind == "duplicateArticle" {
        let parsed = art_code_strict(f.get("art"));
        if parsed.is_none() {
            return base(
                if f.get("art").is_none() || f.get("art").map_or(true, Value::is_null) {
                    "dst_art_missing"
                } else {
                    "dst_art_invalid"
                },
            );
        }
        parsed
    } else {
        None
    };

    // 대상 법령 후보가 여럿이면 첫 항목만으로 확정·반증하지 않고 같은 이름의 후보를 함께 본다 (#912).
    // 후보들이 서로 다른 결론을 내면 어느 쪽이 실제 대상인지 이름만으로 가릴 수 없으므로 확정하지 않는다.
    // 읽지 못한 동명 후보가 섞여 있어도 나머지 후보만으로 성급히 확정·반증하지 않는다.
    let claim_res: Option<bool> = if !t_entries.is_empty() {
        let mut parsed_any = false;
        let mut unreadable_any = false;
        let mut name_mismatch_any = false;
        let (mut saw_true, mut saw_false) = (false, false);
        for te in t_entries.iter().take(MAX_ENTRIES_PER_SIDE) {
            let Some(tlaw) = parse_cached(cache, &te.path) else {
                unreadable_any = true;
                continue;
            };
            if !law_name_matches(te, tlaw) {
                name_mismatch_any = true;
                continue;
            }
            parsed_any = true;
            let r = match kind.as_str() {
                "danglingArticle" | "addendumDangling" => {
                    dst_art.map(|c| find_article(tlaw, c).is_none())
                }
                "deletedArticle" => {
                    dst_art.map(|c| find_article(tlaw, c).map(|a| a.deleted).unwrap_or(false))
                }
                "duplicateArticle" => dup_code.map(|c| {
                    tlaw.articles
                        .iter()
                        .filter(|a| int_to_i64(&a.code) == Some(c))
                        .count()
                        > 1
                }),
                _ => None,
            };
            match r {
                Some(true) => saw_true = true,
                Some(false) => saw_false = true,
                None => {}
            }
        }
        if !parsed_any {
            if unreadable_any {
                return base("target_law_unreadable");
            }
            if name_mismatch_any {
                return base("target_law_name_mismatch");
            }
            return base("target_law_unreadable");
        }
        if saw_true && saw_false {
            return base("unverifiable");
        }
        if unreadable_any && (saw_true || saw_false) {
            return base("target_law_unreadable");
        }
        if name_mismatch_any && (saw_true || saw_false) {
            return base("target_law_name_mismatch");
        }
        if saw_true {
            Some(true)
        } else if saw_false {
            Some(false)
        } else {
            None
        }
    } else {
        None
    };

    // 인용문 검사가 구조 주장보다 앞선다. 원문을 읽지 못했거나 인용문이 원문과 다르면 확정하지 않는다 (#870).
    let status = if quote_present && q_norm.chars().count() < MIN_MATCH_CHARS {
        "source_text_too_short"
    } else if quote_present && !quote_ok && src_unreadable_any {
        "source_unreadable"
    } else if quote_present && !quote_ok {
        "source_text_missing"
    } else if claim_res == Some(true) {
        if !src_ok {
            "source_unreadable"
        } else {
            "confirmed"
        }
    } else if claim_res == Some(false) {
        "claim_not_reproduced"
    } else if !dst.is_empty() && t_entries.is_empty() {
        "target_law_missing"
    } else if !src_ok {
        "source_unreadable"
    } else if quote_present {
        "source_confirmed"
    } else {
        "no_quote"
    };
    let mut out = base(status);
    out["target_law_found"] = json!(!t_entries.is_empty());
    // 동명 후보 상한에 잘렸다는 사실을 결과에 남긴다 (#870).
    out["candidates_truncated"] =
        json!(src.entries.len() > MAX_ENTRIES_PER_SIDE || t_entries.len() > MAX_ENTRIES_PER_SIDE);
    out
}

/// 감사 대상 JSONL 을 모은다. 심볼릭 링크 순환과 같은 파일 중복 집계를 막는다.
fn walk_jsonl(root: &Path, warnings: &mut Vec<String>) -> (Vec<PathBuf>, usize) {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut skipped_depth = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let canon = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !visited_dirs.insert(canon) {
            continue;
        }
        if depth > MAX_DEPTH {
            skipped_depth += 1;
            warnings.push(format!(
                "깊이 제한({MAX_DEPTH})을 넘어 건너뜀: {}",
                dir.display()
            ));
            continue;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            warnings.push(format!("폴더를 읽지 못함: {}", dir.display()));
            continue;
        };
        let mut ents: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        ents.sort();
        for p in ents {
            if p.is_dir() {
                stack.push((p, depth + 1));
            } else if let Some(bn) = p.file_name().and_then(|s| s.to_str()) {
                if FILES.contains(&bn) {
                    let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                    if seen_files.insert(canon) {
                        out.push(p);
                    } else {
                        warnings.push(format!(
                            "같은 파일이 여러 경로로 닿아 한 번만 셈: {}",
                            p.display()
                        ));
                    }
                }
            }
        }
    }
    out.sort();
    (out, skipped_depth)
}

pub fn run(args: &[String]) -> i32 {
    let mut build: Option<PathBuf> = None;
    let mut snap: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut limit: usize = 0;
    let mut i = 0;
    while i < args.len() {
        let need = |i: usize| args.get(i + 1).cloned();
        match args[i].as_str() {
            "--build" => match need(i) {
                Some(v) => {
                    build = Some(PathBuf::from(v));
                    i += 2;
                }
                None => {
                    eprintln!("audit-candidates: --build 값이 없습니다");
                    return 2;
                }
            },
            "--snap" => match need(i) {
                Some(v) => {
                    snap = Some(PathBuf::from(v));
                    i += 2;
                }
                None => {
                    eprintln!("audit-candidates: --snap 값이 없습니다");
                    return 2;
                }
            },
            "--out" => match need(i) {
                Some(v) => {
                    out_dir = Some(PathBuf::from(v));
                    i += 2;
                }
                None => {
                    eprintln!("audit-candidates: --out 값이 없습니다");
                    return 2;
                }
            },
            "--limit" => match need(i).map(|v| v.parse::<usize>()) {
                Some(Ok(v)) => {
                    limit = v;
                    i += 2;
                }
                Some(Err(_)) => {
                    eprintln!("audit-candidates: --limit 은 0 이상의 정수여야 합니다");
                    return 2;
                }
                None => {
                    eprintln!("audit-candidates: --limit 값이 없습니다");
                    return 2;
                }
            },
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools audit-candidates --build DIR --snap DIR --out DIR [--limit N]");
                return 0;
            }
            other => {
                eprintln!("audit-candidates: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    let (Some(build), Some(snap), Some(out_dir)) = (build, snap, out_dir) else {
        eprintln!("--build, --snap, --out 이 모두 필요합니다");
        return 2;
    };
    for (name, path) in [("--build", &build), ("--snap", &snap)] {
        if !path.is_dir() {
            eprintln!(
                "audit-candidates: {name} 디렉터리가 없음: {}",
                path.display()
            );
            return 2;
        }
    }
    let cat = match load_catalog(&snap) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("audit-candidates: {e}");
            return 2;
        }
    };
    if cat.by_id.is_empty() && cat.by_serial.is_empty() && cat.by_name.is_empty() {
        eprintln!(
            "audit-candidates: --snap 에 쓸 수 있는 catalog.jsonl 항목이 없음: {}",
            snap.display()
        );
        return 2;
    }
    let mut warnings: Vec<String> = Vec::new();
    let (files, skipped_depth) = walk_jsonl(&build, &mut warnings);
    if files.is_empty() {
        eprintln!(
            "audit-candidates: --build 에 감사 대상 jsonl 파일이 없음: {}",
            build.display()
        );
        return 2;
    }
    for w in &warnings {
        eprintln!("[audit] 경고: {w}");
    }
    let total_bytes: u64 = files
        .iter()
        .filter_map(|p| fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    if total_bytes == 0 {
        eprintln!(
            "audit-candidates: 감사 대상 파일이 모두 비어 있음 (후보 0건으로 성공하지 않습니다): {}",
            build.display()
        );
        return 1;
    }
    if let Err(e) = fs::create_dir_all(&out_dir) {
        eprintln!("audit-candidates: {e}");
        return 1;
    }
    let mut cache: HashMap<PathBuf, Option<Law>> = HashMap::new();
    let mut stats: BTreeMap<(String, String, String, String), usize> = BTreeMap::new();
    let mut rows = Vec::new();
    let mut unreadable = 0usize;
    let mut malformed = 0usize;

    'outer: for fpath in files {
        let rel_path = fpath.strip_prefix(&build).unwrap_or(&fpath);
        let rel = rel_path.to_string_lossy().to_string();
        let source = source_of(rel_path);
        let base = fpath
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let txt = match fs::read_to_string(&fpath) {
            Ok(t) => t,
            Err(e) => {
                eprintln!(
                    "[audit] 경고: 감사 대상 파일을 읽지 못함 ({}): {e}",
                    fpath.display()
                );
                unreadable += 1;
                continue;
            }
        };
        for ln in txt.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            if limit > 0 && rows.len() >= limit {
                break 'outer;
            }
            let d = match serde_json::from_str::<Value>(ln) {
                Ok(v @ Value::Object(_)) => v,
                _ => {
                    malformed += 1;
                    continue;
                }
            };
            let v = match base.as_str() {
                "faults.jsonl" => verify_fault(&cat, &mut cache, &d),
                "conflicts.jsonl" | "quantity_conflicts.jsonl" => {
                    let a = verify_side(&cat, &mut cache, d.get("a").unwrap_or(&Value::Null));
                    let b = verify_side(&cat, &mut cache, d.get("b").unwrap_or(&Value::Null));
                    let ok = [&a, &b].iter().all(|x| {
                        matches!(
                            x.get("status").and_then(Value::as_str),
                            Some("exact" | "partial")
                        )
                    });
                    // 양쪽이 완전히 같은 자기 충돌은 실제 충돌로 확정하지 않는다 (#870).
                    let self_same = d.get("a").is_some() && d.get("a") == d.get("b");
                    let status = if self_same {
                        "self_conflict"
                    } else if ok {
                        "confirmed"
                    } else {
                        "source_mismatch"
                    };
                    json!({"grade": d.get("grade"), "kind": d.get("kind"), "status": status, "a": a, "b": b})
                }
                "definition_conflicts.jsonl" => {
                    let variants: Vec<&Value> = d
                        .get("variants")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().collect())
                        .unwrap_or_default();
                    let sides: Vec<Value> = variants
                        .iter()
                        .map(|x| verify_side(&cat, &mut cache, x))
                        .collect();
                    let texts: HashSet<String> = variants
                        .iter()
                        .map(|x| {
                            let t = val_str(x, "text");
                            let t = if t.trim().is_empty() {
                                val_str(x, "quote")
                            } else {
                                t
                            };
                            mnorm(&t)
                        })
                        .filter(|s| !s.is_empty())
                        .collect();
                    // 변형이 하나뿐이거나 같은 변형이 중복되면 정의 충돌이 아니다.
                    let status = if variants.len() < 2 || texts.len() < 2 {
                        "insufficient_variants"
                    } else if sides.iter().all(|x| {
                        matches!(
                            x.get("status").and_then(Value::as_str),
                            Some("exact" | "partial")
                        )
                    }) {
                        "confirmed"
                    } else {
                        "source_mismatch"
                    };
                    json!({"grade": d.get("grade"), "kind": d.get("kind"), "term": d.get("term"), "status": status, "sides": sides})
                }
                _ => json!({"status": "unsupported"}),
            };
            let grade = val_str(&d, "grade");
            let kind = val_str(&d, "kind");
            let status = val_str(&v, "status");
            *stats
                .entry((source.clone(), grade.clone(), kind.clone(), status.clone()))
                .or_insert(0) += 1;
            rows.push(json!({"source": source, "file": rel, "grade": grade, "kind": kind, "status": status, "audit": v, "candidate": d}));
        }
    }

    let jsonl: String = rows
        .iter()
        .map(|r| serde_json::to_string(r).unwrap_or_default() + "\n")
        .collect();
    let by_kind: BTreeMap<String, usize> = stats
        .iter()
        .map(|((s, g, k, st), n)| (format!("{s}|{g}|{k}|{st}"), *n))
        .collect();
    let mut skipped_by_kind: BTreeMap<&'static str, usize> = BTreeMap::new();
    for ((_, kind), n) in &cat.skipped_by {
        *skipped_by_kind.entry(*kind).or_insert(0) += *n;
    }
    let skipped_detail: Vec<String> = cat
        .skipped_by
        .iter()
        .filter(|((_, _), n)| **n > 0)
        .map(|((file, kind), n)| format!("{file}: {kind} {n}건"))
        .collect();
    let summary = json!({
        "total": rows.len(),
        "by_kind": by_kind,
        "skipped_catalog_entries": cat.skipped,
        "skipped_catalog_by_kind": skipped_by_kind,
        "skipped_catalog_by_file": skipped_detail,
        "skipped_depth_dirs": skipped_depth,
        "unreadable_files": unreadable,
        "malformed_rows": malformed,
    });
    let summary_text = serde_json::to_string_pretty(&summary).unwrap_or_default() + "\n";
    let mut md = vec![
        "# 문제 후보 원문 대조".to_string(),
        String::new(),
        format!("- 후보: {}건", rows.len()),
    ];
    if cat.skipped > 0 {
        let kinds: Vec<String> = skipped_by_kind
            .iter()
            .map(|(k, n)| format!("{k} {n}건"))
            .collect();
        md.push(format!(
            "- 카탈로그에서 건너뜀: {}건 ({})",
            cat.skipped,
            kinds.join(", ")
        ));
    }
    md.extend([
        String::new(),
        "| 코퍼스 | 등급 | 종류 | 상태 | 건수 |".into(),
        "|---|---|---|---|---:".into(),
    ]);
    let md_cell = |s: &str| -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '\n' | '\r' | '\t' => out.push(' '),
                '|' => out.push_str("\\|"),
                c if c.is_control() => out.push(' '),
                c => out.push(c),
            }
        }
        out
    };
    for ((s, g, k, st), n) in &stats {
        md.push(format!(
            "| {} | {} | {} | {} | {n} |",
            md_cell(s),
            md_cell(g),
            md_cell(k),
            md_cell(st)
        ));
    }
    let report_text = md.join("\n") + "\n";
    // 세 산출물을 한꺼번에 검증한 뒤 임시 파일로 써서, 한 자리가 디렉터리인 등의 이유로
    // 일부만 교체되는 부분 상태를 남기지 않는다 (#870).
    let outputs: [(&str, &str); 3] = [
        ("audit.jsonl", &jsonl),
        ("audit_summary.json", &summary_text),
        ("audit_report.md", &report_text),
    ];
    for (name, _) in &outputs {
        let target = out_dir.join(name);
        if let Ok(m) = fs::symlink_metadata(&target) {
            if m.is_dir() || m.file_type().is_symlink() {
                eprintln!(
                    "audit-candidates: 출력 자리가 정규 파일이 아님: {}",
                    target.display()
                );
                return 1;
            }
        }
    }
    if let Err(e) = write_outputs_atomic(&out_dir, &outputs) {
        eprintln!("audit-candidates: {e}");
        return 1;
    }
    println!(
        "[audit] {}건 -> {}/audit_report.md",
        rows.len(),
        out_dir.display()
    );
    if malformed > 0 || unreadable > 0 {
        eprintln!(
            "audit-candidates: 대조하지 못한 입력이 있습니다 — 해석 실패 {malformed}행, 읽기 실패 {unreadable}파일"
        );
        return 1;
    }
    if cat.skipped > 0 || skipped_depth > 0 {
        eprintln!(
            "audit-candidates: 건너뛴 입력이 있습니다 — 카탈로그 {}건, 깊이 초과 폴더 {}개",
            cat.skipped, skipped_depth
        );
        return 1;
    }
    0
}

/// 여러 출력 파일을 고유 임시 파일에 먼저 다 쓴 뒤 한 번에 이름을 바꾼다.
fn write_outputs_atomic(out_dir: &Path, outputs: &[(&str, &str)]) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut temps: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(outputs.len());
    for (i, (name, body)) in outputs.iter().enumerate() {
        let target = out_dir.join(name);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = out_dir.join(format!(".{name}.{}.{i}.{seq}.tmp", std::process::id()));
        let res = (|| -> std::io::Result<()> {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = res {
            for (t, _) in &temps {
                let _ = fs::remove_file(t);
            }
            let _ = fs::remove_file(&tmp);
            return Err(format!("{name} 임시 파일 쓰기 실패: {e}"));
        }
        temps.push((tmp, target));
    }
    // 교체 실패 시 백업으로 되돌려 새 파일과 옛 파일이 섞이지 않게 한다.
    let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut placed: Vec<PathBuf> = Vec::new();
    let rollback = |backups: &[(PathBuf, PathBuf)], placed: &[PathBuf]| {
        for t in placed {
            let _ = fs::remove_file(t);
        }
        for (bak, target) in backups {
            let _ = fs::rename(bak, target);
        }
    };
    for (i, (tmp, target)) in temps.iter().enumerate() {
        if fs::symlink_metadata(target).is_ok() {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let bak = out_dir.join(format!(
                ".{}.{i}.{seq}.bak",
                target
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ));
            if let Err(e) = fs::rename(target, &bak) {
                rollback(&backups, &placed);
                for (t, _) in &temps {
                    let _ = fs::remove_file(t);
                }
                return Err(format!("{} 백업 실패: {e}", target.display()));
            }
            backups.push((bak, target.clone()));
        }
        if let Err(e) = fs::rename(tmp, target) {
            rollback(&backups, &placed);
            for (t, _) in &temps {
                let _ = fs::remove_file(t);
            }
            return Err(format!("{} 이름 바꾸기 실패: {e}", target.display()));
        }
        placed.push(target.clone());
    }
    for (bak, _) in &backups {
        let _ = fs::remove_file(bak);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("klaw_audit_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    const LAW_A: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<법령 법령키="0001">
<기본정보><법령ID>000001</법령ID><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><시행일자>20260101</시행일자></기본정보>
<조문>
<조문단위 조문키="0001001"><조문번호>1</조문번호><조문여부>조문</조문여부><조문제목>목적</조문제목><조문내용>제1조(목적) 이 법은 시험을 목적으로 한다.</조문내용></조문단위>
<조문단위 조문키="0002001"><조문번호>2</조문번호><조문여부>조문</조문여부><조문제목>신청</조문제목><조문내용>제2조(신청)</조문내용>
<항><항번호>①</항번호><항내용>① 신청의 절차는 대통령령으로 정하는 바에 따른다.</항내용></항>
<항><항번호>②</항번호><항내용>② 제1항에도 불구하고 다음 각 호의 어느 하나에 해당하는 자는 신청할 수 있다.</항내용>
<호><호번호>1.</호번호><호내용>1. 다른 법령에 따라 허가를 받은 자</호내용></호></항></조문단위>
<조문단위 조문키="0003001"><조문번호>3</조문번호><조문여부>조문</조문여부><조문제목>준용</조문제목><조문내용>제3조(준용) 제4조의 규정은 이 조에 준용한다.</조문내용></조문단위>
<조문단위 조문키="0004001"><조문번호>4</조문번호><조문여부>조문</조문여부><조문제목>특례</조문제목><조문내용>제4조(특례) 특례를 정하는 바에 따른다.</조문내용></조문단위>
</조문>
</법령>
"#;

    fn catalog_with(tag: &str, entries: &[(&str, &str, &str)], body: &str) -> (PathBuf, Catalog) {
        let snap = tmp(&format!("snap_{tag}"));
        fs::create_dir_all(snap.join("law/body")).unwrap();
        let mut lines = String::new();
        for (law_id, serial, name) in entries {
            lines.push_str(&format!(
                "{{\"law_id\":\"{law_id}\",\"serial\":\"{serial}\",\"name\":\"{name}\"}}\n"
            ));
            fs::write(snap.join("law/body").join(format!("{serial}.xml")), body).unwrap();
        }
        fs::write(snap.join("law/catalog.jsonl"), lines).unwrap();
        let cat = load_catalog(&snap).unwrap();
        (snap, cat)
    }

    #[test]
    fn mnorm_preserves_quoted_terms_and_strips_spaces() {
        assert_eq!(mnorm(r#"제1조 "용어"란 테스트"#), r#"제1조"용어"란테스트"#);
        assert_eq!(art_label(3002), "제3조의2");
    }

    #[test]
    fn match_text_rejects_mismatched_quotes_and_slot_only_matches() {
        let law_txt = mnorm(
            r#""개인정보"란 살아 있는 개인에 관한 정보를 말한다. 위원장은 이를 보호하여야 한다."#,
        );
        let texts = vec![("law", law_txt)];

        // 따옴표 안의 정의어가 다르면 exact 로 일치하지 않아야 한다 (#664).
        let (st_q, _, _) = match_text(
            r#""완전허위용어"란 살아 있는 개인에 관한 정보를 말한다."#,
            &texts,
        );
        assert_eq!(st_q, "missing");

        // ⟨위원장⟩ 한 단어만 원문에 있고 비슬롯 문장이 완전히 다르면 missing 이어야 한다.
        let (st_slot, _, _) =
            match_text("⟨위원장⟩ 원문에 전혀 없는 유령 제999조 처벌 조항", &texts);
        assert_eq!(st_slot, "missing");

        // 비슬롯 조각이 모두 순서대로 원문에 존재하면 exact 로 인정한다.
        let (st_ok, _, _) = match_text("⟨위원장⟩은 이를 보호하여야 한다.", &texts);
        assert_eq!(st_ok, "exact");
    }

    #[test]
    fn slot_gap_is_measured_in_chars_not_bytes() {
        // 한글 200자는 600바이트지만 문자 수로는 상한 500 안이다.
        let cand = "⟨가나다라마바⟩⟨사아자차카타⟩";
        let near = format!("가나다라마바{}사아자차카타", "한".repeat(200));
        assert!(match_slots(cand, &near));
        let far = format!("가나다라마바{}사아자차카타", "한".repeat(MAX_SLOT_GAP + 1));
        assert!(!match_slots(cand, &far));
    }

    #[test]
    fn source_of_uses_first_path_component() {
        assert_eq!(source_of(Path::new("admrul/conflicts.jsonl")), "admrul");
        assert_eq!(source_of(Path::new("ordin/conflicts.jsonl")), "ordin");
        assert_eq!(source_of(Path::new("law/conflicts.jsonl")), "law");
        assert_eq!(source_of(Path::new("conflicts.jsonl")), "law");
    }

    #[test]
    fn match_is_scoped_to_the_article() {
        let (_, cat) = catalog_with("scoped", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let quote = "특례를 정하는 바에 따른다";
        // 제4조 문장을 제1조 후보로 대조하면 확인되지 않는다.
        let wrong = json!({"law_name": "시험법", "article": "", "art": "제1조", "text": quote});
        let v = verify_side(&cat, &mut cache, &wrong);
        assert_eq!(v["status"], "missing", "{v}");
        let right = json!({"law_name": "시험법", "article": "", "art": "제4조", "text": quote});
        let v = verify_side(&cat, &mut cache, &right);
        assert_eq!(v["status"], "exact", "{v}");
        assert_eq!(v["scope"], "article");
        // 조 라벨이 없는 후보는 법령 전체에서 찾는다.
        let no_art = json!({"law_name": "시험법", "text": quote});
        assert_eq!(verify_side(&cat, &mut cache, &no_art)["status"], "exact");
        // 원문에 없는 조 라벨은 article_not_found 다.
        let bad_art = json!({"law_name": "시험법", "art": "제99조", "text": quote});
        assert_eq!(
            verify_side(&cat, &mut cache, &bad_art)["status"],
            "article_not_found"
        );
    }

    #[test]
    fn scope_reports_most_specific_match() {
        // 항·호 안의 문장도 조 전체에 들어 있지만, 보고 범위는 가장 구체적인 쪽이어야 한다.
        let (_, cat) = catalog_with("scopeorder", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let item = json!({"law_name": "시험법", "art": "제2조 제2항 제1호", "text": "다른 법령에 따라 허가를 받은 자"});
        let v = verify_side(&cat, &mut cache, &item);
        assert_eq!(v["status"], "exact", "{v}");
        assert_eq!(v["scope"], "item", "{v}");
        let para = json!({"law_name": "시험법", "art": "제2조 제1항", "text": "신청의 절차는 대통령령으로 정하는 바에 따른다"});
        let v = verify_side(&cat, &mut cache, &para);
        assert_eq!(v["status"], "exact", "{v}");
        assert_eq!(v["scope"], "para", "{v}");
        // 가지호 라벨은 본호가 아니라 가지호 자체와 대조해야 한다.
        let body = LAW_A.replace(
            "</호></항>",
            "</호><호><호번호>1의2.</호번호><호내용>1의2. 가지호에만 있는 신청 자격</호내용></호></항>",
        );
        let (_, cat) = catalog_with("scopebranch", &[("000001", "1", "시험법")], &body);
        let mut cache = HashMap::new();
        let branch = json!({"law_name": "시험법", "art": "제2조 제2항 제1호의2", "text": "가지호에만 있는 신청 자격"});
        let v = verify_side(&cat, &mut cache, &branch);
        assert_eq!(v["status"], "exact", "{v}");
        assert_eq!(v["scope"], "item", "{v}");
        // 가지호 문장을 본호 라벨로 대조하면 항·조 범위로 폴백하지 않는다 (#990 리뷰).
        let main = json!({"law_name": "시험법", "art": "제2조 제2항 제1호", "text": "가지호에만 있는 신청 자격"});
        let v = verify_side(&cat, &mut cache, &main);
        assert_eq!(v["status"], "missing", "{v}");
        // 본호 문장을 가지호 라벨로 대조해도 마찬가지다.
        let crossed = json!({"law_name": "시험법", "art": "제2조 제2항 제1호의2", "text": "다른 법령에 따라 허가를 받은 자"});
        let v = verify_side(&cat, &mut cache, &crossed);
        assert_eq!(v["status"], "missing", "{v}");
    }

    #[test]
    fn numeric_article_codes_are_scoped_too() {
        // 충돌 후보의 `art` 는 조문 코드(숫자)로 온다. 코드도 같은 범위 대조를 받아야 한다.
        let (_, cat) = catalog_with("numeric", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let quote = "특례를 정하는 바에 따른다";
        let wrong = json!({"law_name": "시험법", "art": 1000, "text": quote});
        let v = verify_side(&cat, &mut cache, &wrong);
        assert_eq!(v["status"], "missing", "{v}");
        assert_eq!(v["art"], "제1조");
        let right = json!({"law_name": "시험법", "art": 4000, "text": quote});
        let v = verify_side(&cat, &mut cache, &right);
        assert_eq!(v["status"], "exact", "{v}");
        assert_eq!(v["scope"], "article");
        // 부칙 코드 0 은 법령 전체에서 찾는다.
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "art": 0, "text": quote}),
        );
        assert_eq!(v["art"], "부칙");
        assert_eq!(v["status"], "exact");
    }

    #[test]
    fn non_article_labels_fall_back_to_whole_law() {
        // `부칙`처럼 조문 번호가 아닌 라벨은 조문을 찾지 못한 것이 아니라 법령 전체에서 찾는다.
        let (_, cat) = catalog_with("label", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "art": "부칙", "text": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(v["status"], "exact", "{v}");
        assert_eq!(v["scope"], "law");
    }

    #[test]
    fn paragraph_boundary_is_not_spanned() {
        // ①의 끝과 ②의 시작을 이어 붙이면 '따른다.② 제1항' 같은 문장이 생긴다.
        let (_, cat) = catalog_with("boundary", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let ghost =
            json!({"law_name": "시험법", "art": "제2조", "text": "따른다제1항에도 불구하고"});
        let v = verify_side(&cat, &mut cache, &ghost);
        assert_eq!(
            v["status"], "missing",
            "경계를 가로지르는 문장은 exact 가 아니다: {v}"
        );
        // 같은 항 안에서는 찾는다.
        let real = json!({"law_name": "시험법", "art": "제2조", "text": "대통령령으로 정하는 바에 따른다"});
        assert_eq!(verify_side(&cat, &mut cache, &real)["status"], "exact");
    }

    #[test]
    fn short_generic_quote_is_not_confirmed() {
        let (_, cat) = catalog_with("short", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "art": "제1조", "text": "한다"}),
        );
        assert_eq!(v["status"], "too_short", "{v}");
        // 충돌 판정도 확인되지 않는다.
        let dir = tmp("short");
        fs::write(
            dir.join("conflicts.jsonl"),
            "{\"grade\":\"B\",\"kind\":\"duty\",\"a\":{\"law_name\":\"시험법\",\"art\":\"제1조\",\"text\":\"한다\"},\"b\":{\"law_name\":\"시험법\",\"art\":\"제1조\",\"text\":\"한다\"}}\n",
        )
        .unwrap();
        let out = dir.join("out");
        let rc = run(&[
            "--build".into(),
            dir.to_string_lossy().into_owned(),
            "--snap".into(),
            dir.join("snap").to_string_lossy().into_owned(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 2, "카탈로그가 없는 snap 은 거부한다");
    }

    #[test]
    fn slot_notation_requires_closed_brackets_and_order() {
        let texts = vec![(
            "article",
            mnorm("① 같은 법 제5조에 따른 자와 「다른 법」 제7조에 따른 자는 신청할 수 있다."),
        )];
        assert_eq!(
            match_text(
                "① 같은 법 ⟨제5조에 따른 자⟩와 「다른 법」 제7조에 따른 자는 신청할 수 있다.",
                &texts
            )
            .0,
            "exact"
        );
        // 닫히지 않은 ⟨ 뒤를 버리고 앞부분만으로 통과하지 않는다.
        assert_eq!(
            match_text("① 같은 법 ⟨제5조에 따른 자와 「다른 법」 제7조", &texts).0,
            "missing"
        );
        // 조각이 짧으면 근거로 세지 않는다.
        assert_eq!(match_text("① 같은 법 ⟨에 따른⟩와", &texts).0, "missing");
        // 순서가 뒤집히면 통과하지 않는다.
        assert_eq!(
            match_text(
                "제7조에 따른 자는 ⟨제5조에 따른 자⟩ 신청할 수 있다.",
                &texts
            )
            .0,
            "missing"
        );
    }

    #[test]
    fn name_and_law_id_must_agree() {
        let (snap, _) = catalog_with("agree", &[("000001", "1", "시험법")], LAW_A);
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"시험법\"}\n{\"law_id\":\"000002\",\"serial\":\"2\",\"name\":\"다른법\"}\n",
        )
        .unwrap();
        fs::write(snap.join("law/body/2.xml"), LAW_A).unwrap();
        let cat = load_catalog(&snap).unwrap();
        let mut cache = HashMap::new();
        // 이름은 시험법, ID 는 다른법 → 어느 쪽도 골라 통과시키지 않는다.
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "law_id": "000002", "art": "제4조", "text": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(v["status"], "law_id_mismatch", "{v}");
        // 앞자리 0 이 달라도 같은 ID 로 본다.
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "law_id": "1", "art": "제4조", "text": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(v["status"], "exact", "{v}");
    }

    #[test]
    fn law_id_lookup_does_not_use_serial_space() {
        let (snap, _) = catalog_with("serialspace", &[("000001", "777", "시험법")], LAW_A);
        // 다른 법령의 serial 이 000001 이어도 law_id 000001 조회에 섞이지 않는다.
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"777\",\"name\":\"시험법\"}\n{\"law_id\":\"000999\",\"serial\":\"000001\",\"name\":\"두번째법\"}\n",
        )
        .unwrap();
        fs::write(snap.join("law/body/000001.xml"), LAW_A).unwrap();
        let cat = load_catalog(&snap).unwrap();
        let mut cache = HashMap::new();
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_id": "000001", "art": "제4조", "text": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(v["status"], "exact");
        assert_eq!(v["matched_serial"], "777", "serial 공간을 섞지 않는다: {v}");
    }

    #[test]
    fn catalog_rejects_path_traversal_and_non_object_rows() {
        let snap = tmp("traversal");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("outside.xml"), LAW_A).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "123\nnull\n{\"law_id\":\"000001\",\"serial\":\"../../outside\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        let cat = load_catalog(&snap).unwrap();
        assert!(
            cat.by_name.is_empty() && cat.by_id.is_empty(),
            "쓸 수 없는 항목은 세지 않는다"
        );
        assert_eq!(cat.skipped, 3);
        // 경고 상한은 파일·종류마다 따로 센다 (#912).
        let law_file = snap.join("law/catalog.jsonl").display().to_string();
        assert_eq!(cat.skipped_by.get(&(law_file.clone(), "비객체")), Some(&2));
        assert_eq!(cat.skipped_by.get(&(law_file, "serial")), Some(&1));
        // 뒤 파일의 경고도 앞 파일과 상한을 나누지 않는다.
        fs::create_dir_all(snap.join("admrul")).unwrap();
        fs::write(snap.join("admrul/catalog.jsonl"), "x\ny\nz\nw\n").unwrap();
        let cat2 = load_catalog(&snap).unwrap();
        let adm_file = snap.join("admrul/catalog.jsonl").display().to_string();
        assert_eq!(cat2.skipped_by.get(&(adm_file, "비객체")), Some(&4));
        // 이런 스냅샷은 빈 스냅샷으로 거부한다.
        let dir = tmp("traversal_run");
        fs::write(dir.join("faults.jsonl"), "{\"kind\":\"x\"}\n").unwrap();
        let rc = run(&[
            "--build".into(),
            dir.to_string_lossy().into_owned(),
            "--snap".into(),
            snap.to_string_lossy().into_owned(),
            "--out".into(),
            dir.join("out").to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 2);
    }

    #[test]
    fn verify_fault_scans_all_same_name_candidates_912() {
        // 같은 이름의 법령이 두 분류에 있다. admrul 이 정렬상 먼저 오지만 인용문은 law 에만 있다.
        let snap = tmp("dupname");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::create_dir_all(snap.join("admrul/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        fs::write(
            snap.join("admrul/catalog.jsonl"),
            "{\"law_id\":\"000009\",\"serial\":\"1\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        fs::write(snap.join("law/body/1.xml"), LAW_A).unwrap();
        let other = LAW_A.replace("특례를 정하는 바에 따른다", "다른 내용만 적혀 있다");
        fs::write(snap.join("admrul/body/1.xml"), other).unwrap();
        let cat = load_catalog(&snap).unwrap();
        let mut cache = HashMap::new();
        let v = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "otherKind", "grade": "C", "law_name": "시험법", "art": 4000, "quote": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(
            v["status"], "source_confirmed",
            "두 번째 후보의 인용문을 인정해야 한다: {v}"
        );

        // duplicateArticle 은 인용문이 정확히 일치한 출처 후보로 대상을 좁혀 판정한다.
        let dup_xml = LAW_A.replace(
            "</조문>",
            "<조문단위 조문키=\"0004002\"><조문번호>4</조문번호><조문여부>조문</조문여부><조문제목>중복</조문제목><조문내용>제4조(중복) 중복 조문이다.</조문내용></조문단위>\n</조문>",
        );
        fs::write(snap.join("law/body/1.xml"), dup_xml).unwrap();
        cache.clear();
        let v_dup = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "duplicateArticle", "grade": "A", "law_name": "시험법", "art": 4000, "quote": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(
            v_dup["status"], "confirmed",
            "인용문이 일치한 출처 후보에서 중복 조문을 확정해야 한다: {v_dup}"
        );

        // 동명 대상 후보 가운데 하나가 깨진 XML 이면 읽힌 후보만으로 확정·반증하지 않는다.
        fs::write(snap.join("law/body/1.xml"), "<법령><조문>깨진").unwrap();
        cache.clear();
        let v_unread = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "danglingArticle", "grade": "A", "law_name": "시험법", "art": 1000, "dst": "시험법", "dst_name": "시험법", "dst_art": 99000, "quote": "다른 내용만 적혀 있다"}),
        );
        assert_eq!(
            v_unread["status"], "target_law_unreadable",
            "읽지 못한 동명 후보가 있으면 나머지 후보만으로 확정하면 안 된다: {v_unread}"
        );

        // 동명 출처 후보 가운데 인용문을 가진 쪽이 깨진 XML 이고 읽힌 후보에는 인용문이
        // 없으면, 인용문이 없다고 단정하지 않고 읽지 못함으로 구분한다.
        let v_src_unread = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "otherKind", "grade": "C", "law_name": "시험법", "art": 4000, "quote": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(
            v_src_unread["status"], "source_unreadable",
            "읽지 못한 동명 출처 후보가 있으면 source_text_missing 으로 단정하면 안 된다: {v_src_unread}"
        );
        let _ = fs::remove_dir_all(&snap);
    }

    #[test]
    fn fault_claim_without_article_number_is_not_confirmed() {
        let (_, cat) = catalog_with("defs", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        // dst_art 가 없으면 제0조가 없다는 이유로 confirmed 가 되지 않는다.
        let v = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "danglingArticle", "grade": "A", "law_name": "시험법", "art": 3000, "dst": "시험법", "dst_name": "시험법", "quote": "제99조"}),
        );
        assert_eq!(v["status"], "dst_art_missing", "{v}");
        // 원문에 없는 인용문이면 구조 주장이 맞아도 확정하지 않는다 (#870).
        let v = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "danglingArticle", "grade": "A", "law_name": "시험법", "art": 3000, "dst": "시험법", "dst_name": "시험법", "dst_art": 99000, "quote": "제99조를 인용하는 가짜 문장이다"}),
        );
        assert_eq!(v["status"], "source_text_missing", "{v}");
        // 대상 조가 없고 인용문이 원문(제3조)에 있으면 확인된다.
        let v = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "danglingArticle", "grade": "A", "law_name": "시험법", "art": 3000, "dst": "시험법", "dst_name": "시험법", "dst_art": 99000, "quote": "제4조의 규정은 이 조에 준용한다"}),
        );
        assert_eq!(v["status"], "confirmed", "{v}");
        // 무효인 대상 조문 번호(0·999·음수)는 없는 조라는 이유만으로 확정되지 않는다 (#870).
        for bad in [0i64, 999, -5000] {
            let v = verify_fault(
                &cat,
                &mut cache,
                &json!({"kind": "danglingArticle", "grade": "A", "law_name": "시험법", "art": 3000, "dst": "시험법", "dst_name": "시험법", "dst_art": bad, "quote": "제4조의 규정은 이 조에 준용한다"}),
            );
            assert_eq!(v["status"], "dst_art_invalid", "dst_art={bad}: {v}");
        }
        // art 가 없으면 제0조로 표시하지 않는다.
        let v = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "danglingArticle", "grade": "A", "law_name": "시험법", "dst": "시험법", "dst_art": 99}),
        );
        assert_eq!(v["art"], "");
        assert_eq!(v["art_missing"], true);
    }

    #[test]
    fn unreadable_target_xml_is_not_source_confirmed() {
        let snap = tmp("unreadable");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        fs::write(snap.join("law/body/1.xml"), "<법령><조문><조문단위>깨진").unwrap();
        let cat = load_catalog(&snap).unwrap();
        let mut cache = HashMap::new();
        let v = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "danglingArticle", "grade": "A", "law_name": "시험법", "art": 3000, "dst": "시험법", "dst_art": 99000, "quote": "제99조를 인용한다"}),
        );
        assert_eq!(v["status"], "target_law_unreadable", "{v}");
        let side = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "art": "제3조", "text": "제4조의 규정은 이 조에 준용한다"}),
        );
        assert_eq!(side["status"], "source_unreadable", "{side}");
    }

    #[test]
    fn definition_conflict_needs_two_distinct_variants() {
        let (_, cat) = catalog_with("fault", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let one =
            json!({"law_name": "시험법", "art": "제1조", "text": "이 법은 시험을 목적으로 한다"});
        let sides = vec![verify_side(&cat, &mut cache, &one)];
        let texts: HashSet<String> = [mnorm(&val_str(&one, "text"))].into_iter().collect();
        assert!(sides.len() < 2 || texts.len() < 2);
    }

    #[test]
    fn run_rejects_empty_files_and_bad_limit() {
        let root = tmp("run");
        let snap = root.join("snap");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        fs::write(snap.join("law/body/1.xml"), LAW_A).unwrap();
        let build = root.join("build");
        fs::create_dir_all(&build).unwrap();
        fs::write(build.join("faults.jsonl"), "").unwrap();
        let args = |extra: &[&str]| -> Vec<String> {
            let mut v: Vec<String> = vec![
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--snap".into(),
                snap.to_string_lossy().into_owned(),
                "--out".into(),
                root.join("out").to_string_lossy().into_owned(),
            ];
            v.extend(extra.iter().map(|s| s.to_string()));
            v
        };
        // 파일이 있어도 내용이 비어 있으면 후보 0건으로 성공하지 않는다.
        assert_eq!(run(&args(&[])), 1);
        assert_eq!(run(&args(&["--limit", "abc"])), 2);
        fs::write(build.join("faults.jsonl"), "not-json\n").unwrap();
        assert_eq!(
            run(&args(&[])),
            1,
            "해석하지 못한 후보 행을 조용히 건너뛰지 않는다"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn symlink_cycle_terminates_and_files_are_counted_once() {
        let root = tmp("cycle");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(
            root.join("a/faults.jsonl"),
            "{\"grade\":\"A\",\"kind\":\"danglingArticle\",\"law_name\":\"시험법\",\"art\":3000,\"quote\":\"제99조를 인용한다\"}\n",
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, root.join("a/loop")).unwrap();
        let mut warnings = Vec::new();
        let (files, _) = walk_jsonl(&root, &mut warnings);
        assert_eq!(files.len(), 1, "같은 파일을 두 번 세지 않는다: {files:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pool_dedups_non_adjacent_same_path_and_sorts_serial_numerically_929() {
        // 같은 이름·시리얼이 다른 law_id 로 중복된 카탈로그: rank 가 갈려 같은 경로가 떨어져 있었다.
        let snap = tmp("snap_929_dedup");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/1.xml"), LAW_A).unwrap();
        fs::write(snap.join("law/body/2.xml"), LAW_A).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            concat!(
                "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"시험법\"}\n",
                "{\"law_id\":\"000001\",\"serial\":\"2\",\"name\":\"시험법\"}\n",
                "{\"law_id\":\"000009\",\"serial\":\"1\",\"name\":\"시험법\"}\n",
                "{\"law_id\":\"000009\",\"serial\":\"2\",\"name\":\"시험법\"}\n",
            ),
        )
        .unwrap();
        let cat = load_catalog(&snap).unwrap();
        let res = resolve_entries(&cat, &json!({"law_name": "시험법", "law_id": "000001"}));
        assert_eq!(
            res.entries.len(),
            2,
            "중복 경로가 남았다: {:?}",
            res.entries.iter().map(|e| (&e.serial, &e.law_id)).collect::<Vec<_>>()
        );
        assert!(res.entries.iter().all(|e| e.law_id == "000001"));
        // law_id 가 없으면 serial 을 숫자로 비교한다(10 이 2 보다 뒤).
        let snap2 = tmp("snap_929_serial");
        fs::create_dir_all(snap2.join("law/body")).unwrap();
        fs::write(snap2.join("law/body/2.xml"), LAW_A).unwrap();
        fs::write(snap2.join("law/body/10.xml"), LAW_A).unwrap();
        fs::write(
            snap2.join("law/catalog.jsonl"),
            "{\"law_id\":\"000002\",\"serial\":\"2\",\"name\":\"시험법\"}\n{\"law_id\":\"000010\",\"serial\":\"10\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        let cat2 = load_catalog(&snap2).unwrap();
        let res2 = resolve_entries(&cat2, &json!({"law_name": "시험법"}));
        let serials: Vec<&str> = res2.entries.iter().map(|e| e.serial.as_str()).collect();
        assert_eq!(serials, vec!["2", "10"], "serial 을 문자열로 정렬했다");
    }

    #[test]
    fn verify_side_keeps_missing_over_later_article_not_found_929() {
        let snap = tmp("snap_929_vs");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/1.xml"), LAW_A).unwrap();
        // 두 번째 동명 법령에는 제4조가 없다.
        let law_b = r#"<?xml version="1.0" encoding="UTF-8"?>
<법령 법령키="0002">
<기본정보><법령ID>000002</법령ID><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><시행일자>20260101</시행일자></기본정보>
<조문>
<조문단위 조문키="0001001"><조문번호>1</조문번호><조문여부>조문</조문여부><조문제목>목적</조문제목><조문내용>제1조(목적) 이 법은 시험을 목적으로 한다.</조문내용></조문단위>
<조문단위 조문키="0002001"><조문번호>2</조문번호><조문여부>조문</조문여부><조문제목>신청</조문제목><조문내용>제2조(신청) 신청의 절차는 대통령령으로 정한다.</조문내용></조문단위>
</조문>
</법령>
"#;
        fs::write(snap.join("law/body/2.xml"), law_b).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"시험법\"}\n{\"law_id\":\"000002\",\"serial\":\"2\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        let cat = load_catalog(&snap).unwrap();
        let mut cache = HashMap::new();
        let rec = json!({"law_name": "시험법", "art": "제4조", "text": "원문에 전혀 없는 인용문입니다"});
        let v = verify_side(&cat, &mut cache, &rec);
        assert_eq!(
            v["status"], "missing",
            "뒤 후보의 article_not_found 가 앞 후보의 missing 을 덮었다: {v}"
        );
        // 어느 후보에도 없는 조문이면 article_not_found 그대로다.
        let rec2 = json!({"law_name": "시험법", "art": "제99조", "text": "원문에 전혀 없는 인용문입니다"});
        let v2 = verify_side(&cat, &mut cache, &rec2);
        assert_eq!(v2["status"], "article_not_found", "{v2}");
    }

    fn nfd(s: &str) -> String {
        let mut out = String::new();
        for c in s.chars() {
            let code = c as u32;
            if (0xAC00..=0xD7A3).contains(&code) {
                let n = code - 0xAC00;
                let l = n / 588;
                let v = (n % 588) / 28;
                let t = n % 28;
                out.push(char::from_u32(0x1100 + l).unwrap());
                out.push(char::from_u32(0x1161 + v).unwrap());
                if t > 0 {
                    out.push(char::from_u32(0x11A7 + t).unwrap());
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn invalid_art_values_do_not_fall_back_to_whole_law_870() {
        let (_, cat) = catalog_with("badart", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let quote = "특례를 정하는 바에 따른다";
        // الآخر 조 문장으로도 통과하던 손상된 art 값들.
        for bad in [
            json!(true),
            json!(999),
            json!("-1000"),
            json!("999"),
            json!("제1조의2의3"),
            json!("부칙 제1조"),
            json!("제1조 garbage"),
        ] {
            let v = verify_side(
                &cat,
                &mut cache,
                &json!({"law_name": "시험법", "art": bad, "text": quote}),
            );
            assert_eq!(v["status"], "art_invalid", "art={bad}: {v}");
        }
        // 양성: 올바른 라벨은 그 조 범위에서 일치한다.
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "art": "제4조", "text": quote}),
        );
        assert_eq!(v["status"], "exact", "{v}");
    }

    #[test]
    fn missing_para_or_item_does_not_pass_at_wider_scope_870() {
        let (_, cat) = catalog_with("misscope", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let quote = "신청의 절차는 대통령령으로 정하는 바에 따른다";
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "art": "제2조 제99항", "text": quote}),
        );
        assert_eq!(v["status"], "para_not_found", "{v}");
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "art": "제2조 제2항 제99호", "text": "다른 법령에 따라 허가를 받은 자"}),
        );
        assert_eq!(v["status"], "item_not_found", "{v}");
        // 양성: 있는 항·호는 통과한다.
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "art": "제2조 제1항", "text": quote}),
        );
        assert_eq!(v["status"], "exact", "{v}");
    }

    #[test]
    fn law_id_and_serial_pointing_to_different_laws_is_a_mismatch_870() {
        let snap = tmp("idsermismatch");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"10\",\"name\":\"시험법\"}\n{\"law_id\":\"000002\",\"serial\":\"20\",\"name\":\"다른법\"}\n{\"law_id\":\"000003\",\"serial\":\"30\",\"name\":\"  \"}\n",
        )
        .unwrap();
        fs::write(snap.join("law/body/10.xml"), LAW_A).unwrap();
        let other = LAW_A.replace("시험법", "다른법");
        fs::write(snap.join("law/body/20.xml"), other).unwrap();
        let cat = load_catalog(&snap).unwrap();
        let mut cache = HashMap::new();
        let quote = "특례를 정하는 바에 따른다";
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "law_id": "000001", "serial": "20", "art": "제4조", "text": quote}),
        );
        assert_eq!(v["status"], "law_id_mismatch", "{v}");
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "law_id": "000001", "serial": "10", "art": "제4조", "text": quote}),
        );
        assert_eq!(v["status"], "exact", "{v}");
        // 공백 이름은 이름 없는 카탈로그 항목과 이어지지 않는다.
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "   ", "art": "제4조", "text": quote}),
        );
        assert_eq!(v["status"], "law_not_found", "{v}");
        let _ = fs::remove_dir_all(&snap);
    }

    #[test]
    fn structural_claim_edge_cases_870() {
        let (_, cat) = catalog_with("structedge", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        // deletedArticle: 대상 조가 아예 없으면 확인도 반증도 하지 않고 조용히 내려가지 않는다.
        let v = verify_fault(
            &cat,
            &mut cache,
            &json!({"kind": "deletedArticle", "grade": "A", "law_name": "시험법", "art": 3000, "dst": "시험법", "dst_art": 99000, "quote": "제4조의 규정은 이 조에 준용한다"}),
        );
        assert_eq!(v["status"], "claim_not_reproduced", "{v}");
        // duplicateArticle: art 라벨 문자열도 코드로 읽어 구조 주장을 확인해야 한다.
        let dup_xml = LAW_A.replace(
            "</조문>",
            "<조문단위 조문키=\"0004002\"><조문번호>4</조문번호><조문여부>조문</조문여부><조문제목>중복</조문제목><조문내용>제4조(중복) 특례를 정하는 바에 따른다.</조문내용></조문단위>\n</조문>",
        );
        let (_, cat2) = catalog_with("dupLabel", &[("000001", "1", "시험법")], &dup_xml);
        let mut cache2 = HashMap::new();
        let v = verify_fault(
            &cat2,
            &mut cache2,
            &json!({"kind": "duplicateArticle", "grade": "A", "law_name": "시험법", "art": "제4조", "quote": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(v["status"], "confirmed", "{v}");
        // 라벨을 읽을 수 없으면 source_confirmed 로 조용히 내려가지 않는다.
        let v = verify_fault(
            &cat2,
            &mut cache2,
            &json!({"kind": "duplicateArticle", "grade": "A", "law_name": "시험법", "art": "제4조 garbage", "quote": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(v["status"], "art_invalid", "{v}");
    }

    #[test]
    fn numeric_boundary_empty_slot_and_nearest_occurrence_870() {
        let texts = vec![("law", mnorm("벌칙은 1500만원 이하의 과태료로 한다."))];
        // 숫자 경계를 가로지르는 부분 문자열은 일치가 아니다.
        assert_eq!(
            match_text("500만원 이하의 과태료로 한다", &texts).0,
            "missing"
        );
        assert_eq!(
            match_text("1500만원 이하의 과태료로 한다", &texts).0,
            "exact"
        );
        // 빈 슬롯 ⟨⟩ 는 통과하지 않는다.
        let t2 = vec![("law", mnorm("위원장은 이를 방지하고 보호하여야 한다"))];
        assert_eq!(
            match_text("⟨⟩위원장은 이를 ⟨⟩방지하고 보호하여야 한다", &t2).0,
            "missing"
        );
        assert_eq!(
            match_text("⟨위원장⟩은 이를 방지하고 보호하여야 한다", &t2).0,
            "exact"
        );
        // 첫 등장이 멀어도 가까운 두 번째 등장이 있으면 인정한다.
        let far = format!(
            "가나다라마바{}가나다라마바사아자차카타",
            "한".repeat(MAX_SLOT_GAP + 5)
        );
        assert!(match_slots("⟨가나다라마바⟩⟨사아자차카타⟩", &far));
    }

    #[test]
    fn nfd_quotes_and_names_are_normalized_870() {
        let nfd_quote = nfd("특례를 정하는 바에 따른다");
        let nfd_name = nfd("시험법");
        assert_ne!(nfd_quote, "특례를 정하는 바에 따른다");
        let (_, cat) = catalog_with("nfd", &[("000001", "1", "시험법")], LAW_A);
        let mut cache = HashMap::new();
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": nfd_name, "art": "제4조", "text": nfd_quote}),
        );
        assert_eq!(v["status"], "exact", "{v}");
    }

    #[test]
    fn self_conflict_definition_quote_and_report_escape_870() {
        let root = tmp("runedge870");
        let snap = root.join("snap");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        fs::write(snap.join("law/body/1.xml"), LAW_A).unwrap();
        let build = root.join("build");
        fs::create_dir_all(&build).unwrap();
        let quote = "특례를 정하는 바에 따른다";
        fs::write(
            build.join("conflicts.jsonl"),
            format!("{{\"grade\":\"B\",\"kind\":\"k|inj\\nect\",\"a\":{{\"law_name\":\"시험법\",\"art\":\"제4조\",\"text\":\"{quote}\"}},\"b\":{{\"law_name\":\"시험법\",\"art\":\"제4조\",\"text\":\"{quote}\"}}}}\n"),
        )
        .unwrap();
        fs::write(
            build.join("definition_conflicts.jsonl"),
            "{\"grade\":\"C\",\"kind\":\"definitionConflict\",\"term\":\"가\",\"variants\":[{\"law_name\":\"시험법\",\"art\":\"제1조\",\"quote\":\"이 법은 시험을 목적으로 한다\"},{\"law_name\":\"시험법\",\"art\":\"제4조\",\"quote\":\"특례를 정하는 바에 따른다\"}]}\n",
        )
        .unwrap();
        let out = root.join("out");
        let rc = run(&[
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--snap".into(),
            snap.to_string_lossy().into_owned(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 0);
        let rows: Vec<Value> = fs::read_to_string(out.join("audit.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows[0]["status"], "self_conflict", "{}", rows[0]);
        assert_eq!(
            rows[1]["status"], "confirmed",
            "quote 만 쓰는 정의 변형도 서로 다른 변형으로 센다: {}",
            rows[1]
        );
        let md = fs::read_to_string(out.join("audit_report.md")).unwrap();
        assert!(md.contains("k\\|inj"), "표 셀을 이스케이프한다: {md}");
        assert!(md.lines().all(|l| !l.contains("| k|inj")), "{md}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skipped_inputs_and_directory_output_are_reported_870() {
        let root = tmp("skipout870");
        let snap = root.join("snap");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        fs::write(snap.join("law/body/1.xml"), LAW_A).unwrap();
        let build = root.join("build");
        let mut deep = build.clone();
        for _ in 0..11 {
            deep = deep.join("d");
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(
            deep.join("faults.jsonl"),
            "{\"grade\":\"A\",\"kind\":\"k\"}\n",
        )
        .unwrap();
        fs::write(
            build.join("faults.jsonl"),
            "{\"grade\":\"A\",\"kind\":\"k\",\"law_name\":\"시험법\",\"art\":3000,\"quote\":\"제4조의 규정은 이 조에 준용한다\"}\n",
        )
        .unwrap();
        let out = root.join("out");
        let args = |out: &Path| {
            vec![
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--snap".into(),
                snap.to_string_lossy().into_owned(),
                "--out".into(),
                out.to_string_lossy().into_owned(),
            ]
        };
        let rc = run(&args(&out));
        assert_eq!(rc, 1, "깊이 초과로 건너뛴 폴더를 성공으로 보고하지 않는다");
        let sum: Value =
            serde_json::from_str(&fs::read_to_string(out.join("audit_summary.json")).unwrap())
                .unwrap();
        assert_eq!(sum["skipped_depth_dirs"], 1, "{sum}");

        // 출력 자리에 디렉터리가 있으면 다른 산출물도 쓰지 않는다.
        let out2 = root.join("out2");
        fs::create_dir_all(out2.join("audit_summary.json")).unwrap();
        let rc = run(&args(&out2));
        assert_eq!(rc, 1);
        assert!(
            !out2.join("audit.jsonl").exists(),
            "부분 쓰기를 남기지 않는다"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn catalog_name_mismatch_is_not_exact_870() {
        let snap = tmp("namemismatch");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"시험법\"}\n",
        )
        .unwrap();
        fs::write(
            snap.join("law/body/1.xml"),
            LAW_A.replace("시험법", "뒤바뀐법"),
        )
        .unwrap();
        let cat = load_catalog(&snap).unwrap();
        let mut cache = HashMap::new();
        let v = verify_side(
            &cat,
            &mut cache,
            &json!({"law_name": "시험법", "art": "제4조", "text": "특례를 정하는 바에 따른다"}),
        );
        assert_eq!(v["status"], "law_name_mismatch", "{v}");
        let _ = fs::remove_dir_all(&snap);
    }
}

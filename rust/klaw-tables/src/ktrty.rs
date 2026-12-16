//! 조약 원문 대조층 (`ksem/ktrty.py` Rust 포팅, #188/#190).
//!
//! `klaw-tables trty --trty DIR1,DIR2 --laws LAWS.jsonl --refs REFS.jsonl --out OUT`
//! - `TrtyService` XML 에서 조약 메타(`id`, `name`, `no`, `eff`, `ratified`: `<국회비준동의여부>`)와 `[본문]` 조 구조를 추출한다.
//! - 코퍼스 밖 조약 인용(`dst == null`)을 조약 원문에 대조해 `OUT/treaty_cites.jsonl` 을 쓰고,
//!   표준 출력에 `{"faults": [...], "logs": [...], "treaties": {...}}` JSON 한 줄을 낸다.

use crate::json::J;
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn rx_dot() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[\sㆍ·・‧]").unwrap())
}

fn rx_body() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s)\[본문\](.*?)(?:\[/본문\]|$)").unwrap())
}

fn rx_strip_gong() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s)\[공고문\].*?\[/공고문\]").unwrap())
}

fn rx_strip_no() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s)\[조약번호\].*?\[/조약번호\]").unwrap())
}

fn rx_head() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?m)^[ \t]*제\s*(\d+)\s*조(?:\s*의\s*(\d+))?([^\n]*)$").unwrap())
}

fn rx_head_bad_follow() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"^\s*(?:내지|및|또는|부터|까지|[,ㆍ·~∼-]|제\s*\d|(?:규정|조항|내용|본문|단서)(?:은|는|이|가|을|를|에|의))")
            .unwrap()
    })
}

fn rx_annex_marker() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)(?:부속서|의정서|부록|별표|부칙|부속협정|\bANNEX\b|\bPROTOCOL\b|\bAPPENDIX\b)").unwrap())
}

fn is_sentence_like(rest: &str) -> bool {
    let t = rest.trim();
    t.ends_with("다.") || t.ends_with("다")
}

fn rx_treaty() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?:협약|협정|조약|의정서|규약|헌장|약정|합의서)(?:$|[^가-힣])").unwrap())
}

fn is_hangul_start(s: &str) -> bool {
    s.chars().next().is_some_and(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c))
}

fn is_head(rest: &str) -> bool {
    if is_hangul_start(rest) {
        return false;
    }
    !rx_head_bad_follow().is_match(rest)
}

pub fn tkey(name: &str) -> String {
    rx_dot().replace_all(name, "").into_owned()
}

fn artnum(main: &str, sub: &str) -> i64 {
    let m: i64 = main.parse().unwrap_or(0);
    let s: i64 = if sub.is_empty() { 0 } else { sub.parse().unwrap_or(0) };
    m * 1000 + s
}

fn artlabel(code: i64) -> String {
    if code <= 0 {
        return String::new();
    }
    let (m, s) = (code / 1000, code % 1000);
    if s > 0 { format!("제{m}조의{s}") } else { format!("제{m}조") }
}

fn ymd(s: &str) -> String {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 8 {
        format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8])
    } else {
        s.trim().to_string()
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct Treaty {
    pub id: String,
    pub name: String,
    pub no: String,
    pub eff: String,
    pub ratified: String, // "Y" | "N" | ""
    pub arts: BTreeMap<i64, String>,
    pub contiguous: bool,
    pub n: usize,
}

fn extract_xml_tags(bytes: &[u8]) -> Result<(String, HashMap<String, String>), String> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut root_tag = String::new();
    let mut stack: Vec<String> = Vec::new();
    let mut texts: HashMap<String, String> = HashMap::new();
    let wanted = ["조약내용", "조약일련번호", "조약명_한글", "조약번호", "발효일자", "국회비준동의여부"];
    let active_wanted = |stack: &[String]| -> Option<String> {
        stack.iter().rev().find(|tag| wanted.contains(&tag.as_str())).cloned()
    };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if root_tag.is_empty() {
                    root_tag = name.clone();
                }
                if matches!(name.as_str(), "p" | "P" | "br" | "BR" | "div" | "DIV" | "li" | "LI") {
                    if let Some(cur) = active_wanted(&stack) {
                        let entry = texts.entry(cur).or_default();
                        if !entry.is_empty() && !entry.ends_with('\n') {
                            entry.push('\n');
                        }
                    }
                }
                stack.push(name);
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if root_tag.is_empty() {
                    root_tag = name.clone();
                }
                if matches!(name.as_str(), "br" | "BR" | "p" | "P" | "div" | "DIV") {
                    if let Some(cur) = active_wanted(&stack) {
                        let entry = texts.entry(cur).or_default();
                        if !entry.is_empty() && !entry.ends_with('\n') {
                            entry.push('\n');
                        }
                    }
                }
            }
            Ok(Event::End(_)) => {
                stack.pop();
            }
            Ok(Event::Text(e)) => {
                // `<조약내용>` 내부에 `<p>`/`<span>` 등 중첩 태그가 있어도 가장 가까운 대상 태그에 누적한다 (#562).
                if let Some(cur) = active_wanted(&stack) {
                    let t = e.unescape().map_err(|err| err.to_string())?;
                    if !t.trim().is_empty() {
                        texts.entry(cur).or_default().push_str(&t);
                    }
                }
            }
            Ok(Event::CData(e)) => {
                if let Some(cur) = active_wanted(&stack) {
                    let t = String::from_utf8_lossy(e.as_ref());
                    if !t.trim().is_empty() {
                        texts.entry(cur).or_default().push_str(&t);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(e.to_string()),
            _ => {}
        }
        buf.clear();
    }
    Ok((root_tag, texts))
}

pub fn parse_treaty_bytes(bytes: &[u8]) -> Result<Option<Treaty>, String> {
    let (root_tag, texts) = extract_xml_tags(bytes)?;
    if !root_tag.ends_with("TrtyService") {
        return Ok(None);
    }
    let get = |k: &str| texts.get(k).map(|s| s.as_str()).unwrap_or("");
    let body = get("조약내용").replace("&nbsp;", " ").replace("&middot;", "·");
    let text = if let Some(cap) = rx_body().captures(&body) {
        cap.get(1).map(|m| m.as_str().to_string()).unwrap_or_default()
    } else {
        let s1 = rx_strip_gong().replace_all(&body, "");
        rx_strip_no().replace_all(&s1, "").into_owned()
    };

    let mut arts = BTreeMap::new();
    let mut order = Vec::new();
    if !text.trim().is_empty() {
        let mut heads: Vec<(usize, usize, i64)> = Vec::new();
        let mut stop = text.len();
        for cap in rx_head().captures_iter(&text) {
            let rest = cap.get(3).map(|m| m.as_str()).unwrap_or("");
            if !is_head(rest) {
                continue;
            }
            let main_s = cap.get(1).map(|m| m.as_str()).unwrap_or("");
            let sub_s = cap.get(2).map(|m| m.as_str()).unwrap_or("");
            let code = artnum(main_s, sub_s);
            let full = cap.get(0).unwrap();
            if !heads.is_empty() && code == 1000 {
                // 본문 서술 문장(`제1조 ...한다.`)을 부속서 시작 경계로 오인하지 않는다 (#562).
                let prev_en = heads.last().unwrap().1;
                let has_annex = rx_annex_marker().is_match(&text[prev_en..full.start()]);
                if has_annex || !is_sentence_like(rest) {
                    stop = full.start();
                    break;
                }
                continue;
            }
            if let Some(&(_, _, prev_code)) = heads.last() {
                if code <= prev_code {
                    continue;
                }
            }
            heads.push((full.start(), full.end(), code));
        }
        for i in 0..heads.len() {
            let (_st, en, code) = heads[i];
            let end = if i + 1 < heads.len() { heads[i + 1].0 } else { stop };
            arts.insert(code, text[en..end].trim().to_string());
            order.push(code);
        }
    }

    let mains: Vec<i64> = order.iter().copied().filter(|c| c % 1000 == 0).map(|c| c / 1000).collect();
    let contiguous = !mains.is_empty()
        && mains.len() >= 3
        && mains.iter().enumerate().all(|(i, &m)| m == (i as i64) + 1);
    let rat_raw = get("국회비준동의여부").trim().to_ascii_uppercase();
    let ratified = if rat_raw == "Y" || rat_raw == "N" { rat_raw } else { String::new() };

    Ok(Some(Treaty {
        id: get("조약일련번호").trim().to_string(),
        name: get("조약명_한글").trim().to_string(),
        no: get("조약번호").trim().to_string(),
        eff: ymd(get("발효일자")),
        ratified,
        arts,
        contiguous,
        n: mains.len(),
    }))
}

fn collect_xml_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_xml_files(&p, out);
        } else if p.extension().and_then(|x| x.to_str()) == Some("xml") {
            out.push(p);
        }
    }
}

pub fn load_treaties(dirs: &[String]) -> Vec<Treaty> {
    let mut out = Vec::new();
    for d in dirs {
        let mut files = Vec::new();
        collect_xml_files(Path::new(d), &mut files);
        files.sort();
        for f in files {
            let Ok(bytes) = fs::read(&f) else { continue };
            if let Ok(Some(t)) = parse_treaty_bytes(&bytes) {
                if !t.name.is_empty() {
                    out.push(t);
                }
            }
        }
    }
    out
}

fn j_val(v: Option<&Value>) -> J {
    match v {
        None | Some(Value::Null) => J::Null,
        Some(Value::Bool(b)) => J::Bool(*b),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                J::I(i)
            } else {
                J::Str(n.to_string())
            }
        }
        Some(Value::String(s)) => J::Str(s.clone()),
        Some(other) => J::Str(other.to_string()),
    }
}

fn val_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub fn main(args: &[String]) {
    let (mut trty_arg, mut laws_p, mut refs_p, mut out_dir) = (String::new(), String::new(), String::new(), PathBuf::new());
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--trty" => {
                trty_arg = args[i + 1].clone();
                i += 1;
            }
            "--laws" => {
                laws_p = args[i + 1].clone();
                i += 1;
            }
            "--refs" => {
                refs_p = args[i + 1].clone();
                i += 1;
            }
            "--out" => {
                out_dir = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            a => {
                eprintln!("모르는 인자: {a}");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let dirs: Vec<String> = trty_arg.split(',').filter(|x| !x.is_empty()).map(String::from).collect();
    let treaties = load_treaties(&dirs);

    let mut lawname: HashMap<String, String> = HashMap::new();
    if let Ok(f) = File::open(&laws_p) {
        for ln in BufReader::new(f).lines().map_while(Result::ok) {
            if ln.trim().is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&ln) {
                let id = val_str(v.get("id"));
                let name = val_str(v.get("name"));
                if !id.is_empty() {
                    lawname.insert(id, name);
                }
            }
        }
    }

    let mut byname: HashMap<String, usize> = HashMap::new();
    let mut dup: HashSet<String> = HashSet::new();
    for (idx, t) in treaties.iter().enumerate() {
        let k = tkey(&t.name);
        if byname.contains_key(&k) {
            dup.insert(k.clone());
        }
        byname.insert(k, idx);
    }

    let mut st: BTreeMap<String, i64> = BTreeMap::new();
    st.insert("treaties".into(), treaties.len() as i64);
    st.insert("treaties_with_articles".into(), treaties.iter().filter(|t| !t.arts.is_empty()).count() as i64);
    st.insert("treaties_contiguous".into(), treaties.iter().filter(|t| t.contiguous).count() as i64);

    let mut rows: Vec<J> = Vec::new();
    let mut faults: Vec<J> = Vec::new();

    if let Ok(f) = File::open(&refs_p) {
        for ln in BufReader::new(f).lines().map_while(Result::ok) {
            if ln.trim().is_empty() {
                continue;
            }
            let Ok(r) = serde_json::from_str::<Value>(&ln) else { continue };
            if r.get("dst").is_some_and(|d| !d.is_null()) {
                continue;
            }
            let nm = r.get("dst_name").and_then(|x| x.as_str()).unwrap_or("");
            if nm.is_empty() || !rx_treaty().is_match(nm) {
                continue;
            }
            *st.entry("cites".into()).or_insert(0) += 1;
            let src_val = r.get("src");
            let src_key = val_str(src_val);
            let src_name = r
                .get("src_name")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from)
                .or_else(|| lawname.get(&src_key).cloned())
                .unwrap_or_default();
            let src_art = r.get("src_art");
            let src_art_i = src_art.and_then(|x| x.as_i64()).unwrap_or(0);
            let dst_art = r.get("dst_art").and_then(|x| x.as_i64()).unwrap_or(0);
            let quote = r.get("quote").and_then(|x| x.as_str()).unwrap_or("");

            let k = tkey(nm);
            let t_opt = if dup.contains(&k) { None } else { byname.get(&k).map(|&idx| &treaties[idx]) };

            let mut fields: Vec<(&'static str, J)> = vec![
                ("src", j_val(src_val)),
                ("src_name", J::Str(src_name.clone())),
                ("src_art", j_val(src_art)),
                ("treaty_name", J::s(nm)),
                ("art", J::I(dst_art)),
                ("quote", J::s(quote)),
            ];

            let link: &'static str = match t_opt {
                None => {
                    if dup.contains(&k) {
                        "ambiguous"
                    } else {
                        "unlinked"
                    }
                }
                Some(t) => {
                    fields.push(("treaty", J::Str(t.id.clone())));
                    fields.push(("treaty_no", J::Str(t.no.clone())));
                    if dst_art == 0 {
                        "treaty"
                    } else if t.arts.contains_key(&dst_art) {
                        "live"
                    } else if !t.contiguous {
                        "unverifiable"
                    } else {
                        let msg = format!(
                            "{src_name} {}가 인용한 「{}」 {}가 조약 원문(조약 {}) 본문에 없다 (본문의 조는 제1조~제{}조)",
                            artlabel(src_art_i),
                            t.name,
                            artlabel(dst_art),
                            t.no,
                            t.n
                        );
                        faults.push(J::Obj(vec![
                            ("grade", J::s("M")),
                            ("kind", J::s("treatyCiteMissing")),
                            ("law", j_val(src_val)),
                            ("law_name", J::Str(src_name.clone())),
                            ("art", j_val(src_art)),
                            ("treaty", J::Str(t.id.clone())),
                            ("treaty_name", J::Str(t.name.clone())),
                            ("treaty_no", J::Str(t.no.clone())),
                            ("treaty_art", J::I(dst_art)),
                            ("quote", J::s(quote)),
                            ("msg", J::Str(msg)),
                        ]));
                        "absent"
                    }
                }
            };
            fields.push(("link", J::s(link)));
            *st.entry(link.into()).or_insert(0) += 1;
            rows.push(J::Obj(fields));
        }
    }

    fs::create_dir_all(&out_dir).unwrap();
    let mut fo = BufWriter::new(File::create(out_dir.join("treaty_cites.jsonl")).unwrap());
    for row in &rows {
        fo.write_all(row.dumps().as_bytes()).unwrap();
        fo.write_all(b"\n").unwrap();
    }
    fo.flush().unwrap();

    let log_line = format!(
        "[3e trty] 조약 {}건(조 구조 {}), 조약 인용 {}, 조까지 이음 {}, 신호 {}",
        st.get("treaties").copied().unwrap_or(0),
        st.get("treaties_with_articles").copied().unwrap_or(0),
        st.get("cites").copied().unwrap_or(0),
        st.get("live").copied().unwrap_or(0),
        faults.len()
    );
    let st_obj = J::Obj(
        st.iter()
            .map(|(k, &v)| (Box::leak(k.clone().into_boxed_str()) as &'static str, J::I(v)))
            .collect(),
    );
    let out = J::Obj(vec![
        ("faults", J::Arr(faults)),
        ("logs", J::Arr(vec![J::Str(log_line)])),
        ("treaties", st_obj),
    ]);
    println!("{}", out.dumps());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_treaty_ratified_flag() {
        let xml_y = r#"<?xml version="1.0" encoding="UTF-8"?>
<TrtyService>
  <조약일련번호>101</조약일련번호>
  <조약명_한글>대한민국과 시험국 간의 조약</조약명_한글>
  <조약번호>2001</조약번호>
  <발효일자>20250101</발효일자>
  <국회비준동의여부>Y</국회비준동의여부>
  <조약내용>[본문]
제1조 목적
본문1
제2조 정의
본문2
제3조 효력
본문3
[/본문]</조약내용>
</TrtyService>"#;
        let t = parse_treaty_bytes(xml_y.as_bytes()).unwrap().unwrap();
        assert_eq!(t.id, "101");
        assert_eq!(t.ratified, "Y");
        assert!(t.contiguous);
        assert_eq!(t.n, 3);

        let xml_n = r#"<TrtyService><조약일련번호>102</조약일련번호><조약명_한글>행정협정</조약명_한글><국회비준동의여부>n</국회비준동의여부><조약내용></조약내용></TrtyService>"#;
        assert_eq!(parse_treaty_bytes(xml_n.as_bytes()).unwrap().unwrap().ratified, "N");

        let xml_u = r#"<TrtyService><조약일련번호>103</조약일련번호><조약명_한글>미상협정</조약명_한글><조약내용></조약내용></TrtyService>"#;
        assert_eq!(parse_treaty_bytes(xml_u.as_bytes()).unwrap().unwrap().ratified, "");
    }

    #[test]
    fn parse_treaty_nested_tags_and_inline_article1_ref() {
        // #562: 중첩 태그(`<p>`) 보존 및 본문 내 `제1조 규정은 ...한다.` 오절단 방지
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<TrtyService>
  <조약일련번호>201</조약일련번호>
  <조약명_한글>항공협정</조약명_한글>
  <조약번호>2101</조약번호>
  <발효일자>20250101</발효일자>
  <조약내용><p>제1조 목적</p><p>목적 본문</p><p>제2조 적용범위</p><p>제1조 규정은 민간항공기에 적용한다.</p><p>제3조 효력</p><p>효력 본문</p></조약내용>
</TrtyService>"#;
        let t = parse_treaty_bytes(xml.as_bytes()).unwrap().unwrap();
        assert_eq!(t.n, 3, "제1~3조 모두 추출되어야 함: {:?}", t.arts.keys().collect::<Vec<_>>());
        assert!(t.contiguous);
        assert!(t.arts.contains_key(&3000));
    }
}

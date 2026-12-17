//! 입력 법령 AST (klawc.parse_law_xml 이 만드는 dict 중 이 단계가 읽는 칸만).

use crate::py::is_space;
use crate::re::rx;
use regex::Regex;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::sync::OnceLock;

/// 파이썬 truthiness 를 1바이트 bool 로 바로 역직렬화해 `serde_json::Value`(32바이트) 할당을 없앤다 (#576).
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flag(pub bool);

impl<'de> Deserialize<'de> for Flag {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Flag;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value for python truthiness")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Flag, E> {
                Ok(Flag(v))
            }
            fn visit_unit<E>(self) -> Result<Flag, E> {
                Ok(Flag(false))
            }
            fn visit_none<E>(self) -> Result<Flag, E> {
                Ok(Flag(false))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Flag, E> {
                Ok(Flag(v != 0))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Flag, E> {
                Ok(Flag(v != 0))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Flag, E> {
                Ok(Flag(v != 0.0))
            }
            fn visit_str<E>(self, v: &str) -> Result<Flag, E> {
                Ok(Flag(!v.is_empty()))
            }
            fn visit_string<E>(self, v: String) -> Result<Flag, E> {
                Ok(Flag(!v.is_empty()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Flag, A::Error> {
                let mut non_empty = false;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    non_empty = true;
                }
                Ok(Flag(non_empty))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Flag, A::Error> {
                let mut non_empty = false;
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {
                    non_empty = true;
                }
                Ok(Flag(non_empty))
            }
        }
        deserializer.deserialize_any(V)
    }
}

pub trait AsTruthy {
    fn is_truthy(&self) -> bool;
}

impl AsTruthy for Flag {
    fn is_truthy(&self) -> bool {
        self.0
    }
}

impl AsTruthy for bool {
    fn is_truthy(&self) -> bool {
        *self
    }
}

impl AsTruthy for Value {
    fn is_truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().map_or(true, |f| f != 0.0),
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
pub struct Sub {
    pub no: i64,
    pub text: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Item {
    pub no: i64,
    pub text: String,
    #[serde(default)]
    pub subs: Vec<Sub>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Para {
    pub no: i64,
    pub text: String,
    #[serde(default)]
    pub deleted: Flag,
    pub items: Vec<Item>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Article {
    pub code: i64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub deleted: Flag,
    #[serde(default)]
    pub effective: Value,
    #[serde(default)]
    pub future: Flag,
    pub paras: Vec<Para>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Annex {
    pub kind: i64,
    pub code: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Law {
    pub id: Value,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub plain_text: Option<String>,
    #[serde(default)]
    pub annexes: Vec<Annex>,
    #[serde(default)]
    pub context: Flag,
    #[serde(default)]
    pub effective: Value,
    /// 마지막 개정문 (kamend_impact 만 읽는다)
    #[serde(default)]
    pub amendment: String,
    pub articles: Vec<Article>,
}

#[derive(Deserialize)]
struct Wrapped {
    law: Option<Law>,
}

#[derive(Deserialize)]
struct LawHead {
    id: Value,
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    file: String,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    context: Flag,
    #[serde(default)]
    effective: Value,
}

#[derive(Deserialize)]
struct WrappedHead {
    law: Option<LawHead>,
}

/// 파이썬 참 거짓 (None, False, 0, "", [], {} 는 거짓).
pub fn truthy<T: AsTruthy>(v: &T) -> bool {
    v.is_truthy()
}

const AMEND_TAX_BASE: [&str; 5] = ["소득세법", "법인세법", "조세특례제한법", "상속세및증여세법", "부가가치세법"];

fn is_amend_tax_name(lname: &str) -> bool {
    if lname == "지방세법" || lname == "지방세특례제한법" || AMEND_TAX_BASE.contains(&lname) {
        return true;
    }
    lname.strip_suffix("시행령").is_some_and(|b| AMEND_TAX_BASE.contains(&b))
}

fn is_unescaped_quote(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut k = idx;
    while k > 0 && bytes[k - 1] == b'\\' {
        backslashes += 1;
        k -= 1;
    }
    backslashes % 2 == 0
}

/// JSON 줄 안에 비어 있지 않은 `"text": "..."` 값이나 `"plain_text": "..."` 값이 있는지 빠르게 검사한다.
/// `skeleton()` 이 만든 문맥 전용 골격(`context: true`)은 모든 조·항·호·목·별표의 `"text"` 가 `""` 이므로
/// 수백만 개의 빈 `Article`/`Para`/`Item`/`Sub` 구조체를 역직렬화하지 않고 헤더만 남길 수 있다 (#576).
fn has_non_empty_text_field(line: &str) -> bool {
    let b = line.as_bytes();
    for needle in ["\"text\"", "\"plain_text\""] {
        let mut pos = 0usize;
        while pos + needle.len() < b.len() {
            let Some(rel) = line[pos..].find(needle) else {
                break;
            };
            let idx = pos + rel;
            pos = idx + needle.len();
            if !is_unescaped_quote(b, idx) {
                continue;
            }
            let mut j = pos;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= b.len() || b[j] != b':' {
                continue;
            }
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= b.len() {
                continue;
            }
            if b[j] == b'"' {
                if j + 1 >= b.len() || b[j + 1] != b'"' {
                    return true;
                }
            } else if !b[j..].starts_with(b"null") {
                return true;
            }
        }
    }
    false
}

fn line_marks_context(line: &str) -> bool {
    line.contains("\"context\":true") || line.contains("\"context\": true")
}

impl Law {
    /// JSONL 한 줄: 법령 dict, 또는 klaw-xml 의 {"file","law","err"} (law 가 null 이면 None).
    pub fn from_line(line: &str) -> Result<Option<Law>, String> {
        match serde_json::from_str::<Law>(line) {
            Ok(l) => Ok(Some(l)),
            Err(e1) => match serde_json::from_str::<Wrapped>(line) {
                Ok(w) => Ok(w.law),
                Err(_) => Err(format!("법령 JSON 을 읽지 못함: {e1}")),
            },
        }
    }
    /// 문맥 골격(`context: true` 이고 본문 텍스트가 모두 빈 법령)의 빈 조·항·호·목·별표 AST 역직렬화를 건너뛰고,
    /// `kamend` 대상 세법이 아닌 법령의 `amendment` 문자열을 즉시 비워 힙 증폭을 제거한다 (#576).
    pub fn from_line_compact(line: &str) -> Result<Option<Law>, String> {
        // JSON \uXXXX 이스케이프가 들어 있으면 원시 문자열 fast path 가 키("text" 등)를 놓칠 수 있으므로
        // serde_json 전체 디코드 경로로 내려보낸다 (#630).
        if !line.contains("\\u") && line_marks_context(line) && !has_non_empty_text_field(line) {
            let head_opt = match serde_json::from_str::<LawHead>(line) {
                Ok(h) => Some(Some(h)),
                Err(_) => serde_json::from_str::<WrappedHead>(line).ok().map(|w| w.law),
            };
            if let Some(Some(h)) = head_opt {
                if truthy(&h.context) {
                    return Ok(Some(Law {
                        id: h.id,
                        name: h.name,
                        kind: h.kind,
                        file: h.file,
                        sha256: h.sha256,
                        plain_text: None,
                        annexes: Vec::new(),
                        context: h.context,
                        effective: h.effective,
                        amendment: String::new(),
                        articles: Vec::new(),
                    }));
                }
            }
        }
        let Some(mut l) = Self::from_line(line)? else {
            return Ok(None);
        };
        if l.is_context() && !l.has_any_text() {
            l.articles = Vec::new();
            l.annexes = Vec::new();
            l.amendment = String::new();
            l.plain_text = None;
        } else if !is_amend_tax_name(&l.lname()) {
            l.amendment = String::new();
        }
        Ok(Some(l))
    }
    pub fn has_any_text(&self) -> bool {
        if self.plain_text.as_deref().is_some_and(|s| !s.is_empty()) {
            return true;
        }
        if self.annexes.iter().any(|ax| !ax.text.is_empty()) {
            return true;
        }
        self.articles.iter().any(|a| {
            !a.text.is_empty()
                || a.paras.iter().any(|p| {
                    !p.text.is_empty()
                        || p.items.iter().any(|it| !it.text.is_empty() || it.subs.iter().any(|s| !s.text.is_empty()))
                })
        })
    }
    pub fn is_context(&self) -> bool {
        truthy(&self.context)
    }
    /// str(l["id"])
    pub fn id_str(&self) -> String {
        match &self.id {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            v => panic!("법령 id 가 문자열도 수도 아님: {v}"),
        }
    }
    /// re.sub(r"\s+", "", name)
    pub fn lname(&self) -> String {
        self.name.chars().filter(|&c| !is_space(c)).collect()
    }
}

fn heading() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?"))
}

/// klawc.units: (조코드, 항번호, 호번호, 텍스트)
pub fn units(law: &Law) -> Vec<(i64, i64, i64, String)> {
    let mut out = Vec::new();
    for a in &law.articles {
        if truthy(&a.deleted) {
            continue;
        }
        out.push((a.code, 0, 0, heading().replacen(&a.text, 1, "").into_owned()));
        for p in &a.paras {
            if truthy(&p.deleted) {
                continue;
            }
            out.push((a.code, p.no, 0, p.text.clone()));
            for it in &p.items {
                let subs: Vec<&str> = it.subs.iter().map(|s| s.text.as_str()).collect();
                out.push((a.code, p.no, it.no, format!("{} {}", it.text, subs.join(" "))));
            }
        }
    }
    out
}

/// `LAWS.jsonl` (또는 `"-"`) 을 1 MiB 버퍼 스트리밍으로 읽으면서 문맥 골격 AST 를 즉시 경량화한다 (#576).
pub fn read_laws_compact(laws_path: &str) -> Result<Vec<Law>, String> {
    let input: Box<dyn BufRead> = if laws_path == "-" {
        Box::new(BufReader::new(std::io::stdin()))
    } else {
        let f = File::open(laws_path).map_err(|e| format!("--laws 읽기 실패: {e}"))?;
        Box::new(BufReader::with_capacity(1 << 20, f))
    };
    let mut laws = Vec::new();
    for line in input.lines() {
        let line = line.map_err(|e| format!("--laws 읽기 실패: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(l) = Law::from_line_compact(&line)? {
            laws.push(l);
        }
    }
    Ok(laws)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_line_compact_skips_empty_context_skeleton_ast_and_keeps_non_empty_context() {
        let skel = r#"{"id":"CTX1","name":"문맥골격법","kind":"법률","context":true,"amendment":"개정문","annexes":[{"kind":1,"code":1000,"title":"","text":""}],"articles":[{"code":1000,"title":"목적","text":"","deleted":false,"paras":[{"no":1,"text":"","deleted":false,"items":[{"no":1000,"text":"","subs":[{"no":1,"text":""}]}]}],"fine_text":{"all":"과태료 100만원","paras":[[1,"과태료 100만원"]]}}]}"#;
        let l = Law::from_line_compact(skel).unwrap().unwrap();
        assert!(l.is_context());
        assert_eq!(l.id_str(), "CTX1");
        assert_eq!(l.name, "문맥골격법");
        assert!(l.articles.is_empty(), "빈 본문 문맥 골격은 조·항·호·목 AST 를 적재하지 않아야 함");
        assert!(l.annexes.is_empty());
        assert!(l.amendment.is_empty());

        // #561: --part K/N 에서 조문 본문이 보존된 국세 문맥 법령은 본문을 그대로 유지해야 한다.
        let preserved_ctx = r#"{"id":"NAT1","name":"조세특례제한법","kind":"법률","context":true,"articles":[{"code":1000,"title":"목적","text":"제1조(목적) 이 법은 조세 특례를 정한다.","paras":[]}]}"#;
        let keep = Law::from_line_compact(preserved_ctx).unwrap().unwrap();
        assert!(keep.is_context());
        assert_eq!(keep.articles.len(), 1);
        assert!(keep.articles[0].text.contains("조세 특례"));
    }

    #[test]
    fn from_line_compact_retains_amendment_only_for_tax_laws() {
        let general = r#"{"id":"L1","name":"일반행정법","kind":"법률","context":false,"amendment":"제1조 중 10을 20으로 한다.","articles":[]}"#;
        let tax = r#"{"id":"T1","name":"조세특례제한법","kind":"법률","context":false,"amendment":"제10조 중 100분의 10을 100분의 20으로 한다.","articles":[]}"#;
        let gl = Law::from_line_compact(general).unwrap().unwrap();
        let tl = Law::from_line_compact(tax).unwrap().unwrap();
        assert!(gl.amendment.is_empty());
        assert!(!tl.amendment.is_empty());
    }

    #[test]
    fn from_line_compact_handles_unicode_escaped_json_keys_without_dropping_body() {
        let escaped = r#"{"id":"ESC1","name":"유니코드시험법","kind":"법률","context":true,"articles":[{"code":1000,"title":"목적","\u0074ext":"제1조(목적) 보존되어야 하는 본문.","paras":[]}]}"#;
        let l = Law::from_line_compact(escaped).unwrap().unwrap();
        assert!(l.is_context());
        assert_eq!(l.articles.len(), 1);
        assert!(l.articles[0].text.contains("보존되어야 하는 본문"));
    }
}

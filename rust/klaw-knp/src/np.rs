//! `ksem/knp.py` 의 명사구 문법: 템플릿(`_template_of`), 단위(`_units_from_body`), CYK(`parse`, `_close`),
//! IR(`to_ir`, `flat`, `heads`), 표준 열쇠(`np_key`), 결과(`_analyze_body`, `analyze`).

use crate::kiwi::Kiwi;
use klaw_py::{decimal_value, is_decimal, is_space};
use std::collections::HashMap;

pub const MAX_READINGS: usize = 8;
const CONTEXT: &str = "에 관한 규정";

mod klaw_py {
    //! 파이썬 str.isspace / 정규식 \d (유니코드 Nd)
    pub fn is_space(c: char) -> bool {
        // str.isspace: 양방향 범주 WS·B·S 이거나 범주 Zs. U+001C..U+001F 가 들어간다
        matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r' | '\x1c' | '\x1d' | '\x1e' | '\x1f' | ' ' | '\u{85}' | '\u{a0}' | '\u{1680}'
            | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
    }
    pub fn is_decimal(c: char) -> bool {
        decimal_value(c).is_some()
    }
    /// unicodedata.decimal: Nd 블록은 0..9 가 연속한다
    pub fn decimal_value(c: char) -> Option<u32> {
        let u = c as u32;
        super::ND_STARTS.iter().find(|&&s| u >= s && u < s + 10).map(|&s| u - s)
    }
}

// 유니코드 15 의 Nd 블록 시작점 (python3: sorted(c for c in range(0x110000) if chr(c).isdecimal() and unicodedata.decimal(chr(c))==0))
pub(crate) const ND_STARTS: &[u32] = &[
    0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66, 0xde6, 0xe50, 0xed0, 0xf20, 0x1040,
    0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0,
    0xaa50, 0xabf0, 0xff10, 0x104a0, 0x10d30, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450, 0x114d0, 0x11650, 0x116c0,
    0x11730, 0x118e0, 0x11950, 0x11c50, 0x11d50, 0x11da0, 0x11f50, 0x16a60, 0x16ac0, 0x16b50, 0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec,
    0x1d7f6, 0x1e140, 0x1e2f0, 0x1e4f0, 0x1e950, 0x1fbf0,
];

/// 명사구 IR. 딕셔너리는 넣은 차례를 지키되 같음은 차례와 무관하게 본다(파이썬 dict).
#[derive(Clone, Debug)]
pub enum Ir {
    S(String),
    L(Vec<Ir>),
    D(Vec<(String, Ir)>),
}

impl PartialEq for Ir {
    fn eq(&self, o: &Ir) -> bool {
        match (self, o) {
            (Ir::S(a), Ir::S(b)) => a == b,
            (Ir::L(a), Ir::L(b)) => a == b,
            (Ir::D(a), Ir::D(b)) => a.len() == b.len() && a.iter().all(|(k, v)| b.iter().any(|(k2, v2)| k == k2 && v == v2)),
            _ => false,
        }
    }
}

impl Ir {
    fn get(&self, k: &str) -> Option<&Ir> {
        match self {
            Ir::D(m) => m.iter().find(|(x, _)| x == k).map(|(_, v)| v),
            _ => None,
        }
    }
    fn has(&self, k: &str) -> bool {
        self.get(k).is_some()
    }
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Ir::S(s) => serde_json::Value::String(s.clone()),
            Ir::L(v) => serde_json::Value::Array(v.iter().map(|x| x.to_json()).collect()),
            Ir::D(m) => serde_json::Value::Object(m.iter().map(|(k, v)| (k.clone(), v.to_json())).collect()),
        }
    }
    pub fn from_json(v: &serde_json::Value) -> Option<Ir> {
        match v {
            serde_json::Value::String(s) => Some(Ir::S(s.clone())),
            serde_json::Value::Array(a) => {
                let mut out = Vec::with_capacity(a.len());
                for x in a {
                    out.push(Ir::from_json(x)?);
                }
                Some(Ir::L(out))
            }
            serde_json::Value::Object(m) => {
                let mut out = Vec::with_capacity(m.len());
                for (k, x) in m {
                    out.push((k.clone(), Ir::from_json(x)?));
                }
                Some(Ir::D(out))
            }
            _ => None,
        }
    }
}

/// `np_key`
pub fn np_key(x: &Ir) -> String {
    match x {
        Ir::S(s) => s.clone(),
        Ir::L(v) => format!("[{}]", v.iter().map(np_key).collect::<Vec<_>>().join(",")),
        Ir::D(m) => {
            let mut items: Vec<&(String, Ir)> = m.iter().collect();
            items.sort_by(|a, b| a.0.cmp(&b.0));
            let parts: Vec<String> = items
                .iter()
                .map(|(k, v)| {
                    let val = if k == "items" {
                        let mut ks: Vec<String> = match v {
                            Ir::L(xs) => xs.iter().map(np_key).collect(),
                            Ir::D(m2) => m2.iter().map(|(kk, _)| kk.clone()).collect(), // 파이썬: dict 를 돌면 열쇠
                            Ir::S(s) => s.chars().map(|c| c.to_string()).collect(),
                        };
                        ks.sort();
                        ks.join(",")
                    } else {
                        np_key(v)
                    };
                    format!("{k}={val}")
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

// ── 템플릿 ──────────────────────────────────────────────────────────────

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

fn is_ref_word_char(c: char) -> bool {
    c.is_alphanumeric()
        || ('가'..='힣').contains(&c)
        || ('\u{3130}'..='\u{318F}').contains(&c)
        || ('\u{3400}'..='\u{9FFF}').contains(&c)
}

fn has_valid_gak_left_boundary(cs: &[char], i: usize) -> bool {
    if i == 0 || !is_ref_word_char(cs[i - 1]) {
        return true;
    }
    // `제1항각호`, `제2조의3각호` 처럼 조·항 단위 인용 바로 뒤에 공백 없이 붙은 경우만 허용한다.
    let prev = cs[i - 1];
    if !matches!(prev, '조' | '항') && !is_decimal(prev) {
        return false;
    }
    let mut p = i - 1;
    if is_decimal(cs[p]) {
        while p > 0 && is_decimal(cs[p - 1]) {
            p -= 1;
        }
        if p >= 2 && cs[p - 1] == '의' && cs[p - 2] == '조' {
            p -= 2;
        } else {
            return false;
        }
    } else if matches!(cs[p], '조' | '항') {
        if p == 0 {
            return false;
        }
        p -= 1;
        if !is_decimal(cs[p]) {
            return false;
        }
    }
    while p > 0 && is_decimal(cs[p - 1]) {
        p -= 1;
    }
    p > 0 && cs[p - 1] == '제'
}

fn has_valid_gak_right_boundary(cs: &[char], e: usize) -> bool {
    let n = cs.len();
    if e >= n || !is_ref_word_char(cs[e]) {
        return true;
    }
    const JOSAS: &[&str] = &[
        "에서부터", "으로부터", "에서는", "에서도", "에서만", "에게는", "에게는", "으로만",
        "에서의", "으로의", "로부터", "에서", "에게", "에도", "에는", "에만", "으로", "로서",
        "로써", "부터", "까지", "마다", "별로", "이나", "의", "에", "로", "와", "과", "은",
        "는", "이", "가", "을", "를", "도", "만", "별", "나",
    ];
    let tail: String = cs[e..n.min(e + 6)].iter().collect();
    for josa in JOSAS {
        if tail.starts_with(josa) {
            let jlen = josa.chars().count();
            if e + jlen >= n || !is_ref_word_char(cs[e + jlen]) {
                return true;
            }
        }
    }
    false
}

/// REF_RX = ⟦R\d+⟧|다음\s*각\s*(?:호|목)|각\s*(?:호|목) 의 한 자리 맞춤 (가장 왼쪽, 먼저 적힌 갈래 우선).
/// cs 는 문자 배열, i 에서 시작하는 맞춤의 끝(문자 위치)을 돌려준다.
fn ref_match_at(cs: &[char], i: usize) -> Option<usize> {
    let n = cs.len();
    // 갈래 1: ⟦R\d+⟧
    if cs[i] == '⟦' && i + 1 < n && cs[i + 1] == 'R' {
        let mut j = i + 2;
        while j < n && is_decimal(cs[j]) {
            j += 1;
        }
        if j > i + 2 && j < n && cs[j] == '⟧' {
            return Some(j + 1);
        }
    }
    if !has_valid_gak_left_boundary(cs, i) {
        return None;
    }
    let skip_ws = |mut j: usize| {
        while j < n && is_space(cs[j]) {
            j += 1;
        }
        j
    };
    let gak_tail = |j: usize| -> Option<usize> {
        // 각\s*(?:호|목)
        if j < n && cs[j] == '각' {
            let k = skip_ws(j + 1);
            if k < n && (cs[k] == '호' || cs[k] == '목') && has_valid_gak_right_boundary(cs, k + 1) {
                return Some(k + 1);
            }
        }
        None
    };
    // 갈래 2: 다음\s*각\s*(?:호|목)
    if cs[i] == '다' && i + 1 < n && cs[i + 1] == '음' {
        if let Some(e) = gak_tail(skip_ws(i + 2)) {
            return Some(e);
        }
    }
    // 갈래 3
    gak_tail(i)
}

fn tag_of(n: usize, pfx: &str) -> String {
    let mut s = pfx.to_string();
    for d in n.to_string().chars() {
        s.push((b'a' + (d as u8 - b'0')) as char);
    }
    s
}

/// `_template_of(text)` → (body, refs, pfx)
pub fn template_of(text: &str) -> (String, Vec<String>, String) {
    let s = py_strip(text);
    let mut pfx = "Qref".to_string();
    while s.contains(&pfx) {
        pfx.push('z');
    }
    if !s.contains('⟦') && !s.contains('호') && !s.contains('목') {
        return (s.to_string(), vec![], pfx);
    }
    let cs: Vec<char> = s.chars().collect();
    let mut refs: Vec<String> = vec![];
    let mut idx: HashMap<String, usize> = HashMap::new();
    let mut body = String::with_capacity(s.len() + 16);
    let mut i = 0;
    while i < cs.len() {
        if let Some(e) = ref_match_at(&cs, i) {
            let tok: String = cs[i..e].iter().collect();
            let k = match idx.get(&tok) {
                Some(&k) => k,
                None => {
                    refs.push(tok.clone());
                    idx.insert(tok, refs.len() - 1);
                    refs.len() - 1
                }
            };
            body.push(' ');
            body.push_str(&tag_of(k, &pfx));
            body.push(' ');
            i = e;
        } else {
            body.push(cs[i]);
            i += 1;
        }
    }
    (body, refs, pfx)
}

// ── 단위 ────────────────────────────────────────────────────────────────

const NOUN: &[&str] = &["NNG", "NNP", "NNB", "NR", "NP", "SN", "SL", "SH", "XPN", "XSN", "XR", "W_SERIAL"];
const CASE: &[&str] = &["JKS", "JKC", "JKO", "JKB", "JKV", "JKQ", "JX"];
const VERB: &[&str] = &["VV", "VA", "VX", "VCP", "VCN", "XSV", "XSA", "EP"];
const CONJ_WORDS: &[&str] = &["및", "또는", "혹은", "내지"];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum K {
    N,
    Gen,
    Cj,
    V,
    Vetm,
    Cv,
    Case,
    Adv,
    Det,
}

impl K {
    pub fn as_str(self) -> &'static str {
        match self {
            K::N => "N",
            K::Gen => "GEN",
            K::Cj => "CJ",
            K::V => "V",
            K::Vetm => "VETM",
            K::Cv => "CV",
            K::Case => "CASE",
            K::Adv => "ADV",
            K::Det => "DET",
        }
    }

    pub fn from_str(s: &str) -> Option<K> {
        match s {
            "N" => Some(K::N),
            "GEN" => Some(K::Gen),
            "CJ" => Some(K::Cj),
            "V" => Some(K::V),
            "VETM" => Some(K::Vetm),
            "CV" => Some(K::Cv),
            "CASE" => Some(K::Case),
            "ADV" => Some(K::Adv),
            "DET" => Some(K::Det),
            _ => None,
        }
    }
}

/// `_units_from_body(body, refs, pfx)`. 읽을 수 없는 형태소가 있으면 None.
pub fn units_from_body(kiwi: &Kiwi, body: &str, refs: &[String], pfx: &str) -> Result<Option<Vec<(K, String)>>, String> {
    let blen = body.chars().count();
    let toks: Vec<(String, String, usize, usize)> = kiwi
        .tokenize(&format!("{body}{CONTEXT}"))?
        .into_iter()
        .map(|t| (t.form, t.tag, t.start, t.len))
        .collect();
    Ok(units_from_tokens(&toks, blen, refs, pfx))
}

/// 본문 밖으로 걸친 토큰 표기를 본문 안쪽 글자까지만 줄인다.
fn clip_to_body(form: &str, limit: usize) -> String {
    let n = form.chars().count();
    if n <= limit {
        return form.to_string();
    }
    form.chars().take(limit).collect()
}

/// kiwi 토큰(표기, 태그, 시작, 길이 — 코드 포인트)을 단위 열로 바꾼다(`units_from_body` 의 kiwi 없는 부분).
/// 본문(`blen` 글자) 밖에서 시작하는 토큰은 버린다. 본문 끝에서 시작해 뒤에 붙인 문맥(`{CONTEXT}`)까지
/// 걸친 토큰은 문맥 글자를 뺀 본문 부분만 쓴다. 걸친 토큰의 form 을 통째로 쓰면 `그 밖에 관한 규정` 같은
/// 문맥까지 단위가 되어 본문과 대응이 깨진다.
pub fn units_from_tokens(
    toks: &[(String, String, usize, usize)],
    blen: usize,
    refs: &[String],
    pfx: &str,
) -> Option<Vec<(K, String)>> {
    let raw: Vec<(String, String)> = toks
        .iter()
        .filter_map(|(form, tag, start, _len)| {
            if *start >= blen {
                return None;
            }
            let form = clip_to_body(form, blen - start);
            if form.is_empty() {
                return None;
            }
            let tag = tag.split('-').next().unwrap_or("").to_string();
            Some((form, tag))
        })
        .collect();
    let mut toks: Vec<(String, String)> = vec![];
    let n_raw = raw.len();
    let plen = pfx.chars().count();
    let mut k = 0;
    while k < n_raw {
        let (form, tag) = (&raw[k].0, &raw[k].1);
        if tag == "SL" && !refs.is_empty() && form.chars().count() > plen && form.starts_with(pfx) {
            let tail = &form[pfx.len()..];
            if tail.chars().all(|c| ('a'..='j').contains(&c)) {
                let ridx: usize = tail.chars().map(|c| ((c as u8 - b'a') + b'0') as char).collect::<String>().parse().unwrap_or(usize::MAX);
                if ridx < refs.len() {
                    toks.push((refs[ridx].clone(), "NNP".into()));
                    k += 1;
                    continue;
                }
            }
        }
        // `그 밖` 뒤가 정확히 `의`(JKG)·`에`(JKB)일 때만 접는다. `밖으로부터`·`밖에서` 같은 조사가 붙은
        // 형태를 `그 밖에` 로 바꾸면 본문에 없는 표기가 단위가 된다.
        if form == "그"
            && tag == "MM"
            && k + 2 < n_raw
            && raw[k + 1].0 == "밖"
            && ((raw[k + 2].1 == "JKG" && raw[k + 2].0 == "의") || (raw[k + 2].1 == "JKB" && raw[k + 2].0 == "에"))
        {
            toks.push(if raw[k + 2].1 == "JKG" { ("그 밖의".into(), "CJ".into()) } else { ("그 밖에".into(), "MAG".into()) });
            k += 3;
            continue;
        }
        let mut tag = tag.clone();
        if tag == "IC" && ["자", "것", "곳", "때"].contains(&form.as_str()) {
            tag = "NNB".into();
        }
        toks.push((form.clone(), tag));
        k += 1;
    }
    let mut out: Vec<(K, String)> = vec![];
    let n_toks = toks.len();
    for i in 0..n_toks {
        let (form, tag) = (&toks[i].0, toks[i].1.as_str());
        let prev = out.last().map(|x| x.0);
        if NOUN.contains(&tag) {
            if prev == Some(K::N) {
                out.last_mut().unwrap().1.push_str(form);
            } else {
                out.push((K::N, form.clone()));
            }
        } else if (form == "·" || form == "ㆍ") && prev == Some(K::N) && i + 1 < n_toks && NOUN.contains(&toks[i + 1].1.as_str()) {
            out.last_mut().unwrap().1.push_str(form);
        } else if tag == "JKG" {
            out.push((K::Gen, form.clone()));
        } else if tag == "JC" || tag == "CJ" || (tag == "MAG" && CONJ_WORDS.contains(&form.as_str())) || (tag == "SP" && form == ",") {
            out.push((K::Cj, form.clone()));
        } else if ["XSV", "XSA", "VCP"].contains(&tag) && prev == Some(K::N) {
            let l = out.last_mut().unwrap();
            l.0 = K::V;
            l.1.push_str(form);
        } else if tag == "VX" && prev == Some(K::Cv) {
            let l = out.last_mut().unwrap();
            l.0 = K::V;
            l.1.push_str(form);
        } else if VERB.contains(&tag) {
            if prev == Some(K::V) {
                out.last_mut().unwrap().1.push_str(form);
            } else {
                out.push((K::V, form.clone()));
            }
        } else if (tag == "ETM" || tag == "EC" || tag == "ETN") && prev == Some(K::V) {
            out.last_mut().unwrap().0 = match tag {
                "ETM" => K::Vetm,
                "EC" => K::Cv,
                _ => K::N,
            };
        } else if CASE.contains(&tag) {
            out.push((K::Case, form.clone()));
        } else if tag == "MAG" || tag == "MAJ" {
            out.push((K::Adv, form.clone()));
        } else if tag == "MM" {
            out.push((K::Det, form.clone()));
        } else if tag.len() >= 2 && ["SS", "SP", "SO", "SE", "SF", "SW"].contains(&&tag[..2]) {
            continue;
        } else {
            return None;
        }
    }
    if out.iter().any(|u| u.0 == K::V) {
        return None;
    }
    Some(out)
}

/// 자리표시자 표지. 본문에 없는 제어 문자를 고른다. 본문에 원래 있던 `\x01<숫자>\x01` 같은 표기를
/// `finish` 가 인용으로 바꿔 넣지 않게, 템플릿이 만든 자리표시자만 골라 되돌리기 위해서다.
pub fn marker_for(body: &str) -> Option<char> {
    ['\x01', '\x02', '\x03', '\x04', '\x05', '\x06', '\x07'].into_iter().find(|c| !body.contains(*c))
}

/// 자리표시자 한 개의 표기: `<marker><번호><marker>`
pub fn placeholder(marker: char, i: usize) -> String {
    format!("{marker}{i}{marker}")
}

/// 본문의 자리표시자 표지와 `n_refs` 개 자리표시자 문자열.
pub fn placeholders(body: &str, n_refs: usize) -> Result<(char, Vec<String>), String> {
    let marker = marker_for(body)
        .ok_or("본문에 자리표시자로 쓸 수 있는 제어 문자(U+0001–U+0007)가 모두 들어 있음")?;
    let phs = (0..n_refs).map(|i| placeholder(marker, i)).collect();
    Ok((marker, phs))
}

// ── CYK ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Sym {
    U(K),
    Np,
    Rc,
    G,
    C,
    Args,
    Arg,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Tag {
    Det,
    Rel,
    Gen,
    G,
    Conj,
    C,
    Rc,
    Arg,
    Args,
    Advcl,
    N,
    Rc0,
    Adv,
    A1,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Node {
    Leaf(String),
    Un(Tag, usize),
    Bin(Tag, usize, usize),
}

const BIN: &[(Sym, Sym, Sym, Tag)] = &[
    (Sym::U(K::Det), Sym::Np, Sym::Np, Tag::Det),
    (Sym::Rc, Sym::Np, Sym::Np, Tag::Rel),
    (Sym::G, Sym::Np, Sym::Np, Tag::Gen),
    (Sym::Np, Sym::U(K::Gen), Sym::G, Tag::G),
    (Sym::C, Sym::Np, Sym::Np, Tag::Conj),
    (Sym::Np, Sym::U(K::Cj), Sym::C, Tag::C),
    (Sym::Args, Sym::U(K::Vetm), Sym::Rc, Tag::Rc),
    (Sym::Np, Sym::U(K::Case), Sym::Arg, Tag::Arg),
    (Sym::Args, Sym::Arg, Sym::Args, Tag::Args),
    (Sym::Args, Sym::U(K::Cv), Sym::Arg, Tag::Advcl),
];

fn unary(s: Sym) -> &'static [(Sym, Tag)] {
    match s {
        Sym::U(K::N) => &[(Sym::Np, Tag::N)],
        Sym::U(K::Vetm) => &[(Sym::Rc, Tag::Rc0)],
        Sym::U(K::Adv) => &[(Sym::Arg, Tag::Adv)],
        Sym::Arg => &[(Sym::Args, Tag::A1)],
        _ => &[],
    }
}

/// 나무 저장소. 같은 모양의 나무는 같은 번호(해시 콘싱)라 `t not in lst` 가 번호 비교가 된다.
#[derive(Default)]
struct Arena {
    nodes: Vec<Node>,
    ids: HashMap<Node, usize>,
}

impl Arena {
    fn mk(&mut self, n: Node) -> usize {
        if let Some(&i) = self.ids.get(&n) {
            return i;
        }
        self.nodes.push(n.clone());
        self.ids.insert(n, self.nodes.len() - 1);
        self.nodes.len() - 1
    }
}

/// 넣은 차례를 지키는 칸: [(기호, 나무 번호 목록)]
type Cell = Vec<(Sym, Vec<usize>)>;

fn cell_get(c: &Cell, s: Sym) -> Option<&Vec<usize>> {
    c.iter().find(|(x, _)| *x == s).map(|(_, v)| v)
}

fn cell_entry(c: &mut Cell, s: Sym) -> &mut Vec<usize> {
    let p = match c.iter().position(|(x, _)| *x == s) {
        Some(p) => p,
        None => {
            c.push((s, vec![]));
            c.len() - 1
        }
    };
    &mut c[p].1
}

fn close(cell: &mut Cell, ar: &mut Arena) {
    let mut changed = true;
    while changed {
        changed = false;
        let syms: Vec<Sym> = cell.iter().map(|(s, _)| *s).collect();
        for sym in syms {
            for &(res, tag) in unary(sym) {
                let ts = cell_get(cell, sym).cloned().unwrap_or_default();
                for t in ts {
                    let nt = ar.mk(Node::Un(tag, t));
                    let lst = cell_entry(cell, res);
                    if !lst.contains(&nt) && lst.len() < MAX_READINGS {
                        lst.push(nt);
                        changed = true;
                    }
                }
            }
        }
    }
}

fn parse(us: &[(K, String)], ar: &mut Arena) -> (Vec<usize>, bool) {
    let n = us.len();
    if n == 0 {
        return (vec![], false);
    }
    // ch[i][span-1]
    let mut ch: Vec<Vec<Cell>> = vec![Vec::with_capacity(n); n];
    for (i, (k, s)) in us.iter().enumerate() {
        let leaf = ar.mk(Node::Leaf(s.clone()));
        let mut cell: Cell = vec![(Sym::U(*k), vec![leaf])];
        close(&mut cell, ar);
        ch[i].push(cell);
    }
    let mut truncated = false;
    for span in 2..=n {
        for i in 0..=(n - span) {
            let j = i + span;
            let mut cell: Cell = vec![];
            for m in (i + 1)..j {
                for &(a, b, res, tag) in BIN {
                    let (l, r) = (&ch[i][m - i - 1], &ch[m][j - m - 1]);
                    let (la, rb) = match (cell_get(l, a), cell_get(r, b)) {
                        (Some(x), Some(y)) => (x.clone(), y.clone()),
                        _ => continue,
                    };
                    for &x in &la {
                        for &y in &rb {
                            let t = ar.mk(Node::Bin(tag, x, y));
                            let lst = cell_entry(&mut cell, res);
                            // 이미 있는 나무는 버리지 않으므로 절단이 아니다. 상한 검사를 먼저 하던 때는
                            // 중복만 나와도 버린 읽기가 있는 것처럼 `truncated` 가 켜졌다.
                            if lst.contains(&t) {
                                continue;
                            }
                            if lst.len() >= MAX_READINGS {
                                truncated = true;
                                break;
                            }
                            lst.push(t);
                        }
                    }
                    // 파이썬은 a in L and b in R 이면 결과 칸을 setdefault 로 만든다(비어 있어도)
                    cell_entry(&mut cell, res);
                }
            }
            close(&mut cell, ar);
            ch[i].push(cell);
        }
    }
    (cell_get(&ch[0][n - 1], Sym::Np).cloned().unwrap_or_default(), truncated)
}

fn leaf_str(ar: &Arena, t: usize) -> String {
    match &ar.nodes[t] {
        Node::Leaf(s) => s.clone(),
        _ => panic!("leaf 가 아님"),
    }
}

fn to_ir(ar: &Arena, t: usize) -> Ir {
    match &ar.nodes[t] {
        Node::Leaf(s) => Ir::S(s.clone()),
        Node::Un(Tag::N, x) => Ir::D(vec![("head".into(), to_ir(ar, *x))]),
        Node::Bin(tag @ (Tag::Det | Tag::Rel | Tag::Gen), m, np) => {
            let base = to_ir(ar, *np);
            let mut d = match base {
                Ir::D(d) => d,
                _ => panic!("NP 가 dict 가 아님"),
            };
            let key = match tag {
                Tag::Det => "det",
                Tag::Rel => "rel",
                _ => "gen",
            };
            let val = if *tag == Tag::Gen {
                match &ar.nodes[*m] {
                    Node::Bin(Tag::G, np2, _) => to_ir(ar, *np2),
                    _ => panic!("G"),
                }
            } else {
                to_ir(ar, *m)
            };
            match d.iter_mut().find(|(k, _)| k == key) {
                Some((_, Ir::L(v))) => v.push(val),
                Some(_) => panic!("수식 칸이 목록이 아님"),
                None => d.push((key.into(), Ir::L(vec![val]))),
            }
            Ir::D(d)
        }
        Node::Bin(Tag::Conj, c, r) => {
            let (left, op) = match &ar.nodes[*c] {
                Node::Bin(Tag::C, np, cj) => (to_ir(ar, *np), leaf_str(ar, *cj)),
                _ => panic!("C"),
            };
            Ir::D(vec![("conj".into(), Ir::S(op)), ("items".into(), Ir::L(vec![left, to_ir(ar, *r)]))])
        }
        Node::Un(Tag::Rc0, x) => Ir::D(vec![("verb".into(), to_ir(ar, *x)), ("args".into(), Ir::L(vec![]))]),
        Node::Bin(Tag::Rc, a, v) => Ir::D(vec![("verb".into(), to_ir(ar, *v)), ("args".into(), to_ir(ar, *a))]),
        Node::Bin(Tag::Args, a, b) => {
            let mut l = match to_ir(ar, *a) {
                Ir::L(l) => l,
                _ => panic!("ARGS"),
            };
            l.push(to_ir(ar, *b));
            Ir::L(l)
        }
        Node::Un(Tag::A1, x) => Ir::L(vec![to_ir(ar, *x)]),
        Node::Bin(Tag::Arg, np, c) => Ir::D(vec![("np".into(), to_ir(ar, *np)), ("case".into(), Ir::S(leaf_str(ar, *c)))]),
        Node::Bin(Tag::Advcl, a, cv) => Ir::D(vec![("adv".into(), to_ir(ar, *cv)), ("args".into(), to_ir(ar, *a))]),
        Node::Un(Tag::Adv, x) => Ir::D(vec![("adv".into(), to_ir(ar, *x))]),
        Node::Bin(Tag::G | Tag::C, x, _) => to_ir(ar, *x),
        n => panic!("모르는 나무 {n:?}"),
    }
}

/// `flat`
pub fn flat(ir: &Ir) -> Ir {
    match ir {
        Ir::L(v) => Ir::L(v.iter().map(flat).collect()),
        Ir::S(_) => ir.clone(),
        Ir::D(m) => {
            // 재귀 결과는 소유한 값이므로 빌려서 다시 복제하지 않고 그대로 소비한다.
            let fields: Vec<(String, Ir)> = m.iter().map(|(k, v)| (k.clone(), flat(v))).collect();
            if !fields.iter().any(|(k, _)| k == "conj") {
                return Ir::D(fields);
            }
            let mut items: Vec<Ir> = vec![];
            let mut ops: Vec<String> = vec![];
            let mut extras: Vec<(String, Ir)> = vec![];
            let mut seen_conj = false;
            let mut seen_items = false;
            let mut outer_op: Option<String> = None;
            for (k, v) in fields {
                match k.as_str() {
                    "conj" if !seen_conj => {
                        seen_conj = true;
                        if let Ir::S(o) = v {
                            outer_op = Some(o);
                        }
                    }
                    "items" if !seen_items => {
                        seen_items = true;
                        if let Ir::L(xs) = v {
                            for x in xs {
                                let only = matches!(&x, Ir::D(xm) if x.has("conj") && xm.iter().all(|(k, _)| k == "conj" || k == "items"));
                                if only {
                                    let Ir::D(sub_fields) = x else { unreachable!() };
                                    let mut sub_seen_conj = false;
                                    let mut sub_seen_items = false;
                                    for (sk, sv) in sub_fields {
                                        match sk.as_str() {
                                            "items" if !sub_seen_items => {
                                                sub_seen_items = true;
                                                if let Ir::L(sub) = sv {
                                                    items.extend(sub);
                                                }
                                            }
                                            "conj" if !sub_seen_conj => {
                                                sub_seen_conj = true;
                                                if let Ir::S(o) = sv {
                                                    ops.push(o);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                } else {
                                    items.push(x);
                                }
                            }
                        }
                    }
                    "conj" | "items" => {}
                    _ => extras.push((k, v)),
                }
            }
            // 바깥 접속 표지는 안쪽 표지 뒤에 와야 마지막 표지로 남는다. 칸 차례와 무관하게
            // 따로 떼어 둔 바깥 표지를 여기서 마지막에 붙인다.
            if let Some(o) = outer_op {
                ops.push(o);
            }
            let real: Vec<&String> = ops.iter().filter(|o| o.as_str() != ",").collect();
            let op = real.last().map(|s| s.to_string()).unwrap_or_else(|| ",".into());
            // 접속 dict 에 붙은 수식 칸(gen·det·rel)은 버리지 않고 그대로 옮긴다. 버리면
            // `위원장의 (승인 및 지명)` 이 `승인 및 지명` 이 되어, 수식어 없는 다른 명사구로 변질되고
            // 그 읽기와 구분되지 않는다.
            let mut out: Vec<(String, Ir)> = vec![("conj".into(), Ir::S(op)), ("items".into(), Ir::L(items))];
            out.extend(extras);
            Ir::D(out)
        }
    }
}

/// `heads`
pub fn heads(ir: &Ir) -> Vec<String> {
    if let Ir::D(_) = ir {
        if ir.has("conj") {
            if let Some(Ir::L(xs)) = ir.get("items") {
                return xs.iter().flat_map(heads).collect();
            }
            return vec![];
        }
        if let Some(h) = ir.get("head") {
            return vec![match h {
                Ir::S(s) => s.clone(),
                other => np_key(other), // 나오지 않음: head 는 늘 문자열
            }];
        }
    }
    vec![]
}

/// `_analyze_body` 의 결과(템플릿). why 는 ok=false 일 때만.
#[derive(Clone, Debug, PartialEq)]
pub struct Res {
    pub ok: bool,
    pub why: Option<&'static str>,
    pub readings: Vec<Ir>,
    pub heads: Vec<Vec<String>>,
    pub truncated: bool,
}

impl Res {
    /// 파이썬 dict 꼴(열쇠 차례까지)
    pub fn to_json(&self) -> serde_json::Value {
        let mut m = serde_json::Map::new();
        m.insert("ok".into(), self.ok.into());
        if let Some(w) = self.why {
            m.insert("why".into(), w.into());
        }
        m.insert("readings".into(), serde_json::Value::Array(self.readings.iter().map(|x| x.to_json()).collect()));
        m.insert("heads".into(), serde_json::json!(self.heads));
        m.insert("truncated".into(), self.truncated.into());
        serde_json::Value::Object(m)
    }

    pub fn from_json(v: &serde_json::Value) -> Option<Res> {
        let ok = v.get("ok")?.as_bool()?;
        let why = match v.get("why") {
            None | Some(serde_json::Value::Null) => None,
            Some(x) => match x.as_str()? {
                "morph" => Some("morph"),
                "grammar" => Some("grammar"),
                _ => return None,
            },
        };
        let readings_a = v.get("readings")?.as_array()?;
        let mut readings = Vec::with_capacity(readings_a.len());
        for x in readings_a {
            readings.push(Ir::from_json(x)?);
        }
        let heads_a = v.get("heads")?.as_array()?;
        let mut heads_out = Vec::with_capacity(heads_a.len());
        for h in heads_a {
            let ha = h.as_array()?;
            let mut row = Vec::with_capacity(ha.len());
            for s in ha {
                let hs = s.as_str()?;
                if hs.is_empty() {
                    return None;
                }
                row.push(hs.to_string());
            }
            heads_out.push(row);
        }
        let truncated = v.get("truncated")?.as_bool()?;
        if ok {
            if why.is_some() || readings.is_empty() || heads_out.len() != readings.len() {
                return None;
            }
            for (r, h) in readings.iter().zip(&heads_out) {
                let expected = heads(r);
                if expected.is_empty() || *h != expected {
                    return None;
                }
            }
        } else if why.is_none() || !readings.is_empty() || !heads_out.is_empty() || truncated {
            return None;
        }
        // `gram_only` 는 상한(`MAX_READINGS`)까지만 읽기를 남기고, 같은 읽기를 두 번 넣지 않는다.
        // 그런 값이 캐시에 있으면 이 판이 만든 결과가 아니므로 쓰지 않는다.
        if readings.len() > MAX_READINGS {
            return None;
        }
        for (i, a) in readings.iter().enumerate() {
            if readings[i + 1..].iter().any(|b| b == a) {
                return None;
            }
        }
        Some(Res { ok, why, readings, heads: heads_out, truncated })
    }
}

/// 문법 층: 단위 열 → 읽기. 단위 열이 같으면 결과가 같다.
pub fn gram_only(us: &[(K, String)]) -> Res {
    let mut ar = Arena::default();
    let (trees, trunc) = parse(us, &mut ar);
    if trees.is_empty() {
        return Res { ok: false, why: Some("grammar"), readings: vec![], heads: vec![], truncated: false };
    }
    let mut irs: Vec<Ir> = vec![];
    for t in trees {
        let x = flat(&to_ir(&ar, t));
        if !irs.contains(&x) {
            irs.push(x);
        }
    }
    let hs = irs.iter().map(heads).collect();
    Res { ok: true, why: None, readings: irs, heads: hs, truncated: trunc }
}

// ── 캐시 대조 ──────────────────────────────────────────────────
// 공유 SQLite 캐시는 다른 판·다른 도구가 쓰거나 손상될 수 있다. 열쇠가 같은 것만 보고 값을 그대로
// 받아들이면 본문·단위와 무관한 명사구가 조용히 결과가 된다(#755).

/// IR 안의 모든 문자열(잎·값)을 모은다.
fn collect_strings<'a>(x: &'a Ir, out: &mut Vec<&'a str>) {
    match x {
        Ir::S(s) => out.push(s),
        Ir::L(v) => v.iter().for_each(|y| collect_strings(y, out)),
        Ir::D(m) => m.iter().for_each(|(_, v)| collect_strings(v, out)),
    }
}

/// 문법 층 캐시 값을 단위 열과 대조한다. 읽기의 문자열은 모두 단위 표기 중 하나이고,
/// GEN 표지와 쉼표를 뺀 단위 표기는 모두 읽기에 나타나야 한다(한 나무가 모든 단위를 덮는다).
/// GEN 표지는 IR 에 남지 않고(수식 대상만 남는다). CJ 표지는 `flat` 이 겹친 접속을 펴면서
/// 마지막 표지만 남기므로, 쉼표가 아닌 마지막 CJ 표지(쉼표뿐이면 쉼표)만 요구한다.
/// 쉼표까지 요구하면 `가, 나 및 다`의 정상 결과가 매번 무효가 되고, CJ 를 전부 빼면
/// 접속 표지가 빠진 캐시 읽기도 통과한다.
pub fn readings_match_units(units: &[(K, String)], readings: &[Ir]) -> bool {
    let unit_texts: Vec<&str> = units.iter().map(|(_, s)| s.as_str()).collect();
    let mut required: Vec<&str> = units
        .iter()
        .filter(|(k, _)| !matches!(k, K::Gen | K::Cj))
        .map(|(_, s)| s.as_str())
        .collect();
    let cj: Vec<&str> = units.iter().filter(|(k, _)| matches!(k, K::Cj)).map(|(_, s)| s.as_str()).collect();
    if let Some(last) = cj.iter().rev().find(|s| **s != ",").or_else(|| cj.last()) {
        required.push(last);
    }
    for r in readings {
        let mut ss: Vec<&str> = Vec::new();
        collect_strings(r, &mut ss);
        if !ss.iter().all(|s| unit_texts.iter().any(|u| u == s)) {
            return false;
        }
        if !required.iter().all(|u| ss.iter().any(|s| s == u)) {
            return false;
        }
    }
    true
}

/// 형태소 층 캐시 값을 본문·자리표시자 개수와 대조한다.
/// 단위를 차례대로 이어 붙인 글자열(자리표시자는 뺐)이 본문의 글자열(자리표시자는 뺐)과 같아야 한다.
/// 공백과 kiwi 가 버리는 기호(글자·숫자가 아닌 문자)는 빼고 본다.
pub fn units_match_body(units: &[(K, String)], body: &str, n_refs: usize, pfx: &str) -> bool {
    let Some(marker) = marker_for(body) else { return false };
    let keep = |c: char| !is_space(c) && (c.is_alphanumeric() || c == '·' || c == 'ㆍ');
    let cs: Vec<char> = body.chars().collect();
    let pfx_cs: Vec<char> = pfx.chars().collect();
    let mut want = String::with_capacity(body.len());
    let mut i = 0;
    while i < cs.len() {
        // 템플릿 자리표시자(`<pfx><a..j…>`)는 임의 글자열이라 건너뛴다.
        if !pfx_cs.is_empty() && cs[i..].starts_with(&pfx_cs) {
            let mut j = i + pfx_cs.len();
            while j < cs.len() && ('a'..='j').contains(&cs[j]) {
                j += 1;
            }
            if j > i + pfx_cs.len() {
                // `Qrefa`→0, `Qrefb`→1, `Qrefab`→10 처럼 tag_of 가 숫자를 a..j 로 적는다
                let idx: usize = cs[i + pfx_cs.len()..j]
                    .iter()
                    .fold(0usize, |acc, c| acc.saturating_mul(10).saturating_add((*c as u8 - b'a') as usize));
                if idx >= n_refs {
                    return false;
                }
                i = j;
                continue;
            }
        }
        if keep(cs[i]) {
            want.push(cs[i]);
        }
        i += 1;
    }
    let mut got = String::new();
    for (_, s) in units {
        // 자리표시자는 앞 명사와 합쳐질 수 있다(`승인` + 인용 → `승인각 호`). 표기 부분만 빼고 본다.
        got.extend(strip_placeholder_text(marker, s).chars().filter(|c| keep(*c)));
    }
    want == got
}

/// 템플릿이 만든 자리표시자 표기(`<marker><숫자들><marker>`)를 뺀 나머지.
fn strip_placeholder_text(marker: char, s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == marker {
            let mut j = i + 1;
            while j < cs.len() && is_decimal(cs[j]) {
                j += 1;
            }
            if j > i + 1 && j < cs.len() && cs[j] == marker {
                i = j + 1;
                continue;
            }
        }
        out.push(cs[i]);
        i += 1;
    }
    out
}

/// `_analyze_body(body, n_refs, pfx)` (캐시 없이)
pub fn analyze_body(kiwi: &Kiwi, body: &str, n_refs: usize, pfx: &str) -> Result<Res, String> {
    let (_marker, phs) = placeholders(body, n_refs)?;
    let us = units_from_body(kiwi, body, &phs, pfx)?;
    let us = match us {
        None => return Ok(Res { ok: false, why: Some("morph"), readings: vec![], heads: vec![], truncated: false }),
        Some(u) => u,
    };
    Ok(gram_only(&us))
}

/// `_sub_refs`: 문자열 안의 `<marker>(\d+)<marker>` 만 refs[i] 로 바꾼다.
/// 템플릿이 만든 자리표시자만 대상이다(본문에 원래 있던 같은 모양의 표기는 그대로 둔다).
fn sub_str(s: &str, refs: &[String], marker: char) -> String {
    if !s.contains(marker) {
        return s.to_string();
    }
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == marker {
            let mut j = i + 1;
            while j < cs.len() && is_decimal(cs[j]) {
                j += 1;
            }
            if j > i + 1 && j < cs.len() && cs[j] == marker {
                let digits: String = cs[i + 1..j].iter().map(|&c| char::from_digit(decimal_value(c).unwrap(), 10).unwrap()).collect();
                if let Ok(k) = digits.parse::<usize>() {
                    if k < refs.len() {
                        out.push_str(&refs[k]);
                        i = j + 1;
                        continue;
                    }
                }
            }
        }
        out.push(cs[i]);
        i += 1;
    }
    out
}

fn sub_ir(x: &Ir, refs: &[String], marker: char) -> Ir {
    match x {
        Ir::S(s) => Ir::S(sub_str(s, refs, marker)),
        Ir::L(v) => Ir::L(v.iter().map(|y| sub_ir(y, refs, marker)).collect()),
        Ir::D(m) => Ir::D(m.iter().map(|(k, v)| (k.clone(), sub_ir(v, refs, marker))).collect()),
    }
}

/// 템플릿 열쇠: (body, n_refs) 또는 pfx 가 Qref 가 아니면 (body, n_refs, pfx)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TKey {
    pub body: String,
    pub n_refs: usize,
    pub pfx: String,
}

impl TKey {
    pub fn to_json(&self) -> serde_json::Value {
        if self.pfx == "Qref" {
            serde_json::json!([self.body, self.n_refs])
        } else {
            serde_json::json!([self.body, self.n_refs, self.pfx])
        }
    }
}

/// `analyze(text)` 를 템플릿 결과에서: refs 를 되돌려 넣는다. `marker` 는 템플릿을 만들 때 쓴 자리표시자 표지다.
pub fn finish(tres: &Res, refs: &[String], marker: char) -> Res {
    if refs.is_empty() || !tres.ok {
        return tres.clone();
    }
    Res {
        ok: true,
        why: None,
        readings: tres.readings.iter().map(|x| sub_ir(x, refs, marker)).collect(),
        heads: tres.heads.iter().map(|h| h.iter().map(|s| sub_str(s, refs, marker)).collect()).collect(),
        truncated: tres.truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(pairs: Vec<(&str, Ir)>) -> Ir {
        Ir::D(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn tok(form: &str, tag: &str, start: usize, len: usize) -> (String, String, usize, usize) {
        (form.to_string(), tag.to_string(), start, len)
    }

    #[test]
    fn flat_keeps_modifier_cells_on_conj() {
        let conj = d(vec![
            ("conj", Ir::S("및".into())),
            (
                "items",
                Ir::L(vec![
                    d(vec![("head", Ir::S("승인".into()))]),
                    d(vec![("head", Ir::S("지명".into()))]),
                ]),
            ),
            ("gen", Ir::L(vec![d(vec![("head", Ir::S("위원장".into()))])])),
        ]);
        let f = flat(&conj);
        assert!(f.has("gen"), "flat 이 접속 dict 의 gen 칸을 버렸습니다: {}", np_key(&f));
        assert_eq!(np_key(&f), "{conj=및,gen=[{head=위원장}],items={head=승인},{head=지명}}");
        assert_eq!(heads(&f), vec!["승인".to_string(), "지명".to_string()]);

        let det = d(vec![
            ("conj", Ir::S("및".into())),
            ("items", Ir::L(vec![d(vec![("head", Ir::S("승인".into()))]), d(vec![("head", Ir::S("지명".into()))])])),
            ("det", Ir::L(vec![Ir::S("그".into())])),
        ]);
        assert_eq!(np_key(&flat(&det)), "{conj=및,det=[그],items={head=승인},{head=지명}}");
    }

    #[test]
    fn gram_only_keeps_modifier_readings() {
        let us = vec![
            (K::N, "위원장".to_string()),
            (K::Gen, "의".to_string()),
            (K::N, "승인".to_string()),
            (K::Cj, "및".to_string()),
            (K::N, "지명".to_string()),
        ];
        let res = gram_only(&us);
        assert!(res.ok);
        let keys: Vec<String> = res.readings.iter().map(np_key).collect();
        assert!(
            res.readings.iter().any(|r| r.has("gen")),
            "수식이 붙은 접속 읽기가 사라졌습니다: {keys:?}"
        );
        assert!(
            res.readings.iter().all(|r| np_key(r).contains("위원장")),
            "어느 읽기에서도 위원장이 사라졌습니다: {keys:?}"
        );
        assert!(!res.truncated);

        let us2 = vec![
            (K::Det, "그".to_string()),
            (K::N, "승인".to_string()),
            (K::Cj, "및".to_string()),
            (K::N, "지명".to_string()),
        ];
        let res2 = gram_only(&us2);
        let keys2: Vec<String> = res2.readings.iter().map(np_key).collect();
        assert!(res2.readings.iter().any(|r| r.has("det")), "수식이 붙은 접속 읽기가 사라졌습니다: {keys2:?}");
    }

    #[test]
    fn cyk_duplicate_is_not_truncation() {
        // 칸이 가득 차기 전에 중복만 생기는 경우 truncated 가 켜지면 안 된다.
        let us = vec![
            (K::N, "가".to_string()),
            (K::Cj, "및".to_string()),
            (K::N, "나".to_string()),
        ];
        let res = gram_only(&us);
        assert!(!res.truncated, "버린 읽기가 없는데 truncated 가 켜졌습니다");
    }

    #[test]
    fn units_clip_tokens_crossing_body_boundary() {
        // 본문 "승인" 뒤에 붙인 문맥(`에 관한 규정`)까지 걸친 토큰은 본문 부분만 쓴다.
        let toks = vec![tok("승인에 관한", "NNG", 0, 6)];
        assert_eq!(units_from_tokens(&toks, 2, &[], "Qref"), Some(vec![(K::N, "승인".to_string())]));

        // 본문 밖에서 시작하는 토큰은 버린다.
        let toks2 = vec![tok("승인", "NNG", 0, 2), tok("관한", "ETM", 3, 2)];
        assert_eq!(units_from_tokens(&toks2, 2, &[], "Qref"), Some(vec![(K::N, "승인".to_string())]));
    }

    #[test]
    fn geu_bakk_folds_only_with_exact_josa() {
        let toks = vec![tok("그", "MM", 0, 1), tok("밖", "NNG", 2, 1), tok("에", "JKB", 3, 1)];
        assert_eq!(units_from_tokens(&toks, 4, &[], "Qref"), Some(vec![(K::Adv, "그 밖에".to_string())]));

        let toks2 = vec![tok("그", "MM", 0, 1), tok("밖", "NNG", 2, 1), tok("의", "JKG", 3, 1)];
        assert_eq!(units_from_tokens(&toks2, 4, &[], "Qref"), Some(vec![(K::Cj, "그 밖의".to_string())]));

        // `그 밖으로부터` 는 `그 밖에` 로 접지 않는다.
        let toks3 = vec![tok("그", "MM", 0, 1), tok("밖", "NNG", 2, 1), tok("으로부터", "JKB", 3, 4)];
        let us = units_from_tokens(&toks3, 7, &[], "Qref").unwrap();
        assert!(
            us.iter().all(|(_, s)| s != "그 밖에"),
            "`밖으로부터` 를 `그 밖에` 로 접었습니다: {us:?}"
        );
    }

    #[test]
    fn literal_placeholder_in_text_is_not_substituted() {
        let (body, refs, _pfx) = template_of("원문\u{1}0\u{1}표기 각 호");
        assert_eq!(refs, vec!["각 호".to_string()]);
        let marker = marker_for(&body).expect("자리표시자 표지");
        assert_ne!(marker, '\u{1}', "본문에 있던 제어 문자를 자리표시자로 고르면 안 됩니다");

        // 자리표시자 표지가 다르면 본문에 원래 있던 표기는 그대로 둔다.
        assert_eq!(sub_str("원문\u{1}0\u{1}표기", &["각 호".to_string()], marker), "원문\u{1}0\u{1}표기");
        // 템플릿이 만든 자리표시자는 되돌린다.
        let ph = placeholder(marker, 0);
        let tmpl = format!("원문\u{1}0\u{1}표기 {ph}");
        assert_eq!(sub_str(&tmpl, &["각 호".to_string()], marker), "원문\u{1}0\u{1}표기 각 호");

        let tres = Res {
            ok: true,
            why: None,
            readings: vec![Ir::S(tmpl.clone())],
            heads: vec![vec![tmpl.clone()]],
            truncated: false,
        };
        let out = finish(&tres, &["각 호".to_string()], marker);
        assert_eq!(out.readings[0], Ir::S("원문\u{1}0\u{1}표기 각 호".to_string()));
    }

    #[test]
    fn units_cache_value_must_match_body() {
        let units = vec![
            (K::N, "국세청장".to_string()),
            (K::Gen, "의".to_string()),
            (K::N, "승인".to_string()),
        ];
        assert!(units_match_body(&units, "국세청장의 승인", 0, "Qref"));
        assert!(!units_match_body(&vec![(K::N, "위원장".to_string())], "국세청장의 승인", 0, "Qref"));
        // 순서가 뒤바뀐 값도 받아들이지 않는다.
        assert!(!units_match_body(
            &vec![(K::N, "승인".to_string()), (K::Gen, "의".to_string()), (K::N, "국세청장".to_string())],
            "국세청장의 승인",
            0,
            "Qref"
        ));

        // 자리표시자는 본문 쪽에서도 단위 쪽에서도 임의 글자열이다.
        let body = "국세청장의 Qrefa 승인";
        let marker = marker_for(body).unwrap();
        let ph = placeholder(marker, 0);
        let units2 = vec![
            (K::N, "국세청장".to_string()),
            (K::Gen, "의".to_string()),
            (K::N, ph.clone()),
            (K::N, "승인".to_string()),
        ];
        assert!(units_match_body(&units2, body, 1, "Qref"));
        // 자리표시자가 앞 명사와 합쳐진 단위(`승인` + 인용)도 받아들인다.
        let merged = vec![(K::N, format!("승인{ph}"))];
        assert!(units_match_body(&merged, "승인 Qrefa", 1, "Qref"));
        // n_refs 보다 큰 자리표시자를 가리키는 본문은 받아들이지 않는다.
        assert!(!units_match_body(&units2, body, 0, "Qref"));
    }

    #[test]
    fn gram_cache_value_must_match_units() {
        let units = vec![
            (K::N, "위원장".to_string()),
            (K::Gen, "의".to_string()),
            (K::N, "승인".to_string()),
        ];
        let good = vec![d(vec![
            ("head", Ir::S("승인".into())),
            ("gen", Ir::L(vec![d(vec![("head", Ir::S("위원장".into()))])])),
        ])];
        assert!(readings_match_units(&units, &good));
        // 다른 단어(단위에 없는 표기)가 결과에 들어 있으면 무효
        assert!(!readings_match_units(&units, &vec![d(vec![("head", Ir::S("지명".into()))])]));
        // 단위 표기가 결과에서 빠져도 무효 (GEN 은 남지 않으므로 제외)
        assert!(!readings_match_units(&units, &vec![d(vec![("head", Ir::S("위원장".into()))])]));

        // 접속 표지가 빠진 읽기는 무효다. 쉼표는 `flat` 이 버리므로 요구하지 않는다.
        let conj_units = vec![
            (K::N, "가".to_string()),
            (K::Cj, ",".to_string()),
            (K::N, "나".to_string()),
            (K::Cj, "및".to_string()),
            (K::N, "다".to_string()),
        ];
        let with_op = vec![d(vec![
            ("conj", Ir::S("및".into())),
            (
                "items",
                Ir::L(vec![
                    d(vec![("head", Ir::S("가".into()))]),
                    d(vec![("head", Ir::S("나".into()))]),
                    d(vec![("head", Ir::S("다".into()))]),
                ]),
            ),
        ])];
        assert!(readings_match_units(&conj_units, &with_op), "쉼표 없는 정상 읽기를 거부합니다");
        let without_op = vec![d(vec![(
            "items",
            Ir::L(vec![
                d(vec![("head", Ir::S("가".into()))]),
                d(vec![("head", Ir::S("나".into()))]),
                d(vec![("head", Ir::S("다".into()))]),
            ]),
        )])];
        assert!(!readings_match_units(&conj_units, &without_op), "접속 표지가 빠진 읽기를 받아들입니다");

        // 쉼표뿐인 접속은 쉼표가 표지로 남으므로 요구한다.
        let comma_units = vec![(K::N, "가".to_string()), (K::Cj, ",".to_string()), (K::N, "나".to_string())];
        let comma_without_op = vec![d(vec![(
            "items",
            Ir::L(vec![d(vec![("head", Ir::S("가".into()))]), d(vec![("head", Ir::S("나".into()))])]),
        )])];
        assert!(!readings_match_units(&comma_units, &comma_without_op), "쉼표 표지가 빠진 읽기를 받아들입니다");
    }

    #[test]
    fn gram_cache_accepts_its_own_results() {
        // 정상 결과를 캐시 대조가 거부하면 캐시가 늘 빗나간다(정확성은 지키지만 느려진다).
        let cases: Vec<Vec<(K, String)>> = vec![
            vec![(K::N, "국세청장".into()), (K::Gen, "의".into()), (K::N, "승인".into())],
            vec![
                (K::N, "위원장".into()),
                (K::Gen, "의".into()),
                (K::N, "승인".into()),
                (K::Cj, "및".into()),
                (K::N, "지명".into()),
            ],
            vec![
                (K::N, "가".into()),
                (K::Cj, ",".into()),
                (K::N, "나".into()),
                (K::Cj, "및".into()),
                (K::N, "다".into()),
            ],
            vec![(K::Det, "그".into()), (K::N, "승인".into()), (K::Cj, "및".into()), (K::N, "지명".into())],
            vec![(K::N, "가".into()), (K::Cj, ",".into()), (K::N, "나".into())],
            vec![
                (K::N, "건축허가".into()),
                (K::Case, "를".into()),
                (K::Vetm, "받은".into()),
                (K::N, "규정".into()),
            ],
        ];
        for units in cases {
            let res = gram_only(&units);
            assert!(res.ok, "{units:?} 가 파싱되지 않았습니다");
            assert!(
                readings_match_units(&units, &res.readings),
                "정상 결과를 캐시 대조가 거부합니다: units={units:?}, readings={:?}",
                res.readings.iter().map(np_key).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn cache_result_rejects_over_cap_and_duplicates() {
        let mut readings = Vec::new();
        for i in 0..(MAX_READINGS + 1) {
            let t: Vec<&str> = std::iter::repeat("승인").take(i).collect();
            readings.push(serde_json::json!({"head": "승인", "t": t}));
        }
        let heads = vec![vec!["승인"]; readings.len()];
        let v = serde_json::json!({"ok": true, "readings": readings, "heads": heads, "truncated": false});
        assert!(Res::from_json(&v).is_none(), "상한을 넘는 readings 캐시는 거부되어야 함");

        let dup = serde_json::json!({
            "ok": true,
            "readings": [{"head": "승인"}, {"head": "승인"}],
            "heads": [["승인"], ["승인"]],
            "truncated": false
        });
        assert!(Res::from_json(&dup).is_none(), "중복 readings 캐시는 거부되어야 함");
    }
}

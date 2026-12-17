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
    let raw: Vec<(String, String)> = kiwi
        .tokenize(&format!("{body}{CONTEXT}"))?
        .into_iter()
        .filter(|t| t.start < blen)
        .map(|t| {
            let tag = t.tag.split('-').next().unwrap_or("").to_string();
            (t.form, tag)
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
        if form == "그" && tag == "MM" && k + 2 < n_raw && raw[k + 1].0 == "밖" && (raw[k + 2].1 == "JKG" || raw[k + 2].1 == "JKB") {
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
            return Ok(None);
        }
    }
    if out.iter().any(|u| u.0 == K::V) {
        return Ok(None);
    }
    Ok(Some(out))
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
                            if cell_entry(&mut cell, res).len() >= MAX_READINGS {
                                truncated = true;
                                break;
                            }
                            let t = ar.mk(Node::Bin(tag, x, y));
                            let lst = cell_entry(&mut cell, res);
                            if !lst.contains(&t) {
                                lst.push(t);
                            }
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
            let d: Vec<(String, Ir)> = m.iter().map(|(k, v)| (k.clone(), flat(v))).collect();
            let dd = Ir::D(d);
            if !dd.has("conj") {
                return dd;
            }
            let mut items: Vec<Ir> = vec![];
            let mut ops: Vec<String> = vec![];
            if let Some(Ir::L(xs)) = dd.get("items") {
                for x in xs {
                    let only = matches!(x, Ir::D(xm) if x.has("conj") && xm.iter().all(|(k, _)| k == "conj" || k == "items"));
                    if only {
                        if let Some(Ir::L(sub)) = x.get("items") {
                            items.extend(sub.iter().cloned());
                        }
                        if let Some(Ir::S(o)) = x.get("conj") {
                            ops.push(o.clone());
                        }
                    } else {
                        items.push(x.clone());
                    }
                }
            }
            if let Some(Ir::S(o)) = dd.get("conj") {
                ops.push(o.clone());
            }
            let real: Vec<&String> = ops.iter().filter(|o| o.as_str() != ",").collect();
            let op = real.last().map(|s| s.to_string()).unwrap_or_else(|| ",".into());
            Ir::D(vec![("conj".into(), Ir::S(op)), ("items".into(), Ir::L(items))])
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

/// `_analyze_body(body, n_refs, pfx)` (캐시 없이)
pub fn analyze_body(kiwi: &Kiwi, body: &str, n_refs: usize, pfx: &str) -> Result<Res, String> {
    let phs: Vec<String> = (0..n_refs).map(|i| format!("\x01{i}\x01")).collect();
    let us = units_from_body(kiwi, body, &phs, pfx)?;
    let us = match us {
        None => return Ok(Res { ok: false, why: Some("morph"), readings: vec![], heads: vec![], truncated: false }),
        Some(u) => u,
    };
    Ok(gram_only(&us))
}

/// `_sub_refs`: 문자열 안의 \x01(\d+)\x01 을 refs[i] 로
fn sub_str(s: &str, refs: &[String]) -> String {
    if !s.contains('\x01') {
        return s.to_string();
    }
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == '\x01' {
            let mut j = i + 1;
            while j < cs.len() && is_decimal(cs[j]) {
                j += 1;
            }
            if j > i + 1 && j < cs.len() && cs[j] == '\x01' {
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

fn sub_ir(x: &Ir, refs: &[String]) -> Ir {
    match x {
        Ir::S(s) => Ir::S(sub_str(s, refs)),
        Ir::L(v) => Ir::L(v.iter().map(|y| sub_ir(y, refs)).collect()),
        Ir::D(m) => Ir::D(m.iter().map(|(k, v)| (k.clone(), sub_ir(v, refs))).collect()),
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

/// `analyze(text)` 를 템플릿 결과에서: refs 를 되돌려 넣는다
pub fn finish(tres: &Res, refs: &[String]) -> Res {
    if refs.is_empty() || !tres.ok {
        return tres.clone();
    }
    Res {
        ok: true,
        why: None,
        readings: tres.readings.iter().map(|x| sub_ir(x, refs)).collect(),
        heads: tres.heads.iter().map(|h| h.iter().map(|s| sub_str(s, refs)).collect()).collect(),
        truncated: tres.truncated,
    }
}

//! `ksem/kcap.py`: 법률이 한도를 정해 위임한 값과 시행령 값의 짝짓기 (`scan`), caps.jsonl 과 KLawC/Caps.lean (`run`, `emit`).

use crate::frac::Frac;
use crate::json::J;
use crate::karith::{krw, NUMK};
use crate::laws::{units, Law};
use crate::pyre::{back, char_idx, int_sat, nchars, rm_ws, sl, strip, ws1, Re};
use crate::re;
use std::collections::HashMap;

pub const RATE: &str = r"\d[\d,]*\s*[천만]?\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*(?:퍼센트|%|％)";
fn val() -> String {
    format!("(?:{}|{}원)", RATE, NUMK)
}
const IN: &str = r"\s*(?:에서|안에서|내에서)";
/// (문구, 상한인가, 엄격한가)
fn phrases() -> Vec<(String, bool, bool)> {
    vec![
        (format!(r"미만의\s*범위{}", IN), true, true),
        (format!(r"이상의\s*범위{}", IN), false, false),
        (r"이상으로서".to_string(), false, false),
        (format!(r"[을를]?\s*초과하는\s*범위{}", IN), false, true),
        (format!(r"이하의\s*범위{}", IN), true, false),
        (r"이내(?:의\s*범위)?\s*에서".to_string(), true, false),
        (format!(r"[을를]\s*(?:넘지|초과하지)\s*(?:아니하는|않는)\s*범위{}", IN), true, false),
        (format!(r"의\s*범위{}", IN), true, false),
    ]
}
fn phrase_res() -> &'static Vec<(Re, bool, bool)> {
    static R: std::sync::OnceLock<Vec<(Re, bool, bool)>> = std::sync::OnceLock::new();
    R.get_or_init(|| phrases().into_iter().map(|(p, u, s)| (Re::new(&p), u, s)).collect())
}
fn phrase_alt() -> String {
    phrases().into_iter().map(|x| x.0).collect::<Vec<_>>().join("|")
}
const DELEG: &str = r"대통령령(?:으로|이)\s*정하는";
re!(quote, format!(r#"["“]\s*{}\s*([^"”]+?)\s*["”]"#, DELEG));
re!(tail_rx, r#"\s*(?:이란|란|은|는)\s*([^"“]*?)\s*(?:[을를]\s*말(?:한다|하며|하고)|(?:으로|로)\s*한다)"#);
re!(lawref, r"(?<![가-힣」])법\s*(제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호)?)");
re!(same_rx, r"같은\s*(조|항|호)(?:\s*제(\d+)항)?(?:\s*제(\d+)호)?");
re!(other_rx, r"「|(?<![가-힣])영\s*제\d+조");
re!(loc_rx, r"제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?(?:\s*제(\d+)호)?");
re!(v_rate, r"(\d[\d,]*\s*[천만]?)\s*분\s*의\s*(\d+(?:\.\d+)?)");
re!(v_pct, r"(\d+(?:\.\d+)?)\s*(?:퍼센트|%|％)");
re!(v_won, format!("({})원", NUMK));
re!(lo_rx, format!(r"({})\s*(이상|초과)\s*$", val()));
re!(rate_of, format!(r"(.+?)의\s*({})(?:\s*(?:에\s*(?:해당|상당)하는|인)\s*[가-힣]+(?:\s*수)?)?", RATE));
re!(each_rx, r"다음\s*각\s*호의\s*구분에\s*따른\s*[가-힣 ]+");
re!(lead_rx, r"^(?:연|각각)\s*");
re!(tag_rx, r"<[^>]*>");

pub type Kind = &'static str; // "rate" | "won"

/// kcap.value
pub fn value(s: &str) -> Option<(Kind, Frac)> {
    let s = strip(s);
    if let Some(m) = v_rate().fullmatch(s) {
        let d = krw(m.gs(1)).ok()?;
        if num_traits::Zero::is_zero(&d) {
            return None;
        }
        return Some(("rate", Frac::parse(m.gs(2))?.div(&Frac::int(d))));
    }
    if let Some(m) = v_pct().fullmatch(s) {
        return Some(("rate", Frac::parse(m.gs(1))?.div(&Frac::from_i64(100))));
    }
    if let Some(m) = v_won().fullmatch(s) {
        return krw(m.gs(1)).ok().map(|v| ("won", Frac::int(v)));
    }
    None
}

pub type Bound = (bool, bool, Frac);
pub type Cap = (Kind, Vec<Bound>, String, String);

fn caps_rx(what: &str) -> Re {
    let w: Vec<String> = rm_ws(what).chars().map(|c| fancy_regex::escape(&c.to_string()).into_owned()).collect();
    let w = w.join(r"\s*");
    Re::new(&format!(
        r"({})\s*({})[^.]{{0,40}}?{}\s*{}(?=[을를이가은는의과와로에도및\s,.)」]|$)",
        val(),
        phrase_alt(),
        DELEG,
        w
    ))
}

/// W 마다 한 번만 정규식을 만든다. 스레드들이 함께 쓴다(파이썬은 부를 때마다 패턴을 다시 만든다; 결과는 같다)
#[derive(Default)]
pub struct CapsCache;

fn caps_rx_cached(what: &str) -> std::sync::Arc<Re> {
    static M: std::sync::OnceLock<std::sync::Mutex<HashMap<String, std::sync::Arc<Re>>>> = std::sync::OnceLock::new();
    let m = M.get_or_init(Default::default);
    if let Some(r) = m.lock().unwrap().get(what) {
        return r.clone();
    }
    let r = std::sync::Arc::new(caps_rx(what));
    m.lock().unwrap().entry(what.to_string()).or_insert(r).clone()
}

fn w_pat(what: &str) -> String {
    let w: Vec<String> = rm_ws(what).chars().map(|c| fancy_regex::escape(&c.to_string()).into_owned()).collect();
    w.join(r"\s*")
}

fn gate_cached(what: &str) -> std::sync::Arc<Re> {
    static M: std::sync::OnceLock<std::sync::Mutex<HashMap<String, std::sync::Arc<Re>>>> = std::sync::OnceLock::new();
    let m = M.get_or_init(Default::default);
    if let Some(r) = m.lock().unwrap().get(what) {
        return r.clone();
    }
    let r = std::sync::Arc::new(Re::new(&format!(r"(?:{})[^.]{{0,40}}?{}\s*{}", phrase_alt(), DELEG, w_pat(what))));
    m.lock().unwrap().entry(what.to_string()).or_insert(r).clone()
}

/// kcap.caps_for
pub fn caps_for(text: &str, what: &str, _cache: &mut CapsCache) -> Vec<Cap> {
    // 일치하려면 공백을 지운 본문에 '대통령령' 과 공백을 지운 W 가 있어야 한다(W 의 글자 사이는 \s* 다).
    // 없으면 정규식을 만들지 않는다: 결과는 같고, W 마다 큰 유니코드 클래스를 컴파일하는 비용을 던다
    if !text.contains("대통령령") || !rm_ws(text).contains(&rm_ws(what)) {
        return Vec::new();
    }
    // 전체 패턴의 뒷부분 `(PHRASE)[^.]{0,40}?DELEG\s*W` 가 본문에 없으면 전체도 맞지 않는다. 이 패턴은 \d 클래스가 없어
    // 싸게 만든다(전체 패턴은 W 마다 컴파일에 수 ms 가 든다)
    if !gate_cached(what).is_search(text) {
        return Vec::new();
    }
    let rx = caps_rx_cached(what);
    let mut out = Vec::new();
    for m in rx.finditer(text) {
        let g = m.all();
        let a = m.e(2) - m.start();
        let b = g.rfind("대통령령").unwrap();
        if sl(g, a, b).contains("대통령령") {
            continue;
        }
        let v = match value(m.gs(1)) {
            Some(v) => v,
            None => continue,
        };
        let g2 = m.gs(2);
        let (upper, strict) = phrase_res().iter().find(|(p, _, _)| p.is_full(g2)).map(|(_, u, s)| (*u, *s)).unwrap();
        let mut bounds: Vec<Bound> = vec![(upper, strict, v.1.clone())];
        let mut start = m.start();
        let w0 = back(text, start, 40);
        if let Some(lo) = lo_rx().search(&text[w0..start]) {
            if upper {
                if let Some(lv) = value(lo.gs(1)) {
                    if lv.0 == v.0 {
                        bounds.insert(0, (false, lo.gs(2) == "초과", lv.1));
                        start = w0 + lo.start();
                    }
                }
            }
        }
        let pre = rm_ws(&text[back(text, start, 40)..start]);
        out.push((v.0, bounds, ws1(&text[start..m.end()]), pre));
    }
    out
}

pub type Vals = Result<Vec<(Kind, Frac, String)>, &'static str>;

/// kcap.values. 바깥 Err 는 파이썬이 예외(TypeError)를 내는 경우
pub fn values(s: &str, law_pre: &str, kids: &[String]) -> Result<Vals, String> {
    let s = strip(&ws1(s)).to_string();
    let core = lead_rx().sub1(&s, "");
    if let Some(v) = value(&core) {
        return Ok(Ok(vec![(v.0, v.1, s)]));
    }
    if let Some(m) = rate_of().fullmatch(&core) {
        let base = rm_ws(m.gs(1));
        if !law_pre.ends_with(&format!("{}의", base)) && !law_pre.ends_with(&base) {
            return Ok(Err("baseMismatch"));
        }
        let v = value(m.gs(2)).ok_or_else(|| "TypeError: 'NoneType' object is not subscriptable".to_string())?;
        return Ok(Ok(vec![(v.0, v.1, s)]));
    }
    if each_rx().is_full(&s) {
        if kids.is_empty() {
            return Ok(Err("noItems"));
        }
        let mut out = Vec::new();
        for t in kids {
            let t = strip(&tag_rx().sub(&ws1(t), "")).to_string();
            if !t.contains(':') {
                return Ok(Err("itemNotValue"));
            }
            let last = &t[t.rfind(':').unwrap() + 1..];
            let r = values(last, law_pre, &[])?;
            match r {
                Ok(v) if v.len() == 1 => {
                    let (k, q, _) = v.into_iter().next().unwrap();
                    out.push((k, q, t.clone()));
                }
                _ => return Ok(Err("itemNotValue")),
            }
        }
        return Ok(Ok(out));
    }
    Ok(Err("notSingleValue"))
}

pub type Loc = (i64, i64, i64);

pub fn loc(s: &str) -> Loc {
    let t = rm_ws(s);
    let m = loc_rx().fullmatch(&t).expect("loc");
    let art = int_sat(m.gs(1)).saturating_mul(1000).saturating_add(m.g(2).map(int_sat).unwrap_or(0));
    (art, m.g(3).map(int_sat).unwrap_or(0), m.g(4).map(int_sat).unwrap_or(0).saturating_mul(1000))
}

pub fn locstr(a: i64, p: i64, i: i64) -> String {
    let mut s = format!("제{}조", a.div_euclid(1000));
    if a.rem_euclid(1000) != 0 {
        s += &format!("의{}", a.rem_euclid(1000));
    }
    if p != 0 {
        s += &format!("제{}항", p);
    }
    if i != 0 {
        s += &format!("제{}호", i.div_euclid(1000));
    }
    s
}

pub type Def = (String, Option<Loc>, Option<String>, Option<&'static str>);

/// kcap.definitions
pub fn definitions(text: &str) -> Vec<Def> {
    let mut out = Vec::new();
    let mut seg = 0usize;
    let mut prev: Option<Loc> = None;
    for q in quote().finditer(text) {
        let what = q.gs(1).to_string();
        let t = tail_rx().match_at(text, q.end());
        let before = sl(text, seg, q.start());
        // (끝, 종류, 잡힘): 끝은 before 안의 바이트
        let mut best: Option<(usize, bool, crate::pyre::Caps)> = None; // bool: law
        for r in lawref().finditer(before) {
            if best.as_ref().map(|b| r.end() > b.0).unwrap_or(true) {
                best = Some((r.end(), true, r));
            }
        }
        for r in same_rx().finditer(before) {
            if best.as_ref().map(|b| r.end() > b.0).unwrap_or(true) {
                best = Some((r.end(), false, r));
            }
        }
        let other = other_rx().spans(before).into_iter().map(|x| x.1).max();
        let mut where_: Option<Loc> = None;
        let mut why: Option<&'static str> = None;
        match best {
            None => why = Some("noLawRef"),
            Some((end, law, r)) => {
                if other.map(|o| o > end).unwrap_or(false) {
                    why = Some("otherRef");
                } else if nchars(&before[end..]) > 60 {
                    why = Some("farRef");
                } else if law {
                    where_ = Some(loc(r.gs(1)));
                } else if prev.is_none() {
                    why = Some("noLawRef");
                } else {
                    let (a, p, i) = prev.unwrap();
                    where_ = Some(match r.gs(1) {
                        "조" => (
                            a,
                            r.g(2).map(int_sat).unwrap_or(p),
                            r.g(3).map(int_sat).unwrap_or(0).saturating_mul(1000),
                        ),
                        "항" => (a, p, r.g(3).map(|x| int_sat(x).saturating_mul(1000)).unwrap_or(0)),
                        _ => (a, p, i),
                    });
                }
            }
        }
        if where_.is_some() {
            prev = where_;
        }
        match t {
            None => {
                out.push((what, where_, None, Some(why.unwrap_or("defShape"))));
                seg = q.end();
            }
            Some(t) => {
                out.push((what, where_, Some(t.gs(1).to_string()), why));
                seg = t.end();
            }
        }
    }
    let _ = char_idx;
    out
}

pub struct Pair {
    pub j: J,
    pub ok: bool,
    pub dec_name: String,
    pub art: i64,
    pub what: String,
    pub val_text: String,
    pub law_name: String,
    pub law_loc: String,
    pub cap_text: String,
    pub kind: Kind,
    pub upper: bool,
    pub strict: bool,
    pub cap: Frac,
    pub val: Frac,
}

fn frac_j(q: &Frac) -> J {
    J::Arr(vec![J::Int(q.n.clone()), J::Int(q.d.clone())])
}

/// 시행령 하나의 짝과 실패 사유 (순서대로)
pub fn scan_dec(laws: &[Law], by_name: &HashMap<&str, usize>, di: usize, cache: &mut CapsCache) -> Result<(Vec<Pair>, Vec<&'static str>), String> {
    let dec = &laws[di];
    let mut pairs = Vec::new();
    let mut why = Vec::new();
    if dec.context || !dec.name.ends_with("시행령") {
        return Ok((pairs, why));
    }
    let pname = strip(&dec.name[..dec.name.len() - "시행령".len()]);
    let pi = match by_name.get(pname) {
        Some(&p) => p,
        None => return Ok((pairs, why)),
    };
    let parent = &laws[pi];
    let punits = units(parent);
    let dunits = units(dec);
    for (art, para, item, text) in &dunits {
        for (what, where_, vtext, bad) in definitions(text) {
            if let Some(b) = bad {
                why.push(b);
                continue;
            }
            let (la, lp, li) = where_.unwrap();
            let mut cs = Vec::new();
            for u in &punits {
                if u.0 == la && (lp == 0 || u.1 == lp) && (li == 0 || u.2 == li) {
                    cs.extend(caps_for(&u.3, &what, cache));
                }
            }
            if cs.is_empty() {
                why.push("noCap");
                continue;
            }
            if cs.len() > 1 {
                why.push("ambiguousCap");
                continue;
            }
            let (kind, bounds, ctext, pre) = cs.pop().unwrap();
            let mut kids: Vec<String> = if *item == 0 {
                dunits.iter().filter(|u| u.0 == *art && u.1 == *para && u.2 != 0 && u.2.rem_euclid(1000) == 0).map(|u| u.3.clone()).collect()
            } else {
                vec![]
            };
            if *item == 0 && dunits.iter().any(|u| u.0 == *art && u.1 == *para && u.2.rem_euclid(1000) != 0) {
                kids = vec![];
            }
            let vs = match values(vtext.as_deref().unwrap_or(""), &pre, &kids)? {
                Ok(v) => v,
                Err(w) => {
                    why.push(w);
                    continue;
                }
            };
            if vs.iter().any(|v| v.0 != kind) {
                why.push("kindMismatch");
                continue;
            }
            let multi = vs.len() > 1;
            for (j, (_, v, vt)) in vs.iter().enumerate() {
                for (upper, strict, cap) in &bounds {
                    let ok = if *upper {
                        if *strict { v < cap } else { v <= cap }
                    } else if *strict {
                        v > cap
                    } else {
                        v >= cap
                    };
                    let law_loc = locstr(la, lp, li);
                    let jv = J::obj(vec![
                        ("law", J::s(&parent.id)),
                        ("law_name", J::s(&parent.name)),
                        ("law_loc", J::s(&law_loc)),
                        ("dec", J::s(&dec.id)),
                        ("dec_name", J::s(&dec.name)),
                        ("art", J::i(*art)),
                        ("para", J::i(*para)),
                        ("item", J::i(*item)),
                        ("sub", J::i(if multi { j as i64 + 1 } else { 0 })),
                        ("what", J::s(&what)),
                        ("kind", J::s(kind)),
                        ("upper", J::Bool(*upper)),
                        ("strict", J::Bool(*strict)),
                        ("cap", frac_j(cap)),
                        ("val", frac_j(v)),
                        ("cap_text", J::s(&ctext)),
                        ("val_text", J::s(vt)),
                        ("ok", J::Bool(ok)),
                    ]);
                    pairs.push(Pair {
                        j: jv,
                        ok,
                        dec_name: dec.name.clone(),
                        art: *art,
                        what: what.clone(),
                        val_text: vt.clone(),
                        law_name: parent.name.clone(),
                        law_loc,
                        cap_text: ctext.clone(),
                        kind,
                        upper: *upper,
                        strict: *strict,
                        cap: cap.clone(),
                        val: v.clone(),
                    });
                }
            }
        }
    }
    Ok((pairs, why))
}

/// kcap.scan: (짝들, 실패 사유 집계 — Counter 의 삽입 순서)
pub fn scan(laws: &[Law], jobs: usize) -> Result<(Vec<Pair>, Vec<(&'static str, i64)>), String> {
    use rayon::prelude::*;
    let mut by_name: HashMap<&str, usize> = HashMap::new();
    for (i, l) in laws.iter().enumerate() {
        by_name.insert(&l.name, i);
    }
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).build().unwrap();
    let idx: Vec<usize> = (0..laws.len()).filter(|&i| !laws[i].context && laws[i].name.ends_with("시행령")).collect();
    let res: Vec<Result<(Vec<Pair>, Vec<&'static str>), String>> =
        pool.install(|| idx.par_iter().map_init(CapsCache::default, |c, &i| scan_dec(laws, &by_name, i, c)).collect());
    let mut pairs = Vec::new();
    let mut why: Vec<(&'static str, i64)> = Vec::new();
    for r in res {
        let (p, w) = r?;
        pairs.extend(p);
        for k in w {
            match why.iter_mut().find(|x| x.0 == k) {
                Some(x) => x.1 += 1,
                None => why.push((k, 1)),
            }
        }
    }
    Ok((pairs, why))
}

pub fn fmt(kind: &str, q: &Frac) -> String {
    if kind == "won" {
        return format!("{}원", crate::kfine::commas(&q.trunc()));
    }
    format!("{}%", crate::frac::fmt_g(q.mul_i(100).to_f64()))
}

pub fn lean_doc(t: &str) -> String {
    t.replace("/-", "/ -").replace("-/", "- /")
}

pub fn artlabel(code: i64) -> String {
    let (n, b) = (code.div_euclid(1000), code.rem_euclid(1000));
    format!("제{}조", n) + &if b != 0 { format!("의{}", b) } else { String::new() }
}

fn b(x: bool) -> &'static str {
    if x {
        "true"
    } else {
        "false"
    }
}

/// kcap.emit 이 쓰는 KLawC/Caps.lean 본문 (짝이 없으면 None)
pub fn lean_text(pairs: &[Pair]) -> Option<String> {
    if pairs.is_empty() {
        return None;
    }
    let mut l: Vec<String> = vec![
        "import KLawC.Core".into(),
        "".into(),
        "/-! 법률이 한도를 정해 위임한 값을 시행령이 채운 짝. 생성됨: 손으로 고치지 말 것. -/".into(),
        "namespace KLawC.Caps".into(),
        "open KLawC.Cap".into(),
        "".into(),
    ];
    for (k, p) in pairs.iter().enumerate() {
        l.push(format!(
            "/-- {} {}: \"대통령령으로 정하는 {}\" = {} → {} {} {} -/",
            lean_doc(&p.dec_name),
            artlabel(p.art),
            lean_doc(&p.what),
            lean_doc(crate::pyre::head(&p.val_text, 60)),
            lean_doc(&p.law_name),
            p.law_loc,
            lean_doc(crate::pyre::head(&p.cap_text, 60))
        ));
        l.push(format!(
            "def c{} : Item := ⟨{}, {}, {}, {}, {}, {}⟩",
            k,
            p.val.n,
            p.val.d,
            p.cap.n,
            p.cap.d,
            b(p.upper),
            b(p.strict)
        ));
    }
    let good: Vec<String> = pairs.iter().enumerate().filter(|(_, p)| p.ok).map(|(k, _)| format!("c{}", k)).collect();
    l.push(format!("\ndef kept : List Item := [{}]", good.join(", ")));
    l.push("/-- 짝지은 위임 가운데 시행령이 법률의 한도를 지킨 것 전부. -/".into());
    l.push("theorem kept_ok : kept.all Item.ok = true := by decide +kernel\n".into());
    for (k, p) in pairs.iter().enumerate() {
        if p.ok {
            continue;
        }
        let rel = if p.upper {
            if p.strict { "<" } else { "≤" }
        } else if p.strict {
            ">"
        } else {
            "≥"
        };
        l.push(format!(
            "/-- [delegationCapExceeded] {} {}: \"대통령령으로 정하는 {}\" = {}, 법률 {} 한도 {} {} -/",
            lean_doc(&p.dec_name),
            artlabel(p.art),
            lean_doc(&p.what),
            fmt(p.kind, &p.val),
            p.law_loc,
            rel,
            fmt(p.kind, &p.cap)
        ));
        l.push(format!("theorem over_{} : c{}.wf = true ∧ c{}.ok = false := by decide +kernel\n", k, k, k));
    }
    l.push("end KLawC.Caps\n".into());
    Some(l.join("\n"))
}

/// klawc.write_if_changed
pub fn write_if_changed(path: &std::path::Path, text: &str) -> std::io::Result<bool> {
    if let Ok(old) = std::fs::read_to_string(path) {
        if old == text {
            return Ok(false);
        }
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_file_name(format!("{}.tmp", path.file_name().unwrap().to_string_lossy()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(true)
}

pub fn pair_to_caps_line(p: &Pair) -> String {
    p.j.dump()
}

pub fn _unused(_: &Re) {}

//! 과태료·벌칙 상한 대조 (`ksem/kfine.py check_fines` + `klawc.units` 포팅).
//!
//! 결정적 코드만 쓰며, 실행 중 LLM 을 호출하지 않는다.

pub mod money;

use klaw_rec::text::{family_key, level_of, py_str};
use klaw_rec::util::truthy;
use money::{
    art_no_code, fine_caps, local_fines, parent_cites_with_paras, py_norm, row_span, row_text,
    rx, table_fine_hits, take_chars, LocalKind, EVASION_TIMES, LOCAL_FACILITY, LOCAL_ORDINANCE,
};
use num_bigint::BigInt;
use num_traits::ToPrimitive;
use rayon::prelude::*;
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::BufRead;

pub type R<T> = Result<T, String>;

/// Python `int` 와 같은 동치/해시 키(`"1"` 과 `1` 을 구분한다).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LawKey {
    Str(String),
    Int(i64),
    UInt(u64),
    Other(String),
}

impl LawKey {
    pub fn from_value(v: &Value) -> Self {
        match v {
            Value::String(s) => LawKey::Str(s.clone()),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    LawKey::Int(i)
                } else if let Some(u) = n.as_u64() {
                    LawKey::UInt(u)
                } else {
                    LawKey::Other(n.to_string())
                }
            }
            other => LawKey::Other(py_str(other)),
        }
    }
}

/// 64비트를 넘는 큰 정수도 따옴표 없는 JSON 정수로 직렬화하기 위한 포장.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BigJsonInt(pub BigInt);

impl Serialize for BigJsonInt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(v) = self.0.to_i64() {
            serializer.serialize_i64(v)
        } else if let Some(v) = self.0.to_u64() {
            serializer.serialize_u64(v)
        } else {
            let rv = serde_json::value::RawValue::from_string(self.0.to_string())
                .map_err(serde::ser::Error::custom)?;
            rv.serialize(serializer)
        }
    }
}

#[derive(Clone, Debug)]
pub struct FineText {
    pub all: String,
    pub paras: Vec<(i64, String)>,
}

#[derive(Clone, Debug)]
pub struct FineItem {
    pub no: i64,
    pub text: String,
    pub subs: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct FinePara {
    pub no: i64,
    pub deleted: bool,
    pub text: String,
    pub items: Vec<FineItem>,
}

#[derive(Clone, Debug)]
pub struct FineArt {
    pub code: i64,
    pub deleted: bool,
    pub title: String,
    pub text: String,
    pub fine_text: Option<FineText>,
    pub paras: Vec<FinePara>,
}

#[derive(Clone, Debug)]
pub struct FineAnnex {
    pub kind: i64,
    pub code: i64,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct FineLaw {
    pub id: Value,
    pub id_key: LawKey,
    pub name: String,
    pub kind: Option<String>,
    pub context: bool,
    pub articles: Vec<FineArt>,
    pub annexes: Vec<FineAnnex>,
    /// `sorted({a["code"] for a in parent["articles"]})` (`deleted` 포함, `parent_cites` 용).
    pub sorted_codes: Vec<i64>,
}

fn s_field(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(x) => py_str(x),
    }
}

fn opt_s_field(v: &Value, k: &str) -> Option<String> {
    match v.get(k) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(x) => Some(py_str(x)),
    }
}

fn i_field(v: &Value, k: &str) -> R<i64> {
    v.get(k)
        .and_then(|x| x.as_i64())
        .ok_or_else(|| format!("missing int field {k:?}"))
}

fn i_field_opt(v: &Value, k: &str, default: i64) -> i64 {
    v.get(k).and_then(|x| x.as_i64()).unwrap_or(default)
}

impl FineLaw {
    pub fn from_value(v: &Value) -> R<Self> {
        let id = v.get("id").ok_or("law missing 'id'")?.clone();
        let id_key = LawKey::from_value(&id);
        let name = v
            .get("name")
            .and_then(|x| x.as_str())
            .ok_or("law missing 'name'")?
            .to_string();
        let kind = opt_s_field(v, "kind");
        let context = truthy(v.get("context"));
        let arts_val = v
            .get("articles")
            .and_then(|x| x.as_array())
            .ok_or("law missing 'articles'")?;
        let mut articles = Vec::with_capacity(arts_val.len());
        let mut code_set = BTreeSet::new();
        for av in arts_val {
            let code = i_field(av, "code")?;
            code_set.insert(code);
            let deleted = truthy(av.get("deleted"));
            let title = s_field(av, "title");
            let text = s_field(av, "text");
            let fine_text = match av.get("fine_text") {
                Some(ft) if truthy(Some(ft)) => {
                    let all = s_field(ft, "all");
                    let mut paras = Vec::new();
                    if let Some(arr) = ft.get("paras").and_then(|x| x.as_array()) {
                        for pair in arr {
                            if let Some(pa) = pair.as_array() {
                                if pa.len() >= 2 {
                                    let no = pa[0].as_i64().unwrap_or(0);
                                    let t = pa[1].as_str().map(str::to_string).unwrap_or_else(|| py_str(&pa[1]));
                                    paras.push((no, t));
                                }
                            }
                        }
                    }
                    Some(FineText { all, paras })
                }
                _ => None,
            };
            let mut paras = Vec::new();
            if let Some(p_arr) = av.get("paras").and_then(|x| x.as_array()) {
                for pv in p_arr {
                    let no = i_field_opt(pv, "no", 0);
                    let p_del = truthy(pv.get("deleted"));
                    let p_txt = s_field(pv, "text");
                    let mut items = Vec::new();
                    if let Some(i_arr) = pv.get("items").and_then(|x| x.as_array()) {
                        for iv in i_arr {
                            let i_no = i_field_opt(iv, "no", 0);
                            let i_txt = s_field(iv, "text");
                            let mut subs = Vec::new();
                            if let Some(s_arr) = iv.get("subs").and_then(|x| x.as_array()) {
                                for sv in s_arr {
                                    subs.push(s_field(sv, "text"));
                                }
                            }
                            items.push(FineItem {
                                no: i_no,
                                text: i_txt,
                                subs,
                            });
                        }
                    }
                    paras.push(FinePara {
                        no,
                        deleted: p_del,
                        text: p_txt,
                        items,
                    });
                }
            }
            articles.push(FineArt {
                code,
                deleted,
                title,
                text,
                fine_text,
                paras,
            });
        }
        let mut annexes = Vec::new();
        if let Some(ax_arr) = v.get("annexes").and_then(|x| x.as_array()) {
            for axv in ax_arr {
                annexes.push(FineAnnex {
                    kind: i_field(axv, "kind")?,
                    code: i_field(axv, "code")?,
                    title: s_field(axv, "title"),
                    text: s_field(axv, "text"),
                });
            }
        }
        Ok(FineLaw {
            id,
            id_key,
            name,
            kind,
            context,
            articles,
            annexes,
            sorted_codes: code_set.into_iter().collect(),
        })
    }
}

/// JSONL 한 줄에서 법령 꺼내기 (`{"file","law","err"}` 래퍼 지원).
pub fn unwrap_law_line(line: &str) -> R<Option<FineLaw>> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("law json: {e}"))?;
    if v.get("file").is_some() && v.get("law").is_some() && v.get("articles").is_none() {
        match v.get("law") {
            Some(Value::Null) | None => Ok(None),
            Some(inner) => Ok(Some(FineLaw::from_value(inner)?)),
        }
    } else {
        Ok(Some(FineLaw::from_value(&v)?))
    }
}

pub fn read_laws_jsonl(reader: impl BufRead) -> R<Vec<FineLaw>> {
    let mut out = Vec::new();
    for (idx, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("read laws line {}: {e}", idx + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(law) = unwrap_law_line(&line)? {
            out.push(law);
        }
    }
    Ok(out)
}

/// 출력 레코드 세 갈래 (`kfine.py` 의 딕셔너리 키 순서 그대로).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum FineRow {
    Normal {
        law: Value,
        law_name: String,
        art: i64,
        para: i64,
        item: i64,
        amount: BigJsonInt,
        cap: BigJsonInt,
        src: &'static str,
        ambiguous: bool,
        text: String,
    },
    Local {
        law: Value,
        law_name: String,
        art: i64,
        para: i64,
        item: i64,
        amount: BigJsonInt,
        cap: BigJsonInt,
        src: &'static str,
        ambiguous: bool,
        text: String,
        auths: Vec<BigJsonInt>,
        auth_srcs: Vec<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        unit: Option<&'static str>,
    },
    Annex {
        law: Value,
        law_name: String,
        art: i64,
        para: i64,
        item: i64,
        amount: BigJsonInt,
        cap: BigJsonInt,
        src: String,
        ambiguous: bool,
        amb_reason: Vec<&'static str>,
        para_fallback: bool,
        row: String,
        row_caps: Vec<BigJsonInt>,
        text: String,
    },
}

/// `klawc.units(law)` 포팅: `(조코드, 항번호, 호번호, 텍스트)`.
pub fn units(law: &FineLaw) -> Vec<(i64, i64, i64, String)> {
    let heading_rx = &rx().heading;
    let mut out = Vec::new();
    for a in &law.articles {
        if a.deleted {
            continue;
        }
        let body = match heading_rx.captures(&a.text) {
            Some(m) => &a.text[m.get(0).unwrap().end()..],
            None => a.text.as_str(),
        };
        out.push((a.code, 0, 0, body.to_string()));
        for p in &a.paras {
            if p.deleted {
                continue;
            }
            out.push((a.code, p.no, 0, p.text.clone()));
            for it in &p.items {
                let mut joined = it.text.clone();
                joined.push(' ');
                for (k, sub) in it.subs.iter().enumerate() {
                    if k > 0 {
                        joined.push(' ');
                    }
                    joined.push_str(sub);
                }
                out.push((a.code, p.no, it.no, joined));
            }
        }
    }
    out
}

fn article_text(a: &FineArt) -> String {
    if a.text.is_empty() {
        if let Some(ft) = &a.fine_text {
            return ft.all.clone();
        }
    }
    let mut parts = vec![a.text.as_str()];
    for p in &a.paras {
        parts.push(p.text.as_str());
        for it in &p.items {
            parts.push(it.text.as_str());
            for sb in &it.subs {
                parts.push(sb.as_str());
            }
        }
    }
    parts.join(" ")
}

fn paras_text(a: &FineArt, paras: &BTreeSet<i64>) -> String {
    if a.text.is_empty() {
        if let Some(ft) = &a.fine_text {
            let mut out = String::new();
            let mut first = true;
            for (no, t) in &ft.paras {
                if paras.contains(no) {
                    if !first {
                        out.push(' ');
                    }
                    out.push_str(t);
                    first = false;
                }
            }
            return out;
        }
    }
    let mut parts = Vec::new();
    for p in &a.paras {
        if paras.contains(&p.no) {
            parts.push(p.text.as_str());
            for it in &p.items {
                parts.push(it.text.as_str());
                for sb in &it.subs {
                    parts.push(sb.as_str());
                }
            }
        }
    }
    parts.join(" ")
}

#[derive(Hash, PartialEq, Eq)]
struct ArtCapKey {
    law_id: LawKey,
    code: i64,
    paras: Option<Vec<i64>>,
}

struct FineArticle {
    code: i64,
    caps: Vec<BigInt>,
    refs: HashSet<i64>,
}

#[derive(Default)]
struct WorkerCache {
    /// `(caps, fell)` where `fell == true` iff `paras.is_some()` had empty direct match and whole-article had non-empty match.
    arts: HashMap<ArtCapKey, (Vec<BigInt>, bool)>,
    fa: HashMap<LawKey, Vec<FineArticle>>,
}

fn art_caps(
    laws: &[FineLaw],
    law_idx: usize,
    code: i64,
    paras: Option<&BTreeSet<i64>>,
    cache: &mut WorkerCache,
) -> (Vec<BigInt>, bool) {
    let law = &laws[law_idx];
    let pvec = paras.map(|s| s.iter().copied().collect::<Vec<_>>());
    let key = ArtCapKey {
        law_id: law.id_key.clone(),
        code,
        paras: pvec,
    };
    if let Some(cached) = cache.arts.get(&key) {
        return cached.clone();
    }
    let mut got = Vec::new();
    for a in &law.articles {
        if a.code == code && !a.deleted {
            let txt = match paras {
                None => article_text(a),
                Some(ps) => paras_text(a, ps),
            };
            got.extend(fine_caps(&txt));
        }
    }
    let (whole, fell) = if !got.is_empty() || paras.is_none() {
        (got, false)
    } else {
        let (w, _) = art_caps(laws, law_idx, code, None, cache);
        let f = !w.is_empty();
        (w, f)
    };
    cache.arts.insert(key, (whole.clone(), fell));
    (whole, fell)
}

#[inline]
fn usable(tl: Option<usize>, laws: &[FineLaw], ctx_ok: bool) -> Option<usize> {
    let idx = tl?;
    if ctx_ok || !laws[idx].context {
        Some(idx)
    } else {
        None
    }
}

fn unit_caps(
    text: &str,
    parent: Option<usize>,
    why_fell: Option<&mut bool>,
    ctx_ok: bool,
    laws: &[FineLaw],
    byname: &HashMap<String, usize>,
    cache: &mut WorkerCache,
) -> Vec<BigInt> {
    let mut caps = Vec::new();
    let mut fell_hit = false;
    let r = rx();
    if text.contains('「') {
        for m in r.cited_law.captures_all(text) {
            let key = py_norm(m.get(1).unwrap().as_str());
            if let Some(tl) = usable(byname.get(&key).copied(), laws, ctx_ok) {
                let c = art_no_code(m.get(2).unwrap().as_str(), m.get(3).map(|x| x.as_str()));
                let ps = money::paras_at(text, m.get(0).unwrap().end());
                let (got, fell) = art_caps(laws, tl, c, ps.as_ref(), cache);
                caps.extend(got);
                if fell {
                    fell_hit = true;
                }
            }
        }
    }
    if let Some(pidx) = usable(parent, laws, ctx_ok) {
        for (c, ps) in parent_cites_with_paras(text, &laws[pidx].sorted_codes) {
            let (got, fell) = art_caps(laws, pidx, c, ps.as_ref(), cache);
            caps.extend(got);
            if fell {
                fell_hit = true;
            }
        }
    }
    if let Some(wf) = why_fell {
        if fell_hit {
            *wf = true;
        }
    }
    caps
}

fn fine_codes(
    text: &str,
    parent: Option<usize>,
    laws: &[FineLaw],
    byname: &HashMap<String, usize>,
    cache: &mut WorkerCache,
) -> HashSet<(LawKey, i64)> {
    let mut out = HashSet::new();
    let r = rx();
    if text.contains('「') {
        for m in r.cited_law.captures_all(text) {
            let key = py_norm(m.get(1).unwrap().as_str());
            if let Some(&tl) = byname.get(&key) {
                if !laws[tl].context {
                    let c = art_no_code(m.get(2).unwrap().as_str(), m.get(3).map(|x| x.as_str()));
                    if !art_caps(laws, tl, c, None, cache).0.is_empty() {
                        out.insert((laws[tl].id_key.clone(), c));
                    }
                }
            }
        }
    }
    if let Some(pidx) = parent {
        if !laws[pidx].context {
            for c in money::parent_cites(text, &[]) {
                if !art_caps(laws, pidx, c, None, cache).0.is_empty() {
                    out.insert((laws[pidx].id_key.clone(), c));
                }
            }
        }
    }
    out
}

struct LocalCtx<'a> {
    basis: Vec<usize>,
    alias: Option<usize>,
    titles: HashMap<i64, &'a str>,
}

fn local_basis<'a>(
    law_idx: usize,
    ulist: &[(i64, i64, i64, String)],
    laws: &'a [FineLaw],
    byname: &HashMap<String, usize>,
) -> LocalCtx<'a> {
    let l = &laws[law_idx];
    let r = rx();
    let mut alias: Option<usize> = None;
    let mut names: Vec<String> = Vec::new();
    for (code, _p, _i, text) in ulist {
        for am in r.alias_def.captures_all(text) {
            if py_norm(am.get(2).unwrap().as_str()) == "법" && alias.is_none() {
                alias = byname.get(&py_norm(am.get(1).unwrap().as_str())).copied();
            }
        }
        if *code == 1000 && text.contains('「') {
            for m in r.lawname.captures_all(text) {
                names.push(py_norm(m.get(1).unwrap().as_str()));
            }
        }
    }
    let mut basis = Vec::new();
    let candidates = names
        .into_iter()
        .map(|n| byname.get(&n).copied())
        .chain(std::iter::once(alias));
    for opt_tl in candidates {
        if let Some(tl_idx) = opt_tl {
            let tl = &laws[tl_idx];
            if tl_idx != law_idx
                && level_of(tl.kind.as_deref(), Some(&tl.name)) == 1
                && !basis.contains(&tl_idx)
            {
                basis.push(tl_idx);
            }
        }
    }
    let mut titles = HashMap::with_capacity(l.articles.len());
    for a in &l.articles {
        titles.insert(a.code, a.title.as_str());
    }
    LocalCtx {
        basis,
        alias,
        titles,
    }
}

fn ensure_fine_articles<'a>(
    laws: &[FineLaw],
    tl_idx: usize,
    cache: &'a mut WorkerCache,
) -> &'a [FineArticle] {
    let key = laws[tl_idx].id_key.clone();
    if !cache.fa.contains_key(&key) {
        let r = rx();
        let mut fa = Vec::new();
        for a in &laws[tl_idx].articles {
            if a.deleted {
                continue;
            }
            let txt = article_text(a);
            let caps = fine_caps(&txt);
            if !caps.is_empty() {
                let mut refs = HashSet::new();
                for m in r.art_no.captures_all(&txt) {
                    let c = art_no_code(m.get(1).unwrap().as_str(), m.get(2).map(|x| x.as_str()));
                    if c != a.code {
                        refs.insert(c);
                    }
                }
                fa.push(FineArticle {
                    code: a.code,
                    caps,
                    refs,
                });
            }
        }
        cache.fa.insert(key.clone(), fa);
    }
    &cache.fa[&key]
}

fn offense_refs(
    text: &str,
    alias: Option<usize>,
    laws: &[FineLaw],
    byname: &HashMap<String, usize>,
) -> HashSet<(LawKey, i64)> {
    let mut out = HashSet::new();
    let r = rx();
    if text.contains('「') {
        for m in r.cited_law.captures_all(text) {
            let key = py_norm(m.get(1).unwrap().as_str());
            if let Some(&tl) = byname.get(&key) {
                let c = art_no_code(m.get(2).unwrap().as_str(), m.get(3).map(|x| x.as_str()));
                out.insert((laws[tl].id_key.clone(), c));
            }
        }
    }
    if let Some(aidx) = alias {
        for c in money::parent_cites(text, &[]) {
            out.insert((laws[aidx].id_key.clone(), c));
        }
    }
    out
}

fn local_records(
    l: &FineLaw,
    local: &LocalCtx<'_>,
    ulist: &[(i64, i64, i64, String)],
    code: i64,
    pno: i64,
    ino: i64,
    text: &str,
    laws: &[FineLaw],
    byname: &HashMap<String, usize>,
    cache: &mut WorkerCache,
) -> Vec<FineRow> {
    let title = local.titles.get(&code).copied().unwrap_or("");
    let fines = local_fines(text, title);
    if fines.is_empty() {
        return Vec::new();
    }
    let cited = unit_caps(text, local.alias, None, true, laws, byname, cache);
    let mut sub = String::new();
    let mut first = true;
    for (c, p, i, t) in ulist {
        if *c == code && (pno == 0 || *p == pno) && (ino == 0 || *i == ino) {
            if !first {
                sub.push(' ');
            }
            sub.push_str(t);
            first = false;
        }
    }
    let refs = offense_refs(&sub, local.alias, laws, byname);
    let mut bcaps: Vec<BigInt> = Vec::new();
    let mut fallback: Vec<BigInt> = Vec::new();
    let any_basis = local
        .basis
        .iter()
        .any(|&tl_idx| refs.iter().any(|(lid, _)| lid == &laws[tl_idx].id_key));
    for &tl_idx in &local.basis {
        let tl_id = &laws[tl_idx].id_key;
        let mine: HashSet<i64> = refs
            .iter()
            .filter_map(|(lid, c)| if lid == tl_id { Some(*c) } else { None })
            .collect();
        let fa = ensure_fine_articles(laws, tl_idx, cache);
        for item in fa {
            if !mine.is_empty() && (mine.contains(&item.code) || mine.intersection(&item.refs).next().is_some()) {
                bcaps.extend(item.caps.iter().cloned());
            } else if !any_basis && title.contains("과태료") {
                fallback.extend(item.caps.iter().cloned());
            }
        }
    }
    let cited_ambiguous = cited.iter().collect::<BTreeSet<_>>().len() > 1;
    let text_head = take_chars(text, 200).to_string();
    let mut recs = Vec::with_capacity(fines.len());
    for (v, kind) in fines {
        let mut auths: Vec<(&'static str, BigInt)> = Vec::new();
        if kind == LocalKind::Evasion {
            auths.push(("local-evasion", BigInt::from(EVASION_TIMES)));
        } else {
            let base = if kind == LocalKind::Facility {
                ("local-facility", BigInt::from(LOCAL_FACILITY))
            } else {
                ("local-ordinance", BigInt::from(LOCAL_ORDINANCE))
            };
            auths.push(base);
            for c in &cited {
                auths.push(("cited", c.clone()));
            }
            for c in &bcaps {
                auths.push(("basis-law", c.clone()));
            }
            if kind == LocalKind::Ordinance {
                for c in &fallback {
                    auths.push(("basis-law", c.clone()));
                }
            }
        }
        // 같은 값이면 앞(지방자치법)이 이긴다 (strict `>`).
        let (mut best_src, mut best_cap) = (auths[0].0, &auths[0].1);
        for (s, c) in &auths[1..] {
            if c > best_cap {
                best_src = *s;
                best_cap = c;
            }
        }
        let best_cap = best_cap.clone();
        let auth_vals: BTreeSet<BigInt> = auths.iter().map(|(_, c)| c.clone()).collect();
        let auth_srcs_set: BTreeSet<&'static str> = auths.iter().map(|(s, _)| *s).collect();
        recs.push(FineRow::Local {
            law: l.id.clone(),
            law_name: l.name.clone(),
            art: code,
            para: pno,
            item: ino,
            amount: BigJsonInt(v),
            cap: BigJsonInt(best_cap),
            src: best_src,
            ambiguous: cited_ambiguous,
            text: text_head.clone(),
            auths: auth_vals.into_iter().map(BigJsonInt).collect(),
            auth_srcs: auth_srcs_set.into_iter().collect(),
            unit: if kind == LocalKind::Evasion { Some("배") } else { None },
        });
    }
    recs
}

fn pick(caps: &[BigInt], lv: i64, text: &str) -> (Option<BigInt>, Option<&'static str>) {
    if let Some(mx) = caps.iter().max() {
        return (Some(mx.clone()), Some("cited"));
    }
    if lv >= 5 {
        let is_fac = text.contains("공공시설") && rx().facility_misuse.is_match(text);
        if is_fac {
            return (Some(BigInt::from(LOCAL_FACILITY)), Some("local-facility"));
        } else {
            return (Some(BigInt::from(LOCAL_ORDINANCE)), Some("local-ordinance"));
        }
    }
    (None, None)
}

#[derive(Default)]
struct AnnexCtx {
    caps: Vec<BigInt>,
    art0: i64,
    text0: String,
}

fn check_one_law(
    law_idx: usize,
    laws: &[FineLaw],
    byname: &HashMap<String, usize>,
    cache: &mut WorkerCache,
) -> Vec<FineRow> {
    let l = &laws[law_idx];
    if l.context {
        return Vec::new();
    }
    let lv = level_of(l.kind.as_deref(), Some(&l.name));
    if lv < 2 {
        return Vec::new();
    }
    let nm = py_norm(&l.name);
    let fam = family_key(&l.name);
    let parent = if nm != fam { byname.get(&fam).copied() } else { None };
    let ulist = units(l);
    let local = if lv == 5 {
        Some(local_basis(law_idx, &ulist, laws, byname))
    } else {
        None
    };

    let mut annex_ctx: HashMap<i64, AnnexCtx> = HashMap::new();
    let mut out = Vec::new();
    let r = rx();

    for (code, pno, ino, text) in &ulist {
        if text.contains("별표") {
            for m in r.annex_ref.captures_all(text) {
                let acode = art_no_code(m.get(1).unwrap().as_str(), m.get(2).map(|x| x.as_str()));
                let ucaps = unit_caps(text, parent, None, false, laws, byname, cache);
                let entry = annex_ctx.entry(acode).or_default();
                entry.caps.extend(ucaps);
                if entry.art0 == 0 {
                    entry.art0 = *code;
                }
                if entry.text0.is_empty() {
                    entry.text0 = text.clone();
                }
            }
        }
        if let Some(ref lctx) = local {
            out.extend(local_records(l, lctx, &ulist, *code, *pno, *ino, text, laws, byname, cache));
            continue;
        }
        let fines = money::sentence_fines(text);
        if fines.is_empty() {
            continue;
        }
        let caps = unit_caps(text, parent, None, false, laws, byname, cache);
        let (Some(cap), Some(src)) = pick(&caps, lv, text) else {
            continue;
        };
        let amb = caps.iter().collect::<BTreeSet<_>>().len() > 1;
        let text_head = take_chars(text, 200).to_string();
        for v in fines {
            out.push(FineRow::Normal {
                law: l.id.clone(),
                law_name: l.name.clone(),
                art: *code,
                para: *pno,
                item: *ino,
                amount: BigJsonInt(v),
                cap: BigJsonInt(cap.clone()),
                src,
                ambiguous: amb,
                text: text_head.clone(),
            });
        }
    }

    for ax in &l.annexes {
        if ax.kind != 1 || ax.text.is_empty() {
            continue;
        }
        let Some(ctx) = annex_ctx.get(&ax.code) else {
            continue;
        };
        let (cap_opt, src_opt) = pick(&ctx.caps, lv, &ctx.text0);
        let tlines: Vec<&str> = ax.text.split('\n').collect();
        let text_label = format!("[별표 {}] {}: {}", ax.code.div_euclid(1000), ax.title, take_chars(&ctx.text0, 150));

        for (v, pos) in table_fine_hits(&ax.text) {
            let mut row = row_text(&ax.text, pos, &tlines);
            let mut why = false;
            let mut rcaps = if r.cited_parent.is_match(&row) || r.cited_law.is_match(&row) {
                unit_caps(&row, parent, Some(&mut why), false, laws, byname, cache)
            } else {
                Vec::new()
            };
            let (lo, hi) = row_span(&ax.text, pos, &tlines);
            let mut near = false;
            let mut span_codes = HashSet::new();
            for &ln in &tlines[lo..=hi] {
                for fc in fine_codes(ln, parent, laws, byname, cache) {
                    span_codes.insert(fc);
                }
            }
            if span_codes.len() > 1 {
                let li = ax.text[..pos].matches('\n').count();
                let lj = (lo..=li)
                    .rev()
                    .find(|&k| !fine_codes(tlines[k], parent, laws, byname, cache).is_empty());
                if let Some(j) = lj {
                    let mut why2 = false;
                    let new = unit_caps(tlines[j], parent, Some(&mut why2), false, laws, byname, cache);
                    if !new.is_empty() {
                        rcaps = new;
                        why = why2;
                        row = tlines[j].to_string();
                        near = j != li;
                    }
                }
            }
            let (rcap, rsrc, ramb, reasons, fb, row_caps_vec) = if !rcaps.is_empty() {
                let uniq: BTreeSet<BigInt> = rcaps.iter().cloned().collect();
                let mut rs = Vec::new();
                if uniq.len() > 1 {
                    rs.push("caps-differ");
                }
                if near {
                    rs.push("near-line");
                }
                let mx = rcaps.iter().max().unwrap().clone();
                let ramb = !rs.is_empty();
                let row_caps_vec = uniq.into_iter().map(BigJsonInt).collect();
                (mx, "annex-row".to_string(), ramb, rs, why, row_caps_vec)
            } else {
                let (Some(ref c), Some(s)) = (&cap_opt, src_opt) else {
                    continue;
                };
                let uniq: BTreeSet<&BigInt> = ctx.caps.iter().collect();
                let mut rs = Vec::new();
                if uniq.len() > 1 {
                    rs.push("caps-differ");
                }
                let ramb = !rs.is_empty();
                (c.clone(), format!("annex-{s}"), ramb, rs, false, Vec::new())
            };
            out.push(FineRow::Annex {
                law: l.id.clone(),
                law_name: l.name.clone(),
                art: ctx.art0,
                para: 0,
                item: 0,
                amount: BigJsonInt(v),
                cap: BigJsonInt(rcap),
                src: rsrc,
                ambiguous: ramb,
                amb_reason: reasons,
                para_fallback: fb,
                row: take_chars(&row, 150).to_string(),
                row_caps: row_caps_vec,
                text: text_label.clone(),
            });
        }
    }
    out
}

/// `kfine.check_fines(laws, level_of, units)` 포팅.
pub fn check_fines(laws: &[FineLaw]) -> Vec<FineRow> {
    let mut byname: HashMap<String, usize> = HashMap::with_capacity(laws.len());
    for (i, l) in laws.iter().enumerate() {
        byname.insert(py_norm(&l.name), i);
    }
    let chunks: Vec<Vec<FineRow>> = (0..laws.len())
        .into_par_iter()
        .map_init(WorkerCache::default, |cache, idx| check_one_law(idx, laws, &byname, cache))
        .collect();
    let total: usize = chunks.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for ch in chunks {
        out.extend(ch);
    }
    out
}

pub fn check_fines_values(values: &[Value]) -> R<Vec<FineRow>> {
    let laws: Vec<FineLaw> = values.iter().map(FineLaw::from_value).collect::<R<_>>()?;
    Ok(check_fines(&laws))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn art(code: i64, text: &str, paras: Value, title: &str) -> Value {
        json!({
            "code": code,
            "title": title,
            "text": text,
            "deleted": false,
            "paras": paras,
        })
    }

    fn para(no: i64, text: &str, items: Value) -> Value {
        json!({"no": no, "text": text, "items": items, "deleted": false})
    }

    fn item(no: i64, text: &str) -> Value {
        json!({"no": no, "text": text, "subs": []})
    }

    fn as_vals(rows: &[FineRow]) -> Vec<Value> {
        rows.iter()
            .map(|r| serde_json::from_str(&serde_json::to_string(r).unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn regression_chain_upper_law() {
        let pl = json!({
            "id": "40", "name": "건설시험법", "kind": "법률",
            "articles": [
                art(99000, "제99조 ① 500만원 이하의 과태료를 부과한다.", json!([]), ""),
                art(100000, "제100조 ① 1천500만원 이하의 과태료를 부과한다.", json!([]), ""),
            ]
        });
        let dl = json!({
            "id": "41", "name": "건설시험법 시행령", "kind": "대통령령",
            "articles": [art(89000, "제89조 법 제99조 및 제100조에 따라 과태료 1천500만원을 부과한다.", json!([]), "")]
        });
        let rows = check_fines_values(&[pl, dl]).unwrap();
        let vs = as_vals(&rows);
        assert_eq!(vs.len(), 1);
        assert_eq!(vs[0]["amount"], 15_000_000);
        assert_eq!(vs[0]["cap"], 15_000_000);
    }

    #[test]
    fn regression_annex_rows_and_para_fallback() {
        let pl2 = json!({
            "id": "42", "name": "근거시험법", "kind": "법률",
            "articles": [
                art(98002, "제98조의2 ① 2천만원 이하의 과태료를 부과한다.", json!([]), ""),
                art(99000, "제99조 ① 500만원 이하의 과태료를 부과한다.", json!([]), ""),
            ]
        });
        let dl2 = json!({
            "id": "43", "name": "근거시험법 시행령", "kind": "대통령령",
            "articles": [art(89000, "제89조 법 제99조에 따른 과태료의 부과기준은 별표 7과 같다.", json!([]), "")],
            "annexes": [{
                "kind": 1, "code": 7000, "title": "과태료의 부과기준",
                "text": "┠────┼────┼────┨\n┃타. 관리의무를 이행하지 않은 경우 │법 제98조의 │1500만원 ┃\n\n\n┃ │2제1호 │ ┃\n┠────┼────┼────┨\n┃하. 신고하지 않은 경우 │법 제99조 │300만원 ┃\n┠────┼────┼────┨"
            }]
        });
        let vs2 = as_vals(&check_fines_values(&[pl2.clone(), dl2]).unwrap());
        let mut got2: Vec<(i64, i64, String)> = vs2
            .iter()
            .map(|r| (r["amount"].as_i64().unwrap(), r["cap"].as_i64().unwrap(), r["src"].as_str().unwrap().into()))
            .collect();
        got2.sort();
        assert_eq!(got2, vec![(3_000_000, 5_000_000, "annex-row".into()), (15_000_000, 20_000_000, "annex-row".into())]);

        let pl6 = json!({
            "id": "46", "name": "근거시험법", "kind": "법률",
            "articles": [
                art(99000, "제99조", json!([
                    para(1, "① 500만원 이하의 과태료를 부과한다.", json!([])),
                    para(2, "② 300만원 이하의 과태료를 부과한다.", json!([])),
                ]), "")
            ]
        });
        let dl3 = json!({
            "id": "44", "name": "근거시험법 시행령", "kind": "대통령령",
            "articles": [art(89000, "제89조 법 제99조에 따른 과태료의 부과기준은 별표 7과 같다.", json!([]), "")],
            "annexes": [{
                "kind": 1, "code": 7000, "title": "과태료의 부과기준",
                "text": "┃가. 신고 위반 │법 제99조제2항 │400만원 ┃\n┠────┼────┨\n┃나. 보고 위반 │법 제99조제1항 │400만원 ┃\n┠────┼────┨\n┃다. 관리 위반 │법 제99조제3항 │400만원 ┃"
            }]
        });
        let vs6 = as_vals(&check_fines_values(&[pl6, dl3.clone()]).unwrap());
        let mut got6: Vec<(i64, Vec<String>, bool)> = vs6
            .iter()
            .map(|r| (
                r["cap"].as_i64().unwrap(),
                r["amb_reason"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().into()).collect(),
                r["para_fallback"].as_bool().unwrap(),
            ))
            .collect();
        got6.sort();
        assert_eq!(
            got6,
            vec![
                (3_000_000, vec![], false),
                (5_000_000, vec![], false),
                (5_000_000, vec!["caps-differ".into()], true),
            ]
        );

        let pl7 = json!({
            "id": "47", "name": "근거시험법", "kind": "법률",
            "articles": [
                art(10000, "제10조 ① 50만원 이하의 과태료를 부과한다.", json!([]), ""),
                art(12000, "제12조 ① 300만원 이하의 과태료를 부과한다.", json!([]), ""),
            ]
        });
        let mut dl3_near = dl3;
        dl3_near["annexes"][0]["text"] = json!("┃ 신고 위반 │법 제10조제1항 │ ┃\n┃ │ │60만원 ┃\n\n┃ 관리 위반 │법 제12조제1항 │ ┃\n┃ │ │300만원 ┃");
        let vs8 = as_vals(&check_fines_values(&[pl7, dl3_near]).unwrap());
        let mut got8: Vec<(i64, i64, bool, Vec<String>)> = vs8
            .iter()
            .map(|r| (
                r["amount"].as_i64().unwrap(),
                r["cap"].as_i64().unwrap(),
                r["ambiguous"].as_bool().unwrap(),
                r["amb_reason"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().into()).collect(),
            ))
            .collect();
        got8.sort();
        assert_eq!(
            got8,
            vec![
                (600_000, 500_000, true, vec!["near-line".into()]),
                (3_000_000, 3_000_000, true, vec!["near-line".into()]),
            ]
        );
    }

    #[test]
    fn regression_local_ordinances_and_fine_text() {
        let gap_skel = json!({
            "id": "100", "name": "갑법", "kind": "법률", "context": true,
            "articles": [
                {
                    "code": 3000, "title": "", "text": "", "deleted": false,
                    "paras": []
                },
                {
                    "code": 9000, "title": "과태료", "text": "", "deleted": false,
                    "fine_text": {
                        "all": " 1. 제3조를 위반한 자 ① 다음 각 호의 어느 하나에 해당하는 자에게는 2천만원 이하의 과태료를 부과한다. 1. 제3조를 위반한 자 ② 제5조를 위반한 자에게는 500만원 이하의 과태료를 부과한다.",
                        "paras": [
                            [1, "① 다음 각 호의 어느 하나에 해당하는 자에게는 2천만원 이하의 과태료를 부과한다. 1. 제3조를 위반한 자"],
                            [2, "② 제5조를 위반한 자에게는 500만원 이하의 과태료를 부과한다."]
                        ]
                    },
                    "paras": [
                        {"no": 1, "text": "", "deleted": false, "items": [{"no": 1, "text": "", "subs": []}]},
                        {"no": 2, "text": "", "deleted": false, "items": []}
                    ]
                }
            ]
        });
        let good = json!({
            "id": "200", "name": "갑시 상품권 조례", "kind": "C0001",
            "articles": [
                art(1000, "제1조(목적) 이 조례는 「갑법」에서 위임된 사항을 정한다.", json!([]), "목적"),
                art(10000, "제10조(과태료)", json!([
                    para(1, "① 다음 각 호의 어느 하나에 해당하는 자에게는 2천만원 이하의 과태료를 부과한다.", json!([item(1, "1. 「갑법」 제3조를 위반한 자")]))
                ]), "과태료"),
                art(11000, "제11조(공공시설) 공공시설을 부정사용한 자에게는 50만원 이하의 과태료를 부과한다.", json!([]), "과태료"),
                art(12000, "제12조(사용료) ① 사기나 그 밖의 부정한 방법으로 사용료의 징수를 면한 자에 대하여는 1천만원의 범위내에서 그 징수를 면한 금액의 5배 이내의 과태료를, 공공시설을 부정사용한 자에 대하여는 50만원 이하의 과태료를 부과한다.", json!([]), "과태료"),
            ]
        });
        let alias = json!({
            "id": "210", "name": "을도 소비자 조례", "kind": "C0001",
            "articles": [
                art(1000, "제1조(목적) 이 조례는 소비자의 권익을 증진한다.", json!([]), "목적"),
                art(2000, "제2조(정의) 이 조례에서 「갑법」(이하 \"법\"이라 한다)에서 정한 용어를 쓴다.", json!([]), "정의"),
                art(45000, "제45조(과태료)", json!([
                    para(1, "① 다음 각 호의 어느 하나에 해당하는 경우 2천만원 이하의 과태료에 처한다.", json!([item(1, "1. 법 제3조를 위반한 사람")]))
                ]), "과태료"),
            ]
        });
        let bad = json!({
            "id": "300", "name": "병시 질서 조례", "kind": "C0001",
            "articles": [art(5000, "제5조(과태료) 제3조를 위반한 자에게는 1천5백만원 이하의 과태료를 부과한다.", json!([]), "과태료")]
        });
        let nonfine = json!({
            "id": "400", "name": "정구 사회복지기금 조례", "kind": "C0001",
            "articles": [
                art(3000, "제3조(기금의 재원)", json!([
                    para(1, "① 기금은 다음 각 호의 재원으로 조성한다.", json!([item(6, "6. 장애인전용주차구역 위반 과태료 : 3억원")]))
                ]), "기금의 재원"),
                art(5000, "제5조(기금의 운용) ⑤ 장애인주차위반 과태료 재원의 2억원 이내에서 운용할 수 있다.", json!([]), "기금의 운용"),
                art(7000, "제7조(포상금) 과태료를 부과한 경우 신고자에게 1건당 5,000원의 포상금을 지급할 수 있다.", json!([]), "포상금"),
            ]
        });
        let rows = as_vals(&check_fines_values(&[gap_skel, good, alias, bad, nonfine]).unwrap());
        let got: Vec<(String, i64, i64, Vec<i64>, String, String)> = rows
            .iter()
            .map(|r| (
                r["law"].as_str().unwrap().into(),
                r["art"].as_i64().unwrap(),
                r["amount"].as_i64().unwrap(),
                r["auths"].as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect(),
                r["src"].as_str().unwrap().into(),
                r.get("unit").and_then(|u| u.as_str()).unwrap_or("원").into(),
            ))
            .collect();
        assert_eq!(
            got,
            vec![
                ("200".into(), 10000, 20_000_000, vec![5_000_000, 10_000_000, 20_000_000], "basis-law".into(), "원".into()),
                ("200".into(), 11000, 500_000, vec![500_000], "local-facility".into(), "원".into()),
                ("200".into(), 12000, 5, vec![5], "local-evasion".into(), "배".into()),
                ("200".into(), 12000, 500_000, vec![500_000], "local-facility".into(), "원".into()),
                ("210".into(), 45000, 20_000_000, vec![5_000_000, 10_000_000, 20_000_000], "basis-law".into(), "원".into()),
                ("300".into(), 5000, 15_000_000, vec![10_000_000], "local-ordinance".into(), "원".into()),
            ]
        );
    }

    #[test]
    fn bigint_serializes_without_quotes_or_precision_loss() {
        let pl = json!({
            "id": "50", "name": "거대금액법", "kind": "법률",
            "articles": [art(1000, "제1조 9007199254740993원 이하의 과태료를 부과한다.", json!([]), "")]
        });
        let dl = json!({
            "id": "51", "name": "거대금액법 시행령", "kind": "대통령령",
            "articles": [art(2000, "제2조 법 제1조에 따라 999999999999999999999원 과태료를 부과한다.", json!([]), "")]
        });
        let rows = check_fines_values(&[pl, dl]).unwrap();
        let line = serde_json::to_string(&rows[0]).unwrap();
        assert!(line.contains(r#""amount":999999999999999999999,"cap":9007199254740993"#), "{line}");
    }
}

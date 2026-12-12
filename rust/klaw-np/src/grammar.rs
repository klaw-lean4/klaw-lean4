use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};

pub const MAX_READINGS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawToken {
    pub form: String,
    pub tag: String,
    pub start: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitKind {
    N,
    Gen,
    Cj,
    Case,
    Adv,
    Det,
    Vetm,
    Cv,
    V,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Sym {
    N,
    Gen,
    Cj,
    Case,
    Adv,
    Det,
    Vetm,
    Cv,
    V,
    Np,
    G,
    C,
    Rc,
    Arg,
    Args,
}

impl From<UnitKind> for Sym {
    fn from(k: UnitKind) -> Self {
        match k {
            UnitKind::N => Sym::N,
            UnitKind::Gen => Sym::Gen,
            UnitKind::Cj => Sym::Cj,
            UnitKind::Case => Sym::Case,
            UnitKind::Adv => Sym::Adv,
            UnitKind::Det => Sym::Det,
            UnitKind::Vetm => Sym::Vetm,
            UnitKind::Cv => Sym::Cv,
            UnitKind::V => Sym::V,
        }
    }
}

pub type Unit = (UnitKind, String);

const NOUN: &[&str] = &[
    "NNG", "NNP", "NNB", "NR", "NP", "SN", "SL", "SH", "XPN", "XSN", "XR", "W_SERIAL",
];
const CASE_TAGS: &[&str] = &["JKS", "JKC", "JKO", "JKB", "JKV", "JKQ", "JX"];
const VERB_TAGS: &[&str] = &["VV", "VA", "VX", "VCP", "VCN", "XSV", "XSA", "EP"];
const CONJ_WORDS: &[&str] = &["및", "또는", "혹은", "내지"];

fn ref_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| Regex::new(r"⟦R\d+⟧|다음\s*각\s*(?:호|목)|각\s*(?:호|목)").unwrap())
}

fn ph_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| Regex::new(r"\x01(\d+)\x01").unwrap())
}

pub fn tag_of(n: usize, pfx: &str) -> String {
    let digits: String = n
        .to_string()
        .bytes()
        .map(|b| (b'a' + (b - b'0')) as char)
        .collect();
    format!("{pfx}{digits}")
}

pub fn template_of(text: &str) -> (String, Vec<String>, String) {
    let s = text.trim();
    let mut pfx = String::from("Qref");
    while s.contains(&pfx) {
        pfx.push('z');
    }
    if !s.contains('⟦') && !s.contains('호') && !s.contains('목') {
        return (s.to_string(), Vec::new(), pfx);
    }
    let mut refs: Vec<String> = Vec::new();
    let mut ref_idx: HashMap<String, usize> = HashMap::new();
    let body = ref_rx()
        .replace_all(s, |caps: &regex::Captures| {
            let tok = caps.get(0).unwrap().as_str();
            let idx = if let Some(&i) = ref_idx.get(tok) {
                i
            } else {
                let i = refs.len();
                refs.push(tok.to_string());
                ref_idx.insert(tok.to_string(), i);
                i
            };
            format!(" {} ", tag_of(idx, &pfx))
        })
        .into_owned();
    (body, refs, pfx)
}

pub fn units_from_raw(
    raw_tokens: &[RawToken],
    body_char_len: usize,
    refs: &[String],
    pfx: &str,
) -> Option<Vec<Unit>> {
    // Filter first to match Python: [(t.form, t.tag.split("-")[0]) for t in ... if t.start < len(body)]
    let raw: Vec<(&str, &str)> = raw_tokens
        .iter()
        .filter(|t| t.start < body_char_len)
        .map(|t| (t.form.as_str(), t.tag.split('-').next().unwrap_or("")))
        .collect();

    let n_raw = raw.len();
    let n_refs = refs.len();
    let mut toks: Vec<(&str, &str)> = Vec::with_capacity(n_raw);
    let mut k = 0usize;
    while k < n_raw {
        let (form, tag) = raw[k];
        if tag == "SL" && n_refs > 0 && form.len() > pfx.len() && form.starts_with(pfx) {
            let tail = &form[pfx.len()..];
            if !tail.is_empty() && tail.bytes().all(|b| (b'a'..=b'j').contains(&b)) {
                let mut ridx = 0usize;
                let mut overflow = false;
                for b in tail.bytes() {
                    if let Some(next) = ridx
                        .checked_mul(10)
                        .and_then(|v| v.checked_add((b - b'a') as usize))
                    {
                        ridx = next;
                    } else {
                        overflow = true;
                        break;
                    }
                }
                if !overflow && ridx < n_refs {
                    toks.push((refs[ridx].as_str(), "NNP"));
                    k += 1;
                    continue;
                }
            }
        }
        if form == "그"
            && tag == "MM"
            && k + 2 < n_raw
            && raw[k + 1].0 == "밖"
            && matches!(raw[k + 2].1, "JKG" | "JKB")
        {
            if raw[k + 2].1 == "JKG" {
                toks.push(("그 밖의", "CJ"));
            } else {
                toks.push(("그 밖에", "MAG"));
            }
            k += 3;
            continue;
        }
        let adj_tag = if tag == "IC" && matches!(form, "자" | "것" | "곳" | "때") {
            "NNB"
        } else {
            tag
        };
        toks.push((form, adj_tag));
        k += 1;
    }

    let n_toks = toks.len();
    let mut out: Vec<Unit> = Vec::with_capacity(n_toks);
    for (i, &(form, tag)) in toks.iter().enumerate() {
        let prev_kind = out.last().map(|u| u.0);
        if NOUN.contains(&tag) {
            if prev_kind == Some(UnitKind::N) {
                out.last_mut().unwrap().1.push_str(form);
            } else {
                out.push((UnitKind::N, form.to_string()));
            }
        } else if (form == "·" || form == "ㆍ")
            && prev_kind == Some(UnitKind::N)
            && i + 1 < n_toks
            && NOUN.contains(&toks[i + 1].1)
        {
            out.last_mut().unwrap().1.push_str(form);
        } else if tag == "JKG" {
            out.push((UnitKind::Gen, form.to_string()));
        } else if matches!(tag, "JC" | "CJ")
            || (tag == "MAG" && CONJ_WORDS.contains(&form))
            || (tag == "SP" && form == ",")
        {
            out.push((UnitKind::Cj, form.to_string()));
        } else if matches!(tag, "XSV" | "XSA" | "VCP") && prev_kind == Some(UnitKind::N) {
            let last = out.last_mut().unwrap();
            last.0 = UnitKind::V;
            last.1.push_str(form);
        } else if tag == "VX" && prev_kind == Some(UnitKind::Cv) {
            let last = out.last_mut().unwrap();
            last.0 = UnitKind::V;
            last.1.push_str(form);
        } else if VERB_TAGS.contains(&tag) {
            if prev_kind == Some(UnitKind::V) {
                out.last_mut().unwrap().1.push_str(form);
            } else {
                out.push((UnitKind::V, form.to_string()));
            }
        } else if matches!(tag, "ETM" | "EC" | "ETN") && prev_kind == Some(UnitKind::V) {
            let last = out.last_mut().unwrap();
            last.0 = match tag {
                "ETM" => UnitKind::Vetm,
                "EC" => UnitKind::Cv,
                _ => UnitKind::N,
            };
        } else if CASE_TAGS.contains(&tag) {
            out.push((UnitKind::Case, form.to_string()));
        } else if matches!(tag, "MAG" | "MAJ") {
            out.push((UnitKind::Adv, form.to_string()));
        } else if tag == "MM" {
            out.push((UnitKind::Det, form.to_string()));
        } else if tag
            .get(..2)
            .is_some_and(|p| matches!(p, "SS" | "SP" | "SO" | "SE" | "SF" | "SW"))
        {
            continue;
        } else {
            return None;
        }
    }

    if out.iter().any(|u| u.0 == UnitKind::V) {
        return None;
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tree {
    Leaf(String),
    N(Arc<Tree>),
    Det(Arc<Tree>, Arc<Tree>),
    Rel(Arc<Tree>, Arc<Tree>),
    Gen(Arc<Tree>, Arc<Tree>),
    G(Arc<Tree>, Arc<Tree>),
    Conj(Arc<Tree>, Arc<Tree>),
    C(Arc<Tree>, Arc<Tree>),
    Rc(Arc<Tree>, Arc<Tree>),
    Rc0(Arc<Tree>),
    Arg(Arc<Tree>, Arc<Tree>),
    Args(Arc<Tree>, Arc<Tree>),
    Advcl(Arc<Tree>, Arc<Tree>),
    Adv(Arc<Tree>),
    A1(Arc<Tree>),
}

type Cell = Vec<(Sym, Vec<Arc<Tree>>)>;

fn cell_get(cell: &Cell, sym: Sym) -> Option<&[Arc<Tree>]> {
    cell.iter()
        .find(|(s, _)| *s == sym)
        .map(|(_, v)| v.as_slice())
}

fn cell_push_unique(cell: &mut Cell, sym: Sym, tree: Tree, truncated: Option<&mut bool>) -> bool {
    let idx = match cell.iter().position(|(s, _)| *s == sym) {
        Some(i) => i,
        None => {
            cell.push((sym, Vec::new()));
            cell.len() - 1
        }
    };
    let lst = &mut cell[idx].1;
    let arc = Arc::new(tree);
    if !lst.iter().any(|x| *x == arc) {
        if lst.len() < MAX_READINGS {
            lst.push(arc);
            return true;
        }
        if let Some(t) = truncated {
            *t = true;
        }
    }
    false
}

fn unary_rule(sym: Sym) -> Option<(Sym, fn(Arc<Tree>) -> Tree)> {
    match sym {
        Sym::N => Some((Sym::Np, Tree::N)),
        Sym::Vetm => Some((Sym::Rc, Tree::Rc0)),
        Sym::Adv => Some((Sym::Arg, Tree::Adv)),
        Sym::Arg => Some((Sym::Args, Tree::A1)),
        _ => None,
    }
}

fn close(cell: &mut Cell) {
    loop {
        let mut changed = false;
        let syms: Vec<Sym> = cell.iter().map(|(s, _)| *s).collect();
        for sym in syms {
            if let Some((res, ctor)) = unary_rule(sym) {
                let src: Vec<Arc<Tree>> = cell_get(cell, sym).unwrap_or(&[]).to_vec();
                for t in src {
                    let nt = ctor(t);
                    if cell_push_unique(cell, res, nt, None) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
}

const BIN_RULES: &[(Sym, Sym, Sym, fn(Arc<Tree>, Arc<Tree>) -> Tree)] = &[
    (Sym::Det, Sym::Np, Sym::Np, Tree::Det),
    (Sym::Rc, Sym::Np, Sym::Np, Tree::Rel),
    (Sym::G, Sym::Np, Sym::Np, Tree::Gen),
    (Sym::Np, Sym::Gen, Sym::G, Tree::G),
    (Sym::C, Sym::Np, Sym::Np, Tree::Conj),
    (Sym::Np, Sym::Cj, Sym::C, Tree::C),
    (Sym::Args, Sym::Vetm, Sym::Rc, Tree::Rc),
    (Sym::Np, Sym::Case, Sym::Arg, Tree::Arg),
    (Sym::Args, Sym::Arg, Sym::Args, Tree::Args),
    (Sym::Args, Sym::Cv, Sym::Arg, Tree::Advcl),
];

pub fn parse(us: &[Unit]) -> (Vec<Tree>, bool) {
    let n = us.len();
    if n == 0 {
        return (Vec::new(), false);
    }
    let idx = |i: usize, j: usize| i * (n + 1) + j;
    let mut ch: Vec<Cell> = vec![Vec::new(); (n + 1) * (n + 1)];

    for i in 0..n {
        let mut cell = Vec::new();
        cell.push((Sym::from(us[i].0), vec![Arc::new(Tree::Leaf(us[i].1.clone()))]));
        close(&mut cell);
        ch[idx(i, i + 1)] = cell;
    }

    let mut truncated = false;
    for span in 2..=n {
        for i in 0..=(n - span) {
            let j = i + span;
            let mut cell: Cell = Vec::new();
            for m in (i + 1)..j {
                let l_cell = &ch[idx(i, m)];
                let r_cell = &ch[idx(m, j)];
                for &(a, b, res, ctor) in BIN_RULES {
                    let (Some(la), Some(rb)) = (cell_get(l_cell, a), cell_get(r_cell, b)) else {
                        continue;
                    };
                    let pos = match cell.iter().position(|(s, _)| *s == res) {
                        Some(p) => p,
                        None => {
                            cell.push((res, Vec::new()));
                            cell.len() - 1
                        }
                    };
                    let lst = &mut cell[pos].1;
                    for x in la {
                        for y in rb {
                            if lst.len() >= MAX_READINGS {
                                truncated = true;
                                break;
                            }
                            let nt = Arc::new(ctor(x.clone(), y.clone()));
                            if !lst.iter().any(|existing| existing == &nt) {
                                lst.push(nt);
                            }
                        }
                    }
                }
            }
            close(&mut cell);
            ch[idx(i, j)] = cell;
        }
    }

    let out = cell_get(&ch[idx(0, n)], Sym::Np)
        .map(|s| s.iter().map(|a| (**a).clone()).collect())
        .unwrap_or_default();
    (out, truncated)
}

fn insert_mod_field(np_val: Value, key: &str, mod_val: Value) -> Value {
    let mut m = match np_val {
        Value::Object(m) => m,
        other => panic!("expected Object for NP, got {other}"),
    };
    match m.get_mut(key) {
        Some(Value::Array(arr)) => arr.push(mod_val),
        None => {
            m.insert(key.to_string(), Value::Array(vec![mod_val]));
        }
        Some(other) => panic!("expected Array for modifier key {key}, got {other}"),
    }
    Value::Object(m)
}

pub fn to_ir(t: &Tree) -> Value {
    match t {
        Tree::Leaf(s) => Value::String(s.clone()),
        Tree::N(child) => {
            let mut m = Map::new();
            m.insert("head".to_string(), to_ir(child));
            Value::Object(m)
        }
        Tree::Det(mod_, np) => insert_mod_field(to_ir(np), "det", to_ir(mod_)),
        Tree::Rel(mod_, np) => insert_mod_field(to_ir(np), "rel", to_ir(mod_)),
        Tree::Gen(g_node, np) => {
            let inner = match g_node.as_ref() {
                Tree::G(mod_np, _) => to_ir(mod_np),
                other => panic!("expected Tree::G inside Tree::Gen, got {other:?}"),
            };
            insert_mod_field(to_ir(np), "gen", inner)
        }
        Tree::Conj(c_node, right) => {
            let (left_node, op_node) = match c_node.as_ref() {
                Tree::C(ln, on) => (ln, on),
                other => panic!("expected Tree::C inside Tree::Conj, got {other:?}"),
            };
            let op = match op_node.as_ref() {
                Tree::Leaf(s) => s.clone(),
                other => panic!("expected Leaf op in Tree::C, got {other:?}"),
            };
            let mut m = Map::new();
            m.insert("conj".to_string(), Value::String(op));
            m.insert(
                "items".to_string(),
                Value::Array(vec![to_ir(left_node), to_ir(right)]),
            );
            Value::Object(m)
        }
        Tree::Rc0(v) => {
            let mut m = Map::new();
            m.insert("verb".to_string(), to_ir(v));
            m.insert("args".to_string(), Value::Array(Vec::new()));
            Value::Object(m)
        }
        Tree::Rc(args, v) => {
            let mut m = Map::new();
            m.insert("verb".to_string(), to_ir(v));
            m.insert("args".to_string(), to_ir(args));
            Value::Object(m)
        }
        Tree::Args(left, right) => {
            let mut arr = match to_ir(left) {
                Value::Array(a) => a,
                other => panic!("expected Array in Tree::Args, got {other}"),
            };
            arr.push(to_ir(right));
            Value::Array(arr)
        }
        Tree::A1(arg) => Value::Array(vec![to_ir(arg)]),
        Tree::Arg(np, case) => {
            let c_str = match case.as_ref() {
                Tree::Leaf(s) => s.clone(),
                other => panic!("expected Leaf case in Tree::Arg, got {other:?}"),
            };
            let mut m = Map::new();
            m.insert("np".to_string(), to_ir(np));
            m.insert("case".to_string(), Value::String(c_str));
            Value::Object(m)
        }
        Tree::Advcl(args, cv) => {
            let mut m = Map::new();
            m.insert("adv".to_string(), to_ir(cv));
            m.insert("args".to_string(), to_ir(args));
            Value::Object(m)
        }
        Tree::Adv(v) => {
            let mut m = Map::new();
            m.insert("adv".to_string(), to_ir(v));
            Value::Object(m)
        }
        Tree::G(child, _) | Tree::C(child, _) => to_ir(child),
    }
}

pub fn flat(ir: Value) -> Value {
    match ir {
        Value::Array(arr) => Value::Array(arr.into_iter().map(flat).collect()),
        Value::Object(m) => {
            let mut mapped = Map::new();
            for (k, v) in m {
                mapped.insert(k, flat(v));
            }
            if let Some(conj_val) = mapped.get("conj").and_then(|v| v.as_str()).map(str::to_string) {
                let mut items: Vec<Value> = Vec::new();
                let mut ops: Vec<String> = Vec::new();
                if let Some(Value::Array(orig_items)) = mapped.remove("items") {
                    for x in orig_items {
                        let is_pure_conj = match &x {
                            Value::Object(xm) => {
                                xm.contains_key("conj")
                                    && xm.keys().all(|k| k == "conj" || k == "items")
                            }
                            _ => false,
                        };
                        if is_pure_conj {
                            if let Value::Object(mut xm) = x {
                                if let Some(Value::Array(sub_items)) = xm.remove("items") {
                                    items.extend(sub_items);
                                }
                                if let Some(Value::String(sub_op)) = xm.remove("conj") {
                                    ops.push(sub_op);
                                }
                            }
                        } else {
                            items.push(x);
                        }
                    }
                }
                ops.push(conj_val);
                let final_op = ops
                    .into_iter()
                    .filter(|o| o != ",")
                    .last()
                    .unwrap_or_else(|| ",".to_string());
                let mut out = Map::new();
                out.insert("conj".to_string(), Value::String(final_op));
                out.insert("items".to_string(), Value::Array(items));
                Value::Object(out)
            } else {
                Value::Object(mapped)
            }
        }
        other => other,
    }
}

pub fn heads(ir: &Value) -> Vec<String> {
    if let Value::Object(m) = ir {
        if m.contains_key("conj") {
            if let Some(Value::Array(items)) = m.get("items") {
                return items.iter().flat_map(heads).collect();
            }
            return Vec::new();
        }
        if let Some(Value::String(h)) = m.get("head") {
            return vec![h.clone()];
        }
    }
    Vec::new()
}

pub fn np_key(x: &Value) -> String {
    match x {
        Value::String(s) => s.clone(),
        Value::Array(arr) => {
            let parts: Vec<String> = arr.iter().map(np_key).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(m) => {
            let mut kvs: Vec<(&str, &Value)> = m.iter().map(|(k, v)| (k.as_str(), v)).collect();
            kvs.sort_by(|a, b| a.0.cmp(b.0));
            let parts: Vec<String> = kvs
                .into_iter()
                .map(|(k, v)| {
                    if k == "items" {
                        if let Value::Array(arr) = v {
                            let mut sub: Vec<String> = arr.iter().map(np_key).collect();
                            sub.sort();
                            return format!("{k}={}", sub.join(","));
                        }
                    }
                    format!("{k}={}", np_key(v))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        other => other.to_string(),
    }
}

pub fn sub_refs(obj: Value, refs: &[String]) -> Value {
    match obj {
        Value::String(s) => {
            if !s.contains('\x01') {
                return Value::String(s);
            }
            let out = ph_rx()
                .replace_all(&s, |caps: &regex::Captures| {
                    let idx: usize = caps[1].parse().unwrap_or(0);
                    refs.get(idx).map(|r| r.as_str()).unwrap_or("")
                })
                .into_owned();
            Value::String(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(|x| sub_refs(x, refs)).collect()),
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, v) in m {
                out.insert(k, sub_refs(v, refs));
            }
            Value::Object(out)
        }
        other => other,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnalyzeOut {
    pub ok: bool,
    pub why: Option<&'static str>,
    pub readings: Vec<Value>,
    pub heads: Vec<Vec<String>>,
    pub truncated: bool,
    pub keys: Vec<String>,
}

pub fn keys_of(readings: &[Value]) -> Vec<String> {
    let mut set = BTreeSet::new();
    for r in readings {
        set.insert(np_key(r));
    }
    set.into_iter().collect()
}

pub fn analyze_template_with_raw(
    body: &str,
    n_refs: usize,
    pfx: &str,
    raw_tokens: &[RawToken],
) -> AnalyzeOut {
    let phs: Vec<String> = (0..n_refs).map(|i| format!("\x01{i}\x01")).collect();
    let Some(us) = units_from_raw(raw_tokens, body.chars().count(), &phs, pfx) else {
        return AnalyzeOut {
            ok: false,
            why: Some("morph"),
            readings: Vec::new(),
            heads: Vec::new(),
            truncated: false,
            keys: Vec::new(),
        };
    };
    let (trees, trunc) = parse(&us);
    if trees.is_empty() {
        return AnalyzeOut {
            ok: false,
            why: Some("grammar"),
            readings: Vec::new(),
            heads: Vec::new(),
            truncated: false,
            keys: Vec::new(),
        };
    }
    let mut irs: Vec<Value> = Vec::new();
    for t in &trees {
        let x = flat(to_ir(t));
        if !irs.iter().any(|existing| existing == &x) {
            irs.push(x);
        }
    }
    let hds: Vec<Vec<String>> = irs.iter().map(heads).collect();
    let keys = keys_of(&irs);
    AnalyzeOut {
        ok: true,
        why: None,
        readings: irs,
        heads: hds,
        truncated: trunc,
        keys,
    }
}

pub fn instantiate_template(tpl: &AnalyzeOut, refs: &[String]) -> AnalyzeOut {
    if refs.is_empty() || !tpl.ok {
        return tpl.clone();
    }
    let readings: Vec<Value> = tpl
        .readings
        .iter()
        .cloned()
        .map(|r| sub_refs(r, refs))
        .collect();
    let heads: Vec<Vec<String>> = tpl
        .heads
        .iter()
        .map(|hs| {
            hs.iter()
                .map(|s| match sub_refs(Value::String(s.clone()), refs) {
                    Value::String(res) => res,
                    _ => s.clone(),
                })
                .collect()
        })
        .collect();
    let keys = keys_of(&readings);
    AnalyzeOut {
        ok: true,
        why: None,
        readings,
        heads,
        truncated: tpl.truncated,
        keys,
    }
}

pub fn analyze_with_raw(text: &str, raw_tokens: &[RawToken]) -> AnalyzeOut {
    let (body, refs, pfx) = template_of(text);
    let tpl = analyze_template_with_raw(&body, refs.len(), &pfx, raw_tokens);
    instantiate_template(&tpl, &refs)
}

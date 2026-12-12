//! ksem.py IR 단계: `arith_of`, `ir_from_elems`, `analyze_clause`, `analyze_item`, `rank`, `analyze_text`.
//! 결과는 파이썬 dict 와 키·키 순서·값·형이 같은 `V` 입니다.
use crate::dict;
use crate::eval::{self, Kw, Parse, Pooled, Store, Vid, CV};
use crate::grammar::compute_tags;
use crate::karith;
use crate::lexer::{self, clauses, clean, lex_pred, lex_refs, sentences, FORMULA_ONLY, PROVISO};
use crate::py::{self, re, split_ws, strip, V};
use fancy_regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

static DEF_RX: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"^"?(?P<term>[^"]{1,40}?)"?(?:이란|란|이라 함은|라 함은)\s*(?P<body>.*?)(?:을|를)?\s*말한다$"#)
});
static ITEM_END_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:다|것)\.?$"));
static DELETED_ONLY_RX: LazyLock<Regex> = LazyLock::new(|| py::re_full(r"삭제\s*"));

/// `ksem.arith_of(raw, lexed, arith)`: dict 에 덧붙일 (키, 값) 들.
fn arith_of(raw: &str, lexed: &str, arith: &[String]) -> Vec<(String, V)> {
    let mut out = Vec::new();
    let wrap = !karith::has_table(raw);
    let mut exprs: Vec<karith::Expr> = Vec::new();
    for b in arith {
        let e = karith::parse_expr(b, &exprs, wrap);
        exprs.push(e);
    }
    if !exprs.is_empty() {
        let pa = arith
            .iter()
            .zip(exprs.iter())
            .map(|(b, (e, why))| dict! {"text" => V::s(b), "expr" => e.clone().unwrap_or(V::Null), "reason" => V::opt_s(why)})
            .collect();
        out.push(("paren_arith".to_string(), V::List(pa)));
    }
    let calc = karith::phrases(lexed, &exprs);
    if !calc.is_empty() {
        out.push(("calc".to_string(), V::List(calc)));
    }
    let fs = if raw.contains('┌') { karith::formulas(raw) } else { vec![] };
    if !fs.is_empty() {
        out.push(("formulas".to_string(), V::List(fs)));
    }
    out
}

fn np_string(st: &mut Store, k: &Kw, v: Vid) -> String {
    let mut sb = String::new();
    // 파이썬 np_str 은 잘 만든 값에서 늘 str 을 낸다
    assert!(eval::np_str(st, k, &mut sb, v, false), "np_str 실패");
    sb
}

fn str_or_repr(st: &mut Store, v: Vid) -> String {
    let mut sb = String::new();
    st.put_str(&mut sb, v, false);
    sb
}

struct Ir {
    mode: String,
    subj: Option<String>,
    obj: Option<String>,
    verb: String,
    conds: Vec<String>,
    excs: Vec<String>,
    args: Vec<String>,
    deleg: Option<String>,
    n: usize,
    cost: i64,
}

impl Ir {
    fn to_v(&self) -> V {
        dict! {"mod" => V::s(&self.mode), "subj" => V::opt_s(&self.subj), "obj" => V::opt_s(&self.obj), "verb" => V::s(&self.verb),
            "conds" => V::strs(&self.conds), "excs" => V::strs(&self.excs), "args" => V::strs(&self.args),
            "deleg" => V::opt_s(&self.deleg), "n" => V::i(self.n as i64), "cost" => V::i(self.cost)}
    }
}

/// `ksem.ir_from_elems(elems, mod, verb, deleg)`.
fn ir_from_elems(st: &mut Store, k: &Kw, elems: Vid, mode: &str, verb: &str, deleg: &Option<String>) -> Ir {
    let es = st.elems(elems).expect("Elems 는 튜플").to_vec();
    let mut ir = Ir { mode: mode.into(), subj: None, obj: None, verb: verb.into(), conds: vec![], excs: vec![], args: vec![],
        deleg: deleg.clone(), n: es.len(), cost: 0 };
    for e in es {
        let kv = st.elems(e).expect("요소는 (꼬리표, 값)").to_vec();
        assert_eq!(kv.len(), 2, "요소는 (꼬리표, 값)");
        let (kk, v) = (kv[0], kv[1]);
        let kname = st.str_of(kk).expect("꼬리표는 str").to_string();
        if kname == "SUBJ" && ir.subj.is_none() {
            ir.subj = Some(np_string(st, k, v));
        } else if kname == "OBJ" {
            if let Some(o) = &ir.obj {
                ir.args.push(format!("OBJ:{o}"));
            }
            ir.obj = Some(np_string(st, k, v));
        } else if kname == "COND" {
            ir.conds.push(np_string(st, k, v));
        } else if kname == "EXC" {
            ir.excs.push(str_or_repr(st, v));
        } else if kname == "ADV" {
            ir.args.push(str_or_repr(st, v));
        } else {
            let s = np_string(st, k, v);
            ir.args.push(format!("{kname}:{s}"));
        }
    }
    ir
}

fn lattice(words: &[&str]) -> Vec<Vec<(&'static str, String)>> {
    words.iter().map(|w| compute_tags(w)).collect()
}

fn with(base: &[(String, V)], more: Vec<(&str, V)>) -> V {
    let mut d = V::Dict(base.to_vec());
    for (k, v) in more {
        d.set(k, v);
    }
    d
}

/// `ksem.analyze_clause(clause, ctx)` → (ok, 결과).
pub fn analyze_clause(clause: &str) -> (bool, V) {
    let mut arith = Vec::new();
    let lx = lex_refs(clause, Some(&mut arith));
    let s = lx.s.as_str();
    let mut base: Vec<(String, V)> = vec![
        ("refs".into(), V::strs(&lx.refs)),
        ("aliases".into(), V::strs(&lx.aliases)),
        ("paren_excl".into(), V::strs(&lx.excl)),
        ("paren_incl".into(), V::strs(&lx.incl)),
    ];
    base.extend(arith_of(clause, s, &arith));
    let Some(p) = lex_pred(s) else {
        let sp = split_ws(s);
        let tail = sp.last().copied().unwrap_or("");
        return (false, with(&base, vec![("reason", V::s("unknownPredicate")), ("tail", V::s(tail))]));
    };
    if p.mode == "DEF" {
        if let Some(m) = py::search(&DEF_RX, s) {
            let term = m.name("term").unwrap().as_str().trim_matches(['"', ' ']);
            let body = m.name("body").unwrap().as_str();
            let ir = dict! {"mod" => V::s("DEF"), "term" => V::s(term), "body" => V::s(body)};
            return (true, with(&base, vec![("rule", V::s(p.rule)), ("readings", V::i(1)), ("ir", V::List(vec![ir]))]));
        }
    }
    if ["ENUM", "EFFECTIVE", "EXEMPT", "PURPOSE"].contains(&p.mode) && strip(&p.pre).is_empty() {
        let ir = dict! {"mod" => V::s(p.mode), "subj" => V::Null, "obj" => V::Null, "verb" => V::s(&p.verb),
            "conds" => V::List(vec![]), "excs" => V::List(vec![]), "args" => V::List(vec![]), "deleg" => V::opt_s(&p.deleg)};
        return (true, with(&base, vec![("rule", V::s(p.rule)), ("readings", V::i(1)), ("ir", V::List(vec![ir]))]));
    }
    let words = split_ws(&p.pre);
    if words.len() > 60 {
        return (false, with(&base, vec![("rule", V::s(p.rule)), ("reason", V::s("tooLong")), ("words", V::i(words.len() as i64))]));
    }
    let lat = lattice(&words);
    let mut pool = eval::Pooled::take();
    let Pooled { st, k } = &mut pool;
    let (st, k): (&mut Store, &Kw) = (st, k);
    let (vals, trunc) = match eval::parse_eval(st, k, &lat, "S") {
        Parse::No(best) => {
            let (at, tags) = if best < words.len() {
                let mut t: Vec<&str> = lat[best].iter().map(|x| x.0).collect();
                t.sort();
                (words[best], V::strs(&t))
            } else {
                ("", V::List(vec![]))
            };
            return (false, with(&base, vec![("rule", V::s(p.rule)), ("mod", V::s(p.mode)), ("reason", V::s("grammar")),
                ("at", V::s(at)), ("tags", tags)]));
        }
        Parse::Ok(v, t) => (v, t),
    };
    let mut irs: Vec<Ir> = Vec::new();
    let mut seen = HashSet::new();
    for CV { cost, vid } in vals {
        let mut ir = ir_from_elems(st, k, vid, p.mode, &p.verb, &p.deleg);
        ir.cost = cost as i64;
        let key = (ir.mode.clone(), ir.subj.clone(), ir.obj.clone(), ir.verb.clone(), ir.conds.clone(), ir.excs.clone(),
            ir.args.clone(), ir.deleg.clone());
        if seen.insert(key) {
            irs.push(ir);
        }
    }
    if irs.is_empty() {
        return (false, with(&base, vec![("rule", V::s(p.rule)), ("reason", V::s("semantics"))]));
    }
    let best = irs[0].cost;
    let readings: Vec<V> = irs.iter().filter(|r| r.cost == best).map(|r| r.to_v()).collect();
    let alts: Vec<V> = irs.iter().filter(|r| r.cost != best).map(|r| r.to_v()).collect();
    (true, with(&base, vec![("rule", V::s(p.rule)), ("mod", V::s(p.mode)), ("readings", V::i(readings.len() as i64)),
        ("ir", V::List(readings)), ("alt", V::List(alts)), ("readings_truncated", V::Bool(trunc))]))
}

/// `ksem.rank(irs)`: 호 IR 에는 n·subj 가 없으므로 (0, True, repr(r)) 순.
fn rank(mut irs: Vec<V>) -> Vec<V> {
    if irs.len() <= 1 {
        return irs;
    }
    let key = |r: &V| -> (i64, bool, String) {
        let n = match r.get("n") {
            Some(V::Int(i)) => i64::try_from(i.clone()).unwrap_or(i64::MAX),
            _ => 0,
        };
        let subj_none = matches!(r.get("subj"), None | Some(V::Null));
        let mut s = String::new();
        r.repr(&mut s);
        (n, subj_none, s)
    };
    let mut ks: Vec<((i64, bool, String), V)> = irs.drain(..).map(|r| (key(&r), r)).collect();
    ks.sort_by(|a, b| a.0.cmp(&b.0));
    ks.into_iter().map(|x| x.1).collect()
}

/// `ksem.analyze_item(text)` → (ok, 결과).
pub fn analyze_item(text: &str) -> (bool, V) {
    let s = clean(text, false);
    if s.is_empty() {
        return (true, dict! {"rule" => V::s("empty"), "readings" => V::i(1), "ir" => V::List(vec![])});
    }
    if py::is_match(&ITEM_END_RX, &s) && lex_pred(&lex_refs(&s, None).s).is_some() {
        return analyze_clause(s.trim_end_matches('.'));
    }
    let mut arith = Vec::new();
    let lx = lex_refs(s.trim_end_matches(['.', ';', ',', ' ']), Some(&mut arith));
    let ax = arith_of(&s, &lx.s, &arith);
    let refs = V::strs(&lx.refs);
    let words = split_ws(&lx.s);
    let withax = |head: Vec<(&str, V)>, tail: Vec<(&str, V)>| -> V {
        let mut d: Vec<(String, V)> = head.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let mut d2 = V::Dict(std::mem::take(&mut d));
        for (k, v) in &ax {
            d2.set(k, v.clone());
        }
        for (k, v) in tail {
            d2.set(k, v);
        }
        d2
    };
    if words.is_empty() {
        let ir = dict! {"mod" => V::s("ITEM"), "np" => V::s(""), "refs" => refs.clone()};
        return (true, dict! {"rule" => V::s("refOnly"), "readings" => V::i(1), "ir" => V::List(vec![ir]), "refs" => refs});
    }
    if words.len() > 60 {
        return (false, withax(vec![("reason", V::s("tooLong")), ("refs", refs)], vec![]));
    }
    let lat = lattice(&words);
    let mut pool = eval::Pooled::take();
    let Pooled { st, k } = &mut pool;
    let (st, k): (&mut Store, &Kw) = (st, k);
    let (vals, trunc) = match eval::parse_eval(st, k, &lat, "ITEM") {
        Parse::No(best) => {
            let at = if best < words.len() { words[best] } else { "" };
            return (false, withax(vec![("reason", V::s("itemGrammar")), ("refs", refs)], vec![("at", V::s(at))]));
        }
        Parse::Ok(v, t) => (v, t),
    };
    let best = vals.first().map_or(0, |x| x.cost);
    let mut uniq: Vec<(String, V)> = Vec::new(); // (키, ir) — 키는 종류와 값의 repr 로 충분히 구별된다
    let item_np = st.s("item_np");
    let item_cond = st.s("item_cond");
    for CV { cost, vid } in vals {
        if cost != best {
            continue;
        }
        let kx = st.elems(vid).expect("ITEM 값").to_vec();
        let (kind, x) = (kx[0], kx[1]);
        let (uk, ir) = if kind == item_np {
            let np = np_string(st, k, x);
            (format!("np\u{0}{np}"), dict! {"mod" => V::s("ITEM"), "np" => V::s(&np)})
        } else if kind == item_cond {
            let x1 = st.elems(x).expect("Cond 값")[1];
            let cd = np_string(st, k, x1);
            (format!("cond\u{0}{cd}"), dict! {"mod" => V::s("ITEM"), "cond" => V::s(&cd)})
        } else {
            let es = st.elems(x).expect("Elems 값").to_vec();
            let mut el = Vec::new();
            for e in es {
                let two = st.elems(e).filter(|t| t.len() == 2).map(|t| t[1]);
                let mut sb = String::new();
                match two {
                    Some(e1) => {
                        assert!(eval::arg_text(st, k, &mut sb, e1), "arg_text 실패");
                    }
                    None => {
                        st.put_str(&mut sb, e, false);
                    }
                }
                el.push(sb);
            }
            let mut key = String::from("elems");
            for x in &el {
                key.push('\u{0}');
                key.push_str(&x.replace('\u{1}', "\u{1}\u{1}").replace('\u{0}', "\u{1}0"));
            }
            (key, dict! {"mod" => V::s("ITEM"), "elems" => V::strs(&el)})
        };
        if !uniq.iter().any(|u| u.0 == uk) {
            uniq.push((uk, ir));
        }
    }
    if uniq.is_empty() {
        return (false, withax(vec![("reason", V::s("semantics")), ("refs", refs)], vec![]));
    }
    let n = uniq.len();
    let ranked = rank(uniq.into_iter().map(|x| x.1).collect());
    (true, withax(vec![("rule", V::s("item")), ("readings", V::i(n as i64)), ("ir", V::List(ranked)), ("refs", refs)],
        vec![("readings_truncated", V::Bool(trunc))]))
}

/// `ksem.analyze_text(text, article)` → 절 결과 목록.
pub fn analyze_text(text: &str, article: bool) -> Vec<V> {
    let mut out = Vec::new();
    let t = clean(text, article);
    if t.is_empty() || py::is_match(&DELETED_ONLY_RX, &t) {
        return out;
    }
    for (si, sent) in sentences(&t).into_iter().enumerate() {
        if py::is_match(&FORMULA_ONLY, &sent) {
            continue;
        }
        let mut role = "main";
        let mut sent = sent.as_str();
        if let Some(m) = lexer::PROVISO.find(sent).expect("정규식 실행") {
            role = "proviso";
            sent = &sent[m.end()..];
        }
        for (ci, cl) in clauses(sent).into_iter().enumerate() {
            let (ok, mut res) = analyze_clause(&cl);
            res.set("sent", V::i(si as i64));
            res.set("clause", V::i(ci as i64));
            res.set("role", V::s(role));
            res.set("text", V::s(&cl));
            res.set("ok", V::Bool(ok));
            out.push(res);
        }
    }
    let _ = &PROVISO;
    out
}

//! ksem.py IR 단계: `arith_of`, `ir_from_elems`, `analyze_clause`, `analyze_item`, `rank`, `analyze_text`.
//! 결과는 파이썬 dict 와 키·키 순서·값·형이 같은 `V` 입니다.
use crate::dict;
use crate::eval::{self, Kw, Parse, Pooled, Store, Vid, CV};
use crate::grammar::compute_tags;
use crate::karith;
use crate::knorm;
use crate::kterm;
use crate::lexer::{self, clauses, clean, lex_pred, lex_refs, sentences, FORMULA_ONLY, PROVISO};
use crate::py::{self, re, split_ws, strip, V};
use fancy_regex::Regex;
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

static DEF_RX: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"^"?(?P<term>[^"]{1,40}?)"?(?:이란|란|이라 함은|라 함은)\s*(?P<body>.*?)(?:을|를)?\s*말한다$"#)
});
static ITEM_END_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:다|것)\.?$"));
static DELETED_ONLY_RX: LazyLock<Regex> =
    LazyLock::new(|| py::re_full(r"(?:\(\s*)?삭\s*제(?:\s*[,<〈＜\[][^\n]*)?\s*\)?\.?\s*"));
static HEADING_RX: LazyLock<Regex> = LazyLock::new(|| {
    py::re_full(concat!(
        r"(?:제\s*\d+\s*(?:편|장|절|관)(?:\s*의\s*\d+)?(?:\s+[^.。]+)?",
        r"|일반규정|최종규정|총칙|보칙|벌칙|부칙|전문|서문|정의",
        r"|재판관[^.。]*(?:반대의견|별개의견|보충의견|별도의견|소수의견)(?:\([^)]*\))?)"
    ))
});
static ITEM_TRAIL_CONJ_RX: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:[,;]\s*|\s+)(?:또는|및|혹은|그리고)\s*$"));
static INLINE_ITEM_MARK_RX: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?:^|\s+)(?:(?:\d{1,2}|[가-하])\.\s*(?=\S)|\((?:[a-z가-하]|\d{1,2})\)\s+|[a-z]\)\s+)")
});
static PRED_NOUN_RX: LazyLock<Regex> = LazyLock::new(|| re(r"^[가-힣ㆍ·]{2,}$"));
static PRED_STEM_RX: LazyLock<Regex> = LazyLock::new(|| re(r"^[가-힣ㆍ·]{2,}(?:하|되)?$"));
static NOT_PRED_NOUN_RX: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?!(?:[가-힣ㆍ·]+[ㆍ·])?(?:투자|출자|융자|증자|감자)$).*(?:경우|때|것|등|자)$")
});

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

/// `ksem._is_jugeo_noun(words, i)`: '주거나' 가 명사 '주거' + '나' 인가를 앞말로 가른다 (#343).
fn is_jugeo_noun(words: &[&str], i: usize) -> bool {
    if i == 0 || words[i] != "주거나" {
        return false;
    }
    if words[i - 1] == "또는" {
        return i >= 2 && compute_tags(words[i - 2].trim_end_matches(',')).iter().all(|(t, _)| *t != "CONVW");
    }
    compute_tags(words[i - 1]).iter().any(|(t, _)| matches!(*t, "GEN" | "DET"))
}

fn is_neg_naeda(words: &[&str], i: usize) -> bool {
    words[i] == "내지"
        && i + 1 < words.len()
        && (words[i + 1].starts_with("아니")
            || words[i + 1].starts_with("않")
            || words[i + 1].starts_with("못하")
            || words[i + 1].starts_with("못한")
            || words[i + 1].starts_with("못할"))
}

fn lattice(words: &[&str], nouns: &HashSet<String>) -> Vec<Vec<(&'static str, String)>> {
    let t0 = std::time::Instant::now();
    let out = words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            if is_jugeo_noun(words, i) {
                return vec![("CONJNO", "주거".to_string())];
            }
            if is_neg_naeda(words, i) {
                return vec![("CONVW", "내지".to_string())];
            }
            let mut tags = compute_tags(w);
            if nouns.contains(*w) {
                let mut set: BTreeSet<(&'static str, String)> = tags.into_iter().collect();
                set.insert(("N", (*w).to_string()));
                tags = set.into_iter().collect();
            }
            tags
        })
        .collect();
    crate::grammar::TAGGING_NS.fetch_add(
        t0.elapsed().as_nanos() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    out
}

fn pred_coord<'a>(words: Vec<&'a str>, verb: &str) -> (Vec<&'a str>, String) {
    if words.len() < 2
        || !matches!(words[words.len() - 1], "또는" | "및" | "혹은")
        || !py::is_match(&PRED_STEM_RX, verb)
    {
        return (words, verb.to_string());
    }
    let is_noun = |w: &str| -> bool {
        py::is_match(&PRED_NOUN_RX, w)
            && !py::is_match(&NOT_PRED_NOUN_RX, w)
            && compute_tags(w).iter().any(|(t, s)| *t == "N" && s == w)
    };
    let mut i = words.len() - 2;
    if !is_noun(words[i]) {
        return (words, verb.to_string());
    }
    while i > 0 && words[i - 1].ends_with(',') && is_noun(&words[i - 1][..words[i - 1].len() - 1]) {
        i -= 1;
    }
    if i > 0 && compute_tags(words[i - 1]).iter().any(|(t, _)| *t == "GEN") {
        return (words, verb.to_string());
    }
    let joined = format!("{} {verb}", words[i..].join(" "));
    (words[..i].to_vec(), joined)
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
    static EMPTY: LazyLock<HashSet<String>> = LazyLock::new(HashSet::new);
    analyze_clause_with(clause, &EMPTY)
}

fn analyze_clause_with(clause: &str, nouns: &HashSet<String>) -> (bool, V) {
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
        if !sp.is_empty() && sp.len() <= 15 && py::is_match(&HEADING_RX, clause) {
            let ir = dict! {"mod" => V::s("HEADING"), "text" => V::s(clause)};
            return (true, with(&base, vec![("rule", V::s("heading")), ("mod", V::s("HEADING")), ("readings", V::i(1)), ("ir", V::List(vec![ir]))]));
        }
        // 인라인 번호 목록(예: "1. ... 2. ...", "가. ... 나. ...", "(a) ... (b) ...")은 각 항목을 ITEM 문법으로 검증한다.
        // clean()이 맨 앞 "1."/"가."을 이미 떼어냈을 수 있으므로 marks[0].0 > 0이면 앞 조각도 첫 항목으로 포함한다.
        let marks: Vec<(usize, usize)> = INLINE_ITEM_MARK_RX
            .find_iter(clause)
            .filter_map(|m| m.ok().map(|m| (m.start(), m.end())))
            .collect();
        if !marks.is_empty() {
            let mut spans: Vec<(usize, usize)> = Vec::with_capacity(marks.len() + 1);
            if marks[0].0 > 0 {
                spans.push((0, marks[0].0));
            }
            for idx in 0..marks.len() {
                let start = marks[idx].1;
                let end = if idx + 1 < marks.len() { marks[idx + 1].0 } else { clause.len() };
                spans.push((start, end));
            }
            if spans.len() >= 2 || (spans.len() == 1 && marks[0].0 == 0) {
                let mut item_irs = Vec::new();
                let mut all_ok = true;
                for (start, end) in spans {
                    let part = strip(&clause[start..end]);
                    if part.is_empty() {
                        continue;
                    }
                    let (ok, mut v) = analyze_item_inner(part, nouns);
                    if !ok {
                        all_ok = false;
                        break;
                    }
                    if let V::Dict(ref mut kvs) = v {
                        if let Some((_, ir_v)) = kvs.iter().find(|(k, _)| k == "ir") {
                            item_irs.push(ir_v.clone());
                        }
                    }
                }
                if all_ok && !item_irs.is_empty() {
                    let ir = dict! {"mod" => V::s("ITEMS"), "items" => V::List(item_irs)};
                    return (true, with(&base, vec![("rule", V::s("inline_items")), ("mod", V::s("ITEMS")), ("readings", V::i(1)), ("ir", V::List(vec![ir]))]));
                }
            }
        }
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
    let (words, verb) = pred_coord(split_ws(&p.pre), &p.verb);
    if words.len() > 90 {
        return (false, with(&base, vec![("rule", V::s(p.rule)), ("reason", V::s("tooLong")), ("words", V::i(words.len() as i64))]));
    }
    let lat = lattice(&words, nouns);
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
        let mut ir = ir_from_elems(st, k, vid, p.mode, &verb, &p.deleg);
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

fn fixed(s: &str) -> (String, Vec<String>, HashSet<String>) {
    let (t, mut used) = knorm::TABLE.apply(s);
    let mut hit = HashSet::new();
    if !knorm::TABLE.nouns.is_empty() {
        let replaced = t.replace(',', " ");
        for w in split_ws(&replaced) {
            if knorm::TABLE.nouns.contains(w) {
                hit.insert(w.to_string());
            }
        }
    }
    let mut n_used: Vec<String> = hit.iter().map(|w| format!("N:{w}")).collect();
    n_used.sort();
    used.extend(n_used);
    (t, used, hit)
}

fn retry_knorm(cl: &str, si: usize, role: &str) -> Option<Vec<V>> {
    let (t, used, nouns) = fixed(cl);
    if used.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for sent in sentences(&t) {
        let mut r = role;
        let mut s = sent.as_str();
        if let Some(rest) = lexer::strip_proviso(s) {
            r = "proviso";
            s = rest;
        }
        for c in clauses(s) {
            let (ok, mut res) = analyze_clause_with(&c, &nouns);
            if !ok {
                return None;
            }
            res.set("sent", V::i(si as i64));
            res.set("role", V::s(r));
            res.set("text", V::s(&c));
            res.set("ok", V::Bool(true));
            res.set("norm", V::strs(&used));
            out.push(res);
        }
    }
    Some(out)
}

fn retry_kterm(cl: &str, si: usize, role: &str, table: &kterm::TermTable) -> Option<Vec<V>> {
    if table.is_empty() {
        return None;
    }
    let (base_text, knorm_used, mut merged_nouns) = fixed(cl);
    let (t2, mut kb_used) = table.apply(&base_text);
    let kb_nouns = table.match_nouns(&t2);
    if !kb_nouns.is_empty() {
        let mut n_used: Vec<String> = kb_nouns.iter().map(|w| format!("N:{w}")).collect();
        n_used.sort();
        kb_used.extend(n_used);
        merged_nouns.extend(kb_nouns);
    }
    if kb_used.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for sent in sentences(&t2) {
        let mut r = role;
        let mut s = sent.as_str();
        if let Some(rest) = lexer::strip_proviso(s) {
            r = "proviso";
            s = rest;
        }
        for c in clauses(s) {
            let (ok, mut res) = analyze_clause_with(&c, &merged_nouns);
            if !ok {
                return None;
            }
            res.set("sent", V::i(si as i64));
            res.set("role", V::s(r));
            res.set("text", V::s(&c));
            res.set("ok", V::Bool(true));
            if !knorm_used.is_empty() {
                res.set("norm", V::strs(&knorm_used));
            }
            res.set("kb_term", V::strs(&kb_used));
            out.push(res);
        }
    }
    Some(out)
}

fn retry_with_table(cl: &str, si: usize, role: &str, table: &kterm::TermTable) -> Option<Vec<V>> {
    if let Some(out) = retry_knorm(cl, si, role) {
        return Some(out);
    }
    retry_kterm(cl, si, role, table)
}

/// `ksem.analyze_item(text)` → (ok, 결과).
pub fn analyze_item(text: &str) -> (bool, V) {
    analyze_item_with_table(text, &kterm::TABLE)
}

/// 이미 `clean(text, false)` 를 거친 정규화 호·목 문자열을 중복 `clean` 없이 분석한다.
pub fn analyze_cleaned_item(cleaned: &str) -> (bool, V) {
    analyze_cleaned_item_with_table(cleaned, &kterm::TABLE)
}

/// 지정한 `kterm::TermTable`로 호·목을 분석한다(게이트 및 단위 테스트용).
pub fn analyze_item_with_table(text: &str, table: &kterm::TermTable) -> (bool, V) {
    let s = clean(text, false);
    analyze_cleaned_item_with_table(&s, table)
}

fn analyze_cleaned_item_with_table(s: &str, table: &kterm::TermTable) -> (bool, V) {
    static EMPTY: LazyLock<HashSet<String>> = LazyLock::new(HashSet::new);
    let (ok, res) = analyze_item_inner(s, &EMPTY);
    if ok {
        return (ok, res);
    }
    let (t, used, mut merged_nouns) = fixed(s);
    if !used.is_empty() {
        let (ok2, mut res2) = analyze_item_inner(&t, &merged_nouns);
        if ok2 {
            res2.set("norm", V::strs(&used));
            return (true, res2);
        }
    }
    if !table.is_empty() {
        let (t2, mut kb_used) = table.apply(&t);
        let kb_nouns = table.match_nouns(&t2);
        if !kb_nouns.is_empty() {
            let mut n_used: Vec<String> = kb_nouns.iter().map(|w| format!("N:{w}")).collect();
            n_used.sort();
            kb_used.extend(n_used);
            merged_nouns.extend(kb_nouns);
        }
        if !kb_used.is_empty() {
            let (ok3, mut res3) = analyze_item_inner(&t2, &merged_nouns);
            if ok3 {
                if !used.is_empty() {
                    res3.set("norm", V::strs(&used));
                }
                res3.set("kb_term", V::strs(&kb_used));
                return (true, res3);
            }
        }
    }
    (ok, res)
}

fn analyze_item_inner(s: &str, nouns: &HashSet<String>) -> (bool, V) {
    if s.is_empty() {
        return (true, dict! {"rule" => V::s("empty"), "readings" => V::i(1), "ir" => V::List(vec![])});
    }
    if py::is_match(&ITEM_END_RX, s) && lex_pred(&lex_refs(s, None).s).is_some() {
        return analyze_clause_with(s.trim_end_matches('.'), nouns);
    }
    let s_clean = py::sub(&ITEM_TRAIL_CONJ_RX, s.trim_end_matches(['.', ';', ',', ' ']), "", 1);
    let mut arith = Vec::new();
    let lx = lex_refs(&s_clean, Some(&mut arith));
    let ax = arith_of(s, &lx.s, &arith);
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
    if words.len() > 90 {
        return (false, withax(vec![("reason", V::s("tooLong")), ("refs", refs)], vec![]));
    }
    let lat = lattice(&words, nouns);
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
    analyze_text_with_table(text, article, &kterm::TABLE)
}

/// 이미 `clean(text, article)` 를 거친 정규화 문장 문자열을 중복 `clean` 없이 분석한다.
pub fn analyze_cleaned_text(cleaned: &str) -> Vec<V> {
    analyze_cleaned_text_with_table(cleaned, &kterm::TABLE)
}

/// 지정한 `kterm::TermTable`로 문장 목록을 분석한다(게이트 및 단위 테스트용).
pub fn analyze_text_with_table(text: &str, article: bool, table: &kterm::TermTable) -> Vec<V> {
    let t = clean(text, article);
    analyze_cleaned_text_with_table(&t, table)
}

fn analyze_cleaned_text_with_table(t: &str, table: &kterm::TermTable) -> Vec<V> {
    let mut out = Vec::new();
    if t.is_empty() || py::is_match(&DELETED_ONLY_RX, t) {
        return out;
    }
    for (si, sent) in sentences(t).into_iter().enumerate() {
        if py::is_match(&FORMULA_ONLY, &sent) {
            continue;
        }
        let mut role = "main";
        let mut sent = sent.as_str();
        if let Some(rest) = lexer::strip_proviso(sent) {
            role = "proviso";
            sent = rest;
        }
        for (ci, cl) in clauses(sent).into_iter().enumerate() {
            let (ok, mut res) = analyze_clause(&cl);
            if !ok {
                if let Some(mut again) = retry_with_table(&cl, si, role, table) {
                    for (k, x) in again.iter_mut().enumerate() {
                        let cnum = if k == 0 { ci } else { 1000 * (ci + 1) + k };
                        x.set("clause", V::i(cnum as i64));
                    }
                    out.extend(again);
                    continue;
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_improvements_parse_cleanly() {
        let clauses = [
            "위원회는 필요하다고 인정하는 경우 수시로 또는 서면으로 개최할 수 있다.",
            "그 행위자를 벌하는 외에 그 법인에게도 벌금형을 과한다.",
            "관계 기관의 장은 지도·점검을 한 후에 그 결과를 보고하여야 한다.",
            "사업자는 또한 필요한 조치를 하여야 한다.",
            "제1항에 따라 주파수할당을 받은 자가 그 대가를 내지 아니한 경우에는 할당을 취소할 수 있다.",
            "시장은 지장을 주지 아니하는 범위에서 이를 허가할 수 있다.",
            "회사는 주식의 분할 또는 병합을 결의할 수 있다.",
            "제3장 보칙",
            "(삭 제, 2009. 12. 24)",
            "(2026.7.21. 개정)",
            "&lt;개정 2013.7.25&gt;",
            "현역복무기간은 포함된다고 보아야 할 것이다.",
            "그러므로 이를 국민투표에 붙이지 아니하는 것은 재량권을 일탈·남용하는 것이다.",
            "피고가 2022. 5. 31. 원고에 대하여 한 부지급처분을 각 취소한다.",
            "피고들은 원고에게 각 금 4,307,692원을 지급하라.",
            "이 지원에 관한 사항은 관계법령에 특별한 규정이 있는 경우를 제외하고는 이 조례로 정하는 바에 따른다.",
            "시장은 공유재산과 물품 등을 무상으로 대부·사용 및 수익하게 할 수 있다.",
            "관리담당은 정기 또는 수시로 책임구역을 지정하여 순찰제를 시행한다.",
            "회원국들은 본 최종의정서에 대한 승인을 사무총장에게 가능한 한 신속히 통고하여야 한다.",
            "대통령의 국민투표부의행위는 자유재량행위이지만, 헌법의 한계를 준수하여야 한다.",
            "청구인이 행정심판을 청구하였으나, 위원회는 이를 기각하였다.",
            "이 사건 처분은 위법·부당함.",
            "피고인들은 각 무죄.",
            "법령의 규정에 따라 처분을 취소한 사례.",
            "청구인은 기한 내에 자료를 제출할 것.",
            "그리고 이 규정은 당사국에 적용한다.",
            "및 제12조부터 제14조까지에서 규정한 사항 외에 필요한 사항은 경찰청장이 정한다.",
            "직권으로 또는 협회의 제안을 검토한 결과 필요성이 인정되는 경우에는 정비를 요청할 수 있다.",
            "야간이나 또는 가시도가 감소된 때에는 식별표장은 조명될 수 있다.",
            "제19조제1항제1호 및 같은 조 제2항부터 제4항까지 및 제8항을 준용한다.",
            "1. 근무방법 등을 표준화하여 수행 2. 교육훈련의 강화 및 비번활동의 최소화",
            "<단서조항 삭제 2015.9.30.>",
            "재판관 김○○의 반대의견",
            "최종규정",
        ];
        for s in clauses {
            let out = analyze_text(s, false);
            for c in &out {
                assert_eq!(c.get("ok"), Some(&V::Bool(true)), "파싱 실패: {s} -> {:?}", c);
            }
        }
        let items = [
            "주식의 분할 또는 병합",
            "제11조제1항에 따라 주파수할당을 받은 자가 그 대가를 내지 아니한 경우",
            "세부품명 기준으로 거래정지를 2회 이상 받았거나 또는 최근 2년간 거래정지를 4회 이상 받은 경우",
            "체약국의 영역 내에 있는 선박, 또는",
        ];
        for it in items {
            let (ok, res) = analyze_item(it);
            assert!(ok, "호/목 파싱 실패: {it} -> {:?}", res);
        }
    }
}


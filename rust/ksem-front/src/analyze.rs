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
    re(concat!(
        r#"^(?:(?:이|같은)\s*(?:법|영|규칙|조례|편|장|절|관|조|항)(?:\s*(?:및|과|와)\s*(?:이|같은)?\s*(?:법|영|규칙|조례|편|장|절|관|조|항|⟦R\d+⟧))?\s*에서\s*(?:사용하는\s*)?)?"#,
        r#"(?:["“](?P<qterm>[^"”]{1,40})["”]|(?P<term>[^"“”]{1,40}?))\s*"#,
        r#"(?:이란|란|이라\s*함은|라\s*함은)\s*(?P<body>.*?)(?:을|를)?\s*말한다$"#,
    ))
});
static ITEM_END_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:다|것)\.?$"));
static DELETED_ONLY_RX: LazyLock<Regex> =
    LazyLock::new(|| py::re_full(r"(?:\(\s*)?(?:본문|단서|전문)?\s*삭\s*제(?:\s*[,<〈＜\[\(][^\n]*)?\s*\)?\.?\s*"));
static HEADING_RX: LazyLock<Regex> = LazyLock::new(|| {
    py::re_full(concat!(
        r"(?:제\s*\d+\s*(?:편|장|절|관|부|조)(?:\s*의\s*\d+)?(?:\s+[^.。]+)?",
        r"|일반규정|최종규정|총칙|보칙|벌칙|부칙|전문|서문|정의",
        r"|【(?:청구취지|항소취지|상고취지|주문|이유)[^】]*】(?:\s*\d+\.\s*(?:청구취지|항소취지|상고취지))?",
        r"|(?:청구취지|항소취지|상고취지)",
        r"|재판관[^.。]*(?:반대의견|별개의견|보충의견|별도의견|소수의견|위헌의견|합헌의견)(?:\([^)]*\))?)"
    ))
});
static ITEM_TRAIL_CONJ_RX: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:[,;]\s*|\s+)(?:또는|및|혹은|그리고)\s*$"));
static INLINE_ITEM_MARK_RX: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?:^|\s+)(?:(?:\d{1,2}|[가-하])\.\s*(?=\S)|\((?:[a-z가-하]|\d{1,2})\)\s*(?=\S)|(?:\d{1,2}|[a-z가-하])\)\s*(?=\S)|[ㅇ○]\s+(?=\S))")
});
static PRED_NOUN_RX: LazyLock<Regex> = LazyLock::new(|| re(r"^[가-힣ㆍ·]{2,}$"));
static PRED_STEM_RX: LazyLock<Regex> = LazyLock::new(|| re(r"^[가-힣ㆍ·]{2,}(?:하|되)?$"));
static NOT_PRED_NOUN_RX: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?!(?:[가-힣ㆍ·]+[ㆍ·])?(?:투자|출자|융자|증자|감자)$).*(?:경우|때|것|등|자)$")
});
static TRUNC_ADNOM_SUBJ_RX: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?:^|\s)(?:끝나|지나|어긋나|만나|나타나|드러나|일어나|벗어나|태어나|늘어나|불어나|살아나|깨어나|솟아나|생겨나|물러나|밀려나|끌려나|쫓겨나|빠져나|흘러나|새어나|거듭나|생각나|기억나|하려|되려|으려)$")
});
const BOUNDARY_KWS: &[&str] = &["이상", "이하", "초과", "미만"];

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

fn is_com_rel_head(w: &str) -> bool {
    matches!(
        w.trim_end_matches([',', ';']),
        "같은" | "같이" | "같거나" | "같으면" | "같아" | "같아서"
            | "다른" | "달리" | "다르거나" | "다르면" | "달라" | "달라서"
            | "동일한" | "동일하게" | "동일하거나" | "동일하면"
            | "유사한" | "유사하게" | "유사하거나" | "유사하면"
            | "비슷한" | "비슷하게" | "동등한" | "동등하게" | "대등한" | "대등하게"
            | "관련된" | "관련한" | "관련하여" | "관련하여는" | "관련하여서는" | "관련해서" | "관련해서는"
            | "관련되는" | "관련있는" | "관련없는"
            | "관계된" | "관계있는" | "관계없는" | "관계없이" | "상관없이" | "무관한" | "무관하게"
            | "연관된" | "연계된" | "연계하여" | "결합된" | "결합하여" | "연동된"
            | "함께" | "더불어" | "아울러" | "나란히"
            | "별도로" | "별개로" | "구분하여" | "구분되는" | "분리하여" | "분리된"
            | "비교하여" | "대비하여" | "병행하여" | "협의하여" | "합의하여"
    )
}

fn is_deictic_law_unit(stem: &str) -> bool {
    matches!(
        stem,
        "법" | "영" | "규칙" | "조례" | "훈령" | "예규" | "고시"
            | "조" | "항" | "호" | "목" | "장" | "절" | "편" | "관"
            | "표" | "별표" | "별지" | "부칙" | "전단" | "후단" | "본문" | "단서"
    )
}

fn followed_by_com_rel(words: &[&str], i: usize) -> bool {
    let Some(&next) = words.get(i + 1) else {
        return false;
    };
    if next.trim_end_matches([',', ';']) == "같은" {
        if let Some(&next2) = words.get(i + 2) {
            let w2 = next2.trim_end_matches([',', ';', '.']);
            if is_deictic_law_unit(w2)
                || compute_tags(w2)
                    .iter()
                    .any(|(_, stem)| is_deictic_law_unit(stem))
            {
                return false;
            }
        }
    }
    if is_com_rel_head(next) {
        return true;
    }
    if let Some(&next2) = words.get(i + 2) {
        let next_tags = compute_tags(next);
        let is_adv_mid = next_tags.iter().any(|(t, _)| matches!(*t, "ADVW" | "INS"))
            && !next_tags.iter().any(|(t, _)| *t == "CONJN");
        if is_adv_mid && is_com_rel_head(next2) {
            return true;
        }
    }
    false
}

fn followed_by_bare_deung(words: &[&str], i: usize) -> bool {
    words
        .get(i + 1)
        .is_some_and(|n| n.trim_end_matches([',', ';']) == "등")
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
            let explicit_noun = nouns.contains(*w);
            if explicit_noun {
                let mut set: BTreeSet<(&'static str, String)> = tags.into_iter().collect();
                set.insert(("N", (*w).to_string()));
                tags = set.into_iter().collect();
            }
            if followed_by_bare_deung(words, i)
                && tags.iter().any(|(t, s)| *t == "N" && s == w)
                && tags.iter().any(|(t, _)| *t == "CONJN")
            {
                tags.retain(|(t, _)| *t != "CONJN");
            }
            if followed_by_com_rel(words, i) && tags.iter().any(|(t, _)| *t == "CONJN") {
                let mut set: BTreeSet<(&'static str, String)> = BTreeSet::new();
                for (t, stem) in tags {
                    if t == "CONJN" {
                        set.insert(("COM", stem));
                    } else if t != "N" || explicit_noun {
                        set.insert((t, stem));
                    }
                }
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

fn ir_contains_text(ir: &Ir, needle: &str) -> bool {
    ir.subj.as_deref().is_some_and(|s| s.contains(needle))
        || ir.obj.as_deref().is_some_and(|s| s.contains(needle))
        || ir.verb.contains(needle)
        || ir.conds.iter().any(|s| s.contains(needle))
        || ir.excs.iter().any(|s| s.contains(needle))
        || ir.args.iter().any(|s| s.contains(needle))
}

fn str_preserves_com_stem(s: &str, stem: &str) -> bool {
    if stem.is_empty() {
        return true;
    }
    if s.starts_with("COM:") && s.contains(stem) {
        return true;
    }
    let mut from = 0usize;
    while let Some(rel) = s[from..].find(stem) {
        let after = from + rel + stem.len();
        let rest = s[after..].trim_start_matches([')', ']']);
        if rest.starts_with('와') || rest.starts_with('과') {
            return true;
        }
        from = from + rel + stem.chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn ir_preserves_com_stem(ir: &Ir, stem: &str) -> bool {
    ir.subj.as_deref().is_some_and(|s| str_preserves_com_stem(s, stem))
        || ir.obj.as_deref().is_some_and(|s| str_preserves_com_stem(s, stem))
        || str_preserves_com_stem(&ir.verb, stem)
        || ir.conds.iter().any(|s| str_preserves_com_stem(s, stem))
        || ir.excs.iter().any(|s| str_preserves_com_stem(s, stem))
        || ir.args.iter().any(|s| str_preserves_com_stem(s, stem))
}

fn has_lost_com_relation(words: &[&str], readings: &[&Ir]) -> bool {
    if readings.is_empty() {
        return false;
    }
    for (i, &w) in words.iter().enumerate() {
        if !followed_by_com_rel(words, i) {
            continue;
        }
        let tags = compute_tags(w);
        let Some((_, stem)) = tags.iter().find(|(t, _)| *t == "CONJN") else {
            continue;
        };
        let preserved = readings.iter().any(|ir| ir_preserves_com_stem(ir, stem));
        if !preserved {
            return true;
        }
    }
    false
}

fn extract_boundary_tokens(lexed: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    for tok in split_ws(lexed) {
        let cleaned = tok.trim_matches(['│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼', '─', ',', ';', '.']);
        for &kw in BOUNDARY_KWS {
            if cleaned == kw && !found.contains(&kw) {
                found.push(kw);
            }
        }
    }
    found
}

fn pred_coord<'a>(words: Vec<&'a str>, verb: &str) -> (Vec<&'a str>, String) {
    let verb_ok = verb.is_empty() || py::is_match(&PRED_STEM_RX, verb);
    if !verb_ok || words.is_empty() {
        return (words, verb.to_string());
    }
    let last = words[words.len() - 1];
    // 끝 어절이 CONJNO(예: "선임이나 위촉하여서는 아니된다", "법률이나 대통령령으로 정한다")인 술어·위임 병렬
    if compute_tags(last).iter().any(|(t, _)| *t == "CONJNO")
        && (words.len() < 2 || !compute_tags(words[words.len() - 2]).iter().any(|(t, _)| *t == "GEN"))
    {
        let joined = if verb.is_empty() { last.to_string() } else { format!("{last} {verb}") };
        return (words[..words.len() - 1].to_vec(), joined);
    }
    if words.len() < 2 || !matches!(last, "또는" | "및" | "혹은") {
        return (words, verb.to_string());
    }
    let is_noun = |w: &str| -> bool {
        py::is_match(&PRED_NOUN_RX, w)
            && !py::is_match(&NOT_PRED_NOUN_RX, w)
            && compute_tags(w).iter().any(|(t, s)| *t == "N" && s == w)
    };
    let mut i = words.len();
    let mut joined_parts: Vec<&str> = Vec::new();
    while i >= 2 && matches!(words[i - 1], "또는" | "및" | "혹은") {
        let mut j = i - 2;
        if !is_noun(words[j]) {
            break;
        }
        while j > 0 && words[j - 1].ends_with(',') && is_noun(&words[j - 1][..words[j - 1].len() - 1]) {
            j -= 1;
        }
        if j > 0 && compute_tags(words[j - 1]).iter().any(|(t, _)| *t == "GEN") {
            break;
        }
        joined_parts.splice(0..0, words[j..i].iter().copied());
        i = j;
    }
    if joined_parts.is_empty() {
        return (words, verb.to_string());
    }
    let joined = if verb.is_empty() {
        joined_parts.join(" ")
    } else {
        format!("{} {verb}", joined_parts.join(" "))
    };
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
        // 절단된 1음절 용언 어간(예: "...할 수 있", "...기준으로 한")이 아닌 경우에만
        // 조약 도입절(S) 또는 명사구·항목형 절(ITEM)을 Earley 문법으로 엄격히 검증한다.
        let truncated_stem = matches!(tail, "있" | "없" | "하" | "되" | "며" | "고" | "한" | "된");
        if !sp.is_empty() && sp.len() <= 90 && !truncated_stem {
            let trimmed_s = s.trim_end_matches([' ', ',', ':', ';', '"', '\'', '”', '’', '」', '』']);
            let words_l = split_ws(trimmed_s);
            let is_leadin_cue = s.trim_end().ends_with([',', ':'])
                || matches!(
                    tail.trim_end_matches([',', ':', ';']),
                    "목적상" | "한" | "불구하고" | "조건으로" | "포함하여" | "통하여" | "위하여" | "관하여" | "대하여" | "의하여" | "따라"
                );
            if is_leadin_cue && !words_l.is_empty() && words_l.len() <= 90 {
                let lat = lattice(&words_l, nouns);
                let mut pool = eval::Pooled::take();
                let Pooled { st, k } = &mut pool;
                if let Parse::Ok(vals, trunc) = eval::parse_eval(st, k, &lat, "S") {
                    let mut irs: Vec<Ir> = Vec::new();
                    let mut seen = HashSet::new();
                    for CV { cost, vid } in vals {
                        let mut ir = ir_from_elems(st, k, vid, "LEADIN", "", &None);
                        ir.cost = cost as i64;
                        let key = (ir.mode.clone(), ir.subj.clone(), ir.obj.clone(), ir.verb.clone(), ir.conds.clone(), ir.excs.clone(), ir.args.clone(), ir.deleg.clone());
                        if seen.insert(key) {
                            irs.push(ir);
                        }
                    }
                    irs.sort_by_key(|r| r.cost);
                    if !irs.is_empty() {
                        let best = irs[0].cost;
                        let top: Vec<V> = irs.iter().filter(|r| r.cost == best).map(|r| r.to_v()).collect();
                        let mut extra = vec![
                            ("rule", V::s("leadin")),
                            ("mod", V::s("LEADIN")),
                            ("readings", V::i(top.len() as i64)),
                            ("ir", V::List(top)),
                        ];
                        if trunc {
                            extra.push(("readings_truncated", V::Bool(true)));
                        }
                        return (true, with(&base, extra));
                    }
                }
            }
            let (ok_item, mut res_item) = analyze_item_inner(clause, nouns);
            if ok_item {
                if let V::Dict(ref mut kvs) = res_item {
                    let mut item_ir = None;
                    let mut item_readings = None;
                    let mut item_alt = None;
                    let mut item_trunc = false;
                    for (k, v) in std::mem::take(kvs) {
                        match k.as_str() {
                            "ir" => item_ir = Some(v),
                            "readings" => item_readings = Some(v),
                            "alt" => item_alt = Some(v),
                            "readings_truncated" => item_trunc = matches!(v, V::Bool(true)),
                            _ => {}
                        }
                    }
                    if let Some(ir_v) = item_ir {
                        let ir_list = match ir_v {
                            V::List(xs) => xs,
                            other => vec![other],
                        };
                        if !ir_list.is_empty() && ir_list.iter().all(|el| matches!(el, V::Dict(_))) {
                            let readings = item_readings
                                .unwrap_or_else(|| V::i(ir_list.len() as i64));
                            let mut extra = vec![
                                ("rule", V::s("item_clause")),
                                ("mod", V::s("ITEM")),
                                ("readings", readings),
                                ("ir", V::List(ir_list)),
                            ];
                            if let Some(alt_v) = item_alt {
                                extra.push(("alt", alt_v));
                            }
                            if item_trunc {
                                extra.push(("readings_truncated", V::Bool(true)));
                            }
                            return (true, with(&base, extra));
                        }
                    }
                }
            }
        }
        return (false, with(&base, vec![("reason", V::s("unknownPredicate")), ("tail", V::s(tail))]));
    };
    if p.mode == "DEF" {
        if let Some(m) = py::search(&DEF_RX, s) {
            let term = m
                .name("qterm")
                .or_else(|| m.name("term"))
                .unwrap()
                .as_str()
                .trim_matches(['"', '“', '”', ' ']);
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
        let trunc_subj_penalty = if ir
            .subj
            .as_deref()
            .is_some_and(|sj| py::is_match(&TRUNC_ADNOM_SUBJ_RX, sj))
        {
            100
        } else {
            0
        };
        ir.cost = cost as i64 + trunc_subj_penalty;
        let key = (ir.mode.clone(), ir.subj.clone(), ir.obj.clone(), ir.verb.clone(), ir.conds.clone(), ir.excs.clone(),
            ir.args.clone(), ir.deleg.clone());
        if seen.insert(key) {
            irs.push(ir);
        }
    }
    irs.sort_by_key(|r| r.cost);
    if irs.is_empty() {
        return (false, with(&base, vec![("rule", V::s(p.rule)), ("reason", V::s("semantics"))]));
    }
    let best = irs[0].cost;
    if irs
        .iter()
        .filter(|r| r.cost == best)
        .all(|r| r.subj.as_deref().is_some_and(|sj| py::is_match(&TRUNC_ADNOM_SUBJ_RX, sj)))
    {
        return (false, with(&base, vec![("rule", V::s(p.rule)), ("reason", V::s("semantics"))]));
    }
    let top_irs: Vec<&Ir> = irs.iter().filter(|r| r.cost == best).collect();
    if has_lost_com_relation(&words, &top_irs) {
        return (false, with(&base, vec![("rule", V::s(p.rule)), ("mod", V::s(p.mode)), ("reason", V::s("relationLost"))]));
    }
    let b_kws = extract_boundary_tokens(s);
    if !b_kws.is_empty()
        && !top_irs
            .iter()
            .any(|ir| b_kws.iter().all(|kw| ir_contains_text(ir, kw)))
    {
        return (false, with(&base, vec![("rule", V::s(p.rule)), ("mod", V::s(p.mode)), ("reason", V::s("boundaryMismatch"))]));
    }
    let readings: Vec<V> = top_irs.iter().map(|r| r.to_v()).collect();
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

/// 지정한 `kterm::TermTable`로 호·목을 분석한다(게이트 및 단위 테스트용).
/// 이미 `clean(text, false)` 를 거친 정규화 호·목 문자열을 중복 `clean` 없이 분석한다.
pub fn analyze_cleaned_item(cleaned: &str) -> (bool, V) {
    analyze_cleaned_item_with_table(cleaned, &kterm::TABLE)
}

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
    let sents = sentences(s);
    if sents.len() > 1 && py::is_match(&ITEM_END_RX, s) {
        let mut all_ok = true;
        let mut first_rule: Option<String> = None;
        let mut first_ir: Option<Vec<V>> = None;
        let mut first_readings: V = V::i(1);
        let mut first_trunc = false;
        let mut merged_refs: Vec<String> = Vec::new();
        let mut extra_clauses: Vec<V> = Vec::new();
        let mut first_fail: Option<V> = None;
        for (si, sent) in sents.iter().enumerate() {
            let is_proviso = py::is_match(&PROVISO, sent);
            let body = py::sub(&PROVISO, sent, "", 1);
            for cl in clauses(&body) {
                let cl = cl.trim_end_matches('.');
                if cl.is_empty() || cl.len() >= s.len() {
                    continue;
                }
                let (ok_c, res_c) = analyze_clause_with(cl, nouns);
                if let Some(V::List(rs)) = res_c.get("refs") {
                    for rv in rs {
                        if let V::Str(rs_str) = rv {
                            merged_refs.push(rs_str.clone());
                        }
                    }
                }
                if !ok_c {
                    all_ok = false;
                    if first_fail.is_none() {
                        first_fail = Some(res_c);
                    }
                    continue;
                }
                if first_ir.is_none() {
                    if let Some(V::Str(r)) = res_c.get("rule") {
                        first_rule = Some(r.clone());
                    }
                    if let Some(V::List(irs)) = res_c.get("ir") {
                        first_ir = Some(irs.clone());
                    }
                    if let Some(rd) = res_c.get("readings") {
                        first_readings = rd.clone();
                    }
                    first_trunc = matches!(res_c.get("readings_truncated"), Some(V::Bool(true)));
                } else {
                    let mut c_out = res_c;
                    c_out.set("sent", V::i(si as i64));
                    c_out.set("role", V::s(if is_proviso { "proviso" } else { "main" }));
                    extra_clauses.push(c_out);
                }
            }
        }
        if all_ok {
            if let (Some(rule), Some(ir)) = (first_rule, first_ir) {
                let mut out = dict! {
                    "rule" => V::s(&rule),
                    "readings" => first_readings,
                    "ir" => V::List(ir),
                    "refs" => V::strs(&merged_refs)
                };
                if first_trunc {
                    out.set("readings_truncated", V::Bool(true));
                }
                if !extra_clauses.is_empty() {
                    out.set("extra_clauses", V::List(extra_clauses));
                }
                return (true, out);
            }
        }
        if let Some(fail_res) = first_fail {
            return (false, fail_res);
        }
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
        if !lx.aliases.is_empty() {
            d2.set("aliases", V::strs(&lx.aliases));
        }
        if !lx.excl.is_empty() {
            d2.set("paren_excl", V::strs(&lx.excl));
        }
        if !lx.incl.is_empty() {
            d2.set("paren_incl", V::strs(&lx.incl));
        }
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
        return (true, withax(vec![("rule", V::s("refOnly")), ("readings", V::i(1)), ("ir", V::List(vec![ir])), ("refs", refs)], vec![]));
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
    let b_kws = extract_boundary_tokens(&lx.s);
    if !b_kws.is_empty() {
        let all_kept = uniq.iter().any(|(_, ir_v)| {
            let mut dumped = String::new();
            ir_v.dumps(&mut dumped);
            b_kws.iter().all(|kw| dumped.contains(kw))
        });
        if !all_kept {
            return (false, withax(vec![("reason", V::s("boundaryMismatch")), ("refs", refs)], vec![]));
        }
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

fn is_empty_meta_clause(cl: &str) -> bool {
    if cl.contains('┌') || cl.contains('├') || cl.contains('└') || cl.contains("───") {
        return true;
    }
    let lx = lex_refs(cl, None);
    if !lx.refs.is_empty() || !lx.aliases.is_empty() || !lx.excl.is_empty() || !lx.incl.is_empty() {
        return false;
    }
    !lx.s.chars().any(|c| c.is_alphanumeric())
}

fn split_comma_chunks(cl: &str, max_words: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for seg in cl.split(|c| c == ',' || c == ';') {
        let seg = strip(seg);
        if seg.is_empty() {
            continue;
        }
        let sw = seg.split_whitespace().count();
        if cur_w > 0 && cur_w + sw > max_words {
            chunks.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        if !cur.is_empty() {
            cur.push_str(", ");
        }
        cur.push_str(seg);
        cur_w += sw;
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

fn analyze_long_piece(part: &str, si: usize, role: &str, table: &kterm::TermTable, depth: u8) -> Option<Vec<V>> {
    let part = strip(part);
    if part.is_empty() {
        return Some(Vec::new());
    }
    let (ok, mut res) = analyze_clause(part);
    if ok {
        res.set("sent", V::i(si as i64));
        res.set("role", V::s(role));
        res.set("text", V::s(part));
        res.set("ok", V::Bool(true));
        return Some(vec![res]);
    }
    if res.get("reason") == Some(&V::s("tooLong")) && depth < 2 {
        return retry_long_clause_inner(part, si, role, table, depth + 1);
    }
    if let Some(again) = retry_with_table(part, si, role, table) {
        return Some(again);
    }
    let (ok2, mut res2) = analyze_item_with_table(part, table);
    if ok2 {
        res2.set("sent", V::i(si as i64));
        res2.set("role", V::s(role));
        res2.set("text", V::s(part));
        res2.set("ok", V::Bool(true));
        return Some(vec![res2]);
    }
    None
}

fn retry_long_clause(cl: &str, si: usize, role: &str, table: &kterm::TermTable) -> Option<Vec<V>> {
    retry_long_clause_inner(cl, si, role, table, 0)
}

fn retry_long_clause_inner(cl: &str, si: usize, role: &str, table: &kterm::TermTable, depth: u8) -> Option<Vec<V>> {
    // 1. 인라인 번호 목록(1) ... 2) ..., 가. ... 나. ..., (1) ... (2) ...)으로 분할 시도
    let marks: Vec<(usize, usize)> = INLINE_ITEM_MARK_RX
        .find_iter(cl)
        .filter_map(|m| m.ok().map(|m| (m.start(), m.end())))
        .collect();
    if marks.len() >= 2 {
        let mut spans: Vec<(usize, usize)> = Vec::with_capacity(marks.len() + 1);
        if marks[0].0 > 0 {
            spans.push((0, marks[0].0));
        }
        for idx in 0..marks.len() {
            let start = marks[idx].1;
            let end = if idx + 1 < marks.len() { marks[idx + 1].0 } else { cl.len() };
            spans.push((start, end));
        }
        let mut out = Vec::new();
        let mut all_ok = true;
        for (start, end) in spans {
            let Some(sub) = analyze_long_piece(&cl[start..end], si, role, table, depth) else {
                all_ok = false;
                break;
            };
            out.extend(sub);
        }
        if all_ok && !out.is_empty() {
            return Some(out);
        }
    }
    // 2. 무쉼표 연결어미 경계 분할 시도
    let parts = lexer::clauses_long(cl);
    if parts.len() >= 2 {
        let mut out = Vec::new();
        let mut all_ok = true;
        for p in parts {
            let Some(sub) = analyze_long_piece(&p, si, role, table, depth) else {
                all_ok = false;
                break;
            };
            out.extend(sub);
        }
        if all_ok && !out.is_empty() {
            return Some(out);
        }
    }
    // 3. 쉼표/세미콜론 균형 분할 시도 (최대 55어절 단위, 모든 조각이 문법 검증을 통과해야 채택)
    let chunks = split_comma_chunks(cl, 55);
    if chunks.len() >= 2 {
        let mut out = Vec::new();
        for ch in chunks {
            let Some(sub) = analyze_long_piece(&ch, si, role, table, depth + 1) else {
                return None;
            };
            out.extend(sub);
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

/// 이미 `clean(text, article)` 를 거친 정규화 문장 문자열을 중복 `clean` 없이 분석한다.
pub fn analyze_cleaned_text(cleaned: &str) -> Vec<V> {
    analyze_cleaned_text_with_table(cleaned, &kterm::TABLE)
}

/// GPU 배치 선행 워밍용: 정규화된 조문/항 문자열에서 1차 절 품사 격자 `(start_sym, tags)` 를 추출한다.
pub(crate) fn collect_primary_lattices_from_cleaned_text(t: &str, out: &mut Vec<(usize, Vec<Vec<usize>>)>) {
    if t.is_empty() || py::is_match(&DELETED_ONLY_RX, t) {
        return;
    }
    static EMPTY: LazyLock<HashSet<String>> = LazyLock::new(HashSet::new);
    let tab = &*crate::grammar::TABLES;
    let s_sid = tab.sym_id["S"];
    for sent in sentences(t) {
        if py::is_match(&FORMULA_ONLY, &sent) {
            continue;
        }
        let mut s = sent.as_str();
        if let Some(rest) = lexer::strip_proviso(s) {
            s = rest;
        }
        for cl in clauses(s) {
            let lx = lex_refs(&cl, None);
            let Some(p) = lex_pred(&lx.s) else {
                continue;
            };
            if ["ENUM", "EFFECTIVE", "EXEMPT", "PURPOSE"].contains(&p.mode) && strip(&p.pre).is_empty() {
                continue;
            }
            let (words, _) = pred_coord(split_ws(&p.pre), &p.verb);
            if words.len() < 6 || words.len() > 63 {
                continue;
            }
            let lat = lattice(&words, &EMPTY);
            let tags = lat
                .iter()
                .map(|c| c.iter().map(|(tg, _)| tab.sym_id[*tg]).collect())
                .collect();
            out.push((s_sid, tags));
        }
    }
}

/// GPU 배치 선행 워밍용: 정규화된 호/목 문자열에서 1차 `ITEM` 품사 격자를 추출한다.
pub(crate) fn collect_primary_lattices_from_cleaned_item(s: &str, out: &mut Vec<(usize, Vec<Vec<usize>>)>) {
    if s.is_empty() {
        return;
    }
    if py::is_match(&ITEM_END_RX, s) && lex_pred(&lex_refs(s, None).s).is_some() {
        collect_primary_lattices_from_cleaned_text(s.trim_end_matches('.'), out);
        return;
    }
    static EMPTY: LazyLock<HashSet<String>> = LazyLock::new(HashSet::new);
    let s_clean = py::sub(&ITEM_TRAIL_CONJ_RX, s.trim_end_matches(['.', ';', ',', ' ']), "", 1);
    let lx = lex_refs(&s_clean, None);
    let words = split_ws(&lx.s);
    if words.len() < 6 || words.len() > 63 {
        return;
    }
    let tab = &*crate::grammar::TABLES;
    let item_sid = tab.sym_id["ITEM"];
    let lat = lattice(&words, &EMPTY);
    let tags = lat
        .iter()
        .map(|c| c.iter().map(|(tg, _)| tab.sym_id[*tg]).collect())
        .collect();
    out.push((item_sid, tags));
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
                if res.get("reason") == Some(&V::s("unknownPredicate")) && is_empty_meta_clause(&cl) {
                    continue;
                }
                if res.get("reason") == Some(&V::s("tooLong"))
                    || (res.get("reason") == Some(&V::s("unknownPredicate")) && cl.split_whitespace().count() > 90)
                {
                    if let Some(mut split_out) = retry_long_clause(&cl, si, role, table) {
                        for (k, x) in split_out.iter_mut().enumerate() {
                            let cnum = if k == 0 { ci } else { 1000 * (ci + 1) + k };
                            x.set("clause", V::i(cnum as i64));
                        }
                        out.extend(split_out);
                        continue;
                    }
                }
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

    fn dump_v(v: &V) -> String {
        let mut s = String::new();
        v.dumps(&mut s);
        s
    }

    #[test]
    fn issue_439_from_until_direction_preserved() {
        // 1. 시작일(부터) + 이내 부사어
        let r1 = dump_v(&analyze_text("사업자는 사업 개시일부터 20일 이내에 신청하여야 한다.", false)[0]);
        assert!(r1.contains("사업 개시일부터 20일 이내에"), "부터 유실: {r1}");
        assert!(!r1.contains("사업 개시일에 20일 이내에"), "에 오변환: {r1}");

        // 2. 조건절(부터 ... 지나면)
        let r2 = dump_v(&analyze_text("공고한 날부터 14일이 지나면 효력이 발생한다.", false)[0]);
        assert!(r2.contains("공고한 날부터 14일이 지나면"), "조건절 부터 유실: {r2}");

        // 3. 관형절(까지 지급받는)
        let r3 = dump_v(&analyze_text("2015년 12월 31일까지 지급받는 소득에 적용한다.", false)[0]);
        assert!(r3.contains("2015년 12월 31일까지 지급받는"), "관형절 까지 유실: {r3}");
        assert!(!r3.contains("2015년 12월 31일에 지급받는"), "에 오변환: {r3}");

        // 4. 최상위 날짜 구간(FROM / UNTIL 분리)
        let r4 = dump_v(&analyze_text("2023년 1월 1일부터 2023년 12월 31일까지 세액을 감면한다.", false)[0]);
        assert!(r4.contains("FROM:2023년 1월 1일"), "FROM 누락: {r4}");
        assert!(r4.contains("UNTIL:2023년 12월 31일"), "UNTIL 누락: {r4}");
        assert!(!r4.contains("DAT:2023년"), "DAT 합류 잔존: {r4}");

        // 5. 금액 범위(8천만원부터 ... 금액까지의 범위)
        let r5 = dump_v(&analyze_text(
            "8천만원부터 대통령령으로 정하는 금액까지의 범위에서 공제한다.",
            false,
        )[0]);
        assert!(r5.contains("8천만원부터"), "금액 하한 부터 유실: {r5}");
        assert!(r5.contains("금액까지의 범위"), "금액 상한 까지 유실: {r5}");

        // 6. 보조사 결합형(부터는·까지는·까지만)도 TOP 주어로 빠지지 않고 FROM·UNTIL 유지
        let r6 = dump_v(&analyze_text("2023년 1월 1일부터는 2026년 12월 31일까지는 세액을 감면한다.", false)[0]);
        assert!(r6.contains("FROM:2023년 1월 1일"), "부터는 FROM 누락: {r6}");
        assert!(r6.contains("UNTIL:2026년 12월 31일"), "까지는 UNTIL 누락: {r6}");
        assert!(!r6.contains("\"subj\": \"2026년 12월 31일까지\""), "까지는 TOP 주어 오분류: {r6}");
    }

    #[test]
    fn issue_440_adnominal_kkeutnaneun_not_subject() {
        let out = &analyze_text(
            "그 다음 과세연도의 개시일부터 4년 이내에 끝나는 과세연도까지 세액을 감면한다.",
            false,
        )[0];
        assert_eq!(out.get("ok"), Some(&V::Bool(true)));
        let irs = match out.get("ir") {
            Some(V::List(xs)) => xs,
            _ => panic!("ir 목록 없음"),
        };
        assert!(!irs.is_empty());
        for ir in irs {
            assert_ne!(ir.get("subj"), Some(&V::s("끝나")), "잘못된 주어 '끝나': {:?}", ir);
            let d = dump_v(ir);
            assert!(
                d.contains("4년 이내에 끝나는 과세연도"),
                "기간 관형절-명사 결합 깨짐: {d}"
            );
        }
        assert!(
            irs.iter()
                .any(|ir| dump_v(ir).contains("UNTIL:그 다음 과세연도의 개시일부터 4년 이내에 끝나는 과세연도")),
            "시작일 포함 관형절 읽기 누락: {:?}",
            irs
        );

        // 지나다 관형형('지나는')도 주어로 잘리지 않음
        let out2 = dump_v(&analyze_text("개시일부터 5년 이내에 끝나는 사업연도에 적용한다.", false)[0]);
        assert!(!out2.contains("\"subj\": \"끝나\""), "{out2}");
        let out3 = dump_v(&analyze_text("고시일부터 1년이 지나는 날까지 효력을 가진다.", false)[0]);
        assert!(!out3.contains("\"subj\": \"지나\""), "{out3}");
        assert!(out3.contains("지나는 날"), "{out3}");

        // 경계 시험: '어긋나는'·'만나는'은 관형형으로, '하나'·'안테나'는 명사+보조사 '는(TOP)'을 그대로 유지
        let eog = dump_v(&analyze_text("이 법에 어긋나는 규정은 효력을 가지지 아니한다.", false)[0]);
        assert!(eog.contains("어긋나는 규정") && !eog.contains("\"subj\": \"어긋나\""), "{eog}");
        let man = dump_v(&analyze_text("도로와 철도가 만나는 지점에 표지를 설치한다.", false)[0]);
        assert!(man.contains("만나는 지점") && !man.contains("\"subj\": \"만나\""), "{man}");
        let one_out = &analyze_text("하나는 본부에 두고 다른 하나는 지부에 둔다.", false)[0];
        let one_d = dump_v(one_out);
        assert!(one_d.contains("\"subj\": \"하나\""), "명사 '하나' 주어 오분류: {one_d}");
        let ant_d = dump_v(&analyze_text("안테나는 옥상에 설치한다.", false)[0]);
        assert!(ant_d.contains("\"subj\": \"안테나\""), "명사 '안테나' 주어 오분류: {ant_d}");
    }

    #[test]
    fn issue_441_junggwa_chogwa_and_table_boundaries_preserved() {
        // 1. 조세특례제한법 제1조 전체 원문 재현
        let s1 = "이 법은 조세(租稅)의 감면 또는 중과(重課) 등 조세특례와 이의 제한에 관한 사항을 규정하여 과세(課稅)의 공평을 도모하고 조세정책을 효율적으로 수행함으로써 국민경제의 건전한 발전에 이바지함을 목적으로 한다";
        let out1 = &analyze_text(s1, false)[0];
        assert_eq!(out1.get("ok"), Some(&V::Bool(true)));
        let d1 = dump_v(out1);
        assert!(d1.contains("중과 등 조세특례"), "중과 보존 실패: {d1}");
        assert!(!d1.contains("또는 중)"), "중과 절단 잔존: {d1}");

        // 2. 법인세법 제55조제1항 표 전체 ITEM 재현
        let item_tbl = "내국법인의 경우(제60조의2제1항제1호에 해당하는 내국법인의 경우는 제외한다) [수식] ┌───────┬───────────────────────────┐ │과세표준 │세율 │ ├───────┼───────────────────────────┤ │2억원 이하 │과세표준의 100분의 10 │ ├───────┼───────────────────────────┤ │2억원 초과 │2천만원 + (2억원을 초과하는 금액의 100분의 20) │ │200억원 이하 │ │ ├───────┼───────────────────────────┤ │200억원 초과 │39억8천만원 + (200억원을 초과하는 금액의 100분의 22) │ │3천억원 이하 │ │ ├───────┼───────────────────────────┤ │3천억원 초과 │655억8천만원 + (3천억원을 초과하는 금액의 100분의 25) │ └───────┴───────────────────────────┘ [수식]";
        let (ok2, res2) = analyze_item(item_tbl);
        assert!(ok2, "표 ITEM 파싱 실패: {:?}", res2);
        let d2 = dump_v(&res2);
        assert!(d2.contains("초과"), "초과 누락: {d2}");
        assert!(!d2.contains("초 및"), "초과 -> '초 및' 절단 잔존: {d2}");
        assert!(!d2.contains("초) 및"), "초과 -> '초) 및' 절단 잔존: {d2}");

        // 3. '미만'이 '미 + 만(TOP)'으로 절단되지 않고, '성과 등'·'학과 등'과 '성과 본' 병렬을 모두 구분
        let (ok3, res3) = analyze_item("1억원 이상 2억원 미만");
        assert!(ok3);
        let d3 = dump_v(&res3);
        assert!(d3.contains("미만") && !d3.contains("\"미\""), "{d3}");

        let d_deung = dump_v(&analyze_text("장관은 연구의 성과 등 필요한 사항을 평가한다.", false)[0]);
        assert!(d_deung.contains("성과 등") && !d_deung.contains("성 및"), "{d_deung}");
        let d_conj = dump_v(&analyze_text("자는 부의 성과 본을 따른다.", false)[0]);
        assert!(d_conj.contains("(부의 성 및 본)") || d_conj.contains("부의 (성 및 본)"), "{d_conj}");
    }

    #[test]
    fn issue_442_comparative_relational_comitative_gwa_wa_preserved() {
        // 1. 소득세법 제37조제6항 실제 문장 (단일 읽기에서 '해당 가상자산과 같은' 보존)
        let s1 = "제1항제3호에도 불구하고 대통령령으로 정하는 사유로 2027년 1월 1일 이후 취득하는 가상자산의 실제 취득가액을 확인하기 곤란한 경우에는 해당 가상자산과 같은 종류의 가상자산 전체의 양도에 따른 필요경비를 그 가상자산 전체의 총양도가액에 100분의 50 이하의 범위에서 대통령령으로 정하는 비율을 곱한 금액으로 할 수 있다";
        let out1 = &analyze_text(s1, false)[0];
        assert_eq!(out1.get("ok"), Some(&V::Bool(true)));
        let d1 = dump_v(out1);
        assert!(d1.contains("해당 가상자산과 같은 종류의"), "비교 기준 유실: {d1}");
        assert!(!d1.contains("해당 가상자산 및 같은"), "병렬 오변환 잔존: {d1}");

        // 2. 국세기본법 제5조의2제3항 실제 문장 (동률 최상위 읽기 모두 '및 관련된' 배제)
        let s2 = "제2항에 따라 전자신고 또는 전자청구된 경우 과세표준신고 또는 과세표준수정신고와 관련된 서류 중 대통령령으로 정하는 서류에 대해서는 대통령령으로 정하는 바에 따라 10일의 범위에서 제출기한을 연장할 수 있다";
        let out2 = &analyze_text(s2, false)[0];
        assert_eq!(out2.get("ok"), Some(&V::Bool(true)));
        let irs2 = match out2.get("ir") {
            Some(V::List(xs)) => xs,
            _ => panic!("ir 목록 없음"),
        };
        assert!(!irs2.is_empty());
        for ir in irs2 {
            let d = dump_v(ir);
            assert!(!d.contains("과세표준수정신고 및 관련된"), "병렬 동률 잔존: {d}");
            assert!(
                d.contains("과세표준수정신고와 관련된") || d.contains("과세표준수정신고)와 관련된"),
                "관계 표현 누락: {d}"
            );
        }

        // 3. 동반('함께')·관계('관련하여')·차이('다른'·'동일한') 회귀
        for (sent, must_have, must_not) in [
            ("신청인은 신청서와 함께 서류를 제출하여야 한다.", "신청서와 함께", "신청서 및 함께"),
            ("납세자는 과세표준과 관련하여 자료를 제출할 수 있다.", "과세표준과 관련하여", "과세표준 및 관련하여"),
            ("종전과 다른 기준으로 산정할 수 있다.", "종전과 다른 기준", "종전 및 다른"),
            ("거주자와 동일한 세율을 적용한다.", "거주자와 동일한 세율", "거주자 및 동일한"),
            (
                "제1항에 따른 포상금 지급과 관련된 업무를 담당하는 공무원은 신고자 또는 자료 제공자의 신원 등 신고 또는 제보와 관련된 사항을 그 목적 외의 용도로 사용하거나 타인에게 제공 또는 누설해서는 아니 된다.",
                "제보))와 관련된",
                "제보 및 관련된",
            ),
            (
                "이하 이 조에서 같다)과 관련하여 지급받는 보수에 대해서 적용한다.",
                "같다)와 관련하여",
                "같다) 및 관련하여",
            ),
        ] {
            let out = &analyze_text(sent, false)[0];
            assert_eq!(out.get("ok"), Some(&V::Bool(true)), "{sent}");
            let d = dump_v(out);
            assert!(d.contains(must_have), "{sent} -> {d}");
            assert!(!d.contains(must_not), "{sent} -> {d}");
        }

        // 4. 지시 관형사 '같은 법/조/항/호/표' 앞 과/와는 병렬(CONJN) 읽기가 소실되지 않고 최상위 읽기에 보존됨
        let deictic = dump_v(&analyze_text("제1호의 금액과 같은 호의 가산세를 합산한다.", false)[0]);
        assert!(
            deictic.contains("(⟦R0⟧의 금액 및 같은 호의 가산세)"),
            "지시 '같은 호' 병렬 읽기 소실: {deictic}"
        );
    }

    #[test]
    fn issue_477_residual_failures_resolved() {
        // (1) 전각 부호·개정이력 꼬리·빈/부호 조각 정리
        for empty in [
            "(6쪽중 제1쪽)",
            "(앞쪽)",
            "삭제 (2011.8.5)",
            "<본조개정 2014.12.30>",
            "<제8조에서 이동 2020.03.10>",
        ] {
            let out = analyze_text(empty, false);
            assert!(out.is_empty(), "빈/개정이력 조각은 건너뛰어야 함: {empty} -> {:?}", out);
        }
        let fullwidth = "장관은 필요한 조치를 취할 수 있다． <본항개정 2021-05-01>";
        let out_fw = analyze_text(fullwidth, false);
        assert_eq!(out_fw.len(), 1);
        assert_eq!(out_fw[0].get("ok"), Some(&V::Bool(true)), "전각/본항개정 실패: {:?}", out_fw);

        // (2) CONJW/DET/CONJNO(-으나·-하나·누구나·다음·동) 및 술어 병렬 보강
        for sent in [
            "당사국은 필요한 경우 규정을 적용 또는 준용한다.",
            "위원의 선임이나 위촉하여서는 아니 된다.",
            "누구나 신청서를 제출할 수 있다.",
            "청구인은 신청을 하였으나 위원회는 이를 기각하였다.",
            "원고가 소를 제기하였으나 피고는 이를 다투지 아니하였다.",
            "제1항에도 불구하고 필요한 경우에는 다음 사항을 정할 수 있다.",
            "어느 당사국이든 동 규정을 준수하여야 한다.",
            "관계 기관의 장은 계획을 수립하거나 또는 변경하는 경우 이를 통보하여야 한다.",
        ] {
            let out = analyze_text(sent, false);
            assert!(!out.is_empty(), "결과 비어 있음: {sent}");
            for c in &out {
                assert_eq!(c.get("ok"), Some(&V::Bool(true)), "문법 보강 실패: {sent} -> {:?}", c);
            }
        }

        // (3) 90어절 초과 장문 절 분할 (인라인 번호 목록 & 무쉼표 연결어미)
        let long_inline = "이 협정의 목적상 다음 각 호의 용어를 정의한다 1) 체약국의 권한 있는 당국이 지정한 기관 및 관련 위원회의 업무 수행과 관리에 관한 기준 및 절차를 성실하게 준수하여야 한다 2) 관계 기관의 장은 협정의 이행을 위하여 필요한 자료와 정보를 정기적으로 수집하고 이를 관련 당국에 제출하여야 한다 3) 당사국은 이 협정의 원활한 시행을 위하여 필요한 행정적 지원과 기술적 협력을 지속적으로 제공하여야 한다 4) 각 당사국은 협정에 따른 의무의 이행 여부를 정기적으로 점검하고 필요한 경우 개선 조치를 마련하여 시행하여야 한다 5) 관계 중앙행정기관의 장은 필요한 경우 관련 위원회의 심의를 거쳐 세부적인 운영 기준과 절차를 정할 수 있다";
        assert!(long_inline.split_whitespace().count() > 90);
        let out_inline = analyze_text(long_inline, false);
        assert!(out_inline.len() >= 5, "인라인 분할 실패: {:?}", out_inline);
        for c in &out_inline {
            assert_eq!(c.get("ok"), Some(&V::Bool(true)), "인라인 장문 실패: {:?}", c);
        }

        let long_loose = "시장과 도지사는 지역의 균형 있는 발전과 주민의 복리 증진을 위하여 필요한 종합적인 시책을 수립하고 이를 성실하게 시행하여야 하며 관계 중앙행정기관의 장과 협의하여 필요한 재원을 확보하고 관련 법령에 따라 적정하게 예산을 편성하여야 하고 매년 그 추진 실적을 평가하여 결과를 의회에 보고하여야 하며 주민의 의견을 수렴하여 정책에 반영하고 지속적인 개선 방안을 마련하여 이를 공개하여야 하고 관계 기관의 장은 이러한 시책의 원활한 추진을 위하여 필요한 행정적 및 재정적 지원을 적극적으로 제공하여야 하며 관련 기관은 필요한 자료를 신속하게 제출하여야 하고 시장은 필요한 경우 관계 전문가의 의견을 들을 수 있으며 위원회는 그 결과를 심의하여 관련 기관에 통보하여야 하고 그 결과를 정책 수립에 반영하여야 한다.";
        assert!(long_loose.split_whitespace().count() > 95);
        let out_loose = analyze_text(long_loose, false);
        assert!(out_loose.len() >= 2, "무쉼표 장문 분할 실패: {:?}", out_loose);
        for c in &out_loose {
            assert_eq!(c.get("ok"), Some(&V::Bool(true)), "무쉼표 장문 실패: {:?}", c);
        }

        // (4) Round 2 보강: 빈 [] / [수식] 꼬리 / 마을·가을·겨울 / 위하여만·통해·있어 / 단독 '인' / 재결 사례 / 판결 / LEADIN·ITEM 절 / 절단문 거부
        for sent in [
            "시장은 이를 지원할 수 있다.[]",
            "제1항에 따른 기준은 다음과 같다 [수식]",
            "시장은 마을 및 지역 발전을 위하여 예산을 지원할 수 있다.",
            "당사국은 협정의 이행을 위하여만 자료를 사용하여야 한다.",
            "그러한 인 또는 당국은 필요한 조치를 취하여야 한다.",
            "공무원은 금품을 수수 및 요구 또는 약속해서는 아니 된다.",
            "법령의 규정에 따라 처분을 취소한 재결 사례.",
            "원고의 청구를 기각하는 판결 및 가집행선고.",
            "이 협정의 목적상,",
            "당사국 간의 상호 협력에 관한 사항",
        ] {
            let out = analyze_text(sent, false);
            assert!(!out.is_empty(), "결과 비어 있음: {sent}");
            for c in &out {
                assert_eq!(c.get("ok"), Some(&V::Bool(true)), "Round 2 보강 실패: {sent} -> {:?}", c);
                let Some(V::List(irs)) = c.get("ir") else {
                    panic!("ir 리스트 누락: {sent} -> {:?}", c);
                };
                assert!(!irs.is_empty(), "ir 비어 있음: {sent} -> {:?}", c);
                assert!(
                    irs.iter().all(|el| matches!(el, V::Dict(_))),
                    "item_clause 등 ir 원소는 반드시 Dict여야 함(이중 리스트 금지): {sent} -> {:?}",
                    irs
                );
            }
        }
        // item_clause 경로 단언: rule == "item_clause" 일 때 ir 원소가 Dict이고 readings 가 ir 길이와 정합해야 한다 (#489)
        let ic_out = analyze_text("당사국 간의 상호 협력에 관한 사항", false);
        assert_eq!(ic_out.len(), 1);
        assert_eq!(ic_out[0].get("rule"), Some(&V::s("item_clause")));
        let Some(V::List(ic_irs)) = ic_out[0].get("ir") else {
            panic!("item_clause ir 누락: {:?}", ic_out[0]);
        };
        assert!(!ic_irs.is_empty() && ic_irs.iter().all(|el| matches!(el, V::Dict(_))));
        assert_eq!(ic_out[0].get("readings"), Some(&V::i(ic_irs.len() as i64)));
        // 절단 조각('...있', '...한')은 억지로 채우지 않고 실패로 유지한다
        for trunc in [
            "질병관리청장이 인정하는 경우 이를 조정할 수 있",
            "적발된 날을 기준으로 한",
        ] {
            let out = analyze_text(trunc, false);
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].get("ok"), Some(&V::Bool(false)), "절단 조각이 오파싱됨: {trunc} -> {:?}", out);
        }
    }

    #[test]
    fn issue_486_sfc_nhrck_nominal_and_bullets() {
        for sent in [
            "나이 등을 이유로 승진에서 배제한 것은 평등권 침해의 차별행위에 해당.",
            "ㅇ 주식회사 감사인지정 1년 ㅇ 공인회계사 경고 및 직무연수 2시간",
            "○ 인권침해 여부 조사 및 시정 권고",
        ] {
            let out = analyze_text(sent, false);
            assert!(!out.is_empty(), "결과 비어 있음: {sent}");
            for c in &out {
                assert_eq!(c.get("ok"), Some(&V::Bool(true)), "#486 보강 실패: {sent} -> {:?}", c);
            }
        }
    }

    #[test]
    fn issue_486_bare_gyeongu_stays_cond() {
        // 조사 없는 '경우'/'때' 조건절이 뒤따르는 목적어·주어에 흡수되지 않고 conds 로 남아야 한다.
        let s = "사업시행자는 다음 각 호의 어느 하나에 해당하는 경우 상대적 불확지공탁을 할 수 있다.";
        let out = analyze_text(s, false);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].get("ok"), Some(&V::Bool(true)));
        let irs = match out[0].get("ir") {
            Some(V::List(xs)) => xs,
            other => panic!("ir 목록 기대: {other:?}"),
        };
        assert_eq!(irs[0].get("obj"), Some(&V::s("상대적 불확지공탁")));
        let conds = match irs[0].get("conds") {
            Some(V::List(xs)) => xs,
            other => panic!("conds 목록 기대: {other:?}"),
        };
        assert!(!conds.is_empty(), "경우 조건절이 conds 로 추출되어야 함: {:?}", irs[0]);
        // '경우 등' 같은 명사 쓰임도 여전히 파싱되어야 한다.
        let s2 = "관계 기관의 장은 필요한 경우 등의 자료를 제출하여야 한다.";
        let out2 = analyze_text(s2, false);
        assert_eq!(out2[0].get("ok"), Some(&V::Bool(true)), "경우 등 파싱 실패: {out2:?}");
        // item_clause 폴백의 ir 원소는 중첩 리스트가 아니라 Dict 여야 klaw-rec 가 실패하지 않는다.
        let s3 = "당사국 간의 상호 협력에 관한 사항";
        let out3 = analyze_text(s3, false);
        assert_eq!(out3[0].get("ok"), Some(&V::Bool(true)));
        if let Some(V::List(xs)) = out3[0].get("ir") {
            for item in xs {
                assert!(matches!(item, V::Dict(_)), "item_clause ir 원소가 Dict 아님: {item:?}");
            }
        } else {
            panic!("ir 목록 기대: {:?}", out3[0]);
        }
    }

    #[test]
    fn analyze_item_preserves_paren_excl_633() {
        // #633: 호 단위의 괄호 제외 단서가 analyze_item 결과의 paren_excl에 보존되어야 한다
        let (ok, res) = analyze_item("신고인(제2조에 해당하는 자는 제외한다)");
        assert!(ok, "호 분석 실패: {res:?}");
        let excl = match res.get("paren_excl") {
            Some(V::List(xs)) => xs,
            other => panic!("paren_excl 누락: {other:?} (res={res:?})"),
        };
        assert!(!excl.is_empty(), "paren_excl 비어 있음: {res:?}");
    }
    fn issue_640_def_scope_prefix_and_multi_sentence_item() {
        // 1) 범위 접두어 + 따옴표 정의
        let out1 = analyze_text(r#"이 법에서 "전역용어"란 국가 전력망 설비를 말한다."#, false);
        assert_eq!(out1.len(), 1);
        assert_eq!(out1[0].get("ok"), Some(&V::Bool(true)), "{out1:?}");
        let ir1 = match out1[0].get("ir") {
            Some(V::List(xs)) => &xs[0],
            other => panic!("ir 기대: {other:?}"),
        };
        assert_eq!(ir1.get("mod"), Some(&V::s("DEF")));
        assert_eq!(ir1.get("term"), Some(&V::s("전역용어")));
        assert_eq!(ir1.get("body"), Some(&V::s("국가 전력망 설비")));

        // 2) 범위 접두어 + 무인용어 정의
        let out2 = analyze_text("이 법에서 무인용어란 지역 배전망 설비를 말한다.", false);
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0].get("ok"), Some(&V::Bool(true)), "{out2:?}");
        let ir2 = match out2[0].get("ir") {
            Some(V::List(xs)) => &xs[0],
            other => panic!("ir 기대: {other:?}"),
        };
        assert_eq!(ir2.get("mod"), Some(&V::s("DEF")));
        assert_eq!(ir2.get("term"), Some(&V::s("무인용어")));
        assert_eq!(ir2.get("body"), Some(&V::s("지역 배전망 설비")));

        // 3) 범위 접두어('이 항에서') + 인용 포함 정의
        let out3 = analyze_text(r#"이 항에서 "전용구역"이란 제1항의 관할 구역을 말한다."#, false);
        assert_eq!(out3.len(), 1);
        assert_eq!(out3[0].get("ok"), Some(&V::Bool(true)), "{out3:?}");
        let ir3 = match out3[0].get("ir") {
            Some(V::List(xs)) => &xs[0],
            other => panic!("ir 기대: {other:?}"),
        };
        assert_eq!(ir3.get("mod"), Some(&V::s("DEF")));
        assert_eq!(ir3.get("term"), Some(&V::s("전용구역")));

        // 4) 호 내 다문장 정의('... 말한다. 다만, ... 제외한다.')가 DEF로 파싱됨
        let (ok4, res4) = analyze_item(
            r#"2. "단서시설"이란 토지에 정착하는 영구 구조물을 말한다. 다만, 임시천막은 제외한다."#,
        );
        assert!(ok4, "다문장 정의 호 파싱 실패: {res4:?}");
        let ir4 = match res4.get("ir") {
            Some(V::List(xs)) => &xs[0],
            other => panic!("ir 기대: {other:?}"),
        };
        assert_eq!(ir4.get("mod"), Some(&V::s("DEF")), "DEF 기대: {res4:?}");
        assert_eq!(ir4.get("term"), Some(&V::s("단서시설")));
        assert_eq!(ir4.get("body"), Some(&V::s("토지에 정착하는 영구 구조물")));
    }
}


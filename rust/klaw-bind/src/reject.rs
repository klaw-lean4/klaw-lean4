//! 뜻이 안 되는 읽기를 빼는 규칙. 포리스트는 지우지 않고, 규칙마다 몇 자리를 뺐는지만 적습니다(명세 7.2절).
//!
//! 규칙은 "이쪽이 더 그럴듯하다" 가 아니라 "이렇게는 쓰지 않는다" 만 적습니다. 문장의 읽기가 모두 빠지면
//! 규칙이 그 문장에 맞지 않는 것이므로, 아무것도 빼지 않은 것으로 되돌립니다.

use klaw_syntax::forest::{Alt, Forest, Kid, Node};
use klaw_syntax::Sentence;
use std::collections::{BTreeMap, HashMap, HashSet};

/// 규칙의 이름과 뜻
pub const RULES: &[(&str, &str)] = &[
    ("조각낱말", "조사·어미·용언의 조각을 다른 낱말로 읽지 않는다(nouns.txt): `업무의` 를 `업`+`무의` 로, `가진다` 를 `가`+`지다` 로"),
    ("의존명사", "`경우·때·것·바·데·줄·뿐` 은 다른 명사 앞에 바로 이어 쓰지 않는다: `경우 국세청장` 을 한 이름으로"),
    ("낱말가운데", "한 낱말 안에서 명사와 명사 사이를 구의 경계로 보지 않는다: `등록` 을 `등` 과 `록` 으로"),
    ("따옴표뒤", "따옴표 뒤의 `이란`·`이라 함은` 은 주제 표시이지 절이 아니다: `[시설이란] 건물`"),
    ("조항나열", "`제1항 및 …` 의 나열은 조항끼리만 한다: `제1항 및 [제2항에 따른 신고]`"),
];

/// 낱말 → 빼는 자리(`늘`, 어절의 `가운데`)
pub struct Nouns(HashMap<String, String>);

impl Nouns {
    pub fn parse(text: &str) -> Nouns {
        let row = |l: &str| {
            let mut c = l.split('\t');
            Some((c.next()?.to_string(), c.next()?.to_string()))
        };
        Nouns(text.lines().filter(|l| !l.starts_with('#')).filter_map(row).collect())
    }
}

/// 문장 하나에 대한 판정
pub struct Rejects<'a> {
    s: &'a Sentence,
    on: &'a HashSet<String>,
    bad: HashSet<usize>,
    by_id: HashMap<usize, usize>,
    /// 꼭짓점으로 들어오는 토큰이 모두 명사인가
    noun_end: Vec<bool>,
    nn: std::cell::RefCell<HashMap<(usize, usize), Option<&'static str>>>,
    pub used: std::cell::RefCell<BTreeMap<&'static str, usize>>,
}

const BOUND: &[&str] = &["경우", "때", "것", "바", "데", "줄", "뿐"];
const CLAUSE_WORDS: &[&str] = &["호", "항", "조", "목", "별표", "서식", "규정", "본문", "단서", "전단", "후단", "부분", "부칙", "중", "조문", "조항", "장", "절", "편"];

impl<'a> Rejects<'a> {
    pub fn new(s: &'a Sentence, nouns: &Nouns, on: &'a HashSet<String>) -> Self {
        let mut noun_end = vec![true; s.n_vertex];
        for t in &s.tokens {
            noun_end[t.to] &= t.kind == "N";
        }
        let bad = if on.contains("조각낱말") {
            let inside = |t: &klaw_syntax::lattice::Token| t.from > 0 && !s.space[t.from];
            // 정말 조각이면 뒤에 올 수 있는 것이 정해져 있다. 관형형(`대한`, `시한`, `할`) 뒤는 띄어 쓰고, `의`·`가` 뒤에는 명사를 붙여 쓰지 않는다.
            // 그래서 `신고에 대한` 은 빼고 `대한소방공제회`, `적용시한을`, `유가증권` 은 둔다
            let noun_at: HashSet<usize> = s.tokens.iter().filter(|t| t.kind == "N").map(|t| t.from).collect();
            let piece = |t: &klaw_syntax::lattice::Token| match t.base.chars().last() {
                Some('한' | '인' | '할') => s.space[t.to] || t.to + 1 == s.n_vertex,
                Some('의' | '가') => s.space[t.to] || !noun_at.contains(&t.to),
                _ => true,
            };
            // `신고하여` 의 `하` 는 늘 `하다` 다: 같은 글자를 `하(XV)` 로 나누는 길이 있으면 명사 `하`, `지하` 로 읽지 않는다
            let verb_ha: HashSet<usize> = s.tokens.iter().filter(|t| matches!(t.kind.as_str(), "XV" | "V") && t.base == "하").map(|t| t.at[1]).collect();
            let followed: HashSet<usize> = s.tokens.iter().filter(|t| t.kind == "EC" && t.base.starts_with('어')).map(|t| t.at[0]).collect();
            // `보관할 수 있다` 의 `관할` 도 명사가 아니다
            let able: HashSet<usize> = s.tokens.iter().filter(|t| t.kind == "V" && matches!(t.base.as_str(), "있" | "없")).map(|t| t.from).collect();
            let can: HashSet<usize> = s.tokens.iter().filter(|t| t.kind == "N" && t.base == "수" && able.contains(&t.to)).map(|t| t.from).collect();
            s.tokens
                .iter()
                .filter(|t| t.kind == "N")
                .filter(|t| {
                    nouns.0.get(&t.base).is_some_and(|at| at == "늘" || inside(t)) && piece(t)
                        || t.base.ends_with('하') && verb_ha.contains(&t.at[1]) && (t.base == "하" || followed.contains(&t.at[1]))
                        || t.base.ends_with('할') && can.contains(&t.to)
                })
                // `가진다` 는 `가지다` 이지 `가+아+지다` 가 아니다
                .chain(s.tokens.iter().filter(|t| t.kind == "V" && t.base == "가" && s.tokens.iter().any(|u| u.kind == "V" && u.base == "가지" && u.from == t.from)))
                // `이 영은` 의 `영` 은 부사가 아니다
                .chain(s.tokens.iter().filter(|t| t.kind == "AD" && t.base == "영"))
                // `하여도` 는 `어도` 이지 `어`+`도` 가 아니다
                .chain(s.tokens.iter().filter(|t| t.kind == "JX" && t.base == "도" && s.tokens.iter().any(|u| u.kind == "EC" && u.base == "어도" && u.to == t.to)))
                .map(|t| t.id)
                .collect()
        } else {
            HashSet::new()
        };
        Rejects {
            s,
            on,
            bad,
            by_id: s.tokens.iter().enumerate().map(|(i, t)| (t.id, i)).collect(),
            noun_end,
            nn: Default::default(),
            used: Default::default(),
        }
    }

    fn hit(&self, rule: &'static str) -> Option<&'static str> {
        if !self.on.contains(rule) {
            return None;
        }
        *self.used.borrow_mut().entry(rule).or_default() += 1;
        Some(rule)
    }

    /// 이어 쓴 명사 덩이: 규칙에 맞게 나누는 길이 하나라도 있는가
    pub fn compound(&self, i: usize, j: usize) -> Option<&'static str> {
        if let Some(&r) = self.nn.borrow().get(&(i, j)) {
            return r;
        }
        // 꼭짓점마다 (의존 명사로 끝남, 아님) 길이 있는가
        let reach = |strict: bool| {
            let mut ok = vec![[false; 2]; j + 1];
            ok[i][0] = true;
            for t in self.s.tokens.iter().filter(|t| i <= t.from && t.to <= j && matches!(t.kind.as_str(), "N" | "XP")) {
                if strict && self.bad.contains(&t.id) {
                    continue;
                }
                // `경우` 를 `경`+`우` 로 나눠 빠져나가지 못하게, 어절이 의존 명사로 끝나는지를 본다
                let bound = strict
                    && self.on.contains("의존명사")
                    && self.s.space[t.to]
                    && self.s.tokens.iter().any(|b| b.kind == "N" && b.to == t.to && b.from >= i && (b.from == 0 || self.s.space[b.from]) && BOUND.contains(&b.base.as_str()));
                let from = ok[t.from];
                if from[0] || from[1] && matches!(t.base.as_str(), "등" | "중" | "외" | "이외") {
                    ok[t.to][bound as usize] = true;
                }
            }
            ok[j][0] || ok[j][1]
        };
        // 가짜 명사만 빼도 길이 없으면 그 규칙, 아니면 의존 명사 규칙
        let r = if reach(true) || !reach(false) {
            None
        } else if self.bad.iter().any(|id| { let t = &self.s.tokens[self.by_id[id]]; i <= t.from && t.to <= j }) {
            self.hit("조각낱말")
        } else {
            self.hit("의존명사")
        };
        self.nn.borrow_mut().insert((i, j), r);
        r
    }

    /// 노드를 이 방법으로 만들 수 없는 까닭
    pub fn alt(&self, f: &Forest, a: &Alt) -> Option<&'static str> {
        let t = |k: &Kid| if let Kid::Token(id) = k { Some(&self.s.tokens[self.by_id[id]]) } else { None };
        if let [Kid::Node(_), k] = &a.kids[..] {
            if let Some(en) = t(k).filter(|t| t.kind == "EN") {
                let has = |f: &dyn Fn(&klaw_syntax::lattice::Token) -> bool| self.s.tokens.iter().any(f);
                let quoted = self.s.tokens.iter().any(|v| v.kind == "V" && v.base == "하" && v.to == en.from && has(&|q| q.kind == "JQ" && q.to == v.from));
                if quoted && has(&|x| x.kind == "JX" && x.base == "는" && x.from == en.to) {
                    return self.hit("따옴표뒤");
                }
            }
            if t(k).is_some_and(|t| t.kind == "ET" && t.base == "란") {
                return self.hit("따옴표뒤");
            }
        }
        let node = |k: &Kid| if let Kid::Node(c) = k { Some(&f.nodes[*c]) } else { None };
        for (p, k) in a.kids.iter().enumerate() {
            match k {
                Kid::Token(t) if self.bad.contains(t) => return self.hit("조각낱말"),
                Kid::Node(_) if p > 0 => {
                    let c = node(k).unwrap();
                    let v = c.from;
                    if !self.s.space[v] && self.noun_end[v] && self.s.tokens.iter().any(|t| t.from == v && t.kind == "N") && self.only_nouns(c, v) {
                        return self.hit("낱말가운데");
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// 이 노드가 명사로 시작하는가(어미·조사로 시작하는 노드는 없고, 용언 토큰으로 시작할 수는 있다)
    fn only_nouns(&self, c: &Node, v: usize) -> bool {
        // `적응과 준비` 의 `과` 는 명사로도 나뉘지만 여기서는 조사다
        !matches!(c.sym.as_str(), "VA" | "VH" | "VI" | "VD" | "VE" | "VG" | "AND" | "OR" | "JX2" | "ECS" | "ECQ") && !self.s.tokens.iter().any(|t| t.from == v && matches!(t.kind.as_str(), "V"))
    }

    /// `조항나열`: 나열의 바로 앞뒤 항목이 하나는 조항, 하나는 조항이 아닌가. `head` 는 항목의 머리말
    pub fn list(&self, heads: &[String]) -> Option<&'static str> {
        let numbered = |w: &str| w.starts_with('제') && w.chars().nth(1).is_some_and(|c| c.is_ascii_digit());
        let mok = |w: &str| w.chars().count() == 2 && w.ends_with('목');
        // 나열이 겹치면 머리말은 `제1항 및 제2항` 처럼 이어진다
        let one = |w: &str| numbered(w) || mok(w) || CLAUSE_WORDS.contains(&w) || w.starts_with('「') || w.chars().all(|c| !c.is_alphabetic());
        let clause = |h: &str| h.split(' ').all(|w| matches!(w, "" | "ㆍ" | "및" | "또는" | "부터" | "그밖에") || one(w));
        let is_ref = |h: &str| matches!(h, "호" | "항" | "목") || numbered(h) && !h.contains(' ');
        let bad = heads.windows(2).any(|w| (is_ref(&w[0]) && !clause(&w[1]) && !w[1].is_empty()) || (is_ref(&w[1]) && !clause(&w[0]) && !w[0].is_empty()));
        if bad { self.hit("조항나열") } else { None }
    }
}

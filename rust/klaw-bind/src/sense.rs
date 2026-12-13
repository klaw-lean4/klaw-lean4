//! 포리스트의 노드마다 뜻을 한 번씩 만들고, 뜻이 같은 트리를 그 자리에서 합칩니다(명세 7.2절).
//!
//! 뜻은 글자가 같은 문장 안에서만 견줍니다. 그래서 낱말의 차례는 늘 같고, 묶는 방법만 다릅니다.

use klaw_syntax::forest::{Alt, Forest, Kid, Node};
use crate::reject::Rejects;
use klaw_syntax::Sentence;
use std::collections::{HashMap, HashSet};

pub type Id = u32;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Term {
    /// 낱말. 이어 쓴 명사는 나누는 방법과 상관없이 하나입니다
    Word(String),
    /// 절: 논항들과 서술어
    Clause { args: Vec<Id>, pred: Id },
    /// 조사(또는 어미)와 그것이 붙은 말
    Arg { mark: String, body: Id },
    /// 꾸미는 말들과 꾸밈 받는 이름(맨 뒤)
    Name(Vec<Id>),
    /// 띄어 이어진 이름(`별지 제7호서식`)
    Words(Vec<Id>),
    /// 같은 접속어로 이은 목록
    List { op: String, items: Vec<Id> },
    /// 서술어에 얹힌 뜻(의무, 아니, 었 …)
    Op { op: String, body: Id },
    /// 그 밖의 묶음
    Group { sym: String, kids: Vec<Id> },
}

/// 어디까지 보는가
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    /// 모두
    Full,
    /// 문장의 뼈대: 서술어와 주제·주어·목적어의 머리말만. 꾸미는 말과 나머지 부사어는 보지 않습니다
    Main,
}

pub struct Senses<'a> {
    f: &'a Forest,
    level: Level,
    s: &'a Sentence,
    chars: &'a [char],
    by_id: HashMap<usize, usize>,
    rej: Option<&'a Rejects<'a>>,
    ids: HashMap<Term, Id>,
    pub terms: Vec<Term>,
    memo: Vec<Option<Vec<Id>>>,
    live: Vec<Option<bool>>,
    cap: usize,
    /// 한 노드의 뜻이 `cap` 을 넘었는가. 넘으면 뜻을 다 만들지 않았습니다
    pub over: bool,
    /// 뜻이 하나도 나오지 않은 (노드, 방법)
    dead: HashSet<(usize, usize)>,
    none: Id,
}

/// 자식 하나: 노드의 뜻이나 토큰
#[derive(Clone)]
enum K<'a> {
    N(&'a str, Id),
    T(&'a str, &'a str),
    Skip(String),
}

const DROP: &[&str] = &["MOD", "PP", "TMP", "GRO", "PAR", "PARX", "COND", "SUBA", "SUBC"];

impl<'a> Senses<'a> {
    /// `rej` 가 없으면 규칙으로 빼지 않고 모든 트리를 봅니다. `cap` 은 한 노드에서 만들 뜻의 수입니다
    pub fn new(f: &'a Forest, s: &'a Sentence, chars: &'a [char], level: Level, cap: usize, rej: Option<&'a Rejects<'a>>) -> Self {
        let by_id = s.tokens.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
        let mut s = Senses { f, level, s, chars, by_id, rej, ids: HashMap::new(), terms: vec![], memo: vec![None; f.nodes.len()], live: vec![None; f.nodes.len()], cap, over: false, dead: HashSet::new(), none: 0 };
        s.none = s.word("");
        s
    }

    /// 꼭짓점 구간의 글자. `space` 면 띄어쓰기를 한 칸으로 남긴다
    pub fn text(&self, i: usize, j: usize, space: bool) -> String {
        // 꼭짓점 번호는 글자 차례와 다를 수 있으므로 양 끝에 닿은 토큰만 본다
        let a = self.s.tokens.iter().filter(|t| t.from == i).map(|t| t.at[0]).min().unwrap_or(0);
        let b = self.s.tokens.iter().filter(|t| t.to == j).map(|t| t.at[1]).max().unwrap_or(a).max(a);
        let t: String = self.chars[a..b].iter().collect();
        t.split_whitespace().collect::<Vec<_>>().join(if space { " " } else { "" })
    }

    fn put(&mut self, t: Term) -> Id {
        if let Some(&i) = self.ids.get(&t) {
            return i;
        }
        let i = self.terms.len() as Id;
        self.terms.push(t.clone());
        self.ids.insert(t, i);
        i
    }

    fn word(&mut self, s: &str) -> Id {
        self.put(Term::Word(s.to_string()))
    }

    pub fn get(&self, i: Id) -> &Term {
        &self.terms[i as usize]
    }

    /// 노드가 가질 수 있는 서로 다른 뜻
    pub fn of(&mut self, i: usize) -> Vec<Id> {
        if let Some(v) = &self.memo[i] {
            return v.clone();
        }
        let f = self.f;
        let n: &Node = &f.nodes[i];
        let mut out: Vec<Id> = vec![];
        if self.level == Level::Main && DROP.contains(&n.sym.as_str()) {
            // 뜻은 보지 않아도, 규칙에 맞는 읽기가 하나는 있어야 한다
            if self.alive(i) {
                out.push(self.none);
            }
        } else if matches!(n.sym.as_str(), "NN" | "NN1" | "QUO" | "QUOX") {
            // 이어 쓴 명사의 속과 따옴표 안은 글자 그대로 본다
            if n.sym.starts_with("QUO") || self.rej.map_or(true, |r| r.compound(n.from, n.to).is_none()) {
                let quoted = n.sym.starts_with("QUO");
                let words: Vec<String> = self.text(n.from, n.to, !quoted).split(' ').map(String::from).collect();
                let v: Vec<Id> = words.iter().map(|w| self.word(w)).collect();
                out.push(match v.len() {
                    1 => v[0],
                    n if self.level == Level::Main => v[n - 1],
                    _ => self.put(Term::Words(v)),
                });
            }
        } else {
            let mut seen = HashSet::new();
            'alts: for (nth, a) in n.alts.iter().enumerate() {
                if self.rej.is_some_and(|r| r.alt(f, a).is_some()) {
                    self.dead.insert((i, nth));
                    continue;
                }
                let mut rows: Vec<Vec<K>> = vec![vec![]];
                for k in &a.kids {
                    let opts: Vec<K> = match *k {
                        Kid::Node(c) => self.of(c).into_iter().map(|x| K::N(f.nodes[c].sym.as_str(), x)).collect(),
                        Kid::Token(t) => {
                            let t = &self.s.tokens[self.by_id[&t]];
                            vec![K::T(&t.kind, &t.base)]
                        }
                        Kid::Skip(a, b) => vec![K::Skip(self.text(a, b, false))],
                    };
                    if rows.len() * opts.len() > self.cap * 4 {
                        self.over = true;
                        continue 'alts;
                    }
                    rows = rows.iter().flat_map(|r| opts.iter().map(move |o| { let mut r = r.clone(); r.push(o.clone()); r })).collect();
                }
                let mut any = false;
                for r in rows {
                    let x = self.act(n, a, &r);
                    if let (Some(rej), "LA" | "LO" | "LC") = (self.rej, n.sym.as_str()) {
                        if let Term::List { items, .. } = self.get(x) {
                            let heads: Vec<String> = items.iter().map(|&i| self.head(i)).collect();
                            if rej.list(&heads).is_some() {
                                continue;
                            }
                        }
                    }
                    any = true;
                    if seen.insert(x) {
                        out.push(x);
                    }
                }
                // 너무 많아 다 만들지 못한 것은 뺀 것이 아니다
                if !any && !self.over {
                    self.dead.insert((i, nth));
                }
                if out.len() > self.cap {
                    self.over = true;
                    out.truncate(self.cap);
                    break;
                }
            }
            out.sort();
        }
        self.memo[i] = Some(out.clone());
        out
    }

    /// 규칙에 맞는 트리가 하나라도 있는가
    fn alive(&mut self, i: usize) -> bool {
        let Some(rej) = self.rej else { return true };
        if let Some(x) = self.live[i] {
            return x;
        }
        let f = self.f;
        let n = &f.nodes[i];
        let x = match n.sym.as_str() {
            "QUO" | "QUOX" => true,
            "NN" | "NN1" => rej.compound(n.from, n.to).is_none(),
            _ => n.alts.iter().any(|a| rej.alt(f, a).is_none() && a.kids.iter().all(|k| if let Kid::Node(c) = *k { self.alive(c) } else { true })),
        };
        self.live[i] = Some(x);
        x
    }

    /// 규칙이 뺀 읽기를 지운 포리스트. 빼기 규칙을 시험할 때만 쓴다(출력에는 원래 포리스트가 남는다)
    pub fn pruned(&self) -> Forest {
        let nodes = self.f.nodes.iter().enumerate().map(|(i, n)| {
            let alts = n.alts.iter().enumerate().filter(|(k, _)| !self.dead.contains(&(i, *k))).map(|(_, a)| a.clone()).collect();
            Node { alts, ..n.clone() }
        });
        Forest { root: self.f.root, nodes: nodes.collect() }
    }

    fn clause(&mut self, args: Vec<Id>, pred: Id) -> Id {
        self.put(Term::Clause { args, pred })
    }

    /// 절 앞에 논항을 하나 붙인다
    fn prepend(&mut self, arg: Id, c: Id) -> Id {
        if arg == self.none {
            return c;
        }
        match self.get(c).clone() {
            Term::Clause { mut args, pred } => {
                args.insert(0, arg);
                self.clause(args, pred)
            }
            Term::List { op, mut items } if op == "절" => {
                items[0] = self.prepend(arg, items[0]);
                self.put(Term::List { op, items })
            }
            Term::Op { .. } => self.clause(vec![arg], c),
            _ => self.put(Term::Group { sym: "절".into(), kids: vec![arg, c] }),
        }
    }

    fn arg(&mut self, mark: String, body: Id) -> Id {
        self.put(Term::Arg { mark, body })
    }

    /// 꾸미는 말을 이름 앞에 붙인다
    fn modify(&mut self, m: Id, n: Id) -> Id {
        if m == self.none {
            return n;
        }
        let mut v = vec![m];
        match self.get(n) {
            Term::Name(xs) => v.extend(xs.iter().copied()),
            _ => v.push(n),
        }
        self.put(Term::Name(v))
    }

    fn list(&mut self, op: &str, parts: Vec<(bool, Id)>) -> Id {
        let mut items = vec![];
        for (open, x) in parts {
            match self.get(x) {
                Term::List { items: xs, op: o } if open && o != "절" => items.extend(xs.iter().copied()),
                _ => items.push(x),
            }
        }
        self.put(Term::List { op: op.into(), items })
    }

    fn add_op(&mut self, op: String, c: Id) -> Id {
        match self.get(c).clone() {
            Term::Clause { args, pred } => {
                let pred = self.put(Term::Op { op, body: pred });
                self.clause(args, pred)
            }
            _ => self.put(Term::Op { op, body: c }),
        }
    }

    /// 이름 낱말들을 한 줄로. `해당·그·이` 로 시작하면 꾸미는 말로 본다
    fn words(&mut self, r: &[K]) -> Id {
        let mut v = vec![];
        for k in r {
            match k {
                K::N(_, x) if *x == self.none => {}
                K::N(_, x) => match self.get(*x).clone() {
                    Term::Words(xs) => v.extend(xs),
                    _ => v.push(*x),
                },
                K::T("DOT" | "CM" | "PE", _) => {}
                K::T(_, b) => v.push(self.word(b)),
                K::Skip(t) => v.push(self.word(t)),
            }
        }
        if self.level == Level::Main && v.len() > 1 {
            return *v.last().unwrap();
        }
        match v.len() {
            0 => self.none,
            1 => v[0],
            _ => self.put(Term::Words(v)),
        }
    }

    fn is_word(&self, i: Id, any: &[&str]) -> bool {
        matches!(self.get(i), Term::Word(w) if any.contains(&w.as_str()))
    }

    /// 조사·어미 토큰을 이어 붙인 표시
    fn mark(r: &[K], terms: &[Term]) -> String {
        let mut v: Vec<String> = vec![];
        for k in r {
            match k {
                K::T("CM" | "PE", _) => {}
                K::T(_, b) => v.push(b.to_string()),
                K::N("JX2" | "ECS" | "ECQ", x) => {
                    if let Term::Word(w) = &terms[*x as usize] {
                        v.push(w.clone());
                    }
                }
                _ => {}
            }
        }
        v.join("+")
    }

    /// 규칙 하나의 뜻
    fn act(&mut self, n: &Node, _a: &Alt, r: &[K<'a>]) -> Id {
        use K::{N, T};
        let sym = n.sym.as_str();
        let main = self.level == Level::Main;
        match (sym, r) {
            // ── 절 ──
            ("ST", [N("CT", c), T("ET", _), T("N", _)]) => self.add_op("할것".into(), *c),
            ("ST", [N("CL", c), T("EF", _)]) => *c,
            // `다만` 을 문장을 이끄는 말로 읽으나 부사로 읽으나, `이 경우` 를 그렇게 읽으나 때로 읽으나 같은 뜻
            ("ST", [N("INTRO", i), N(_, s)]) => if main { *s } else { self.prepend(*i, *s) },
            ("INTRO", [T("AD", w), ..]) => {
                let w = self.word(w);
                self.arg("부사".into(), w)
            }
            ("INTRO", [T("DT", _), T("N", _), ..]) => {
                let (a, b) = (self.word("이"), self.word("경우"));
                let x = self.modify(a, b);
                self.arg(String::new(), x)
            }
            ("CT", [N("TL", l), N(k, c)]) => self.join(*l, *c, *k == "CF"),
            ("TL", r) => {
                let (head, rest) = match r {
                    [N("TL", l), rest @ ..] => (Some(*l), rest),
                    _ => (None, r),
                };
                let N(_, x) = rest[0] else { unreachable!() };
                let mut items = match head.map(|h| self.get(h).clone()) {
                    Some(Term::List { items, .. }) => items,
                    _ => vec![],
                };
                items.push(x);
                self.put(Term::List { op: "앞절".into(), items })
            }
            ("T" | "C00" | "C10" | "C01" | "C11" | "CN", [N(_, a), N(_, c)]) => self.attach(*a, *c),
            ("RC", [N(_, c), T(_, et)]) => self.arg(format!("관형:{et}"), *c),
            ("CE", [N(_, c), T(..)]) => self.arg("명사형".into(), *c),
            ("SUBA" | "SUBB" | "SUBC" | "TA" | "TB", [N(_, c), ..]) if !matches!(r[0], N("CE", _)) => {
                let m = Self::mark(&r[1..], &self.terms);
                self.arg(m, *c)
            }
            // `"시설"이라 함은` 은 `"시설"이란` 과 같다
            ("TOPIC", [N("NP", x), T("JQ", _), T("V", _), ..]) => self.arg("란".into(), *x),
            ("TOPIC" | "SUBJ" | "OBJ" | "PP" | "SUBC" | "HD" | "GRO", [N("NP" | "CE", x), rest @ ..]) if !rest.is_empty() => {
                let m = Self::mark(rest, &self.terms);
                self.arg(m, *x)
            }
            ("PP", [T("AD", b), ..]) => {
                let w = self.word(b);
                self.arg("부사".into(), w)
            }
            ("SUBC" | "TMP" | "PP", [N(s, x), ..]) if *s != "PP" => self.arg(String::new(), *x),
            ("ADJ", [N("ADJ2", _), ..]) if main => self.none,
            ("ADJ", [N("ADJ2", a), T(..), N(_, b)]) => self.list("또는", vec![(false, *a), (false, *b)]),
            // ── 용언 ──
            ("VA" | "VH" | "VI" | "VD" | "VE" | "VG" | "VS" | "VX", _) => self.verb(r),
            ("NACT" | "NACT2", [N(_, _)]) => self.words(r),
            ("NACT" | "NACT2", [N(a, x), T(k, _), N(_, y)]) => self.list(if *k == "CM" { "," } else { "및" }, vec![(*a == "NACT2", *x), (false, *y)]),
            // ── 이름 ──
            ("MOD", [N("NP", x), rest @ ..]) => {
                let m = Self::mark(rest, &self.terms);
                self.arg(m, *x)
            }
            ("ML" | "TN", [N("MOD", m), N(_, x)]) => self.modify(*m, *x),
            ("NM", [N("NX", a), N("LA" | "LO" | "LC", b)]) => if main { *b } else { self.modify(*a, *b) },
            ("NM", [N("LA" | "LO" | "LC", a), N("NN", b)]) => if main { *b } else { self.modify(*a, *b) },
            ("NM", [N("NC" | "ND", a), T(..), N("MOD", m), N(_, b)]) => {
                let x = self.modify(*m, *b);
                self.list("ㆍ", vec![(true, *a), (false, x)])
            }
            // `…하는 경우 등 대통령령으로 정하는 경우` 는 뒤의 이름이 머리말
            ("NM", [N(_, a), T("N", "등"), N("MOD", m), N(_, b)]) => if main { *b } else {
                let x = self.modify(*m, *b);
                let e = self.arg("등".into(), *a);
                self.modify(e, x)
            },
            ("RNG", [N(_, a), T(..), N(_, b), ..]) => self.list("부터", vec![(false, *a), (false, *b)]),
            ("ND", [N(a, x), T(..), N(_, y)]) => self.list("ㆍ", vec![(*a == "ND", *x), (false, *y)]),
            ("LC", [N(a, x), T(..), N(_, y)]) => self.list(",", vec![(*a == "LC", *x), (false, *y)]),
            ("LC", [N(a, x), N("EI", y)]) => self.list("그밖에", vec![(*a != "IT", *x), (false, *y)]),
            ("LA", [N(a, x), .., N(_, y)]) => self.list("및", vec![(matches!(*a, "LA" | "LC"), *x), (false, *y)]),
            ("LO", [N(a, x), .., N(_, y)]) => self.list("또는", vec![(matches!(*a, "LO" | "LC"), *x), (false, *y)]),
            ("NX", [N("NC", x)]) => {
                // `해당 시설` 을 한 이름으로 읽으나 `해당` 이 꾸미는 것으로 읽으나 같은 뜻
                if let Term::Words(v) = self.get(*x).clone() {
                    if self.is_word(v[0], &["해당", "그", "이"]) {
                        let rest = if v.len() == 2 { v[1] } else { self.put(Term::Words(v[1..].to_vec())) };
                        return self.modify(v[0], rest);
                    }
                }
                *x
            }
            ("NC" | "NE" | "NA" | "NR" | "NRN" | "NRQ" | "AT" | "QN" | "TH" | "TS" | "NH" | "NG0", _) => self.words(r),
            // ── 나머지: 자식이 하나면 그대로, 여럿이면 묶음 ──
            _ => {
                let mut v = vec![];
                for k in r {
                    match k {
                        N(_, x) if *x == self.none => {}
                        N(_, x) => v.push(*x),
                        T("CM" | "PE" | "PO" | "PC" | "DOT", _) => {}
                        T(_, b) => v.push(self.word(b)),
                        K::Skip(t) => v.push(self.word(t)),
                    }
                }
                match v.len() {
                    0 => self.none,
                    1 if sym != "PAR" => v[0],
                    _ => self.put(Term::Group { sym: sym.into(), kids: v }),
                }
            }
        }
    }

    /// 절에 논항이나 이음절을 붙인다. `A하고, B하고, C한다` 는 앞의 둘을 먼저 묶으나 뒤의 둘을 먼저 묶으나 같은 뜻이다
    /// `수련하게 [할 수 있다]` 와 `[수련하게 할] 수 있다` 도 같은 뜻이다
    fn attach(&mut self, a: Id, c: Id) -> Id {
        if let Term::Arg { mark, body } = self.get(a).clone() {
            if matches!(mark.as_str(), "게" | "도록" | "어야") {
                if let Some(x) = self.helper(&mark, body, c) {
                    return x;
                }
                if self.level == Level::Main {
                    return c;
                }
            }
            if matches!(mark.as_str(), "고" | "며" | "거나") {
                if let Term::Clause { args, pred } = self.get(body).clone() {
                    let k = args.iter().take_while(|&&x| matches!(self.get(x), Term::Arg { mark: m, .. } if *m == mark)).count();
                    if k > 0 {
                        let inner = self.clause(args[k..].to_vec(), pred);
                        let last = self.arg(mark, inner);
                        let mut x = self.prepend(last, c);
                        for &y in args[..k].iter().rev() {
                            x = self.prepend(y, x);
                        }
                        return x;
                    }
                }
            }
        }
        self.prepend(a, c)
    }

    /// 논항 없이 선 `하다·되다` 는 앞 이음절의 보조 용언이다
    fn helper(&mut self, mark: &str, body: Id, c: Id) -> Option<Id> {
        let Term::Clause { args, pred } = self.get(c).clone() else { return None };
        if !args.is_empty() {
            return None;
        }
        let (mut ops, mut p) = (vec![], pred);
        while let Term::Op { op, body } = self.get(p).clone() {
            ops.push(op);
            p = body;
        }
        let Term::Word(w) = self.get(p).clone() else { return None };
        if w != "하" && w != "되" {
            return None;
        }
        let first = match (mark, w.as_str()) {
            ("어야", _) => "의무".to_string(),
            _ => format!("{mark}+{w}"),
        };
        let mut x = self.add_op(first, body);
        for op in ops.into_iter().rev() {
            x = self.add_op(op, x);
        }
        Some(x)
    }

    /// 앞 절들과 마지막 절. 마지막 절에 주제도 주어도 없으면 앞 절의 주제를 함께 쓴다.
    /// 그때는 `시장은 [A하고, B한다]` 와 `[시장은 A하고], [B한다]` 가 같은 뜻이다
    fn join(&mut self, l: Id, c: Id, bare: bool) -> Id {
        let Term::List { items, .. } = self.get(l).clone() else { return c };
        let own = matches!(self.get(c), Term::Clause { args, .. } if args.iter().any(|&a| matches!(self.get(a), Term::Arg { mark, .. } if mark == "가")));
        if bare && !own && items.len() == 1 {
            if let Term::Arg { mark, body } = self.get(items[0]).clone() {
                if let Term::Clause { args, pred } = self.get(body).clone() {
                    let is_topic = |s: &Self, a: Id| matches!(s.get(a), Term::Arg { mark, .. } if matches!(mark.as_str(), "는" | "란" | "이란"));
                    if let Some(k) = args.iter().rposition(|&a| is_topic(self, a)) {
                        let mut x = c;
                        if self.level == Level::Full {
                            let inner = self.clause(args[k + 1..].to_vec(), pred);
                            let first = self.arg(mark, inner);
                            x = self.attach(first, c);
                        }
                        for &y in args[..=k].iter().rev() {
                            x = self.prepend(y, x);
                        }
                        return x;
                    }
                }
            }
        }
        let mut v = items;
        v.push(c);
        self.put(Term::List { op: "절".into(), items: v })
    }

    fn verb(&mut self, r: &[K<'a>]) -> Id {
        use K::{N, T};
        match r {
            [N(_, x)] => *x,
            [T(_, b)] => {
                let w = self.word(b);
                self.clause(vec![], w)
            }
            [N("VX", x), rest @ ..] => {
                let m = Self::mark(rest, &self.terms);
                let op = match m.as_str() {
                    "지+아니하" | "지+않" | "지+아니+하" | "지+말" => "아니",
                    "지+못하" | "지+못+하" => "못",
                    "어야+하" | "어야+되" => "의무",
                    "ㄹ+수+있" | "을+수+있" | "어도+되" => "가능",
                    "ㄹ+수+없" | "을+수+없" => "불가능",
                    "어서+는+아니+되" | "어서+는+안+되" => "금지",
                    m if m.starts_with("지+") && (m.ends_with("아니하") || m.ends_with("않")) => "아니",
                    m if m.starts_with("지+") && m.ends_with("못하") => "못",
                    m => m,
                }
                .to_string();
                self.add_op(op, *x)
            }
            [N("VH" | "VI" | "VD" | "VE" | "VG" | "VS", x), T("EP", b)] => self.add_op(b.to_string(), *x),
            // 동작 이름 + 하다: `신고+하` 는 `신고하`
            [N("NACT", x), T(_, b)] => {
                let w = match self.get(*x) {
                    Term::Word(s) => {
                        let s = format!("{s}{b}");
                        self.word(&s)
                    }
                    _ => {
                        let b = self.word(b);
                        self.put(Term::Group { sym: "동작".into(), kids: vec![*x, b] })
                    }
                };
                self.clause(vec![], w)
            }
            [T("AD", a), T(_, b)] => {
                let w = self.word(&format!("{a}{b}"));
                self.clause(vec![], w)
            }
            [N("HD", h), rest @ ..] => {
                let w = self.word("해당하");
                let mut c = self.clause(vec![], w);
                for k in rest {
                    if let T("AD", b) = k {
                        let a = self.word(b);
                        let a = self.arg("부사".into(), a);
                        c = self.prepend(a, c);
                    }
                }
                self.prepend(*h, c)
            }
            // 앞말 + 조사 + 동사. 동사는 노드(VD, VE, VG)이거나 토큰
            [N(_, x), mid @ .., last] => {
                let c = match last {
                    N(_, c) => *c,
                    T(_, b) => {
                        let w = self.word(b);
                        self.clause(vec![], w)
                    }
                    K::Skip(_) => *x,
                };
                let mut m = Self::mark(mid, &self.terms);
                if let T("CP", _) = last {
                    m = "이다".into();
                }
                let a = self.arg(m, *x);
                self.prepend(a, c)
            }
            _ => self.none,
        }
    }

    /// 머리말. 목록이면 이어 붙인 글
    pub fn head(&self, i: Id) -> String {
        match self.get(i) {
            Term::Word(w) => w.clone(),
            Term::Name(v) | Term::Words(v) => self.head(*v.last().unwrap()),
            Term::List { op, items } => items.iter().map(|&x| self.head(x)).collect::<Vec<_>>().join(&format!(" {op} ")),
            Term::Clause { pred, .. } => self.head(*pred),
            Term::Arg { body, .. } | Term::Op { body, .. } => self.head(*body),
            // `심의ㆍ의결하`
            Term::Group { sym, kids } if sym == "동작" => kids.iter().map(|&k| self.head(k)).collect(),
            Term::Group { kids, .. } => kids.last().map_or(String::new(), |&k| self.head(k)),
        }
    }

    /// 사람이 읽을 글로
    pub fn show(&self, i: Id) -> String {
        let all = |v: &[Id], sep: &str| v.iter().map(|&x| self.show(x)).collect::<Vec<_>>().join(sep);
        match self.get(i) {
            Term::Word(w) => w.clone(),
            Term::Clause { args, pred } if args.is_empty() => self.show(*pred),
            Term::Clause { args, pred } => format!("[{} | {}]", all(args, ", "), self.show(*pred)),
            Term::Arg { mark, body } => format!("{}‹{}›", mark, self.show(*body)),
            Term::Name(v) => format!("({})", all(v, " → ")),
            Term::Words(v) => all(v, " "),
            Term::List { op, items } => format!("{{{}}}", all(items, &format!(" {op} "))),
            Term::Op { op, body } => format!("{}+{op}", self.show(*body)),
            Term::Group { sym, kids } => format!("{sym}:{{{}}}", all(kids, "; ")),
        }
    }
}

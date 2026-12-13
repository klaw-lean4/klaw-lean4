//! 3단계의 출력 `Bound`: 문장마다 뼈대, 역할, 문장 사이의 관계, 그리고 이름과 인용이 가리키는 곳.

use crate::law::{Index, Law, Place, Unit};
use crate::names::{NameUse, Names, Symbol, Target};
use crate::refs::{parent, Ref, Scan};
use crate::reject::{Nouns, Rejects};
use crate::sense::{Level, Senses, Term};
use klaw_syntax::forest::{Forest, Kid};
use klaw_syntax::{analyze, sentences, Grammar, Sentence};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

/// 뼈대의 칸 하나가 가질 수 있는 값들. 하나면 모든 읽기에서 같다. `null` 은 "그 칸이 없는 읽기"
pub type Slot = Vec<Option<String>>;

/// 문장의 마지막 절의 뼈대
#[derive(Clone, Debug, Serialize)]
pub struct Frame {
    /// 서로 다른 뼈대의 수
    pub n: usize,
    /// 뼈대가 너무 많아 다 만들지 않았는가. 그러면 칸의 값이 더 있을 수 있다
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub over: bool,
    pub verb: Slot,
    /// `의무` `금지` `가능` `서술`
    #[serde(rename = "mode")]
    pub modality: Slot,
    /// 서술어에 `아니` 가 있는가
    pub neg: Vec<bool>,
    pub subject: Slot,
    pub topic: Slot,
    pub object: Slot,
}

#[derive(Clone, Debug, Serialize)]
pub struct Role {
    pub at: [usize; 2],
    /// 조사
    pub mark: String,
    pub role: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct Sent {
    pub at: [usize; 2],
    /// 2단계가 낸 읽기의 수. 읽지 못했으면 null
    pub reads: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    pub roles: Vec<Role>,
    /// `단서` `이 경우` `각 호`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<&'static str>,
    /// 읽기를 뺀 규칙과 횟수
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rejected: BTreeMap<String, usize>,
    /// 규칙을 쓰면 모든 읽기가 빠져서, 하나도 빼지 않았는가
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub undone: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct BoundUnit {
    #[serde(flatten)]
    pub place: Place,
    pub kind: String,
    pub text: String,
    pub sentences: Vec<Sent>,
    pub refs: Vec<Ref>,
    pub uses: Vec<NameUse>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Bound {
    pub id: String,
    pub name: String,
    pub symbols: Vec<Symbol>,
    pub units: Vec<BoundUnit>,
}

pub struct Tools<'a> {
    pub grammar: &'a Grammar,
    pub nouns: &'a Nouns,
    pub rules: HashSet<String>,
    pub cap: usize,
}

/// 글자 구간
fn span(s: &Sentence, i: usize, j: usize) -> [usize; 2] {
    let a = s.tokens.iter().filter(|t| t.from == i).map(|t| t.at[0]).min().unwrap_or(0);
    let b = s.tokens.iter().filter(|t| t.to == j).map(|t| t.at[1]).max().unwrap_or(a);
    [a, b.max(a)]
}

fn set<T: Ord>(v: impl Iterator<Item = T>) -> Vec<T> {
    let mut v: Vec<T> = v.collect();
    v.sort();
    v.dedup();
    v
}

/// 뼈대 하나 → (서술어, 양상, 부정, 주어, 주제, 목적어)
type Row = (String, &'static str, bool, Option<String>, Option<String>, Option<String>);

fn row(m: &Senses, mut i: u32) -> Row {
    let mut args: Vec<u32> = vec![];
    // 나란한 절이면 마지막 절. 묶음이면 그 속의 절
    let mut ops: Vec<String> = vec![];
    loop {
        match m.get(i) {
            Term::List { op, items } if op == "절" => i = *items.last().unwrap(),
            Term::Clause { args: a, pred } => {
                args.extend(a);
                i = *pred;
            }
            Term::Op { op, body } => {
                ops.push(op.clone());
                i = *body;
            }
            Term::Group { sym, kids } if sym == "절" || sym == "S" || sym == "ST" => {
                args.extend(&kids[..kids.len() - 1]);
                i = *kids.last().unwrap();
            }
            _ => break,
        }
    }
    let of = |marks: &[&str]| {
        args.iter().find_map(|&a| match m.get(a) {
            Term::Arg { mark, body } if marks.contains(&mark.as_str()) => Some(m.head(*body)),
            _ => None,
        })
    };
    // 바깥(뒤)에 붙은 것부터 본다
    let mode = ops
        .iter()
        .find_map(|o| match o.as_str() {
            "의무" | "할것" => Some("의무"),
            "금지" | "불가능" | "못" => Some("금지"),
            "가능" => Some("가능"),
            _ => None,
        })
        .unwrap_or("서술");
    (m.head(i), mode, ops.iter().any(|o| o == "아니"), of(&["가"]), of(&["는", "란", "이란"]), of(&["를"]))
}

const TIME: &[&str] = &["때", "날", "후", "전", "경우", "이내", "내", "기간", "년", "월", "일", "동안", "시"];

/// 조사와 머리말로 정하는 역할. 정하지 못하면 `미정`
fn role(sym: &str, mark: &str, head: &str) -> &'static str {
    let time = TIME.iter().any(|t| head == *t || head.ends_with(t) && head.chars().next().is_some_and(|c| c.is_ascii_digit()));
    match (sym, mark) {
        ("TOPIC", _) => "주제",
        ("SUBJ", _) => "주체",
        ("OBJ", _) => "객체",
        (_, "에게" | "에게는" | "께") => "상대방",
        (_, "에" | "에는" | "까지" | "부터") if time => "때",
        (_, "에서" | "에서는") => "곳",
        (_, "로써" | "로서") => if mark == "로써" { "방법" } else { "자격" },
        _ => "미정",
    }
}

/// 이름 덩이가 되는 기호
const NOMINAL: &[&str] = &["NP", "NL", "ML", "EI", "CE", "RNG", "NH", "NG0", "NX", "NM", "NC", "NN", "NN1", "NA", "NACT", "NACT2", "LA", "LO", "LC", "ND", "IT", "NG", "NE", "NV", "NR", "NRN", "NRQ", "QN"];

/// `ends` 가운데 하나에서 끝나는 가장 큰 이름 덩이들의 시작. 트리마다 다르면 모두
fn phrases(f: &Forest, ends: &[usize]) -> Vec<usize> {
    let nominal = |i: usize| NOMINAL.contains(&f.nodes[i].sym.as_str()) && ends.contains(&f.nodes[i].to);
    let mut out = vec![];
    for p in &f.nodes {
        for a in &p.alts {
            for k in &a.kids {
                if let Kid::Node(c) = *k {
                    if nominal(c) && !(NOMINAL.contains(&p.sym.as_str()) && ends.contains(&p.to)) {
                        out.push(f.nodes[c].from);
                    }
                }
            }
        }
    }
    set(out.into_iter())
}

/// 여는 괄호 `open` 의 짝이 끝나는 글자
fn closing(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in chars.iter().enumerate().skip(open) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(i + 1);
        }
    }
    None
}

fn sentence(t: &Tools, s: &Sentence, u: &Unit, chars: &[char], alias: &mut [&mut Symbol]) -> Sent {
    let at = span(s, 0, s.n_vertex - 1);
    let out = analyze(t.grammar, s);
    let text: String = chars[at[0]..at[1]].iter().collect();
    let body = text.trim_start_matches(|c: char| !c.is_alphabetic());
    let mut links = vec![];
    if body.starts_with("다만") {
        links.push("단서");
    }
    if body.starts_with("이 경우") {
        links.push("이 경우");
    }
    if u.kind != "item" && text.contains("다음 각 호") || u.kind == "item" && text.contains("다음 각 목") {
        links.push(if u.kind == "item" { "각 목" } else { "각 호" });
    }
    let mut sent = Sent { at, reads: out.n_reads.map(|x| x.to_string()), frame: None, roles: vec![], links, rejected: BTreeMap::new(), undone: false };
    let Some(f) = out.forest(t.grammar, s) else {
        sent.reads = None;
        return sent;
    };
    // 약칭이 대신하는 말: 괄호 바로 앞에서 끝나는 이름 덩이
    for x in alias.iter_mut().filter(|x| at[0] <= x.paren && x.paren < at[1]) {
        // 덩이는 괄호 앞에서 끝나거나, 괄호까지 안에 넣고 끝난다
        let close = closing(chars, x.paren);
        let before = set(s.tokens.iter().filter(|k| k.at[0] == x.paren).map(|k| k.from));
        let mut ends = before.clone();
        ends.extend(s.tokens.iter().filter(|k| Some(k.at[1]) == close).map(|k| k.to));
        let Some(&v) = before.first() else { continue };
        let spans = set(phrases(&f, &ends).into_iter().filter(|&i| i < v).map(|i| span(s, i, v)));
        if let Target::Phrase(p) = &mut x.target {
            *p = spans;
        }
    }
    let rej = Rejects::new(s, t.nouns, &t.rules);
    let mut m = Senses::new(&f, s, chars, Level::Main, t.cap, Some(&rej));
    let mut v = m.of(f.root);
    if v.is_empty() && !m.over {
        sent.undone = true;
        m = Senses::new(&f, s, chars, Level::Main, t.cap, None);
        v = m.of(f.root);
    } else {
        sent.rejected = rej.used.borrow().iter().map(|(k, n)| (k.to_string(), *n)).collect();
    }
    let clause = f.nodes[f.root].alts.iter().any(|a| a.kids.iter().any(|k| matches!(k, Kid::Node(c) if f.nodes[*c].sym == "TOP" && f.nodes[*c].alts.iter().any(|b| b.kids.iter().any(|k| matches!(k, Kid::Node(d) if f.nodes[*d].sym == "ST"))))));
    if clause {
        let rows: Vec<Row> = v.iter().map(|&i| row(&m, i)).collect();
        sent.frame = Some(Frame {
            n: v.len(),
            over: m.over,
            verb: set(rows.iter().map(|r| Some(r.0.clone()))),
            modality: set(rows.iter().map(|r| Some(r.1.to_string()))),
            neg: set(rows.iter().map(|r| r.2)),
            subject: set(rows.iter().map(|r| r.3.clone())),
            topic: set(rows.iter().map(|r| r.4.clone())),
            object: set(rows.iter().map(|r| r.5.clone())),
        });
    }
    let mut roles: BTreeMap<([usize; 2], String), &'static str> = BTreeMap::new();
    for n in f.nodes.iter().filter(|n| matches!(n.sym.as_str(), "TOPIC" | "SUBJ" | "OBJ" | "PP")) {
        for a in &n.alts {
            let [Kid::Node(c), rest @ ..] = &a.kids[..] else { continue };
            if f.nodes[*c].sym != "NP" {
                continue;
            }
            let mark: String = rest
                .iter()
                .filter_map(|k| match k {
                    Kid::Token(id) => s.tokens.iter().find(|t| t.id == *id).filter(|t| t.kind.starts_with('J')).map(|t| t.base.clone()),
                    _ => None,
                })
                .collect();
            let [x, y] = span(s, f.nodes[*c].from, f.nodes[*c].to);
            let head: String = chars[x..y].iter().collect();
            let head = head.split_whitespace().last().unwrap_or("").to_string();
            // 구간은 조사 앞의 낱말로 적는다. 앞으로 얼마나 묶이는지는 포리스트에 있다
            let w = y - head.chars().count();
            roles.insert(([w, y], mark.clone()), role(&n.sym, &mark, &head));
        }
    }
    sent.roles = roles.into_iter().map(|((at, mark), role)| Role { at, mark, role }).collect();
    sent
}

/// 법령 하나. `above` 는 모법과 시행령의 기호표
pub fn bind(t: &Tools, index: &Index, law: &Law, mut names: Names, above: &[(&str, &Names)]) -> Bound {
    let mut units = vec![];
    for (n, u) in law.units.iter().enumerate() {
        let chars: Vec<char> = u.text.chars().collect();
        let mut alias: Vec<&mut Symbol> = names.syms.iter_mut().filter(|s| s.unit == n && s.kind == "alias").collect();
        let sents = sentences(&u.lattice, u.kind == "article").iter().map(|s| sentence(t, s, u, &chars, &mut alias)).collect();
        let scan = Scan { index, own: &law.name, own_id: &law.id, names: &names };
        units.push(BoundUnit { place: u.place, kind: u.kind.clone(), text: u.text.clone(), sentences: sents, refs: scan.unit(n, u), uses: names.uses(n, u, above) });
    }
    Bound { id: law.id.clone(), name: law.name.clone(), symbols: names.syms, units }
}

/// 시행령·시행규칙이면 모법과 시행령의 법령 번호
pub fn above(index: &Index, name: &str) -> Vec<String> {
    ["영", "법"].iter().filter_map(|w| parent(name, w)).filter_map(|n| index.find(&n)).map(|i| index.laws[i].id.clone()).collect()
}

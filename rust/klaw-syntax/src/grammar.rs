//! 문법 글(`grammar.txt`)을 읽어 차트가 쓰는 둘짜리·하나짜리 규칙으로 바꿉니다.
//!
//! 한 줄이 규칙 하나입니다: `왼쪽 → 오른쪽 …  ; 이름`. ` / ` 로 여러 오른쪽을 적을 수 있습니다.
//! 단말은 1단계의 종류(`JO`)이거나 `종류:기본형|기본형`(`EC:고|며`)입니다. `종류:!기본형|…` 은 그것만 빼고입니다.
//! 기호 끝의 `_`(`MOD_`)는 그 덩이가 띄어 쓴 자리나 글 끝, 문장 부호 앞에서 끝나야 한다는 뜻입니다.

use std::collections::{BTreeMap, HashMap, HashSet};

/// 1단계가 내는 종류. 문법에서 왼쪽에 나오지 않는 기호는 이 가운데 하나여야 합니다.
const KINDS: &[&str] = &[
    "N", "XP", "NUM", "REF", "DATE", "V", "XV", "CP", "EP", "EF", "EC", "ET", "EN", "JS", "JO", "JG", "JB", "JC", "JX", "JQ", "CJ",
    "AD", "DT", "PE", "CM", "DOT", "PO", "PC", "QO", "QC", "OP", "MARK", "NOTE", "UNK",
];

#[derive(Clone, Debug)]
pub struct Rule {
    pub lhs: usize,
    pub rhs: Vec<usize>,
    pub name: String,
}

/// 못 읽은 묶음을 통째로 건너뛰는 선언: `%skip 기호 단말 여는종류 닫는종류`
#[derive(Clone, Debug)]
pub struct Skip {
    pub sym: usize,
    pub arc: usize,
    pub open: String,
    pub close: String,
}

#[derive(Clone, Debug)]
pub enum Want {
    Any,
    Only(HashSet<String>),
    Not(HashSet<String>),
}

impl Want {
    fn parse(s: Option<&str>) -> Want {
        let set = |s: &str| s.split('|').map(str::to_string).collect();
        match s {
            None => Want::Any,
            Some(s) => s.strip_prefix('!').map_or_else(|| Want::Only(set(s)), |s| Want::Not(set(s))),
        }
    }

    fn takes(&self, base: &str) -> bool {
        match self {
            Want::Any => true,
            Want::Only(s) => s.contains(base),
            Want::Not(s) => !s.contains(base),
        }
    }
}

#[derive(Debug)]
pub struct Grammar {
    pub names: Vec<String>,
    pub rules: Vec<Rule>,
    pub start: usize,
    pub skips: Vec<Skip>,
    /// 안을 나누는 방법이 달라도 하나로 세는 기호(`%one`). 이어 쓴 명사가 그렇습니다(명세 8.2절).
    pub one: Vec<bool>,
    /// 문법 글에 적힌 비단말인가(쪼개며 만든 중간 기호와 단말은 거짓).
    pub nonterm: Vec<bool>,
    /// 종류 → (단말 기호, 받는 기본형)
    pub terms: HashMap<String, Vec<(usize, Want)>>,
    /// 왼쪽 자식 → (오른쪽 자식, 부모)
    pub left: Vec<Vec<(usize, usize)>>,
    /// 부모 → (왼쪽 자식, 오른쪽 자식)
    pub into: Vec<Vec<(usize, usize)>>,
    /// 하나짜리 규칙 (부모, 자식). 자식이 먼저 완성되는 차례
    pub unary: Vec<(usize, usize)>,
    /// `X_` 기호면 X
    pub spaced: Vec<Option<usize>>,
    /// 왼쪽 기호 → 규칙 번호
    pub by_lhs: Vec<Vec<usize>>,
    /// 규칙마다 앞 m 개를 읽은 중간 기호(m = 1 이면 첫 기호 자신)
    pub prefix: Vec<Vec<usize>>,
}

impl Grammar {
    pub fn parse(text: &str) -> Result<Grammar, String> {
        let mut raw: Vec<(String, Vec<String>, String)> = vec![];
        let (mut start, mut one, mut skips) = (None, vec![], vec![]);
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() {
                continue;
            }
            let err = |m: &str| format!("{}번째 줄: {m}: {line}", n + 1);
            if let Some(d) = line.strip_prefix('%') {
                let w: Vec<&str> = d.split_whitespace().collect();
                match w.as_slice() {
                    ["start", s] => start = Some(s.to_string()),
                    ["one", s @ ..] => one.extend(s.iter().map(|x| x.to_string())),
                    ["skip", a, b, o, c] => skips.push([a, b, o, c].map(|x| x.to_string())),
                    _ => return Err(err("모르는 선언")),
                }
                continue;
            }
            let (body, name) = line.split_once(" ; ").ok_or_else(|| err("이름이 없음"))?;
            let (lhs, rhs) = body.split_once('→').ok_or_else(|| err("화살표가 없음"))?;
            for alt in rhs.split(" / ") {
                let r: Vec<String> = alt.split_whitespace().map(str::to_string).collect();
                if r.is_empty() {
                    return Err(err("빈 규칙은 쓸 수 없음"));
                }
                if raw.iter().any(|(l, x, _)| l == lhs.trim() && *x == r) {
                    return Err(err("같은 규칙이 이미 있음"));
                }
                raw.push((lhs.trim().to_string(), r, name.trim().to_string()));
            }
        }
        let nts: HashSet<String> = raw.iter().map(|r| r.0.clone()).collect();
        let mut g = Grammar {
            names: vec![], rules: vec![], start: 0, skips: vec![], one: vec![], nonterm: vec![], terms: HashMap::new(),
            spaced: vec![], left: vec![], into: vec![], unary: vec![], by_lhs: vec![], prefix: vec![],
        };
        let mut ids: HashMap<String, usize> = HashMap::new();
        let mut id = |s: &str, names: &mut Vec<String>| {
            *ids.entry(s.to_string()).or_insert_with(|| {
                names.push(s.to_string());
                names.len() - 1
            })
        };
        let arcs: HashSet<&String> = skips.iter().map(|s| &s[1]).collect();
        let mut terms: BTreeMap<String, usize> = BTreeMap::new();
        for (l, r, name) in &raw {
            let lhs = id(l, &mut g.names);
            let rhs: Vec<usize> = r.iter().map(|x| id(x, &mut g.names)).collect();
            for (x, &s) in r.iter().zip(&rhs) {
                let x = match x.strip_suffix('_') {
                    Some(y) => {
                        let of = id(y, &mut g.names);
                        if !g.unary.contains(&(s, of)) {
                            g.unary.push((s, of));
                        }
                        if !nts.contains(y) { terms.insert(y.to_string(), of); }
                        continue;
                    }
                    None => x,
                };
                if !nts.contains(x) && !arcs.contains(x) {
                    if !KINDS.contains(&x.split(':').next().unwrap()) {
                        return Err(format!("모르는 기호 {x} ({l} → {})", r.join(" ")));
                    }
                    terms.insert(x.clone(), s);
                }
            }
            g.rules.push(Rule { lhs, rhs, name: name.clone() });
        }
        for (x, s) in terms {
            let (k, b) = x.split_once(':').map_or((x.as_str(), None), |(k, b)| (k, Some(b)));
            g.terms.entry(k.to_string()).or_default().push((s, Want::parse(b)));
        }
        for [a, b, o, c] in &skips {
            g.skips.push(Skip { sym: id(a, &mut g.names), arc: id(b, &mut g.names), open: o.clone(), close: c.clone() });
        }
        let mut pairs: Vec<(usize, usize, usize)> = vec![];
        for (r, rule) in g.rules.iter().enumerate() {
            let mut p = vec![usize::MAX, rule.rhs[0]];
            if rule.rhs.len() == 1 {
                g.unary.push((rule.lhs, rule.rhs[0]));
            }
            for m in 1..rule.rhs.len() {
                let to = if m + 1 == rule.rhs.len() { rule.lhs } else { id(&format!("@{}", raw[r].1[..=m].join(" ")), &mut g.names) };
                pairs.push((p[m], rule.rhs[m], to));
                p.push(to);
            }
            g.prefix.push(p);
        }
        pairs.sort();
        pairs.dedup();
        let n = g.names.len();
        g.left = vec![vec![]; n];
        g.into = vec![vec![]; n];
        for (a, b, c) in pairs {
            g.left[a].push((b, c));
            g.into[c].push((a, b));
        }
        g.by_lhs = vec![vec![]; n];
        for (r, rule) in g.rules.iter().enumerate() {
            g.by_lhs[rule.lhs].push(r);
        }
        g.spaced = g.names.iter().map(|s| if s.starts_with('@') { None } else { s.strip_suffix('_').and_then(|y| ids.get(y).copied()) }).collect();
        g.nonterm = g.names.iter().map(|s| nts.contains(s)).collect();
        g.one = vec![false; n];
        for s in one {
            g.one[*ids.get(&s).ok_or(format!("%one 의 {s} 가 문법에 없음"))?] = true;
        }
        let s = start.ok_or("%start 가 없음")?;
        g.start = *ids.get(&s).ok_or(format!("시작 기호 {s} 가 문법에 없음"))?;
        // 하나짜리 규칙을 자식이 먼저 오게 늘어놓는다. 돌면 트리가 끝없이 많아지므로 받지 않는다
        let mut depth = vec![0usize; n];
        for round in 0..=g.unary.len() {
            let mut moved = false;
            for &(a, b) in &g.unary {
                if depth[a] < depth[b] + 1 {
                    depth[a] = depth[b] + 1;
                    moved = true;
                }
            }
            if !moved {
                break;
            }
            if round == g.unary.len() {
                return Err("하나짜리 규칙이 돈다".into());
            }
        }
        g.unary.sort_by_key(|&(a, b)| (depth[a], a, b));
        Ok(g)
    }

    /// 토큰 하나가 될 수 있는 단말
    pub fn terminals(&self, kind: &str, base: &str) -> impl Iterator<Item = usize> {
        self.terms.get(kind).into_iter().flatten().filter(|(_, b)| b.takes(base)).map(|x| x.0).collect::<Vec<_>>().into_iter()
    }
}

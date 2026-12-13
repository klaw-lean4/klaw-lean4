//! 차트에서 뿌리에 닿는 것만 뽑아 공유 포리스트로 만들고 트리 수를 셉니다.

use crate::chart::Chart;
use crate::grammar::Grammar;
use crate::lattice::Sentence;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Alt {
    /// `grammar.txt` 의 규칙 이름
    pub rule: String,
    pub kids: Vec<Kid>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kid {
    /// `Lattice` 의 토큰 번호
    Token(usize),
    Node(usize),
    /// 못 읽어 건너뛴 꼭짓점 구간
    Skip(usize, usize),
}

#[derive(Clone, Debug, Serialize)]
pub struct Node {
    pub id: usize,
    pub sym: String,
    pub from: usize,
    pub to: usize,
    pub alts: Vec<Alt>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Forest {
    pub root: usize,
    pub nodes: Vec<Node>,
}

#[derive(Debug)]
pub struct Outcome {
    /// 못 읽어 통째로 건너뛴 괄호·따옴표 (시작 꼭짓점, 끝 꼭짓점)
    pub skipped: Vec<(usize, usize)>,
    /// 트리가 하나라도 있는가
    pub ok: bool,
    /// 트리 수. `u128` 을 넘으면 None
    pub n_trees: Option<u128>,
    /// `%one` 기호의 속을 하나로 본 트리 수
    pub n_reads: Option<u128>,
    /// 뿌리에 닿는 비단말 노드 수
    pub nodes: usize,
    pub chart: Chart,
    arcs: HashMap<(usize, usize, usize), Vec<usize>>,
}

impl Forest {
    /// 명세 5.4절의 P1·P2. 어긋난 것을 글로 돌려줍니다. `trees` 는 차트에서 따로 센 트리 수입니다.
    pub fn violations(&self, g: &Grammar, s: &Sentence, skipped: &[(usize, usize)], trees: Option<u128>) -> Vec<String> {
        let mut bad = vec![];
        let at: HashMap<usize, (usize, usize)> = s.tokens.iter().map(|t| (t.id, (t.from, t.to))).collect();
        let names: std::collections::HashSet<&str> = g.rules.iter().map(|r| r.name.as_str()).collect();
        let root = &self.nodes[self.root];
        if (root.from, root.to) != (0, s.n_vertex - 1) {
            bad.push("뿌리가 문장 전체를 덮지 않음".to_string());
        }
        for n in &self.nodes {
            if n.alts.is_empty() {
                bad.push(format!("노드 {} 에 만드는 방법이 없음", n.id));
            }
            for a in &n.alts {
                if !names.contains(a.rule.as_str()) {
                    bad.push(format!("노드 {}: 모르는 규칙 {}", n.id, a.rule));
                }
                let mut v = n.from;
                for k in &a.kids {
                    let (i, j) = match *k {
                        Kid::Token(t) => at.get(&t).copied().unwrap_or((usize::MAX, 0)),
                        Kid::Node(c) => (self.nodes[c].from, self.nodes[c].to),
                        Kid::Skip(i, j) if skipped.contains(&(i, j)) => (i, j),
                        Kid::Skip(..) => (usize::MAX, 0),
                    };
                    if i != v {
                        bad.push(format!("노드 {}: 자식이 이어지지 않음", n.id));
                    }
                    v = j;
                }
                if v != n.to {
                    bad.push(format!("노드 {}: 자식이 끝까지 덮지 않음", n.id));
                }
            }
        }
        if bad.is_empty() && self.count(self.root, &mut vec![None; self.nodes.len()]) != trees {
            bad.push("포리스트에서 센 트리 수가 차트와 다름".to_string());
        }
        bad
    }

    fn count(&self, i: usize, memo: &mut Vec<Option<Option<u128>>>) -> Option<u128> {
        if let Some(v) = memo[i] {
            return v;
        }
        let mut sum = Some(0u128);
        for a in &self.nodes[i].alts {
            let mut p = Some(1u128);
            for k in &a.kids {
                if let Kid::Node(c) = k {
                    let x = self.count(*c, memo);
                    p = p.and_then(|p| p.checked_mul(x?));
                }
            }
            sum = sum.and_then(|s| s.checked_add(p?));
        }
        memo[i] = Some(sum);
        sum
    }
}

impl std::fmt::Debug for Chart {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Chart({} 꼭짓점)", self.ends.len())
    }
}

type Span = (usize, usize, usize);
type Count = (Option<u128>, Option<u128>);

struct Walk<'a> {
    g: &'a Grammar,
    c: &'a Chart,
    arcs: &'a HashMap<Span, Vec<usize>>,
    memo: HashMap<Span, Count>,
    nodes: usize,
}

impl Walk<'_> {
    /// 이 칸의 이 기호를 만드는 길들. 쪼갠 규칙 하나가 (왼쪽, 오른쪽) 하나입니다.
    fn count(&mut self, x: Span) -> Count {
        if let Some(&v) = self.memo.get(&x) {
            return v;
        }
        let (i, j, s) = x;
        let add = |a: Option<u128>, b: Option<u128>| a?.checked_add(b?);
        let mul = |a: Option<u128>, b: Option<u128>| a?.checked_mul(b?);
        let tokens = self.arcs.get(&x).map_or(0, Vec::len) as u128;
        let mut v: Count = (Some(tokens), Some(tokens.min(1)));
        if self.g.nonterm[s] || self.g.spaced[s].is_some() {
            self.nodes += self.g.nonterm[s] as usize;
            for &(a, b) in &self.g.unary {
                if a == s && self.c.has(i, j, b) {
                    let w = self.count((i, j, b));
                    v = (add(v.0, w.0), add(v.1, w.1));
                }
            }
        }
        for q in 0..self.c.ends[i].len() {
            let k = self.c.ends[i][q];
            if k >= j {
                break;
            }
            let g = self.g;
            for &(a, b) in &g.into[s] {
                if self.c.has(i, k, a) && self.c.has(k, j, b) {
                    let (l, r) = (self.count((i, k, a)), self.count((k, j, b)));
                    v = (add(v.0, mul(l.0, r.0)), add(v.1, mul(l.1, r.1)));
                }
            }
        }
        if self.g.one[s] {
            v.1 = Some(1);
        }
        self.memo.insert(x, v);
        v
    }
}

/// 문장 하나를 읽습니다. 속을 못 읽은 괄호와 따옴표는 안쪽부터 통째로 건너뜁니다(명세 5.3절 규칙 3).
pub fn analyze(g: &Grammar, s: &Sentence) -> Outcome {
    let mut arcs: HashMap<Span, Vec<usize>> = HashMap::new();
    for t in &s.tokens {
        for x in g.terminals(&t.kind, &t.base) {
            arcs.entry((t.from, t.to, x)).or_default().push(t.id);
        }
    }
    let list = |arcs: &HashMap<Span, Vec<usize>>| {
        let mut v: Vec<Span> = arcs.keys().copied().collect();
        v.sort();
        v
    };
    let mut chart = Chart::build(g, &s.space, &list(&arcs));
    let mut spans: Vec<(usize, usize, usize, usize)> = vec![];
    for k in &g.skips {
        spans.extend(s.pairs(&k.open, &k.close).into_iter().map(|(i, j)| (j - i, i, j, g.skips.iter().position(|x| x.arc == k.arc).unwrap())));
    }
    spans.sort();
    let mut skipped = vec![];
    for (_, i, j, k) in spans {
        if !chart.has(i, j, g.skips[k].sym) {
            arcs.entry((i, j, g.skips[k].arc)).or_default();
            skipped.push((i, j));
            chart = Chart::build(g, &s.space, &list(&arcs));
        }
    }
    let root = (0, s.n_vertex - 1, g.start);
    let ok = s.n_vertex > 1 && chart.has(root.0, root.1, root.2);
    let (mut trees, mut shapes, mut nodes) = (Some(0), Some(0), 0);
    if ok {
        // 건너뛴 묶음은 토큰이 없으므로 하나로 센다
        let mut counted = arcs.clone();
        counted.values_mut().filter(|v| v.is_empty()).for_each(|v| v.push(usize::MAX));
        let mut w = Walk { g, c: &chart, arcs: &counted, memo: HashMap::new(), nodes: 0 };
        (trees, shapes) = w.count(root);
        nodes = w.nodes;
    }
    Outcome { skipped, ok, n_trees: trees, n_reads: shapes, nodes, chart, arcs }
}

impl Outcome {
    /// 포리스트를 `grammar.txt` 의 규칙 그대로 펼칩니다. 못 읽은 문장이면 None.
    pub fn forest(&self, g: &Grammar, s: &Sentence) -> Option<Forest> {
        if !self.ok {
            return None;
        }
        let root = (0, s.n_vertex - 1, g.start);
        let mut ids: HashMap<Span, usize> = HashMap::from([(root, 0)]);
        let mut todo = vec![root];
        let mut nodes = vec![];
        let mut at = 0;
        while at < todo.len() {
            let (i, j, sym) = todo[at];
            let mut alts = vec![];
            for &r in &g.by_lhs[sym] {
                let mut splits = vec![];
                self.splits(g, r, i, j, g.rules[r].rhs.len(), &mut vec![], &mut splits);
                for spans in splits {
                    // 자식마다 (토큰이면 고를 수 있는 것들, 비단말이면 노드 하나)
                    let mut rows: Vec<Vec<Kid>> = vec![vec![]];
                    for mut x in spans {
                        x.2 = g.spaced[x.2].unwrap_or(x.2);
                        let opts: Vec<Kid> = if g.nonterm[x.2] {
                            let n = ids.len();
                            let id = *ids.entry(x).or_insert_with(|| {
                                todo.push(x);
                                n
                            });
                            vec![Kid::Node(id)]
                        } else {
                            match &self.arcs[&x] {
                                v if v.is_empty() => vec![Kid::Skip(x.0, x.1)],
                                v => v.iter().map(|&t| Kid::Token(t)).collect(),
                            }
                        };
                        rows = rows.into_iter().flat_map(|row| opts.iter().map(move |&o| [row.clone(), vec![o]].concat())).collect();
                    }
                    alts.extend(rows.into_iter().map(|kids| Alt { rule: g.rules[r].name.clone(), kids }));
                }
            }
            nodes.push(Node { id: at, sym: g.names[sym].clone(), from: i, to: j, alts });
            at += 1;
        }
        Some(Forest { root: 0, nodes })
    }

    /// 규칙 `r` 의 앞 `m` 개가 (i, j)를 덮는 모든 나눔
    #[allow(clippy::too_many_arguments)]
    fn splits(&self, g: &Grammar, r: usize, i: usize, j: usize, m: usize, tail: &mut Vec<Span>, out: &mut Vec<Vec<Span>>) {
        let last = g.rules[r].rhs[m - 1];
        if m == 1 {
            if self.chart.has(i, j, last) {
                out.push(std::iter::once((i, j, last)).chain(tail.iter().rev().copied()).collect());
            }
            return;
        }
        for &k in self.chart.ends[i].iter().take_while(|&&k| k < j) {
            if self.chart.has(k, j, last) && self.chart.has(i, k, g.prefix[r][m - 1]) {
                tail.push((k, j, last));
                self.splits(g, r, i, k, m - 1, tail, out);
                tail.pop();
            }
        }
    }

    /// 못 읽은 문장을 가장 적은 덩어리로 덮은 것: (시작, 끝, 덩어리의 기호들). 어디서 끊기는지 보는 데 씁니다.
    pub fn pieces(&self, g: &Grammar, n: usize) -> Vec<(usize, usize, Vec<String>)> {
        let mut best: Vec<(usize, usize)> = vec![(usize::MAX / 2, 0); n];
        best[n - 1].0 = 0;
        for i in (0..n - 1).rev() {
            for &j in &self.chart.ends[i] {
                let cost = best[j].0 + if self.chart.symbols(i, j).iter().any(|&s| g.nonterm[s]) { 2 } else { 3 };
                if cost <= best[i].0 {
                    best[i] = (cost, j);
                }
            }
        }
        let (mut v, mut out) = (0, vec![]);
        while v < n - 1 && best[v].1 > v {
            let j = best[v].1;
            let all = self.chart.symbols(v, j);
            let mut names: Vec<String> = all.iter().filter(|&&s| g.nonterm[s]).map(|&s| g.names[s].clone()).collect();
            if names.is_empty() {
                names = all.iter().filter(|&&s| !g.names[s].starts_with('@')).map(|&s| g.names[s].clone()).collect();
            }
            out.push((v, j, names));
            v = j;
        }
        out
    }
}

/// 트리 하나에 함께 들어갈 수 있는 덩이가 가장 많은 트리를 찾습니다. 손으로 적은 정답을 채점할 때 씁니다.
///
/// `spans` 는 글자 구간 (시작, 끝)입니다. 덩이 끝의 쉼표는 세지 않습니다. 돌려주는 값은 그 트리에 든 덩이 번호입니다.
pub fn best_match(f: &Forest, s: &Sentence, spans: &[(usize, usize)]) -> Vec<usize> {
    let (mut begin, mut end) = (vec![usize::MAX; s.n_vertex], vec![0; s.n_vertex]);
    let mut comma = vec![None; s.n_vertex];
    for t in &s.tokens {
        begin[t.from] = begin[t.from].min(t.at[0]);
        end[t.to] = end[t.to].max(t.at[1]);
        if t.kind == "CM" {
            comma[t.to] = Some(t.from);
        }
    }
    // 구간 끝이 뺀 글자(한자 병기, 개정 표지)에 걸리면 바로 앞 토큰의 끝으로 당긴다
    let cut = |b: usize| s.tokens.iter().map(|t| t.at[1]).filter(|&e| e <= b).max().unwrap_or(b);
    let spans: Vec<(usize, usize)> = spans.iter().map(|&(a, b)| (a, cut(b))).collect();
    let here = |n: &Node| {
        let to = comma[n.to].filter(|&v| v > n.from).unwrap_or(n.to);
        spans.iter().position(|&x| x == (begin[n.from], end[to]) || x == (begin[n.from], end[n.to]))
    };
    fn go(i: usize, f: &Forest, here: &dyn Fn(&Node) -> Option<usize>, memo: &mut Vec<Option<Vec<usize>>>) -> Vec<usize> {
        if let Some(v) = &memo[i] {
            return v.clone();
        }
        // 하나짜리 규칙은 같은 구간을 다시 덮으므로 한 번만 센다
        let own = here(&f.nodes[i]);
        let mut best: Vec<usize> = vec![];
        for a in &f.nodes[i].alts {
            let mut v: Vec<usize> = vec![];
            for k in &a.kids {
                if let Kid::Node(c) = k {
                    v.extend(go(*c, f, here, memo));
                }
            }
            v.extend(own.filter(|x| !v.contains(x)));
            if v.len() > best.len() {
                best = v;
            }
        }
        memo[i] = Some(best.clone());
        best
    }
    go(f.root, f, &here, &mut vec![None; f.nodes.len()])
}

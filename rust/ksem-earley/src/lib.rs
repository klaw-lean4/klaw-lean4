//! ksem 문장 문법의 Earley 인식기와 공유 포리스트(DAG) 추출.
//!
//! `ksem/_ksem_fast.c`의 `run_earley_core`와 `py_parse_dag`를 그대로 옮긴 것입니다.
//! 항목·역포인터·대기 목록의 삽입 순서를 C판과 같게 두어, 같은 입력에서 같은
//! DAG(노드 번호까지)가 나오게 합니다. C판의 고정 상한(기호 64, 규칙 256, 우변 5,
//! 어절 63)은 기호 비트마스크가 `u64`이라 기호 64만 남기고 나머지는 `Limits`로 받습니다.

pub mod text;

/// 기호 비트마스크가 `u64`이므로 기호 수의 상한은 64로 고정입니다.
pub const MAX_SYMS: usize = 64;

/// C판 상한. 기본값은 C판과 같고, 바꿔 쓸 수 있습니다.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_rules: usize,
    pub max_rhs: usize,
    /// 받는 어절 수의 상한(C판은 `MAX_LEN - 1` = 63).
    pub max_len: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_rules: 256, max_rhs: 5, max_len: 63 }
    }
}

/// 문법·격자가 상한이나 모양을 어길 때. 잘라 내지 않고 이 오류로 알린다.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// 기호 수가 0이거나 64를 넘음(마스크가 `u64`).
    NumSyms,
    /// `Elems`/`Args` 기호 번호가 범위 밖.
    SpecialSym,
    /// 규칙이 없거나 `Limits::max_rules` 를 넘음.
    Rules,
    /// 이 번호의 규칙: 좌변이 범위 밖이거나 우변이 `Limits::max_rhs` 를 넘음.
    RuleShape(usize),
    /// 이 번호의 규칙: 우변 기호가 범위 밖.
    RhsSym(usize),
    /// 어절 수가 `Limits::max_len` 을 넘음(값은 받은 어절 수).
    LatticeLen(usize),
    /// 시작 기호가 범위 밖.
    StartSym,
    /// 이 위치 어절의 품사 번호가 범위 밖.
    TagId(usize),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NumSyms => write!(f, "기호 수가 범위 밖(1..=64)"),
            Error::SpecialSym => write!(f, "Elems/Args 기호 번호가 범위 밖"),
            Error::Rules => write!(f, "규칙 수가 범위 밖"),
            Error::RuleShape(r) => write!(f, "규칙 {r}: 좌변이나 우변 길이가 범위 밖"),
            Error::RhsSym(r) => write!(f, "규칙 {r}: 우변 기호가 범위 밖"),
            Error::LatticeLen(n) => write!(f, "어절 {n}개: 상한을 넘음"),
            Error::StartSym => write!(f, "시작 기호가 범위 밖"),
            Error::TagId(k) => write!(f, "어절 {k}: 품사 번호가 범위 밖"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Debug)]
pub struct Rule {
    pub lhs: usize,
    pub rhs: Vec<usize>,
    /// 이 규칙을 끝까지 읽으려면 남은 입력에 있어야 하는 단말 기호 마스크.
    pub req: u64,
}

#[derive(Clone, Debug)]
pub struct Grammar {
    pub num_syms: usize,
    pub nonterm: u64,
    pub nullable: u64,
    pub rules: Vec<Rule>,
    pub elems_sym: Option<usize>,
    pub args_sym: Option<usize>,
    pub by_lhs: Vec<Vec<usize>>,
    pub limits: Limits,
}

impl Grammar {
    pub fn new(
        num_syms: usize,
        nonterm: u64,
        nullable: u64,
        rules: Vec<Rule>,
        elems_sym: Option<usize>,
        args_sym: Option<usize>,
        limits: Limits,
    ) -> Result<Grammar, Error> {
        if num_syms == 0 || num_syms > MAX_SYMS {
            return Err(Error::NumSyms);
        }
        if elems_sym.is_some_and(|s| s >= num_syms) || args_sym.is_some_and(|s| s >= num_syms) {
            return Err(Error::SpecialSym);
        }
        if rules.is_empty() || rules.len() > limits.max_rules {
            return Err(Error::Rules);
        }
        let mut by_lhs = vec![Vec::new(); num_syms];
        for (ri, r) in rules.iter().enumerate() {
            if r.lhs >= num_syms || r.rhs.len() > limits.max_rhs {
                return Err(Error::RuleShape(ri));
            }
            if r.rhs.iter().any(|&s| s >= num_syms) {
                return Err(Error::RhsSym(ri));
            }
            by_lhs[r.lhs].push(ri);
        }
        Ok(Grammar { num_syms, nonterm, nullable, rules, elems_sym, args_sym, by_lhs, limits })
    }

    #[inline]
    fn is_nonterm(&self, s: usize) -> bool {
        (self.nonterm >> s) & 1 == 1
    }
}

/// 역포인터 하나. `stem`이 `Some(j)`이면 단말(어절 `m`의 `j`번째 후보),
/// `None`이면 비단말 `sym`이 구간 `[m, k)`를 덮은 것입니다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackPtr {
    pub m: usize,
    pub sym: usize,
    pub stem: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub k: usize,
    pub ri: usize,
    pub dot: usize,
    pub org: usize,
    pub bps: Vec<BackPtr>,
}

/// 인식이 끝난 차트. 항목 번호는 삽입 순서입니다.
pub struct Chart<'g> {
    pub g: &'g Grammar,
    pub n: usize,
    pub items: Vec<Item>,
    slots: Vec<i32>,
}

impl<'g> Chart<'g> {
    #[inline]
    fn code(&self, k: usize, ri: usize, dot: usize, org: usize) -> usize {
        let n1 = self.n + 1;
        let r1 = self.g.limits.max_rhs + 1;
        ((k * self.g.rules.len() + ri) * r1 + dot) * n1 + org
    }

    /// 항목 `(ri, dot, org)`가 위치 `k`에 있으면 그 번호.
    pub fn slot(&self, k: usize, ri: usize, dot: usize, org: usize) -> Option<usize> {
        let v = self.slots[self.code(k, ri, dot, org)];
        if v < 0 { None } else { Some(v as usize) }
    }

    fn complete_at(&self, sym: usize, i: usize, j: usize) -> bool {
        self.g.by_lhs[sym].iter().any(|&ri| self.slot(j, ri, self.g.rules[ri].rhs.len(), i).is_some())
    }

    /// 시작 기호가 `[0, n)`을 덮었는가.
    pub fn parsed(&self, start: usize) -> bool {
        self.complete_at(start, 0, self.n)
    }

    /// 파싱되지 않았을 때 C판이 돌려주는 값: `Elems`나 `Args`가 `[0, k)`를 덮는 가장 큰 `k`.
    pub fn best_prefix(&self) -> usize {
        for k in (0..=self.n).rev() {
            if self.g.elems_sym.is_some_and(|s| self.complete_at(s, 0, k))
                || self.g.args_sym.is_some_and(|s| self.complete_at(s, 0, k))
            {
                return k;
            }
        }
        0
    }
}

struct Builder<'g> {
    chart: Chart<'g>,
    waits: Vec<Vec<Vec<usize>>>, // [k][sym] → 항목 번호(삽입 순서)
}

impl<'g> Builder<'g> {
    fn add(&mut self, k: usize, ri: usize, dot: usize, org: usize, bp: Option<BackPtr>,
           agenda: Option<&mut Vec<usize>>) -> usize {
        let code = self.chart.code(k, ri, dot, org);
        let id = if self.chart.slots[code] < 0 {
            let id = self.chart.items.len();
            self.chart.items.push(Item { k, ri, dot, org, bps: Vec::new() });
            self.chart.slots[code] = id as i32;
            let rhs = &self.chart.g.rules[ri].rhs;
            if dot < rhs.len() && self.chart.g.is_nonterm(rhs[dot]) {
                self.waits[k][rhs[dot]].push(id);
            }
            if let Some(a) = agenda {
                a.push(id);
            }
            id
        } else {
            self.chart.slots[code] as usize
        };
        if let Some(b) = bp {
            let bps = &mut self.chart.items[id].bps;
            if !bps.contains(&b) {
                bps.push(b);
            }
        }
        id
    }
}

/// 어절 격자: `lattice[m]`은 어절 `m`의 품사(기호 번호) 후보 목록입니다.
pub fn recognize<'g>(g: &'g Grammar, lattice: &[Vec<usize>], start: usize) -> Result<Chart<'g>, Error> {
    recognize_with(g, lattice, start, true)
}

/// `prune` 이 거짓이면 요구 마스크로 예측을 줄이지 않습니다. 닫힘 인증서(`closed`)는 이 차트로 냅니다.
pub fn recognize_with<'g>(g: &'g Grammar, lattice: &[Vec<usize>], start: usize, prune: bool) -> Result<Chart<'g>, Error> {
    let n = lattice.len();
    if n > g.limits.max_len {
        return Err(Error::LatticeLen(n));
    }
    if start >= g.num_syms {
        return Err(Error::StartSym);
    }
    let mut pos = vec![0u64; n + 1];
    for (k, cell) in lattice.iter().enumerate() {
        for &t in cell {
            if t >= g.num_syms {
                return Err(Error::TagId(k));
            }
            pos[k] |= 1u64 << t;
        }
    }
    let mut suffix = vec![0u64; n + 1];
    for k in (0..n).rev() {
        suffix[k] = suffix[k + 1] | pos[k];
    }
    if !prune {
        suffix = vec![u64::MAX; n + 1];
    }
    let size = (n + 1) * g.rules.len() * (g.limits.max_rhs + 1) * (n + 1);
    let mut b = Builder {
        chart: Chart { g, n, items: Vec::new(), slots: vec![-1; size] },
        waits: vec![vec![Vec::new(); g.num_syms]; n + 1],
    };

    let mut next_pos_start = 0usize;
    for k in 0..=n {
        let mut agenda: Vec<usize> = Vec::new();
        if k == 0 {
            for &ri in &g.by_lhs[start] {
                if g.rules[ri].req & !suffix[0] != 0 {
                    continue;
                }
                b.add(0, ri, 0, 0, None, Some(&mut agenda));
            }
        } else {
            agenda.extend(
                b.chart.items[next_pos_start..]
                    .iter()
                    .enumerate()
                    .filter(|(_, it)| it.k == k)
                    .map(|(i, _)| next_pos_start + i),
            );
        }
        let mut predicted = 0u64;
        let mut completed = vec![0u64; k + 1];
        let end_before_scan = b.chart.items.len();
        let mut ai = 0;
        while ai < agenda.len() {
            let id = agenda[ai];
            ai += 1;
            let (ri, dot, org) = {
                let it = &b.chart.items[id];
                (it.ri, it.dot, it.org)
            };
            let rule = &g.rules[ri];
            if dot < rule.rhs.len() {
                let sym = rule.rhs[dot];
                if g.is_nonterm(sym) {
                    if (predicted >> sym) & 1 == 0 {
                        predicted |= 1u64 << sym;
                        for &rj in &g.by_lhs[sym] {
                            if g.rules[rj].req & !suffix[k] != 0 {
                                continue;
                            }
                            b.add(k, rj, 0, k, None, Some(&mut agenda));
                        }
                    }
                    if (g.nullable >> sym) & 1 == 1 || (completed[k] >> sym) & 1 == 1 {
                        b.add(k, ri, dot + 1, org, Some(BackPtr { m: k, sym, stem: None }), Some(&mut agenda));
                    }
                } else if k < n && (pos[k] >> sym) & 1 == 1 {
                    for (j, &t) in lattice[k].iter().enumerate() {
                        if t == sym {
                            b.add(k + 1, ri, dot + 1, org, Some(BackPtr { m: k, sym, stem: Some(j) }), None);
                        }
                    }
                }
            } else {
                let lhs = rule.lhs;
                if (completed[org] >> lhs) & 1 == 0 {
                    completed[org] |= 1u64 << lhs;
                    // C판처럼 지금 있는 대기 항목까지만 본다(도는 동안 붙은 것은 제외).
                    let cnt = b.waits[org][lhs].len();
                    for w in 0..cnt {
                        let wid = b.waits[org][lhs][w];
                        let (wri, wdot, worg) = {
                            let it = &b.chart.items[wid];
                            (it.ri, it.dot, it.org)
                        };
                        b.add(k, wri, wdot + 1, worg, Some(BackPtr { m: org, sym: lhs, stem: None }), Some(&mut agenda));
                    }
                }
            }
        }
        next_pos_start = end_before_scan;
    }
    Ok(b.chart)
}

/// 공유 포리스트의 자식 하나: 앞 항목 번호(없으면 `None`)와, 단말 `(어절, 후보)` 또는 기호 노드 번호.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Child {
    Term { m: usize, stem: usize },
    Sym(usize),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dag {
    /// 기호 노드마다 `(규칙, 항목 노드 번호 또는 빈 규칙이면 None)`.
    pub sym_nodes: Vec<Vec<(usize, Option<usize>)>>,
    /// 항목 노드마다 `(앞 항목 노드, 자식)`.
    pub item_nodes: Vec<Vec<(Option<usize>, Child)>>,
}

/// `py_parse_dag`와 같은 순서로 시작 기호에서 닿는 노드만 꺼냅니다.
pub fn extract_dag(c: &Chart, start: usize) -> Dag {
    use std::collections::HashMap;
    let g = c.g;
    let mut sym_q: Vec<(usize, usize, usize)> = vec![(start, 0, c.n)];
    let mut sym_map: HashMap<(usize, usize, usize), usize> = HashMap::new();
    sym_map.insert((start, 0, c.n), 0);
    let mut item_q: Vec<usize> = Vec::new();
    let mut item_map: HashMap<usize, usize> = HashMap::new();
    let mut dag = Dag::default();
    let (mut si, mut ii) = (0, 0);
    while si < sym_q.len() || ii < item_q.len() {
        while si < sym_q.len() {
            let (sym, i, j) = sym_q[si];
            si += 1;
            let mut rl = Vec::new();
            for &ri in &g.by_lhs[sym] {
                let rlen = g.rules[ri].rhs.len();
                let Some(slot) = c.slot(j, ri, rlen, i) else { continue };
                let iid = if rlen > 0 {
                    Some(*item_map.entry(slot).or_insert_with(|| {
                        item_q.push(slot);
                        item_q.len() - 1
                    }))
                } else {
                    None
                };
                rl.push((ri, iid));
            }
            dag.sym_nodes.push(rl);
        }
        while ii < item_q.len() {
            let slot = item_q[ii];
            ii += 1;
            let it = &c.items[slot];
            let mut bl = Vec::new();
            for e in &it.bps {
                let prev = if it.dot >= 2 {
                    let Some(ps) = c.slot(e.m, it.ri, it.dot - 1, it.org) else { continue };
                    Some(*item_map.entry(ps).or_insert_with(|| {
                        item_q.push(ps);
                        item_q.len() - 1
                    }))
                } else {
                    None
                };
                let child = match e.stem {
                    Some(j) => Child::Term { m: e.m, stem: j },
                    None => {
                        let key = (e.sym, e.m, it.k);
                        Child::Sym(*sym_map.entry(key).or_insert_with(|| {
                            sym_q.push(key);
                            sym_q.len() - 1
                        }))
                    }
                };
                bl.push((prev, child));
            }
            dag.item_nodes.push(bl);
        }
    }
    dag
}

/// 인증서 항목의 근거(Lean `KLawC.EarleyCert.Just`와 같은 꼴). 번호는 인증서 안의 앞선 자리.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Just {
    Pred,
    Scan(usize),
    Comp(usize, usize),
}

/// 차트를 Lean 이 검사할 인증서로 바꿉니다. 항목마다 근거 하나를 고르고, 근거가 가리키는
/// 항목이 늘 앞에 오도록 늘어놓습니다. 근거를 찾지 못한 항목은 넣지 않습니다
/// (인식기가 맞다면 없어야 하며, 그 수를 함께 돌려줍니다).
pub fn certificate(c: &Chart) -> (Vec<(Item, Just)>, usize) {
    let g = c.g;
    let nitems = c.items.len();
    let mut pos: Vec<Option<usize>> = vec![None; nitems];
    let mut out: Vec<(Item, Just)> = Vec::with_capacity(nitems);
    // 완성 항목 찾기: (기호, 시작, 끝) → 차트 번호들
    let completed = |sym: usize, i: usize, j: usize| -> Vec<usize> {
        g.by_lhs[sym]
            .iter()
            .filter_map(|&ri| c.slot(j, ri, g.rules[ri].rhs.len(), i))
            .collect()
    };
    loop {
        let mut progress = false;
        for id in 0..nitems {
            if pos[id].is_some() {
                continue;
            }
            let it = &c.items[id];
            let just = if it.dot == 0 {
                Some(Just::Pred)
            } else {
                let mut found = None;
                for e in &it.bps {
                    let Some(p) = c.slot(e.m, it.ri, it.dot - 1, it.org) else { continue };
                    let Some(pp) = pos[p] else { continue };
                    match e.stem {
                        Some(_) => {
                            found = Some(Just::Scan(pp));
                        }
                        None => {
                            if let Some(cc) = completed(e.sym, e.m, it.k).into_iter().find_map(|x| pos[x]) {
                                found = Some(Just::Comp(pp, cc));
                            }
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                }
                found
            };
            if let Some(j) = just {
                pos[id] = Some(out.len());
                out.push((it.clone(), j));
                progress = true;
            }
        }
        if !progress || out.len() == nitems {
            break;
        }
    }
    let missing = nitems - out.len();
    (out, missing)
}

/// Lean `okAt` 을 그대로 옮긴 검사(시험용, 신뢰 기반이 아님).
pub fn check_certificate(g: &Grammar, lattice: &[Vec<usize>], cert: &[(Item, Just)]) -> Result<(), usize> {
    for (idx, (it, j)) in cert.iter().enumerate() {
        let Some(r) = g.rules.get(it.ri) else { return Err(idx) };
        let ok = match *j {
            Just::Pred => it.dot == 0 && it.k == it.org,
            Just::Scan(p) => {
                p < idx && {
                    let ep = &cert[p].0;
                    ep.ri == it.ri && ep.org == it.org && ep.dot + 1 == it.dot && ep.k + 1 == it.k
                        && r.rhs.get(ep.dot).is_some_and(|&s| {
                            !g.is_nonterm(s) && lattice.get(ep.k).is_some_and(|cell| cell.contains(&s))
                        })
                }
            }
            Just::Comp(p, cc) => {
                p < idx && cc < idx && {
                    let (ep, ec) = (&cert[p].0, &cert[cc].0);
                    ep.ri == it.ri && ep.org == it.org && ep.dot + 1 == it.dot && ec.org == ep.k && ec.k == it.k
                        && g.rules.get(ec.ri).is_some_and(|rc| {
                            ec.dot == rc.rhs.len() && r.rhs.get(ep.dot) == Some(&rc.lhs)
                        })
                }
            }
        };
        if !ok {
            return Err(idx);
        }
    }
    Ok(())
}

/// 인증서에서 `root` 자리 항목이 기대는 항목만 남깁니다(순서와 근거 번호는 다시 매김).
/// "파싱됐다"를 확인하는 데는 이것으로 충분합니다.
pub fn prune_certificate(cert: &[(Item, Just)], root: usize) -> Vec<(Item, Just)> {
    let mut need = vec![false; cert.len()];
    need[root] = true;
    for idx in (0..=root).rev() {
        if !need[idx] {
            continue;
        }
        match cert[idx].1 {
            Just::Pred => {}
            Just::Scan(p) => need[p] = true,
            Just::Comp(p, c) => {
                need[p] = true;
                need[c] = true;
            }
        }
    }
    let mut map = vec![usize::MAX; cert.len()];
    let mut out = Vec::new();
    for idx in 0..=root {
        if need[idx] {
            map[idx] = out.len();
            let j = match cert[idx].1 {
                Just::Pred => Just::Pred,
                Just::Scan(p) => Just::Scan(map[p]),
                Just::Comp(p, c) => Just::Comp(map[p], map[c]),
            };
            out.push((cert[idx].0.clone(), j));
        }
    }
    out
}

/// 시작 기호의 완성 항목 `(n, ri, |rhs|, 0)` 이 인증서 몇째 자리에 있는지.
pub fn root_index(c: &Chart, cert: &[(Item, Just)], start: usize) -> Option<usize> {
    cert.iter().position(|(it, _)| {
        it.k == c.n && it.org == 0 && c.g.rules[it.ri].lhs == start && it.dot == c.g.rules[it.ri].rhs.len()
    })
}

/// 인증서를 Lean 식으로 씁니다(`KLawC.EarleyCert` 의 `Gram`, `Lat`, `List Entry`).
pub fn lean_cert(g: &Grammar, lattice: &[Vec<usize>], cert: &[(Item, Just)]) -> (String, String, String) {
    use std::fmt::Write;
    let mut gs = String::from("{ rules := [");
    for (i, r) in g.rules.iter().enumerate() {
        if i > 0 {
            gs.push_str(", ");
        }
        write!(gs, "⟨{}, {:?}⟩", r.lhs, r.rhs).unwrap();
    }
    gs.push_str("], nonterm := [");
    for s in 0..g.num_syms {
        if s > 0 {
            gs.push_str(", ");
        }
        gs.push_str(if g.is_nonterm(s) { "true" } else { "false" });
    }
    gs.push_str("] }");
    let ls = format!("{:?}", lattice);
    let mut cs = String::from("[");
    for (i, (it, j)) in cert.iter().enumerate() {
        if i > 0 {
            cs.push_str(",\n  ");
        }
        let js = match j {
            Just::Pred => ".pred".to_string(),
            Just::Scan(p) => format!("(.scan {p})"),
            Just::Comp(p, c) => format!("(.comp {p} {c})"),
        };
        write!(cs, "⟨⟨{}, {}, {}, {}⟩, {}⟩", it.k, it.ri, it.dot, it.org, js).unwrap();
    }
    cs.push(']');
    (gs, ls, cs)
}

/// Lean `closed` 를 그대로 옮긴 검사(시험용). 실패하면 걸린 항목 번호.
pub fn check_closed(g: &Grammar, lattice: &[Vec<usize>], start: usize, items: &[Item]) -> Result<(), String> {
    check_closed_with(g, lattice, start, items, false)
}

/// `prune` 이면 Lean `closedT` 처럼, 남은 입력에 요구 품사가 없는 규칙의 예측은 요구하지 않는다.
pub fn check_closed_with(g: &Grammar, lattice: &[Vec<usize>], start: usize, items: &[Item], prune: bool) -> Result<(), String> {
    let n = lattice.len();
    let mut suffix = vec![0u64; n + 1];
    for k in (0..n).rev() {
        suffix[k] = suffix[k + 1] | lattice[k].iter().fold(0u64, |a, &t| a | (1u64 << t));
    }
    let need = |k: usize, rj: usize| !prune || g.rules[rj].req & !suffix.get(k).copied().unwrap_or(0) == 0;
    use std::collections::HashSet;
    let set: HashSet<(usize, usize, usize, usize)> = items.iter().map(|i| (i.k, i.ri, i.dot, i.org)).collect();
    let has = |k, ri, dot, org| set.contains(&(k, ri, dot, org));
    if g.rules.iter().any(|r| !g.is_nonterm(r.lhs)) {
        return Err("좌변이 단말인 규칙".into());
    }
    for (ri, r) in g.rules.iter().enumerate() {
        if r.lhs == start && need(0, ri) && !has(0, ri, 0, 0) {
            return Err(format!("시작 예측 없음: 규칙 {ri}"));
        }
    }
    for (x, it) in items.iter().enumerate() {
        let r = &g.rules[it.ri];
        match r.rhs.get(it.dot) {
            Some(&s) if g.is_nonterm(s) => {
                for &rj in &g.by_lhs[s] {
                    if need(it.k, rj) && !has(it.k, rj, 0, it.k) {
                        return Err(format!("예측 빠짐: 항목 {x}"));
                    }
                }
            }
            Some(&s) => {
                if lattice.get(it.k).is_some_and(|c| c.contains(&s)) && !has(it.k + 1, it.ri, it.dot + 1, it.org) {
                    return Err(format!("읽기 빠짐: 항목 {x}"));
                }
            }
            None => {
                for p in items.iter().filter(|p| p.k == it.org) {
                    if g.rules[p.ri].rhs.get(p.dot) == Some(&r.lhs) && !has(it.k, p.ri, p.dot + 1, p.org) {
                        return Err(format!("완성 빠짐: 항목 {x}"));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Lean `closedT` 에 넣을 색인(`T`, `byLhs`, `W`)을 Lean 식으로 씁니다.
pub fn lean_closed_tables(g: &Grammar, items: &[Item], n: usize) -> (String, String, String) {
    let nr = g.rules.len();
    let mut t = vec![vec![Vec::<(usize, usize)>::new(); nr]; n + 1];
    let mut w = vec![vec![Vec::<(usize, usize, usize)>::new(); g.num_syms]; n + 1];
    for it in items {
        t[it.k][it.ri].push((it.dot, it.org));
        if let Some(&s) = g.rules[it.ri].rhs.get(it.dot) {
            w[it.k][s].push((it.ri, it.dot, it.org));
        }
    }
    // 뒤쪽 빈 칸은 잘라 식을 줄인다(getD 가 [] 를 돌려주므로 뜻은 같다).
    fn trim<T: Clone>(v: &mut Vec<Vec<T>>) {
        while v.last().is_some_and(|x| x.is_empty()) {
            v.pop();
        }
    }
    let mut ts = String::from("[");
    for (k, row) in t.iter_mut().enumerate() {
        trim(row);
        if k > 0 {
            ts.push_str(",\n ");
        }
        ts.push_str(&format!("{:?}", row));
    }
    ts.push(']');
    let mut ws = String::from("[");
    for (k, row) in w.iter_mut().enumerate() {
        trim(row);
        if k > 0 {
            ws.push_str(",\n ");
        }
        ws.push_str(&format!("{:?}", row));
    }
    ws.push(']');
    let bl: Vec<Vec<usize>> = g.by_lhs.clone();
    (ts, format!("{:?}", bl), ws)
}

/// 파이썬 `_SYM_REQ` 와 같은 고정점: 기호를 어떻게 펼쳐도 반드시 나오는 단말 품사 마스크.
pub fn sym_req(g: &Grammar) -> Vec<u64> {
    let all_term: u64 = (0..g.num_syms).filter(|&s| !g.is_nonterm(s)).fold(0, |a, s| a | (1u64 << s));
    let mut req: Vec<u64> = (0..g.num_syms)
        .map(|s| {
            if (g.nullable >> s) & 1 == 1 { 0 } else if g.is_nonterm(s) { all_term } else { 1u64 << s }
        })
        .collect();
    loop {
        let mut changed = false;
        for s in 0..g.num_syms {
            if !g.is_nonterm(s) {
                continue;
            }
            let nm = if (g.nullable >> s) & 1 == 1 {
                0
            } else {
                g.by_lhs[s].iter().fold(all_term, |a, &ri| a & g.rules[ri].rhs.iter().fold(0, |b, &x| b | req[x]))
            };
            if nm != req[s] {
                req[s] = nm;
                changed = true;
            }
        }
        if !changed {
            return req;
        }
    }
}

fn bits(m: u64) -> Vec<usize> {
    (0..64).filter(|&i| (m >> i) & 1 == 1).collect()
}

/// Lean `reqOk` 에 넣을 `symReq`, `ruleReq` 를 Lean 식으로.
pub fn lean_req(g: &Grammar) -> (String, String) {
    let sr: Vec<Vec<usize>> = sym_req(g).into_iter().map(bits).collect();
    let rr: Vec<Vec<usize>> = g.rules.iter().map(|r| bits(r.req)).collect();
    (format!("{:?}", sr), format!("{:?}", rr))
}

/// 공유 포리스트가 나타내는 파스 트리(유도) 수. 넘치면 `u128::MAX` 에서 멈춘다.
/// 의미값은 서로 다른 트리가 같은 값을 낼 수 있으므로 이 수는 서로 다른 읽기 수의 상한이다.
pub fn count_trees(d: &Dag) -> u128 {
    fn sym(d: &Dag, s: usize, ms: &mut Vec<Option<u128>>, mi: &mut Vec<Option<u128>>) -> u128 {
        if let Some(v) = ms[s] {
            return v;
        }
        ms[s] = Some(0); // 순환 방지
        let mut t: u128 = 0;
        for &(_, iid) in &d.sym_nodes[s] {
            let c = match iid { None => 1, Some(i) => item(d, i, ms, mi) };
            t = t.saturating_add(c);
        }
        ms[s] = Some(t);
        t
    }
    fn item(d: &Dag, i: usize, ms: &mut Vec<Option<u128>>, mi: &mut Vec<Option<u128>>) -> u128 {
        if let Some(v) = mi[i] {
            return v;
        }
        mi[i] = Some(0);
        let mut t: u128 = 0;
        for &(p, ch) in &d.item_nodes[i] {
            let a = match p { None => 1, Some(p) => item(d, p, ms, mi) };
            let b = match ch { Child::Term { .. } => 1, Child::Sym(s) => sym(d, s, ms, mi) };
            t = t.saturating_add(a.saturating_mul(b));
        }
        mi[i] = Some(t);
        t
    }
    if d.sym_nodes.is_empty() {
        return 0;
    }
    let mut ms = vec![None; d.sym_nodes.len()];
    let mut mi = vec![None; d.item_nodes.len()];
    sym(d, 0, &mut ms, &mut mi)
}

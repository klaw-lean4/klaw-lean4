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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    NumSyms,
    Mask,
    SpecialSym,
    Rules,
    RuleShape(usize),
    LhsTerm(usize),
    RhsSym(usize),
    RuleReq(usize),
    LatticeLen(usize),
    StartSym,
    TagId(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// 규칙마다 (규칙, 점) 칸의 시작 자리. 규칙 `ri` 의 점 `d` 는 `dot_off[ri] + d` 이고, 칸 수는 `dots` 다.
    /// 우변 길이만큼만 칸을 두어 차트 표가 `max_rhs + 1` 배로 커지지 않게 한다.
    dot_off: Vec<usize>,
    dots: usize,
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
        let valid_mask: u64 = if num_syms == MAX_SYMS { u64::MAX } else { (1u64 << num_syms) - 1 };
        if (nonterm & !valid_mask) != 0 || (nullable & !valid_mask) != 0 || (nullable & !nonterm) != 0 {
            return Err(Error::Mask);
        }
        if elems_sym.map_or(false, |s| s >= num_syms || (nonterm >> s) & 1 == 0)
            || args_sym.map_or(false, |s| s >= num_syms || (nonterm >> s) & 1 == 0)
            || (elems_sym.is_some() && elems_sym == args_sym)
        {
            return Err(Error::SpecialSym);
        }
        if rules.is_empty() || rules.len() > limits.max_rules {
            return Err(Error::Rules);
        }
        let term_mask = valid_mask & !nonterm;
        let mut by_lhs = vec![Vec::new(); num_syms];
        for (ri, r) in rules.iter().enumerate() {
            if r.lhs >= num_syms || r.rhs.len() > limits.max_rhs {
                return Err(Error::RuleShape(ri));
            }
            if (nonterm >> r.lhs) & 1 == 0 {
                return Err(Error::LhsTerm(ri));
            }
            if r.rhs.iter().any(|&s| s >= num_syms) {
                return Err(Error::RhsSym(ri));
            }
            if (r.req & !term_mask) != 0 {
                return Err(Error::RuleReq(ri));
            }
            by_lhs[r.lhs].push(ri);
        }
        let mut actual_null = 0u64;
        loop {
            let mut changed = false;
            for r in &rules {
                let bit = 1u64 << r.lhs;
                if (actual_null & bit) == 0 && r.rhs.iter().all(|&s| (actual_null >> s) & 1 == 1) {
                    actual_null |= bit;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        if nullable != actual_null {
            return Err(Error::Mask);
        }
        let mut dot_off = Vec::with_capacity(rules.len());
        let mut dots = 0;
        for r in &rules {
            dot_off.push(dots);
            dots += r.rhs.len() + 1;
        }
        Ok(Grammar { num_syms, nonterm, nullable, rules, elems_sym, args_sym, by_lhs, limits, dot_off, dots })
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
    /// 역포인터 목록(차트의 판 `Chart::bps` 에 이은 목록의 처음과 끝, 없으면 `NIL`).
    bp_head: u32,
    bp_tail: u32,
}

const NIL: u32 = u32::MAX;

/// 세대 번호를 붙인 칸 표. 문장마다 표 전체를 다시 채우지 않고, 세대가 지금과 다른 칸은 빈 칸으로 본다.
/// 스레드마다 하나씩 두고 다시 쓴다(`take`/`give`).
///
/// 칸은 `u32` 하나에 (세대, 값)을 담는다. 값은 표 칸 수보다 작으므로(항목 번호 ≤ 칸 수) 아래 `id_bits` 비트에,
/// 세대는 나머지 비트에 둔다. C판 상한(규칙 256, 우변 5, 어절 63)에서 칸 수는 2^24 아래라 늘 24비트다.
/// 세대가 한 바퀴 돌거나 `id_bits` 가 바뀌면 표를 0으로 비운다.
struct Stamped {
    cells: Vec<u32>,
    gen: u32,
    id_bits: u32,
}

impl Stamped {
    /// `size` 칸 이상인 빈 표(세대를 하나 올림). 넣을 값은 `size` 보다 작아야 한다.
    fn take(pool: &'static std::thread::LocalKey<std::cell::RefCell<Option<Stamped>>>, size: usize) -> Stamped {
        let mut t = pool.with(|p| p.borrow_mut().take()).unwrap_or(Stamped { cells: Vec::new(), gen: 0, id_bits: 24 });
        let need = (usize::BITS - size.leading_zeros()).max(24);
        assert!(need <= 31, "표가 너무 큼: {size}");
        if need != t.id_bits {
            t.cells.iter_mut().for_each(|c| *c = 0);
            t.id_bits = need;
            t.gen = 0;
        }
        t.gen += 1;
        if t.gen >> (32 - t.id_bits) != 0 {
            t.cells.iter_mut().for_each(|c| *c = 0);
            t.gen = 1;
        }
        if t.cells.len() < size {
            t.cells.resize(size, 0);
        }
        t
    }
    fn give(self, pool: &'static std::thread::LocalKey<std::cell::RefCell<Option<Stamped>>>) {
        pool.with(|p| {
            let mut p = p.borrow_mut();
            if p.as_ref().map_or(true, |o| o.cells.len() <= self.cells.len()) {
                *p = Some(self);
            }
        });
    }
    #[inline]
    fn get(&self, i: usize) -> Option<u32> {
        let v = self.cells[i];
        if v >> self.id_bits == self.gen { Some(v & ((1 << self.id_bits) - 1)) } else { None }
    }
    #[inline]
    fn set(&mut self, i: usize, x: u32) {
        debug_assert!(x >> self.id_bits == 0);
        self.cells[i] = (self.gen << self.id_bits) | x;
    }
}

thread_local! {
    static SLOT_POOL: std::cell::RefCell<Option<Stamped>> = const { std::cell::RefCell::new(None) };
    static SYM_POOL: std::cell::RefCell<Option<Stamped>> = const { std::cell::RefCell::new(None) };
    static ITEM_POOL: std::cell::RefCell<Option<Stamped>> = const { std::cell::RefCell::new(None) };
}

/// 인식이 끝난 차트. 항목 번호는 삽입 순서입니다.
pub struct Chart<'g> {
    pub g: &'g Grammar,
    pub n: usize,
    pub items: Vec<Item>,
    slots: Option<Stamped>,
    /// 모든 항목의 역포인터 판: (역포인터, 같은 항목의 다음 자리)
    bp: Vec<(BackPtr, u32)>,
}

impl Drop for Chart<'_> {
    fn drop(&mut self) {
        if let Some(t) = self.slots.take() {
            t.give(&SLOT_POOL);
        }
    }
}

impl<'g> Chart<'g> {
    #[inline]
    fn code(&self, k: usize, ri: usize, dot: usize, org: usize) -> usize {
        (k * (self.n + 1) + org) * self.g.dots + self.g.dot_off[ri] + dot
    }

    /// 항목 `id` 의 역포인터들(넣은 순서, 중복 없음).
    pub fn bps(&self, id: usize) -> impl Iterator<Item = BackPtr> + '_ {
        let mut at = self.items[id].bp_head;
        std::iter::from_fn(move || {
            if at == NIL {
                return None;
            }
            let (b, nx) = self.bp[at as usize];
            at = nx;
            Some(b)
        })
    }

    /// 항목 `(ri, dot, org)`가 위치 `k`에 있으면 그 번호.
    pub fn slot(&self, k: usize, ri: usize, dot: usize, org: usize) -> Option<usize> {
        if dot > self.g.rules[ri].rhs.len() {
            return None;
        }
        self.slots.as_ref().unwrap().get(self.code(k, ri, dot, org)).map(|v| v as usize)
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
            if self.g.elems_sym.map_or(false, |s| self.complete_at(s, 0, k))
                || self.g.args_sym.map_or(false, |s| self.complete_at(s, 0, k))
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
        let slots = self.chart.slots.as_mut().unwrap();
        let id = if let Some(v) = slots.get(code) {
            v as usize
        } else {
            let id = self.chart.items.len();
            slots.set(code, id as u32);
            self.chart.items.push(Item { k, ri, dot, org, bp_head: NIL, bp_tail: NIL });
            let rhs = &self.chart.g.rules[ri].rhs;
            if dot < rhs.len() && self.chart.g.is_nonterm(rhs[dot]) {
                self.waits[k][rhs[dot]].push(id);
            }
            if let Some(a) = agenda {
                a.push(id);
            }
            id
        };
        if let Some(b) = bp {
            // 항목마다 따로 할당하지 않고 차트 하나의 판에 이은 목록으로 둔다(넣은 순서 그대로).
            if !self.chart.bps(id).any(|x| x == b) {
                let at = self.chart.bp.len() as u32;
                self.chart.bp.push((b, NIL));
                let it = &mut self.chart.items[id];
                if it.bp_tail == NIL {
                    it.bp_head = at;
                } else {
                    self.chart.bp[it.bp_tail as usize].1 = at;
                }
                it.bp_tail = at;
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
    let size = (n + 1) * (n + 1) * g.dots;
    let mut b = Builder {
        chart: Chart { g, n, items: Vec::new(), slots: Some(Stamped::take(&SLOT_POOL, size)), bp: Vec::new() },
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
            for id in next_pos_start..b.chart.items.len() {
                if b.chart.items[id].k == k {
                    agenda.push(id);
                }
            }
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
    let g = c.g;
    let n1 = c.n + 1;
    // (기호, i, j) → 기호 노드 번호, 차트 항목 번호 → 항목 노드 번호. 세대 표라 비우는 비용이 없다.
    let mut sym_map = Stamped::take(&SYM_POOL, g.num_syms * n1 * n1);
    let mut item_map = Stamped::take(&ITEM_POOL, c.items.len());
    let skey = |sym: usize, i: usize, j: usize| (sym * n1 + i) * n1 + j;
    let mut sym_q: Vec<(usize, usize, usize)> = vec![(start, 0, c.n)];
    sym_map.set(skey(start, 0, c.n), 0);
    let mut item_q: Vec<usize> = Vec::new();
    let mut dag = Dag::default();
    let (mut si, mut ii) = (0, 0);
    let item_id = |slot: usize, item_map: &mut Stamped, item_q: &mut Vec<usize>| -> usize {
        match item_map.get(slot) {
            Some(v) => v as usize,
            None => {
                item_q.push(slot);
                let id = item_q.len() - 1;
                item_map.set(slot, id as u32);
                id
            }
        }
    };
    while si < sym_q.len() || ii < item_q.len() {
        while si < sym_q.len() {
            let (sym, i, j) = sym_q[si];
            si += 1;
            let mut rl = Vec::new();
            for &ri in &g.by_lhs[sym] {
                let rlen = g.rules[ri].rhs.len();
                let Some(slot) = c.slot(j, ri, rlen, i) else { continue };
                let iid = if rlen > 0 { Some(item_id(slot, &mut item_map, &mut item_q)) } else { None };
                rl.push((ri, iid));
            }
            dag.sym_nodes.push(rl);
        }
        while ii < item_q.len() {
            let slot = item_q[ii];
            ii += 1;
            let it = &c.items[slot];
            let mut bl = Vec::new();
            for e in c.bps(slot) {
                let e = &e;
                let prev = if it.dot >= 2 {
                    let Some(ps) = c.slot(e.m, it.ri, it.dot - 1, it.org) else { continue };
                    Some(item_id(ps, &mut item_map, &mut item_q))
                } else {
                    None
                };
                let child = match e.stem {
                    Some(j) => Child::Term { m: e.m, stem: j },
                    None => {
                        let key = skey(e.sym, e.m, it.k);
                        Child::Sym(match sym_map.get(key) {
                            Some(v) => v as usize,
                            None => {
                                sym_q.push((e.sym, e.m, it.k));
                                let id = sym_q.len() - 1;
                                sym_map.set(key, id as u32);
                                id
                            }
                        })
                    }
                };
                bl.push((prev, child));
            }
            dag.item_nodes.push(bl);
        }
    }
    sym_map.give(&SYM_POOL);
    item_map.give(&ITEM_POOL);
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
                for e in c.bps(id) {
                    let e = &e;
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
                        && r.rhs.get(ep.dot).map_or(false, |&s| {
                            !g.is_nonterm(s) && lattice.get(ep.k).map_or(false, |cell| cell.contains(&s))
                        })
                }
            }
            Just::Comp(p, cc) => {
                p < idx && cc < idx && {
                    let (ep, ec) = (&cert[p].0, &cert[cc].0);
                    ep.ri == it.ri && ep.org == it.org && ep.dot + 1 == it.dot && ec.org == ep.k && ec.k == it.k
                        && g.rules.get(ec.ri).map_or(false, |rc| {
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
    if start >= g.num_syms {
        return Err("범위 밖 시작 기호".into());
    }
    let n = lattice.len();
    let mut suffix = vec![0u64; n + 1];
    for k in (0..n).rev() {
        let mut cell_mask = 0u64;
        for &t in &lattice[k] {
            if t >= g.num_syms {
                return Err(format!("범위 밖 품사 번호: 어절 {k}"));
            }
            cell_mask |= 1u64 << t;
        }
        suffix[k] = suffix[k + 1] | cell_mask;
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
        if it.ri >= g.rules.len() {
            return Err(format!("범위 밖 규칙 번호: 항목 {x}"));
        }
        let r = &g.rules[it.ri];
        if it.k > n || it.org > it.k {
            return Err(format!("범위 밖 위치: 항목 {x}"));
        }
        if it.dot > r.rhs.len() {
            return Err(format!("범위 밖 점 위치: 항목 {x}"));
        }
        match r.rhs.get(it.dot) {
            Some(&s) if g.is_nonterm(s) => {
                for &rj in &g.by_lhs[s] {
                    if need(it.k, rj) && !has(it.k, rj, 0, it.k) {
                        return Err(format!("예측 빠짐: 항목 {x}"));
                    }
                }
            }
            Some(&s) => {
                if lattice.get(it.k).map_or(false, |c| c.contains(&s)) && !has(it.k + 1, it.ri, it.dot + 1, it.org) {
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
        while v.last().map_or(false, |x| x.is_empty()) {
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

/// 공유 포리스트가 나타내는 파스 트리(유도) 수. 순환이나 넘침이 있으면 `u128::MAX` 로 포화시킨다 (#627).
/// 의미값은 서로 다른 트리가 같은 값을 낼 수 있으므로 이 수는 서로 다른 읽기 수의 상한이다.
pub fn count_trees(d: &Dag) -> u128 {
    #[derive(Clone, Copy)]
    enum Visit {
        Unseen,
        Active,
        Done(u128),
    }
    fn sym(d: &Dag, s: usize, ms: &mut [Visit], mi: &mut [Visit]) -> u128 {
        match ms[s] {
            Visit::Done(v) => return v,
            Visit::Active => return u128::MAX,
            Visit::Unseen => {}
        }
        ms[s] = Visit::Active;
        let mut t: u128 = 0;
        for &(_, iid) in &d.sym_nodes[s] {
            let c = match iid {
                None => 1,
                Some(i) => item(d, i, ms, mi),
            };
            t = t.saturating_add(c);
        }
        ms[s] = Visit::Done(t);
        t
    }
    fn item(d: &Dag, i: usize, ms: &mut [Visit], mi: &mut [Visit]) -> u128 {
        match mi[i] {
            Visit::Done(v) => return v,
            Visit::Active => return u128::MAX,
            Visit::Unseen => {}
        }
        mi[i] = Visit::Active;
        let mut t: u128 = 0;
        for &(p, ch) in &d.item_nodes[i] {
            let a = match p {
                None => 1,
                Some(p) => item(d, p, ms, mi),
            };
            let b = match ch {
                Child::Term { .. } => 1,
                Child::Sym(s) => sym(d, s, ms, mi),
            };
            let prod = if a == 0 || b == 0 {
                0
            } else if a == u128::MAX || b == u128::MAX {
                u128::MAX
            } else {
                a.saturating_mul(b)
            };
            t = t.saturating_add(prod);
        }
        mi[i] = Visit::Done(t);
        t
    }
    if d.sym_nodes.is_empty() {
        return 0;
    }
    let mut ms = vec![Visit::Unseen; d.sym_nodes.len()];
    let mut mi = vec![Visit::Unseen; d.item_nodes.len()];
    sym(d, 0, &mut ms, &mut mi)
}

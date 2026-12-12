//! `_ksem_fast` 확장 모듈의 Rust 판. C판(`ksem/_ksem_fast.c`)과 같은 함수
//! (`init_grammar`, `init_sem`, `parse_dag`, `parse_eval`)를 같은 인자와 반환값으로 냅니다.
//!
//! 인식과 공유 포리스트는 `ksem-earley`가 맡고, 여기서는 K-best 의미 평가를 합니다.
//! 의미값은 해시 콘싱한 번호(vid)로 다룹니다. 튜플은 자식 vid 배열로, 그 밖의 값(주로 str)은
//! 파이썬 객체 그대로 둡니다. 같은 비용 안의 순서는 C판처럼 파이썬 `repr`의 UTF-8 바이트 순서로 정합니다.
use ksem_earley::{extract_dag, recognize, Child, Dag, Grammar, Limits, Rule};
use pyo3::exceptions::{PyIndexError, PyKeyError, PyRuntimeError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyList, PySequence, PyString, PyTuple};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const MAX_K: usize = 16;

// 의미 규칙 연산 번호(C판 enum 과 같음).
const OP_EMPTY: i64 = 0;
const OP_ID1: i64 = 1;
const OP_TAG1: i64 = 2;
const OP_TAG2: i64 = 3;
const OP_CONS: i64 = 4;
const OP_PRE_TAG: i64 = 5;
const OP_NP_HEAD: i64 = 6;
const OP_NP_CONJ: i64 = 7;
const OP_RELCL: i64 = 8;
const OP_ADV: i64 = 9;
const OP_CONDV: i64 = 10;
const OP_EXC: i64 = 11;
const OP_PY_CALL: i64 = 12;

struct Sem {
    top_k: usize,
    cost: Vec<i64>,
    op: Vec<i64>,
    tag: Vec<Option<Py<PyAny>>>,
    func: Vec<Py<PyAny>>,
}

struct State {
    g: Grammar,
    sem: Option<Arc<Sem>>,
}

static STATE: Mutex<Option<Arc<State>>> = Mutex::new(None);

fn state() -> PyResult<Arc<State>> {
    STATE.lock().unwrap().clone().ok_or_else(|| PyRuntimeError::new_err("grammar not initialized"))
}

#[pyfunction]
fn init_grammar(
    num_syms: i64,
    nonterm_mask: u64,
    nullable_mask: u64,
    rules: &Bound<'_, PyAny>,
    req: &Bound<'_, PyAny>,
    elems_sym: i64,
    args_sym: i64,
) -> PyResult<()> {
    if num_syms <= 0 || num_syms as usize > ksem_earley::MAX_SYMS {
        return Err(PyValueError::new_err("num_syms out of range"));
    }
    if elems_sym < -1 || elems_sym >= num_syms || args_sym < -1 || args_sym >= num_syms {
        return Err(PyValueError::new_err("elems_sym/args_sym out of range"));
    }
    let rules = rules.cast::<PySequence>()?;
    let req = req.cast::<PySequence>()?;
    let lim = Limits::default();
    let nr = rules.len()?;
    if nr == 0 || nr > lim.max_rules || req.len()? != nr {
        return Err(PyValueError::new_err("rules size invalid"));
    }
    let mut rs = Vec::with_capacity(nr);
    for ri in 0..nr {
        let item = rules.get_item(ri)?;
        let lhs: i64 = item.get_item(0)?.extract()?;
        let rhs_o = item.get_item(1)?;
        let rhs_s = rhs_o.cast::<PySequence>()?;
        let rlen = rhs_s.len()?;
        if lhs < 0 || lhs >= num_syms || rlen > lim.max_rhs {
            return Err(PyValueError::new_err("rule lhs/rhs out of range"));
        }
        let mut rhs = Vec::with_capacity(rlen);
        for j in 0..rlen {
            let s: i64 = rhs_s.get_item(j)?.extract()?;
            if s < 0 || s >= num_syms {
                return Err(PyValueError::new_err("rhs symbol out of range"));
            }
            rhs.push(s as usize);
        }
        let rq: u64 = req.get_item(ri)?.extract()?;
        rs.push(Rule { lhs: lhs as usize, rhs, req: rq });
    }
    let opt = |v: i64| if v < 0 { None } else { Some(v as usize) };
    let g = Grammar::new(num_syms as usize, nonterm_mask, nullable_mask, rs, opt(elems_sym), opt(args_sym), lim)
        .map_err(|e| PyValueError::new_err(format!("{e:?}")))?;
    *STATE.lock().unwrap() = Some(Arc::new(State { g, sem: None }));
    Ok(())
}

#[pyfunction]
fn init_sem(
    top_k: i64,
    costs: &Bound<'_, PyAny>,
    ops: &Bound<'_, PyAny>,
    tags: &Bound<'_, PyAny>,
    fns: &Bound<'_, PyAny>,
) -> PyResult<()> {
    let st = STATE.lock().unwrap().clone().ok_or_else(|| PyRuntimeError::new_err("init_grammar must be called first"))?;
    if top_k <= 0 || top_k as usize > MAX_K {
        return Err(PyValueError::new_err("top_k out of range"));
    }
    let nr = st.g.rules.len();
    let (costs, ops, tags, fns) =
        (costs.cast::<PySequence>()?, ops.cast::<PySequence>()?, tags.cast::<PySequence>()?, fns.cast::<PySequence>()?);
    if costs.len()? != nr || ops.len()? != nr || tags.len()? != nr || fns.len()? != nr {
        return Err(PyValueError::new_err("sem table length mismatch"));
    }
    let mut sem = Sem { top_k: top_k as usize, cost: vec![], op: vec![], tag: vec![], func: vec![] };
    for ri in 0..nr {
        sem.cost.push(costs.get_item(ri)?.extract()?);
        let o: i64 = ops.get_item(ri)?.extract()?;
        if !(0..=OP_PY_CALL).contains(&o) {
            return Err(PyValueError::new_err("sem op out of range"));
        }
        sem.op.push(o);
        let t = tags.get_item(ri)?;
        sem.tag.push(if t.is_none() { None } else { Some(t.unbind()) });
        sem.func.push(fns.get_item(ri)?.unbind());
    }
    let g = st.g.clone();
    *STATE.lock().unwrap() = Some(Arc::new(State { g, sem: Some(Arc::new(sem)) }));
    Ok(())
}

/// 위치마다 가능한 품사 번호들.
type TagTable = Vec<Vec<usize>>;
/// 파이썬 격자의 원래 칸들(어간을 꺼낼 때 다시 읽습니다).
type Cells<'py> = Vec<Bound<'py, PyAny>>;

/// 격자를 읽어 품사 번호 표와 원래 칸(어간을 꺼내려고)을 돌려줍니다.
fn read_lattice<'py>(g: &Grammar, lat: &Bound<'py, PyAny>) -> PyResult<(TagTable, Cells<'py>)> {
    if !(lat.is_instance_of::<PyList>() || lat.is_instance_of::<PyTuple>()) {
        return Err(PyTypeError::new_err("lattice must be a list or tuple"));
    }
    let lat = lat.cast::<PySequence>()?;
    let n = lat.len()?;
    if n > g.limits.max_len {
        return Err(PyValueError::new_err("lattice length out of range"));
    }
    let mut tags = Vec::with_capacity(n);
    let mut cells = Vec::with_capacity(n);
    for k in 0..n {
        let cell = lat.get_item(k)?;
        if !(cell.is_instance_of::<PyList>() || cell.is_instance_of::<PyTuple>()) {
            return Err(PyTypeError::new_err("lattice cell must be a list or tuple"));
        }
        let cs = cell.cast::<PySequence>()?;
        let mut row = Vec::with_capacity(cs.len()?);
        for j in 0..cs.len()? {
            let pair = cs.get_item(j)?;
            let pt = pair.cast::<PyTuple>().map_err(|_| PyTypeError::new_err("lattice token must be a (tag_id, stem) tuple"))?;
            if pt.len() < 2 {
                return Err(PyTypeError::new_err("lattice token must be a (tag_id, stem) tuple"));
            }
            let tid: i64 = pt.get_item(0)?.extract()?;
            if tid < 0 || tid as usize >= g.num_syms {
                return Err(PyValueError::new_err("tag_id out of range"));
            }
            row.push(tid as usize);
        }
        tags.push(row);
        cells.push(cell);
    }
    Ok((tags, cells))
}

fn stem<'py>(cells: &[Bound<'py, PyAny>], m: usize, j: usize) -> PyResult<Bound<'py, PyAny>> {
    cells[m].get_item(j)?.get_item(1)
}

/// 차트를 만들고, 파싱되면 공유 포리스트를, 아니면 `best_prefix`를 돌려줍니다.
fn run<'py>(st: &State, lat: &Bound<'py, PyAny>, start: i64) -> PyResult<(Result<Dag, usize>, Cells<'py>, usize)> {
    let (tags, cells) = read_lattice(&st.g, lat)?;
    if start < 0 || start as usize >= st.g.num_syms {
        return Err(PyValueError::new_err("start_sym out of range"));
    }
    let start = start as usize;
    let c = recognize(&st.g, &tags, start).map_err(|e| PyValueError::new_err(format!("{e:?}")))?;
    let n = c.n;
    if !c.parsed(start) {
        return Ok((Err(c.best_prefix()), cells, n));
    }
    Ok((Ok(extract_dag(&c, start)), cells, n))
}

#[pyfunction]
fn parse_dag<'py>(py: Python<'py>, lat: &Bound<'py, PyAny>, start: i64) -> PyResult<Bound<'py, PyTuple>> {
    let st = state()?;
    let (r, cells, n) = run(&st, lat, start)?;
    let d = match r {
        Err(best) => return PyTuple::new(py, [false.into_pyobject(py)?.to_owned().into_any(), best.into_pyobject(py)?.into_any(), py.None().into_bound(py), py.None().into_bound(py)]),
        Ok(d) => d,
    };
    let o = |v: Option<usize>| v.map_or(-1i64, |x| x as i64);
    let syms = PyList::empty(py);
    for s in &d.sym_nodes {
        let l = PyList::empty(py);
        for &(ri, iid) in s {
            l.append((ri as i64, o(iid)))?;
        }
        syms.append(l)?;
    }
    let items = PyList::empty(py);
    for it in &d.item_nodes {
        let l = PyList::empty(py);
        for &(p, ch) in it {
            match ch {
                Child::Term { m, stem: j } => l.append((o(p), true, stem(&cells, m, j)?))?,
                Child::Sym(s) => l.append((o(p), false, s as i64))?,
            }
        }
        items.append(l)?;
    }
    PyTuple::new(py, [true.into_pyobject(py)?.to_owned().into_any(), (n as i64).into_pyobject(py)?.into_any(), syms.into_any(), items.into_any()])
}

// ---------------------------------------------------------------------------
// 해시 콘싱한 의미값
// ---------------------------------------------------------------------------

/// 해시 콘싱한 의미값의 번호. 같은 번호면 파이썬에서도 같은 값이다.
/// 기호·항목 노드 번호(`usize`)와 섞이지 않게 newtype 으로 둔다.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Vid(u32);

impl Vid {
    fn ix(self) -> usize {
        self.0 as usize
    }
}

enum Val {
    /// 튜플은 자식 번호 배열. 여러 곳에서 함께 읽으므로 `Rc` 로 나눠 가진다(복사 없이 빌림 검사기를 통과).
    Tup(Rc<[Vid]>),
    /// 튜플이 아닌 파이썬 값. str 이면 내용도 둔다.
    Obj(Py<PyAny>, Option<String>),
}

struct Vals<'py> {
    py: Python<'py>,
    vals: Vec<Val>,
    tup_ix: HashMap<Rc<[Vid]>, Vid>,
    obj_ix: HashMap<isize, Vec<Vid>>,
    repr: Vec<Option<Box<[u8]>>>,
    mat: Vec<Option<Py<PyAny>>>,
    empty: Vid,
}

/// 의미 규칙 적용 결과. `Skip`은 파이썬판이 KeyError/IndexError/TypeError 로 건너뛰는 경우.
enum R {
    V(Vid),
    Skip,
}

impl<'py> Vals<'py> {
    fn new(py: Python<'py>) -> Self {
        let mut v = Vals { py, vals: vec![], tup_ix: HashMap::new(), obj_ix: HashMap::new(), repr: vec![], mat: vec![], empty: Vid(0) };
        v.empty = v.tup(&[]);
        v
    }

    fn push(&mut self, x: Val) -> Vid {
        self.vals.push(x);
        self.repr.push(None);
        self.mat.push(None);
        Vid((self.vals.len() - 1) as u32)
    }

    fn tup(&mut self, es: &[Vid]) -> Vid {
        if let Some(&v) = self.tup_ix.get(es) {
            return v;
        }
        let rc: Rc<[Vid]> = es.into();
        let v = self.push(Val::Tup(Rc::clone(&rc)));
        self.tup_ix.insert(rc, v);
        v
    }

    fn obj(&mut self, o: &Bound<'py, PyAny>) -> PyResult<Vid> {
        if o.is_exact_instance_of::<PyTuple>() {
            let t = o.cast::<PyTuple>()?;
            let mut es = Vec::with_capacity(t.len());
            for x in t.iter() {
                es.push(self.obj(&x)?);
            }
            return Ok(self.tup(&es));
        }
        let h = o.hash()?;
        if let Some(cands) = self.obj_ix.get(&h) {
            for &c in cands {
                if let Val::Obj(co, _) = &self.vals[c.ix()] {
                    let cb = co.bind(self.py);
                    if cb.is(o) || cb.eq(o)? {
                        return Ok(c);
                    }
                }
            }
        }
        let s = if o.is_instance_of::<PyString>() { Some(o.cast::<PyString>()?.to_str()?.to_owned()) } else { None };
        let v = self.push(Val::Obj(o.clone().unbind(), s));
        self.obj_ix.entry(h).or_default().push(v);
        Ok(v)
    }

    fn s(&mut self, x: &str) -> PyResult<Vid> {
        let o = PyString::intern(self.py, x).into_any();
        self.obj(&o)
    }

    /// 튜플이면 자식 번호들(`Rc` 를 복제하므로 값 복사가 없다).
    fn elems(&self, v: Vid) -> Option<Rc<[Vid]>> {
        match &self.vals[v.ix()] {
            Val::Tup(es) => Some(Rc::clone(es)),
            _ => None,
        }
    }

    fn append1(&mut self, t: Vid, e: Vid) -> R {
        match self.elems(t) {
            None => R::Skip,
            Some(es) => {
                let mut b = es.to_vec();
                b.push(e);
                R::V(self.tup(&b))
            }
        }
    }

    fn materialize(&mut self, v: Vid) -> PyResult<Bound<'py, PyAny>> {
        if let Some(o) = &self.mat[v.ix()] {
            return Ok(o.bind(self.py).clone());
        }
        let o = match &self.vals[v.ix()] {
            Val::Obj(o, _) => o.bind(self.py).clone(),
            Val::Tup(es) => {
                let es = Rc::clone(es);
                let mut kids = Vec::with_capacity(es.len());
                for &c in es.iter() {
                    kids.push(self.materialize(c)?);
                }
                PyTuple::new(self.py, kids)?.into_any()
            }
        };
        self.mat[v.ix()] = Some(o.clone().unbind());
        Ok(o)
    }

    fn ensure_repr(&mut self, v: Vid) -> PyResult<()> {
        if self.repr[v.ix()].is_some() {
            return Ok(());
        }
        let r: Vec<u8> = match &self.vals[v.ix()] {
            Val::Obj(o, _) => o.bind(self.py).repr()?.to_str()?.as_bytes().to_vec(),
            Val::Tup(es) => {
                let es = Rc::clone(es);
                let mut b = vec![b'('];
                for (i, &c) in es.iter().enumerate() {
                    self.ensure_repr(c)?;
                    if i > 0 {
                        b.extend_from_slice(b", ");
                    }
                    b.extend_from_slice(self.repr[c.ix()].as_ref().unwrap());
                }
                if es.len() == 1 {
                    b.push(b',');
                }
                b.push(b')');
                b
            }
        };
        self.repr[v.ix()] = Some(r.into_boxed_slice());
        Ok(())
    }

    fn is_str(&self, v: Vid) -> Option<&str> {
        match &self.vals[v.ix()] {
            Val::Obj(_, Some(s)) => Some(s),
            _ => None,
        }
    }

    /// `str(v)`를 붙인다. `require`이면 str 이 아닐 때 건너뜀(TypeError).
    fn put_str(&mut self, sb: &mut String, v: Vid, require: bool) -> PyResult<bool> {
        if let Some(s) = self.is_str(v) {
            sb.push_str(s);
            return Ok(true);
        }
        if require {
            return Ok(false);
        }
        let o = self.materialize(v)?;
        sb.push_str(o.str()?.to_str()?);
        Ok(true)
    }
}

fn batchim_last(s: &str) -> i32 {
    match s.chars().last() {
        None => 0,
        Some(c) => {
            let cp = c as u32;
            if (0xAC00..0xAC00 + 11172).contains(&cp) { ((cp - 0xAC00) % 28) as i32 } else { -1 }
        }
    }
}

struct K {
    leaf: Vid, of: Vid, md: Vid, gen: Vid, and: Vid, or: Vid,
    adv: Vid, cond: Vid, exc: Vid, obj: Vid, dat: Vid, ins: Vid, nom: Vid, top: Vid, com: Vid,
    or_words: [Vid; 5],
    rule_tag: Vec<Option<Vid>>,
}

#[derive(Clone, Copy)]
struct CV {
    cost: i64,
    vid: Vid,
}

#[derive(Clone, Default)]
struct Memo {
    state: u8,
    vals: Vec<CV>,
}

struct Eval<'a, 'py> {
    v: Vals<'py>,
    k: K,
    sem: &'a Sem,
    dag: &'a Dag,
    stems: Vec<Vec<Option<Vid>>>, // 항목 노드 간선마다 어간 vid
    msym: Vec<Memo>,
    mitem: Vec<Memo>,
    trunc: bool,
}

impl<'a, 'py> Eval<'a, 'py> {
    fn np_str(&mut self, sb: &mut String, v: Vid, top_req: bool) -> PyResult<bool> {
        if let Some(es) = self.v.elems(v) {
            if es.is_empty() {
                return Ok(false);
            }
            let t0 = es[0];
            if t0 == self.k.leaf {
                if es.len() < 2 {
                    return Ok(false);
                }
                return self.v.put_str(sb, es[1], top_req);
            }
            if t0 == self.k.of {
                if es.len() < 3 {
                    return Ok(false);
                }
                let mut bracket = false;
                if let Some(e1) = self.v.elems(es[1]) {
                    if e1.is_empty() {
                        return Ok(false);
                    }
                    bracket = e1[0] == self.k.and || e1[0] == self.k.or;
                }
                if bracket {
                    sb.push('[');
                }
                if !self.np_str(sb, es[1], false)? {
                    return Ok(false);
                }
                sb.push_str(if bracket { "]의 " } else { "의 " });
                return self.np_str(sb, es[2], false);
            }
            if t0 == self.k.and || t0 == self.k.or {
                let sep = if t0 == self.k.and { " 및 " } else { " 또는 " };
                sb.push('(');
                for (j, &x) in es.iter().enumerate().skip(1) {
                    if j > 1 {
                        sb.push_str(sep);
                    }
                    if !self.np_str(sb, x, true)? {
                        return Ok(false);
                    }
                }
                sb.push(')');
                return Ok(true);
            }
            if t0 == self.k.md {
                if es.len() < 3 {
                    return Ok(false);
                }
                if !self.v.put_str(sb, es[1], false)? {
                    return Ok(false);
                }
                sb.push(' ');
                return self.np_str(sb, es[2], false);
            }
        }
        self.v.put_str(sb, v, false)
    }

    fn arg_text(&mut self, sb: &mut String, a: Vid) -> PyResult<bool> {
        if let Some(es) = self.v.elems(a) {
            if es.len() == 2 {
                let (kv, vv) = (es[0], es[1]);
                if self.v.is_str(kv).is_some() {
                    if kv == self.k.adv {
                        return self.v.put_str(sb, vv, true);
                    }
                    let st = sb.len();
                    if !self.np_str(sb, vv, true)? {
                        return Ok(false);
                    }
                    let b = batchim_last(&sb[st..]);
                    let has = b > 0;
                    let k = &self.k;
                    let js = if kv == k.obj {
                        if has { "을" } else { "를" }
                    } else if kv == k.dat {
                        "에"
                    } else if kv == k.ins {
                        if has && b != 8 { "으로" } else { "로" }
                    } else if kv == k.nom {
                        if has { "이" } else { "가" }
                    } else if kv == k.top {
                        if has { "은" } else { "는" }
                    } else if kv == k.com {
                        if has { "과" } else { "와" }
                    } else {
                        ""
                    };
                    sb.push_str(js);
                    return Ok(true);
                }
            }
        }
        self.np_str(sb, a, true)
    }

    fn args_tail(&mut self, args: Vid, tail: Vid) -> PyResult<R> {
        let Some(es) = self.v.elems(args) else { return Ok(R::Skip) };
        let mut sb = String::new();
        for (i, &a) in es.iter().enumerate() {
            if i > 0 {
                sb.push(' ');
            }
            if !self.arg_text(&mut sb, a)? {
                return Ok(R::Skip);
            }
        }
        sb.push(' ');
        if !self.v.put_str(&mut sb, tail, true)? {
            return Ok(R::Skip);
        }
        let o = PyString::new(self.v.py, &sb).into_any();
        Ok(R::V(self.v.obj(&o)?))
    }

    fn tag(&self, ri: usize) -> PyResult<Vid> {
        self.k.rule_tag[ri].ok_or_else(|| PyValueError::new_err("rule tag missing"))
    }

    fn apply(&mut self, ri: usize, kids: Vid) -> PyResult<R> {
        let ks: Rc<[Vid]> = self.v.elems(kids).unwrap_or_else(|| Rc::from(Vec::new()));
        let n = ks.len();
        Ok(match self.sem.op[ri] {
            OP_EMPTY => R::V(self.v.empty),
            OP_ID1 => R::V(if n == 1 { ks[0] } else { kids }),
            OP_TAG1 => {
                if n < 1 { R::Skip } else { let t = self.tag(ri)?; R::V(self.v.tup(&[t, ks[0]])) }
            }
            OP_TAG2 => {
                if n < 2 { R::Skip } else { let t = self.tag(ri)?; R::V(self.v.tup(&[t, ks[0], ks[1]])) }
            }
            OP_CONS => if n < 2 { R::Skip } else { self.v.append1(ks[0], ks[1]) },
            OP_PRE_TAG => {
                if n < 2 {
                    R::Skip
                } else {
                    let t = self.tag(ri)?;
                    let p = self.v.tup(&[t, ks[1]]);
                    self.v.append1(ks[0], p)
                }
            }
            OP_NP_HEAD => {
                if n < 2 {
                    return Ok(R::Skip);
                }
                let Some(ps) = self.v.elems(ks[0]) else { return Ok(R::Skip) };
                let mut v = self.v.tup(&[self.k.leaf, ks[1]]);
                for &p in ps.iter().rev() {
                    let Some(pe) = self.v.elems(p) else { return Ok(R::Skip) };
                    if pe.len() < 2 {
                        return Ok(R::Skip);
                    }
                    let (ptag, p1) = (pe[0], pe[1]);
                    let op = if ptag == self.k.gen { self.k.of } else { self.k.md };
                    v = self.v.tup(&[op, p1, v]);
                }
                R::V(v)
            }
            OP_NP_CONJ => {
                if n < 3 {
                    R::Skip
                } else {
                    let op = if self.k.or_words.contains(&ks[1]) { self.k.or } else { self.k.and };
                    R::V(self.v.tup(&[op, ks[0], ks[2]]))
                }
            }
            OP_RELCL => {
                if n < 2 { R::Skip } else if ks[0] == self.v.empty { R::V(ks[1]) } else { self.args_tail(ks[0], ks[1])? }
            }
            OP_ADV => {
                if n < 2 {
                    R::Skip
                } else if ks[0] == self.v.empty {
                    R::V(self.v.tup(&[self.k.adv, ks[1]]))
                } else {
                    match self.args_tail(ks[0], ks[1])? {
                        R::V(s) => R::V(self.v.tup(&[self.k.adv, s])),
                        R::Skip => R::Skip,
                    }
                }
            }
            OP_CONDV => {
                if n < 2 {
                    R::Skip
                } else {
                    match self.args_tail(ks[0], ks[1])? {
                        R::V(s) => {
                            let l = self.v.tup(&[self.k.leaf, s]);
                            R::V(self.v.tup(&[self.k.cond, l]))
                        }
                        R::Skip => R::Skip,
                    }
                }
            }
            OP_EXC => {
                if n < 2 {
                    R::Skip
                } else {
                    match self.args_tail(ks[0], ks[1])? {
                        R::V(s) => R::V(self.v.tup(&[self.k.exc, s])),
                        R::Skip => R::Skip,
                    }
                }
            }
            _ => {
                let py = self.v.py;
                let ko = self.v.materialize(kids)?;
                match self.sem.func[ri].bind(py).call1((ko,)) {
                    Ok(r) => R::V(self.v.obj(&r)?),
                    Err(e) => {
                        if e.is_instance_of::<PyKeyError>(py) || e.is_instance_of::<PyIndexError>(py) || e.is_instance_of::<PyTypeError>(py) {
                            R::Skip
                        } else {
                            return Err(e);
                        }
                    }
                }
            }
        })
    }

    /// C판 `finalize_top_k`: 비용 순으로 정렬된 서로 다른 값에서 K개를 고른다.
    fn finalize(&mut self, uniq: Vec<CV>, sort_ties: bool) -> PyResult<Vec<CV>> {
        let k = self.sem.top_k;
        if uniq.len() <= 1 {
            return Ok(uniq);
        }
        if uniq.len() <= k && !sort_ties {
            return Ok(uniq);
        }
        if uniq.len() > k {
            self.trunc = true;
        }
        let mut out = Vec::new();
        let mut b = 0;
        while b < uniq.len() && out.len() < k {
            let c = uniq[b].cost;
            let mut e = b + 1;
            while e < uniq.len() && uniq[e].cost == c {
                e += 1;
            }
            let blen = e - b;
            let rem = k - out.len();
            if blen == 1 || (!sort_ties && blen <= rem) {
                out.extend_from_slice(&uniq[b..e]);
            } else {
                for x in &uniq[b..e] {
                    self.v.ensure_repr(x.vid)?;
                }
                let mut idx: Vec<usize> = (b..e).collect();
                idx.sort_by(|&x, &y| {
                    let rx = self.v.repr[uniq[x].vid.ix()].as_ref().unwrap();
                    let ry = self.v.repr[uniq[y].vid.ix()].as_ref().unwrap();
                    rx.cmp(ry).then(x.cmp(&y))
                });
                for &i in idx.iter().take(rem) {
                    out.push(CV { cost: c, vid: uniq[i].vid });
                }
            }
            b = e;
        }
        Ok(out)
    }

    /// 비용 순 후보에서 서로 다른 값을 모은다. K번째 값의 비용을 넘으면 멈춘다.
    fn collect<F: FnMut(&mut Self, usize) -> PyResult<R>>(&mut self, costs: &[i64], mut f: F) -> PyResult<Vec<CV>> {
        let mut seen = HashSet::new();
        let mut uniq = Vec::new();
        let mut kth: Option<i64> = None;
        for (i, &c) in costs.iter().enumerate() {
            if kth.is_some_and(|k| c > k) {
                break;
            }
            let R::V(v) = f(self, i)? else { continue };
            if seen.insert(v) {
                uniq.push(CV { cost: c, vid: v });
                if uniq.len() == self.sem.top_k && kth.is_none() {
                    kth = Some(c);
                }
            }
        }
        Ok(uniq)
    }

    fn eval_item(&mut self, iid: usize) -> PyResult<Vec<CV>> {
        if self.mitem[iid].state != 0 {
            return Ok(self.mitem[iid].vals.clone());
        }
        self.mitem[iid].state = 1;
        let r = self.eval_item_inner(iid)?;
        self.mitem[iid] = Memo { state: 2, vals: r.clone() };
        Ok(r)
    }

    fn eval_item_inner(&mut self, iid: usize) -> PyResult<Vec<CV>> {
        let edges = &self.dag.item_nodes[iid];
        let mut out = Vec::new();
        if edges.len() == 1 {
            let (prev, ch) = edges[0];
            let stem = self.stems[iid][0];
            match prev {
                None => {
                    match ch {
                        Child::Term { .. } => {
                            let t = self.v.tup(&[stem.unwrap()]);
                            out.push(CV { cost: 0, vid: t });
                        }
                        Child::Sym(s) => {
                            for x in self.eval_sym(s)? {
                                let t = self.v.tup(&[x.vid]);
                                out.push(CV { cost: x.cost, vid: t });
                            }
                        }
                    }
                    return Ok(out);
                }
                Some(p) => {
                    let pv = self.eval_item(p)?;
                    if pv.is_empty() {
                        return Ok(out);
                    }
                    match ch {
                        Child::Term { .. } => {
                            for x in pv {
                                if let R::V(t) = self.v.append1(x.vid, stem.unwrap()) {
                                    out.push(CV { cost: x.cost, vid: t });
                                }
                            }
                            return Ok(out);
                        }
                        Child::Sym(s) => {
                            let cv = self.eval_sym(s)?;
                            if cv.is_empty() {
                                return Ok(out);
                            }
                            if pv.len() == 1 {
                                for y in &cv {
                                    if let R::V(t) = self.v.append1(pv[0].vid, y.vid) {
                                        out.push(CV { cost: pv[0].cost + y.cost, vid: t });
                                    }
                                }
                                return Ok(out);
                            } else if cv.len() == 1 {
                                for x in &pv {
                                    if let R::V(t) = self.v.append1(x.vid, cv[0].vid) {
                                        out.push(CV { cost: x.cost + cv[0].cost, vid: t });
                                    }
                                }
                                return Ok(out);
                            }
                        }
                    }
                }
            }
        }
        // 일반 경우: 간선마다 (앞 값 × 자식 값) 후보를 비용·순번으로 정렬.
        let mut cands: Vec<(i64, usize, Vid, Vid)> = Vec::new();
        let mut seq = 0;
        for ei in 0..self.dag.item_nodes[iid].len() {
            let (prev, ch) = self.dag.item_nodes[iid][ei];
            let pvals = match prev {
                None => vec![CV { cost: 0, vid: self.v.empty }],
                Some(p) => {
                    let pv = self.eval_item(p)?;
                    if pv.is_empty() {
                        continue;
                    }
                    pv
                }
            };
            let cvals = match ch {
                Child::Term { .. } => vec![CV { cost: 0, vid: self.stems[iid][ei].unwrap() }],
                Child::Sym(s) => {
                    let cv = self.eval_sym(s)?;
                    if cv.is_empty() {
                        continue;
                    }
                    cv
                }
            };
            for x in &pvals {
                for y in &cvals {
                    cands.push((x.cost + y.cost, seq, x.vid, y.vid));
                    seq += 1;
                }
            }
        }
        if cands.is_empty() {
            return Ok(out);
        }
        cands.sort_by_key(|c| (c.0, c.1));
        let costs: Vec<i64> = cands.iter().map(|c| c.0).collect();
        let uniq = self.collect(&costs, |me, i| Ok(me.v.append1(cands[i].2, cands[i].3)))?;
        self.finalize(uniq, false)
    }

    fn eval_sym(&mut self, sid: usize) -> PyResult<Vec<CV>> {
        if self.msym[sid].state != 0 {
            return Ok(self.msym[sid].vals.clone());
        }
        self.msym[sid].state = 1;
        let r = self.eval_sym_inner(sid)?;
        self.msym[sid] = Memo { state: 2, vals: r.clone() };
        Ok(r)
    }

    fn eval_sym_inner(&mut self, sid: usize) -> PyResult<Vec<CV>> {
        // `self.dag` 는 `&'a Dag` 라 참조만 꺼내 쓰면 `self` 를 빌리지 않는다(복제 불필요).
        let dag: &'a Dag = self.dag;
        let edges = &dag.sym_nodes[sid];
        if edges.len() == 1 {
            let (ri, iid) = edges[0];
            let rc = self.sem.cost[ri];
            match iid {
                None => {
                    return Ok(match self.apply(ri, self.v.empty)? {
                        R::V(v) => vec![CV { cost: rc, vid: v }],
                        R::Skip => vec![],
                    });
                }
                Some(i) => {
                    let iv = self.eval_item(i)?;
                    if iv.is_empty() {
                        return Ok(vec![]);
                    }
                    if iv.len() == 1 {
                        return Ok(match self.apply(ri, iv[0].vid)? {
                            R::V(v) => vec![CV { cost: iv[0].cost + rc, vid: v }],
                            R::Skip => vec![],
                        });
                    }
                }
            }
        }
        let mut cands: Vec<(i64, usize, usize, Vid)> = Vec::new();
        for &(ri, iid) in edges {
            let rc = self.sem.cost[ri];
            match iid {
                None => cands.push((rc, ri, 0, self.v.empty)),
                Some(i) => {
                    for (idx, x) in self.eval_item(i)?.iter().enumerate() {
                        cands.push((x.cost + rc, ri, idx, x.vid));
                    }
                }
            }
        }
        if cands.is_empty() {
            return Ok(vec![]);
        }
        cands.sort_by_key(|c| (c.0, c.1, c.2));
        let costs: Vec<i64> = cands.iter().map(|c| c.0).collect();
        let uniq = self.collect(&costs, |me, i| me.apply(cands[i].1, cands[i].3))?;
        self.finalize(uniq, sid == 0)
    }
}

#[pyfunction]
fn parse_eval<'py>(py: Python<'py>, lat: &Bound<'py, PyAny>, start: i64) -> PyResult<Bound<'py, PyTuple>> {
    let st = state()?;
    let sem = st.sem.clone().ok_or_else(|| PyRuntimeError::new_err("grammar/sem not initialized"))?;
    let (r, cells, _n) = run(&st, lat, start)?;
    let f = || false.into_pyobject(py).map(|b| b.to_owned().into_any());
    let dag = match r {
        Err(best) => return PyTuple::new(py, [f()?, best.into_pyobject(py)?.into_any(), f()?]),
        Ok(d) => d,
    };
    let mut v = Vals::new(py);
    let mut kk = K {
        leaf: v.s("leaf")?, of: v.s("of")?, md: v.s("mod")?, gen: v.s("gen")?, and: v.s("and")?, or: v.s("or")?,
        adv: v.s("ADV")?, cond: v.s("COND")?, exc: v.s("EXC")?, obj: v.s("OBJ")?, dat: v.s("DAT")?,
        ins: v.s("INS")?, nom: v.s("NOM")?, top: v.s("TOP")?, com: v.s("COM")?,
        or_words: [Vid(0); 5], rule_tag: vec![],
    };
    for (i, w) in ["또는", "혹은", "이나", "나", "이든"].iter().enumerate() {
        kk.or_words[i] = v.obj(&PyString::new(py, w).into_any())?;
    }
    for t in &sem.tag {
        kk.rule_tag.push(match t {
            Some(o) => Some(v.obj(o.bind(py))?),
            None => None,
        });
    }
    // C판처럼 포리스트를 만들 때 어간을 차례로 인턴한다(vid 순서는 결과에 영향이 없지만 같게 둔다).
    let mut stems = Vec::with_capacity(dag.item_nodes.len());
    for it in &dag.item_nodes {
        let mut row = Vec::with_capacity(it.len());
        for &(_, ch) in it {
            row.push(match ch {
                Child::Term { m, stem: j } => Some(v.obj(&stem(&cells, m, j)?)?),
                Child::Sym(_) => None,
            });
        }
        stems.push(row);
    }
    let mut ev = Eval {
        v, k: kk, sem: &sem, dag: &dag, stems,
        msym: vec![Memo::default(); dag.sym_nodes.len()],
        mitem: vec![Memo::default(); dag.item_nodes.len()],
        trunc: false,
    };
    let root = ev.eval_sym(0)?;
    let out = PyList::empty(py);
    for x in &root {
        let o = ev.v.materialize(x.vid)?;
        out.append((x.cost, o))?;
    }
    let tr = ev.trunc.into_pyobject(py)?.to_owned().into_any();
    PyTuple::new(py, [true.into_pyobject(py)?.to_owned().into_any(), out.into_any(), tr])
}

#[pymodule]
fn _ksem_fast(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(init_grammar, m)?)?;
    m.add_function(wrap_pyfunction!(init_sem, m)?)?;
    m.add_function(wrap_pyfunction!(parse_dag, m)?)?;
    m.add_function(wrap_pyfunction!(parse_eval, m)?)?;
    Ok(())
}

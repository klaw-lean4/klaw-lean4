//! ksem.py 7단계: 공유 포리스트 위의 지연 K-최선 의미 평가 (`_ksem_fast.c` `parse_eval` 과 같은 순서).
//!
//! `rust/ksem-fast-py` 의 평가기를 파이썬 객체 없이 옮긴 것입니다. 의미값은 해시 콘싱한 번호(vid)이고,
//! 값은 str 또는 튜플뿐입니다(어간·꼬리표·합친 글이 str). 같은 비용 안의 순서는 파이썬 `repr` 의
//! UTF-8 바이트 순서(= 코드포인트 순서)로 정합니다.
use crate::grammar::*;
use crate::py::repr_str;
use ksem_earley::{extract_dag, recognize, Child, Dag};
use hashbrown::HashTable;

pub type Vid = u32;

#[derive(Clone, Copy)]
enum Ent {
    /// 글 번호
    Str(u32),
    /// 튜플: 원소 판(arena)의 (시작, 길이)
    Tup(u32, u32),
}

/// 해시 콘싱한 값 표. 튜플은 원소 vid 를 한 판에 이어 두어 튜플마다 할당하지 않는다(C판과 같은 방식).
pub struct Store {
    ents: Vec<Ent>,
    arena: Vec<Vid>,
    /// 글마다 `text` 안의 (시작, 글 길이, repr 길이). repr 은 글 바로 뒤에 붙여 둔다.
    strs: Vec<(u32, u32, u32)>,
    text: String,
    /// 글마다 파이썬 repr (튜플 repr 은 만들지 않고 구조로 비교한다)
    ix: HashTable<Vid>,
    scratch: Vec<Vid>,
    /// 튜플 두 개의 repr 비교 결과를 담는 직접 사상 캐시: (작은 vid, 큰 vid, 세대, 결과). 값은 바뀌지 않으므로
    /// 같은 세대(= reset 사이) 안에서는 늘 맞다.
    cmp_cache: Vec<std::cell::Cell<(Vid, Vid, u32, i8)>>,
    cmp_gen: u32,
    pub empty: Vid,
}

fn hash_str(x: &str) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut h = rustc_hash::FxBuildHasher.build_hasher();
    0u8.hash(&mut h);
    x.hash(&mut h);
    h.finish()
}

fn hash_tup(es: &[Vid]) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut h = rustc_hash::FxBuildHasher.build_hasher();
    1u8.hash(&mut h);
    es.hash(&mut h);
    h.finish()
}

impl Store {
    /// 들어 있는 값 수.
    pub fn len(&self) -> usize {
        self.ents.len()
    }
    pub fn new() -> Self {
        let mut s = Store::blank();
        s.cmp_cache = (0..CMP_CACHE).map(|_| std::cell::Cell::new((0, 0, 0, 0))).collect();
        s.empty = s.tup(&[]);
        s
    }
    fn blank() -> Self {
        Store { ents: vec![], arena: vec![], strs: vec![], text: String::new(), ix: HashTable::new(), scratch: vec![], cmp_cache: vec![], cmp_gen: 1, empty: 0 }
    }
    /// 모두 비우고 빈 튜플만 남긴다(할당한 자리는 그대로 둔다).
    pub fn reset(&mut self) {
        self.ents.clear();
        self.arena.clear();
        self.strs.clear();
        self.text.clear();
        self.ix.clear();
        self.cmp_gen = self.cmp_gen.wrapping_add(1);
        if self.cmp_gen == 0 {
            self.cmp_cache.iter().for_each(|c| c.set((0, 0, 0, 0)));
            self.cmp_gen = 1;
        }
        self.empty = self.tup(&[]);
    }
    #[inline]
    fn str_at(&self, k: u32) -> &str {
        let (o, l, _) = self.strs[k as usize];
        &self.text[o as usize..(o + l) as usize]
    }
    fn ent_hash(&self, i: Vid) -> u64 {
        match self.ents[i as usize] {
            Ent::Str(k) => hash_str(self.str_at(k)),
            Ent::Tup(o, l) => hash_tup(&self.arena[o as usize..(o + l) as usize]),
        }
    }
    pub fn s(&mut self, x: &str) -> Vid {
        let h = hash_str(x);
        let (ents, strs, text) = (&self.ents, &self.strs, &self.text);
        let eq = |k: u32| {
            let (o, l, _) = strs[k as usize];
            &text[o as usize..(o + l) as usize] == x
        };
        if let Some(&i) = self.ix.find(h, |&i| matches!(ents[i as usize], Ent::Str(k) if eq(k))) {
            return i;
        }
        let i = self.ents.len() as Vid;
        self.ents.push(Ent::Str(self.strs.len() as u32));
        let o = self.text.len();
        self.text.push_str(x);
        repr_str(&mut self.text, x);
        let rl = self.text.len() - o - x.len();
        self.strs.push((o as u32, x.len() as u32, rl as u32));
        self.insert(h, i);
        i
    }
    fn insert(&mut self, h: u64, i: Vid) {
        let mut ix = std::mem::take(&mut self.ix);
        ix.insert_unique(h, i, |&j| self.ent_hash(j));
        self.ix = ix;
    }
    pub fn tup(&mut self, es: &[Vid]) -> Vid {
        let h = hash_tup(es);
        let (ents, arena) = (&self.ents, &self.arena);
        if let Some(&i) = self.ix.find(h, |&i| matches!(ents[i as usize], Ent::Tup(o, l) if &arena[o as usize..(o + l) as usize] == es)) {
            return i;
        }
        let i = self.ents.len() as Vid;
        self.ents.push(Ent::Tup(self.arena.len() as u32, es.len() as u32));
        self.arena.extend_from_slice(es);
        self.insert(h, i);
        i
    }
    pub fn elems(&self, v: Vid) -> Option<&[Vid]> {
        match self.ents[v as usize] {
            Ent::Tup(o, l) => Some(&self.arena[o as usize..(o + l) as usize]),
            _ => None,
        }
    }
    pub fn str_of(&self, v: Vid) -> Option<&str> {
        match self.ents[v as usize] {
            Ent::Str(k) => Some(self.str_at(k)),
            _ => None,
        }
    }
    fn srepr_of(&self, v: Vid) -> &[u8] {
        match self.ents[v as usize] {
            Ent::Str(k) => {
                let (o, l, r) = self.strs[k as usize];
                &self.text.as_bytes()[(o + l) as usize..(o + l + r) as usize]
            }
            _ => b"(",
        }
    }
    fn append1(&mut self, t: Vid, e: Vid) -> Option<Vid> {
        let mut b = std::mem::take(&mut self.scratch);
        b.clear();
        b.extend_from_slice(self.elems(t)?);
        b.push(e);
        let r = self.tup(&b);
        self.scratch = b;
        Some(r)
    }
    /// `repr(a)` 와 `repr(b)` 의 바이트(= 코드포인트) 순서 비교. 문자열을 만들지 않는다.
    ///
    /// 파이썬 repr 은 접두어 없는 부호다(str 은 닫는 따옴표로, 튜플은 짝 맞는 닫는 괄호로 끝나며 안의 따옴표는
    /// 이스케이프된다). 그래서 서로 다른 두 값의 repr 은 짧은 쪽 길이 안에서 갈리고, 튜플끼리는 처음 다른
    /// 원소의 repr 비교로 정해진다. 한쪽 튜플이 다른 쪽의 앞부분이면 닫는 글자를 직접 견준다.
    pub fn cmp_repr(&self, a: Vid, b: Vid) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        if a == b {
            return Equal;
        }
        match (self.elems(a), self.elems(b)) {
            (None, None) => self.srepr_of(a).cmp(self.srepr_of(b)),
            (None, Some(_)) => self.srepr_of(a)[0].cmp(&b'('),
            (Some(_), None) => b'('.cmp(&self.srepr_of(b)[0]),
            (Some(x), Some(y)) => {
                if self.cmp_cache.is_empty() {
                    return self.cmp_seq(x.len(), |i| x[i], y.len(), |i| y[i]);
                }
                let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                let h = ((lo as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (hi as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)) >> 52;
                let cell = &self.cmp_cache[h as usize & (CMP_CACHE - 1)];
                let (ca, cb, cg, co) = cell.get();
                let o = if ca == lo && cb == hi && cg == self.cmp_gen {
                    co.cmp(&0)
                } else {
                    let o = if a < b {
                        self.cmp_seq(x.len(), |i| x[i], y.len(), |i| y[i])
                    } else {
                        self.cmp_seq(y.len(), |i| y[i], x.len(), |i| x[i])
                    };
                    cell.set((lo, hi, self.cmp_gen, o as i8));
                    o
                };
                if a < b { o } else { o.reverse() }
            }
        }
    }
    /// 원소 열 두 개를 튜플로 보았을 때의 repr 비교.
    pub fn cmp_seq(&self, xl: usize, x: impl Fn(usize) -> Vid, yl: usize, y: impl Fn(usize) -> Vid) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        let n = xl.min(yl);
        for i in 0..n {
            let (a, b) = (x(i), y(i));
            if a != b {
                return self.cmp_repr(a, b);
            }
        }
        if xl == yl {
            return Equal;
        }
        // 짧은 쪽(s)이 긴 쪽(l)의 앞부분: s 의 닫는 글자와 l 의 다음 바이트를 견준다
        let short_first = xl < yl;
        let (sl, l0) = if short_first { (xl, y(0)) } else { (yl, x(0)) };
        let o = match sl {
            0 => b')'.cmp(&self.first_byte(l0)), // "()" 대 "(…"
            1 => b')'.cmp(&b' '),                 // "(a,)" 대 "(a, …"
            _ => b')'.cmp(&b','),                 // "(a, b)" 대 "(a, b, …"
        };
        if short_first { o } else { o.reverse() }
    }
    fn first_byte(&self, v: Vid) -> u8 {
        self.srepr_of(v)[0]
    }
    /// 파이썬 `repr(v)` 문자열.
    pub fn repr(&self, v: Vid) -> String {
        match self.elems(v) {
            None => std::str::from_utf8(self.srepr_of(v)).unwrap().to_string(),
            Some(es) => {
                let mut o = String::from("(");
                for (i, &c) in es.iter().enumerate() {
                    if i > 0 {
                        o.push_str(", ");
                    }
                    o.push_str(&self.repr(c));
                }
                if es.len() == 1 {
                    o.push(',');
                }
                o.push(')');
                o
            }
        }
    }
    /// `str(v)` 를 붙인다. `require` 면 str 이 아닐 때 거짓(파이썬 TypeError).
    pub fn put_str(&self, sb: &mut String, v: Vid, require: bool) -> bool {
        if let Some(s) = self.str_of(v) {
            sb.push_str(s);
            return true;
        }
        if require {
            return false;
        }
        sb.push_str(&self.repr(v));
        true
    }
}

const CMP_CACHE: usize = 4096;

#[derive(Default)]
pub struct Kw {
    pub leaf: Vid, pub of: Vid, pub md: Vid, pub gen: Vid, pub and: Vid, pub or: Vid,
    pub adv: Vid, pub cond: Vid, pub exc: Vid, pub obj: Vid, pub dat: Vid, pub from: Vid, pub until: Vid,
    pub ins: Vid, pub nom: Vid, pub top: Vid, pub com: Vid,
    or_words: [Vid; 5],
    rule_tag: Vec<Option<Vid>>,
}

impl Kw {
    pub fn new(st: &mut Store) -> Kw {
        let t = &*TABLES;
        let mut k = Kw {
            leaf: st.s("leaf"), of: st.s("of"), md: st.s("mod"), gen: st.s("gen"), and: st.s("and"), or: st.s("or"),
            adv: st.s("ADV"), cond: st.s("COND"), exc: st.s("EXC"), obj: st.s("OBJ"), dat: st.s("DAT"),
            from: st.s("FROM"), until: st.s("UNTIL"),
            ins: st.s("INS"), nom: st.s("NOM"), top: st.s("TOP"), com: st.s("COM"),
            or_words: [0; 5], rule_tag: vec![],
        };
        for (i, w) in ["또는", "혹은", "이나", "나", "이든"].iter().enumerate() {
            k.or_words[i] = st.s(w);
        }
        k.rule_tag = t.tag.iter().map(|x| x.as_ref().map(|s| st.s(s))).collect();
        k
    }
}

fn batchim_last(s: &str) -> i32 {
    match s.chars().last() {
        None => 0,
        Some(c) => batchim(c),
    }
}

/// `ksem.josa(t, k)` 의 꼬리 (`k` 는 꼬리표 vid).
pub fn josa_for(k: &Kw, kind: Vid, t: &str) -> &'static str {
    let b = batchim_last(t);
    let has = b > 0;
    if kind == k.obj {
        if has { "을" } else { "를" }
    } else if kind == k.dat {
        "에"
    } else if kind == k.from {
        "부터"
    } else if kind == k.until {
        "까지"
    } else if kind == k.ins {
        if has && b != 8 { "으로" } else { "로" }
    } else if kind == k.nom {
        if has { "이" } else { "가" }
    } else if kind == k.top {
        if has { "은" } else { "는" }
    } else if kind == k.com {
        if has { "과" } else { "와" }
    } else {
        ""
    }
}

/// `np_str` (top_req: 결과가 str 이어야 하는 자리인가 — 'leaf' 는 v[1] 을 그대로 돌려주므로).
pub fn np_str(st: &Store, k: &Kw, sb: &mut String, v: Vid, top_req: bool) -> bool {
    if let Some(es) = st.elems(v) {
        if es.is_empty() {
            return false;
        }
        let t0 = es[0];
        if t0 == k.leaf {
            if es.len() < 2 {
                return false;
            }
            return st.put_str(sb, es[1], top_req);
        }
        if t0 == k.of {
            if es.len() < 3 {
                return false;
            }
            let mut bracket = false;
            if let Some(e1) = st.elems(es[1]) {
                if e1.is_empty() {
                    return false;
                }
                bracket = e1[0] == k.and || e1[0] == k.or;
            }
            if bracket {
                sb.push('[');
            }
            if !np_str(st, k, sb, es[1], false) {
                return false;
            }
            sb.push_str(if bracket { "]의 " } else { "의 " });
            return np_str(st, k, sb, es[2], false);
        }
        if t0 == k.and || t0 == k.or {
            let sep = if t0 == k.and { " 및 " } else { " 또는 " };
            sb.push('(');
            for (j, &x) in es.iter().enumerate().skip(1) {
                if j > 1 {
                    sb.push_str(sep);
                }
                if !np_str(st, k, sb, x, true) {
                    return false;
                }
            }
            sb.push(')');
            return true;
        }
        if t0 == k.md {
            if es.len() < 3 {
                return false;
            }
            if !st.put_str(sb, es[1], false) {
                return false;
            }
            sb.push(' ');
            return np_str(st, k, sb, es[2], false);
        }
    }
    st.put_str(sb, v, false)
}

/// `arg_text(a)`.
pub fn arg_text(st: &Store, k: &Kw, sb: &mut String, a: Vid) -> bool {
    if let Some(es) = st.elems(a) {
        if es.len() == 2 {
            let (kv, vv) = (es[0], es[1]);
            if st.str_of(kv).is_some() {
                if kv == k.adv {
                    return st.put_str(sb, vv, true);
                }
                let s0 = sb.len();
                if !np_str(st, k, sb, vv, true) {
                    return false;
                }
                let j = josa_for(k, kv, &sb[s0..]);
                sb.push_str(j);
                return true;
            }
        }
    }
    np_str(st, k, sb, a, true)
}

#[derive(Clone, Copy)]
pub struct CV {
    pub cost: i32,
    pub vid: Vid,
}

#[derive(Clone, Copy)]
struct Memo {
    state: u8,
    n: u8,
    vals: [CV; K],
}

impl Default for Memo {
    fn default() -> Self {
        Memo { state: 0, n: 0, vals: [CV { cost: 0, vid: 0 }; K] }
    }
}

impl Memo {
    fn sl(&self) -> &[CV] {
        &self.vals[..self.n as usize]
    }
    fn of(v: &[CV]) -> Memo {
        let mut m = Memo { state: 2, n: v.len() as u8, ..Default::default() };
        m.vals[..v.len()].copy_from_slice(v);
        m
    }
}

/// 노드에서 버린 후보의 비용 최솟값을 기록한다 (`_note_drop`, #245).
fn note_drop(dn: &mut Option<i32>, c: i32) {
    if dn.map_or(true, |cur| c < cur) {
        *dn = Some(c);
    }
}

/// `_select_top_k` (C판 `finalize_top_k`): 비용 순으로 놓인 서로 다른 값 중 K 개의 자리.
/// 같은 비용 묶음은 필요할 때만 repr 순(같으면 원래 순서)으로 정렬한다.
fn select(costs: &[i32], sort_ties: bool, dn: &mut Option<i32>, cmp: impl Fn(usize, usize) -> std::cmp::Ordering) -> Vec<usize> {
    select_by(costs, sort_ties, dn, |idx, rem| top_by(idx, rem, |x, y| cmp(*x, *y)))
}

/// `idx` 를 (비교, 자리) 순으로 앞의 `rem` 개만 남긴다. (비교, 자리) 는 전순서라, 앞의 rem 개만 골라 정렬해도
/// 전체를 안정 정렬한 앞부분과 같다.
fn top_by(idx: &mut Vec<usize>, rem: usize, cmp: impl Fn(&usize, &usize) -> std::cmp::Ordering) {
    let f = |x: &usize, y: &usize| cmp(x, y).then(x.cmp(y));
    if rem < idx.len() {
        idx.select_nth_unstable_by(rem - 1, f);
        idx.truncate(rem);
    }
    idx.sort_unstable_by(f);
}

/// `select` 의 몸통. `order(idx, rem)` 은 같은 비용 묶음 `idx` 를 repr 순(같으면 자리 순)의 앞 `rem` 개로 줄인다.
fn select_by(costs: &[i32], sort_ties: bool, dn: &mut Option<i32>, mut order: impl FnMut(&mut Vec<usize>, usize)) -> Vec<usize> {
    let n = costs.len();
    if n <= 1 || (n <= K && !sort_ties) {
        return (0..n).collect();
    }
    if n > K {
        // costs 는 이미 비용 오름차순이므로 K 번째 값이 버린 값 중 최솟값
        note_drop(dn, costs[K]);
    }
    let mut out = Vec::new();
    let mut b = 0;
    while b < n && out.len() < K {
        let c = costs[b];
        let mut e = b + 1;
        while e < n && costs[e] == c {
            e += 1;
        }
        let blen = e - b;
        let rem = K - out.len();
        if blen == 1 || (!sort_ties && blen <= rem) {
            out.extend(b..e);
        } else {
            let mut idx: Vec<usize> = (b..e).collect();
            order(&mut idx, rem);
            out.extend(idx);
        }
        b = e;
    }
    out
}

/// 넣은 순서로 쌓이는 목록의 중복 검사. 목록이 짧으면 훑고, 길어지면 해시 집합을 만들어 쓴다.
#[derive(Default)]
struct Seen {
    n: usize,
    set: Option<rustc_hash::FxHashSet<u64>>,
}

impl Seen {
    /// `key` 가 처음이면 참. `at(i)` 는 이미 넣은 i 번째 키(목록에서 읽음).
    fn insert(&mut self, key: u64, at: impl Fn(usize) -> u64) -> bool {
        if self.set.is_none() {
            if (0..self.n).any(|i| at(i) == key) {
                return false;
            }
            self.n += 1;
            if self.n > 16 {
                self.set = Some((0..self.n - 1).map(&at).chain([key]).collect());
            }
            return true;
        }
        let fresh = self.set.as_mut().unwrap().insert(key);
        if fresh {
            self.n += 1;
        }
        fresh
    }
}

struct Eval<'a> {
    st: &'a mut Store,
    k: &'a Kw,
    t: &'a Tables,
    dag: &'a Dag,
    /// 격자 칸 (어절, 후보) 의 어간 vid
    lat_vid: Vec<Vec<Vid>>,
    msym: Vec<Memo>,
    mitem: Vec<Memo>,
    sym_drop: Vec<Option<i32>>,
    item_drop: Vec<Option<i32>>,
    /// args_tail 이 다시 쓰는 글 버퍼
    sbuf: String,
}

impl Eval<'_> {
    fn args_tail(&mut self, args: Vid, tail: Vid) -> Option<Vid> {
        let mut sb = std::mem::take(&mut self.sbuf);
        sb.clear();
        let ok = {
            let st = &*self.st;
            match st.elems(args) {
                None => false,
                Some(es) => {
                    let mut ok = true;
                    for (i, &a) in es.iter().enumerate() {
                        if i > 0 {
                            sb.push(' ');
                        }
                        if !arg_text(st, self.k, &mut sb, a) {
                            ok = false;
                            break;
                        }
                    }
                    ok && {
                        sb.push(' ');
                        st.put_str(&mut sb, tail, true)
                    }
                }
            }
        };
        let r = if ok { Some(self.st.s(&sb)) } else { None };
        self.sbuf = sb;
        r
    }

    fn apply(&mut self, ri: usize, kids: Vid) -> Option<Vid> {
        // 우변은 짧다(규칙 우변 상한). 할당 없이 앞 3개만 옮겨 둔다(의미 함수는 그 이상을 보지 않음).
        let mut ks = [0 as Vid; 3];
        let n = match self.st.elems(kids) {
            Some(x) => {
                for (d, &v) in ks.iter_mut().zip(x) {
                    *d = v;
                }
                x.len()
            }
            None => 0,
        };
        let k = self.k;
        match self.t.op[ri] {
            OP_EMPTY => Some(self.st.empty),
            OP_ID1 => Some(if n == 1 { ks[0] } else { kids }),
            OP_ID2 => Some(ks[1]),
            OP_TAG1 => {
                if n < 1 { None } else { let t = k.rule_tag[ri].unwrap(); Some(self.st.tup(&[t, ks[0]])) }
            }
            OP_TAG2 => {
                if n < 2 { None } else { let t = k.rule_tag[ri].unwrap(); Some(self.st.tup(&[t, ks[0], ks[1]])) }
            }
            OP_CONS => if n < 2 { None } else { self.st.append1(ks[0], ks[1]) },
            OP_PRE_TAG => {
                if n < 2 {
                    None
                } else {
                    let t = k.rule_tag[ri].unwrap();
                    let p = self.st.tup(&[t, ks[1]]);
                    self.st.append1(ks[0], p)
                }
            }
            OP_NP_HEAD => {
                if n < 2 {
                    return None;
                }
                let ps = self.st.elems(ks[0])?.to_vec();
                let mut v = self.st.tup(&[k.leaf, ks[1]]);
                for &p in ps.iter().rev() {
                    let pe = self.st.elems(p)?;
                    if pe.len() < 2 {
                        return None;
                    }
                    let (ptag, p1) = (pe[0], pe[1]);
                    let op = if ptag == k.gen { k.of } else { k.md };
                    v = self.st.tup(&[op, p1, v]);
                }
                Some(v)
            }
            OP_NP_CONJ => {
                if n < 3 {
                    None
                } else {
                    let op = if k.or_words.contains(&ks[1]) { k.or } else { k.and };
                    Some(self.st.tup(&[op, ks[0], ks[2]]))
                }
            }
            OP_NP_JOSA_CONJ => {
                if n < 3 {
                    None
                } else {
                    let josa = k.rule_tag[ri].unwrap();
                    let mut sb = std::mem::take(&mut self.sbuf);
                    sb.clear();
                    let ok = np_str(self.st, k, &mut sb, ks[0], true) && self.st.put_str(&mut sb, josa, true);
                    let lhs = if ok {
                        let s = self.st.s(&sb);
                        Some(self.st.tup(&[k.leaf, s]))
                    } else {
                        None
                    };
                    self.sbuf = sb;
                    let op = if k.or_words.contains(&ks[1]) { k.or } else { k.and };
                    Some(self.st.tup(&[op, lhs?, ks[2]]))
                }
            }
            OP_RELCL => {
                if n < 2 { None } else if ks[0] == self.st.empty { Some(ks[1]) } else { self.args_tail(ks[0], ks[1]) }
            }
            OP_ADV => {
                if n < 2 {
                    None
                } else if ks[0] == self.st.empty {
                    Some(self.st.tup(&[k.adv, ks[1]]))
                } else {
                    let s = self.args_tail(ks[0], ks[1])?;
                    Some(self.st.tup(&[k.adv, s]))
                }
            }
            OP_CONDV => {
                if n < 2 {
                    None
                } else {
                    let s = self.args_tail(ks[0], ks[1])?;
                    let l = self.st.tup(&[k.leaf, s]);
                    Some(self.st.tup(&[k.cond, l]))
                }
            }
            OP_EXC => {
                if n < 2 {
                    None
                } else {
                    let s = self.args_tail(ks[0], ks[1])?;
                    Some(self.st.tup(&[k.exc, s]))
                }
            }
            OP_ADV_REL | OP_EXC_REL => {
                if n < 2 {
                    None
                } else {
                    let mut sb = std::mem::take(&mut self.sbuf);
                    sb.clear();
                    let ok = self.st.put_str(&mut sb, ks[0], true) && {
                        sb.push(' ');
                        self.st.put_str(&mut sb, ks[1], true)
                    };
                    let s = if ok { Some(self.st.s(&sb)) } else { None };
                    self.sbuf = sb;
                    let s = s?;
                    let tag = if self.t.op[ri] == OP_ADV_REL { k.adv } else { k.exc };
                    Some(self.st.tup(&[tag, s]))
                }
            }
            OP_ADV_CONJ => {
                if n < 3 {
                    None
                } else {
                    let a = self.st.elems(ks[0]).and_then(|e| e.get(1).copied()).unwrap_or(ks[0]);
                    let b = self.st.elems(ks[2]).and_then(|e| e.get(1).copied()).unwrap_or(ks[2]);
                    let mut sb = std::mem::take(&mut self.sbuf);
                    sb.clear();
                    let ok = self.st.put_str(&mut sb, a, true) && {
                        sb.push(' ');
                        self.st.put_str(&mut sb, ks[1], true)
                    } && {
                        sb.push(' ');
                        self.st.put_str(&mut sb, b, true)
                    };
                    let s = if ok { Some(self.st.s(&sb)) } else { None };
                    self.sbuf = sb;
                    Some(self.st.tup(&[k.adv, s?]))
                }
            }
            OP_ADV_INS_L | OP_ADV_NP_L | OP_ADV_DAT_L => {
                if n < 3 {
                    None
                } else {
                    let b = self.st.elems(ks[2]).and_then(|e| e.get(1).copied()).unwrap_or(ks[2]);
                    let mut sb = std::mem::take(&mut self.sbuf);
                    sb.clear();
                    let ok = np_str(self.st, k, &mut sb, ks[0], true) && {
                        if self.t.op[ri] == OP_ADV_INS_L {
                            let j = josa_for(k, k.ins, &sb);
                            sb.push_str(j);
                        } else if self.t.op[ri] == OP_ADV_DAT_L {
                            let j = josa_for(k, k.dat, &sb);
                            sb.push_str(j);
                        }
                        sb.push(' ');
                        self.st.put_str(&mut sb, ks[1], true)
                    } && {
                        sb.push(' ');
                        self.st.put_str(&mut sb, b, true)
                    };
                    let s = if ok { Some(self.st.s(&sb)) } else { None };
                    self.sbuf = sb;
                    Some(self.st.tup(&[k.adv, s?]))
                }
            }
            OP_ADV_DAT_INS | OP_ADV_INS_DAT => {
                if n < 3 {
                    None
                } else {
                    let (j1, j2) = if self.t.op[ri] == OP_ADV_DAT_INS { (k.dat, k.ins) } else { (k.ins, k.dat) };
                    let mut sb = std::mem::take(&mut self.sbuf);
                    sb.clear();
                    let ok = np_str(self.st, k, &mut sb, ks[0], true) && {
                        let j = josa_for(k, j1, &sb);
                        sb.push_str(j);
                        sb.push(' ');
                        self.st.put_str(&mut sb, ks[1], true)
                    } && {
                        sb.push(' ');
                        let s0 = sb.len();
                        if np_str(self.st, k, &mut sb, ks[2], true) {
                            let j = josa_for(k, j2, &sb[s0..]);
                            sb.push_str(j);
                            true
                        } else {
                            false
                        }
                    };
                    let s = if ok { Some(self.st.s(&sb)) } else { None };
                    self.sbuf = sb;
                    Some(self.st.tup(&[k.adv, s?]))
                }
            }
            OP_ADV_INS_R | OP_ADV_DAT_R => {
                if n < 3 {
                    None
                } else {
                    let op_code = self.t.op[ri];
                    let a = self.st.elems(ks[0]).and_then(|e| e.get(1).copied())?;
                    let mut sb = std::mem::take(&mut self.sbuf);
                    sb.clear();
                    let ok = self.st.put_str(&mut sb, a, true) && {
                        sb.push(' ');
                        self.st.put_str(&mut sb, ks[1], true)
                    } && {
                        sb.push(' ');
                        let s0 = sb.len();
                        if np_str(self.st, k, &mut sb, ks[2], true) {
                            let j = josa_for(k, if op_code == OP_ADV_INS_R { k.ins } else { k.dat }, &sb[s0..]);
                            sb.push_str(j);
                            true
                        } else {
                            false
                        }
                    };
                    let s = if ok { Some(self.st.s(&sb)) } else { None };
                    self.sbuf = sb;
                    Some(self.st.tup(&[k.adv, s?]))
                }
            }
            OP_RELCL_CONJ => {
                if n < 3 {
                    None
                } else {
                    let mut sb = std::mem::take(&mut self.sbuf);
                    sb.clear();
                    let ok = self.st.put_str(&mut sb, ks[0], true) && {
                        sb.push(' ');
                        self.st.put_str(&mut sb, ks[1], true)
                    } && {
                        sb.push(' ');
                        self.st.put_str(&mut sb, ks[2], true)
                    };
                    let s = if ok { Some(self.st.s(&sb)) } else { None };
                    self.sbuf = sb;
                    s
                }
            }
            OP_ADV_CONJ2O => {
                if n < 2 {
                    None
                } else {
                    let b = self.st.elems(ks[1]).and_then(|e| e.get(1).copied()).unwrap_or(ks[1]);
                    let mut sb = std::mem::take(&mut self.sbuf);
                    sb.clear();
                    let ok = np_str(self.st, k, &mut sb, ks[0], true) && {
                        let j = if batchim_last(&sb) > 0 { "이나 " } else { "나 " };
                        sb.push_str(j);
                        self.st.put_str(&mut sb, b, true)
                    };
                    let s = if ok { Some(self.st.s(&sb)) } else { None };
                    self.sbuf = sb;
                    Some(self.st.tup(&[k.adv, s?]))
                }
            }
            OP_COND_CONJ => {
                if n < 3 {
                    None
                } else {
                    let a = self.st.elems(ks[0]).and_then(|e| e.get(1).copied())?;
                    let b = self.st.elems(ks[2]).and_then(|e| e.get(1).copied())?;
                    let op = if k.or_words.contains(&ks[1]) { k.or } else { k.and };
                    let inner = self.st.tup(&[op, a, b]);
                    Some(self.st.tup(&[k.cond, inner]))
                }
            }
            OP_ADV_COM => {
                if n < 2 {
                    None
                } else {
                    let mut sb = std::mem::take(&mut self.sbuf);
                    sb.clear();
                    let ok = np_str(self.st, k, &mut sb, ks[0], true) && {
                        let j = josa_for(k, k.com, &sb);
                        sb.push_str(j);
                        sb.push(' ');
                        self.st.put_str(&mut sb, ks[1], true)
                    };
                    let s = if ok { Some(self.st.s(&sb)) } else { None };
                    self.sbuf = sb;
                    Some(self.st.tup(&[k.adv, s?]))
                }
            }
            o => panic!("의미 연산 {o}"),
        }
    }

    fn finalize(&mut self, uniq: Vec<CV>, sort_ties: bool, dn: &mut Option<i32>) -> Vec<CV> {
        let costs: Vec<i32> = uniq.iter().map(|u| u.cost).collect();
        let st = &*self.st;
        let pick = select(&costs, sort_ties, dn, |x, y| st.cmp_repr(uniq[x].vid, uniq[y].vid));
        pick.into_iter().map(|i| uniq[i]).collect()
    }

    fn collect<F: FnMut(&mut Self, usize) -> Option<Vid>>(&mut self, costs: &[i32], dn: &mut Option<i32>, mut f: F) -> Vec<CV> {
        // 같은 값 걸러내기: 적을 때는 훑고, 많아지면 해시 집합으로(결과 같음).
        let mut uniq: Vec<CV> = Vec::new();
        let mut seen = Seen::default();
        let mut kth: Option<i32> = None;
        for (i, &c) in costs.iter().enumerate() {
            if kth.map_or(false, |k| c > k) {
                note_drop(dn, c);
                break;
            }
            let Some(v) = f(self, i) else { continue };
            if seen.insert(v as u64, |i| uniq[i].vid as u64) {
                uniq.push(CV { cost: c, vid: v });
                if uniq.len() == K && kth.is_none() {
                    kth = Some(c);
                }
            }
        }
        uniq
    }

    fn eval_item(&mut self, iid: usize) -> Memo {
        if self.mitem[iid].state != 0 {
            return self.mitem[iid];
        }
        self.mitem[iid].state = 1;
        let r = self.eval_item_inner(iid);
        self.mitem[iid] = Memo::of(&r);
        self.mitem[iid]
    }

    fn eval_item_inner(&mut self, iid: usize) -> Vec<CV> {
        let edges = &self.dag.item_nodes[iid];
        let mut out = Vec::new();
        if edges.len() == 1 {
            let (prev, ch) = edges[0];
            let stem = match ch {
                Child::Term { m, stem: j } => Some(self.lat_vid[m][j]),
                Child::Sym(_) => None,
            };
            match prev {
                None => {
                    match ch {
                        Child::Term { .. } => {
                            let t = self.st.tup(&[stem.unwrap()]);
                            out.push(CV { cost: 0, vid: t });
                        }
                        Child::Sym(s) => {
                            for x in self.eval_sym(s).sl() {
                                let t = self.st.tup(&[x.vid]);
                                out.push(CV { cost: x.cost, vid: t });
                            }
                        }
                    }
                    return out;
                }
                Some(p) => {
                    let pvm = self.eval_item(p);
                    let pv = pvm.sl();
                    if pv.is_empty() {
                        return out;
                    }
                    match ch {
                        Child::Term { .. } => {
                            for x in pv {
                                if let Some(t) = self.st.append1(x.vid, stem.unwrap()) {
                                    out.push(CV { cost: x.cost, vid: t });
                                }
                            }
                            return out;
                        }
                        Child::Sym(s) => {
                            let cvm = self.eval_sym(s);
                            let cv = cvm.sl();
                            if cv.is_empty() {
                                return out;
                            }
                            if pv.len() == 1 {
                                for y in cv {
                                    if let Some(t) = self.st.append1(pv[0].vid, y.vid) {
                                        out.push(CV { cost: pv[0].cost + y.cost, vid: t });
                                    }
                                }
                                return out;
                            } else if cv.len() == 1 {
                                for x in pv {
                                    if let Some(t) = self.st.append1(x.vid, cv[0].vid) {
                                        out.push(CV { cost: x.cost + cv[0].cost, vid: t });
                                    }
                                }
                                return out;
                            }
                        }
                    }
                }
            }
        }
        let mut cands: Vec<(i32, usize, Vid, Vid)> = Vec::new();
        let mut seq = 0;
        for ei in 0..self.dag.item_nodes[iid].len() {
            let (prev, ch) = self.dag.item_nodes[iid][ei];
            let pvals = match prev {
                None => Memo::of(&[CV { cost: 0, vid: self.st.empty }]),
                Some(p) => {
                    let pv = self.eval_item(p);
                    if pv.n == 0 {
                        continue;
                    }
                    pv
                }
            };
            let cvals = match ch {
                Child::Term { m, stem: j } => Memo::of(&[CV { cost: 0, vid: self.lat_vid[m][j] }]),
                Child::Sym(s) => {
                    let cv = self.eval_sym(s);
                    if cv.n == 0 {
                        continue;
                    }
                    cv
                }
            };
            for x in pvals.sl() {
                for y in cvals.sl() {
                    cands.push((x.cost + y.cost, seq, x.vid, y.vid));
                    seq += 1;
                }
            }
        }
        if cands.is_empty() {
            return out;
        }
        // c.1 은 넣은 순번이므로 (비용, 순번) 정렬은 비용으로 하는 안정 정렬과 같다.
        cands.sort_by_key(|c| c.0);
        // 값 pk + (cv,) 는 해시 콘싱이라 (pk, cv) 짝이 같을 때만 같다. 뽑힌 것만 튜플로 만든다.
        let mut uniq: Vec<(i32, Vid, Vid)> = Vec::new();
        let mut seen = Seen::default();
        let mut kth: Option<i32> = None;
        let mut dn: Option<i32> = None;
        for &(c, _, p, v) in &cands {
            if kth.map_or(false, |k| c > k) {
                note_drop(&mut dn, c);
                break;
            }
            if self.st.elems(p).is_none() {
                continue; // 파이썬 TypeError
            }
            if seen.insert(((p as u64) << 32) | v as u64, |i| ((uniq[i].1 as u64) << 32) | uniq[i].2 as u64) {
                uniq.push((c, p, v));
                if uniq.len() == K && kth.is_none() {
                    kth = Some(c);
                }
            }
        }
        let costs: Vec<i32> = uniq.iter().map(|u| u.0).collect();
        let st = &*self.st;
        // 한 항목 노드의 앞 값은 모두 (점 위치 - 1) 원소 튜플이다. 길이가 같으면 `pk + (cv,)` 의 repr 비교는 처음
        // 다른 원소에서 정해지므로 `(pk 의 repr 순위, cv 의 repr 순위)` 사전순과 같다. 그래서 정렬할 묶음마다 앞 값과
        // 자식 값의 순위를 따로 매기고 정수 짝으로 고른다. 길이가 다르면(일어나지 않음) 구조 비교로 돌아간다.
        let same_len = {
            let l0 = uniq.first().and_then(|u| st.elems(u.1)).map(|e| e.len());
            uniq.iter().all(|u| st.elems(u.1).map(|e| e.len()) == l0)
        };
        let pick = if same_len {
            select_by(&costs, false, &mut dn, |idx, rem| {
                // 앞 값끼리 repr 순으로 묶고, 그 순서대로 묶음마다 필요한 만큼만 자식 값 repr 순으로 고른다.
                // 묶음마다 적어도 하나는 들어가므로 앞 값은 많아야 rem 개까지만 순서를 정하면 된다.
                let mut ps: Vec<Vid> = idx.iter().map(|&i| uniq[i].1).collect();
                ps.sort_unstable();
                ps.dedup();
                let need = ps.len().min(rem);
                if need < ps.len() {
                    ps.select_nth_unstable_by(need - 1, |&a, &b| st.cmp_repr(a, b));
                    ps.truncate(need);
                }
                ps.sort_unstable_by(|&a, &b| st.cmp_repr(a, b));
                let mut out = Vec::with_capacity(rem);
                for &p in &ps {
                    if out.len() >= rem {
                        break;
                    }
                    let mut grp: Vec<usize> = idx.iter().copied().filter(|&i| uniq[i].1 == p).collect();
                    top_by(&mut grp, rem - out.len(), |x, y| st.cmp_repr(uniq[*x].2, uniq[*y].2));
                    out.extend(grp);
                }
                *idx = out;
            })
        } else {
            select(&costs, false, &mut dn, |x, y| {
                let (px, vx) = (st.elems(uniq[x].1).unwrap(), uniq[x].2);
                let (py, vy) = (st.elems(uniq[y].1).unwrap(), uniq[y].2);
                st.cmp_seq(px.len() + 1, |i| if i < px.len() { px[i] } else { vx },
                           py.len() + 1, |i| if i < py.len() { py[i] } else { vy })
            })
        };
        if let Some(d) = dn {
            note_drop(&mut self.item_drop[iid], d);
        }
        pick.into_iter().map(|i| CV { cost: uniq[i].0, vid: self.st.append1(uniq[i].1, uniq[i].2).unwrap() }).collect()
    }

    fn eval_sym(&mut self, sid: usize) -> Memo {
        if self.msym[sid].state != 0 {
            return self.msym[sid];
        }
        self.msym[sid].state = 1;
        let r = self.eval_sym_inner(sid);
        self.msym[sid] = Memo::of(&r);
        self.msym[sid]
    }

    fn eval_sym_inner(&mut self, sid: usize) -> Vec<CV> {
        let edges = self.dag.sym_nodes[sid].clone();
        if edges.len() == 1 {
            let (ri, iid) = edges[0];
            let rc = self.t.cost[ri];
            match iid {
                None => {
                    return match self.apply(ri, self.st.empty) {
                        Some(v) => vec![CV { cost: rc, vid: v }],
                        None => vec![],
                    };
                }
                Some(i) => {
                    let ivm = self.eval_item(i);
                    let iv = ivm.sl();
                    if iv.is_empty() {
                        return vec![];
                    }
                    if iv.len() == 1 {
                        return match self.apply(ri, iv[0].vid) {
                            Some(v) => vec![CV { cost: iv[0].cost + rc, vid: v }],
                            None => vec![],
                        };
                    }
                }
            }
        }
        let mut cands: Vec<(i32, usize, usize, Vid)> = Vec::new();
        for &(ri, iid) in &edges {
            let rc = self.t.cost[ri];
            match iid {
                None => cands.push((rc, ri, 0, self.st.empty)),
                Some(i) => {
                    for (idx, x) in self.eval_item(i).sl().iter().enumerate() {
                        cands.push((x.cost + rc, ri, idx, x.vid));
                    }
                }
            }
        }
        if cands.is_empty() {
            return vec![];
        }
        cands.sort_unstable_by_key(|c| (c.0, c.1, c.2));
        let costs: Vec<i32> = cands.iter().map(|c| c.0).collect();
        let mut dn: Option<i32> = None;
        let uniq = self.collect(&costs, &mut dn, |me, i| me.apply(cands[i].1, cands[i].3));
        let res = self.finalize(uniq, sid == 0, &mut dn);
        if let Some(d) = dn {
            note_drop(&mut self.sym_drop[sid], d);
        }
        res
    }

    /// `_best_truncated` (#245): 어느 노드에서 버린 값이 루트 최소 비용 읽기를 바꿀 수 있는가.
    fn best_truncated(&self, root: &[CV]) -> bool {
        if root.is_empty() || (self.sym_drop.iter().all(|d| d.is_none()) && self.item_drop.iter().all(|d| d.is_none())) {
            return false;
        }
        let m = root[0].cost;
        let ns = self.dag.sym_nodes.len();
        let ni = self.dag.item_nodes.len();
        let in_sym: Vec<Option<i32>> = self.msym.iter().map(|me| me.sl().iter().map(|x| x.cost).min()).collect();
        let in_item: Vec<Option<i32>> = self.mitem.iter().map(|me| me.sl().iter().map(|x| x.cost).min()).collect();
        let mut out_sym: Vec<Option<i32>> = vec![None; ns];
        let mut out_item: Vec<Option<i32>> = vec![None; ni];
        out_sym[0] = Some(0);
        let mut changed = true;
        while changed {
            changed = false;
            for (s, edges) in self.dag.sym_nodes.iter().enumerate() {
                let Some(os) = out_sym[s] else { continue };
                for &(ri, iid) in edges {
                    if let Some(i) = iid {
                        let v = os + self.t.cost[ri];
                        if out_item[i].map_or(true, |cur| v < cur) {
                            out_item[i] = Some(v);
                            changed = true;
                        }
                    }
                }
            }
            for (i, edges) in self.dag.item_nodes.iter().enumerate() {
                let Some(base) = out_item[i] else { continue };
                for &(prev, ch) in edges {
                    let ci = match ch {
                        Child::Term { .. } => Some(0),
                        Child::Sym(s) => in_sym[s],
                    };
                    let pi = match prev {
                        None => Some(0),
                        Some(p) => in_item[p],
                    };
                    let (Some(ci), Some(pi)) = (ci, pi) else { continue };
                    if let Some(p) = prev {
                        let v = base + ci;
                        if out_item[p].map_or(true, |cur| v < cur) {
                            out_item[p] = Some(v);
                            changed = true;
                        }
                    }
                    if let Child::Sym(s) = ch {
                        let v = base + pi;
                        if out_sym[s].map_or(true, |cur| v < cur) {
                            out_sym[s] = Some(v);
                            changed = true;
                        }
                    }
                }
            }
        }
        self.sym_drop.iter().enumerate().any(|(s, d)| d.zip(out_sym[s]).is_some_and(|(d, o)| d + o <= m))
            || self.item_drop.iter().enumerate().any(|(i, d)| d.zip(out_item[i]).is_some_and(|(d, o)| d + o <= m))
    }
}

/// 스레드마다 하나씩 두고 문장마다 비워 다시 쓰는 값 표.
///
/// 문장마다 새로 만들면 해시 표와 판을 처음부터 키우는 비용(재해시)이 크다. 비울 때 할당한 자리는 남겨 둔다.
/// vid 번호는 결과에 영향이 없다(같음 판정과 해시에만 쓰고, 순서는 repr 로 정함). 아주 긴 문장으로 자리가
/// `STORE_KEEP` 를 넘게 커지면 버리고 새로 만들어 메모리를 묶어 둔다.
pub struct Pooled {
    pub st: Store,
    pub k: Kw,
}

const STORE_KEEP: usize = 1 << 16;

thread_local! {
    static POOL: std::cell::RefCell<Option<(Store, Kw)>> = const { std::cell::RefCell::new(None) };
}

impl Pooled {
    pub fn take() -> Pooled {
        let got = POOL.with(|c| c.borrow_mut().take()).filter(|(s, _)| s.ents.capacity() <= STORE_KEEP);
        let mut st = match got {
            Some((mut st, _)) => {
                st.reset();
                st
            }
            None => Store::new(),
        };
        let k = Kw::new(&mut st);
        Pooled { st, k }
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        let st = std::mem::replace(&mut self.st, Store::blank());
        let k = std::mem::take(&mut self.k);
        POOL.with(|c| *c.borrow_mut() = Some((st, k)));
    }
}

/// 파싱 결과: 성공이면 (비용, 값) 목록과 잘림 여부, 실패면 가장 길게 읽힌 접두사 끝.
pub enum Parse {
    Ok(Vec<CV>, bool),
    No(usize),
}

/// `_parse_words(words, start)` 의 C 확장 경로(`parse_eval`). lattice[m] = (품사, 어간) 목록.
pub fn parse_eval(st: &mut Store, k: &Kw, lattice: &[Vec<(&'static str, String)>], start: &str) -> Parse {
    use std::sync::atomic::Ordering::Relaxed;
    let t0 = std::time::Instant::now();
    let t = &*TABLES;
    let tags: Vec<Vec<usize>> = lattice.iter().map(|c| c.iter().map(|(tg, _)| t.sym_id[*tg]).collect()).collect();
    let sid = t.sym_id[start];
    let dag_owned: Dag;
    let cached_hit = crate::gpu_client::lookup_earley_cache(sid, &tags);
    let dag: &Dag = if let Some(ref hit) = cached_hit {
        if !hit.parsed {
            crate::grammar::SENT_EARLEY_NS.fetch_add(t0.elapsed().as_nanos() as u64, Relaxed);
            return Parse::No(hit.best_prefix);
        }
        &hit.dag
    } else {
        let c = recognize(&t.grammar, &tags, sid).expect("인식");
        if !c.parsed(sid) {
            crate::grammar::SENT_EARLEY_NS.fetch_add(t0.elapsed().as_nanos() as u64, Relaxed);
            return Parse::No(c.best_prefix());
        }
        dag_owned = extract_dag(&c, sid);
        &dag_owned
    };
    crate::grammar::SENT_EARLEY_NS.fetch_add(t0.elapsed().as_nanos() as u64, Relaxed);
    let t1 = std::time::Instant::now();
    // C판은 포리스트 간선 순서로 어간을 인턴하지만 vid 번호는 결과에 영향이 없다
    let lat_vid: Vec<Vec<Vid>> = lattice.iter().map(|c| c.iter().map(|(_, w)| st.s(w)).collect()).collect();
    let mut ev = Eval {
        st, k, t, dag, lat_vid,
        msym: vec![Memo::default(); dag.sym_nodes.len()],
        mitem: vec![Memo::default(); dag.item_nodes.len()],
        sym_drop: vec![None; dag.sym_nodes.len()],
        item_drop: vec![None; dag.item_nodes.len()],
        sbuf: String::new(),
    };
    let root = ev.eval_sym(0).sl().to_vec();
    let trunc = ev.best_truncated(&root);
    crate::grammar::KBEST_EVAL_NS.fetch_add(t1.elapsed().as_nanos() as u64, Relaxed);
    Parse::Ok(root, trunc)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 구조 비교(cmp_repr)가 repr 문자열 비교와 같은지: 접두어·빈 튜플·한 원소 튜플·따옴표 섞인 글.
    #[test]
    fn cmp_repr_matches_repr_strings() {
        let mut st = Store::new();
        let words = ["", "a", "ab", "b", "'", "\"", "a'b", "가", "가나", "\u{200b}", "\\"];
        let mut vs: Vec<Vid> = words.iter().map(|w| st.s(w)).collect();
        let base = vs.clone();
        for &x in &base {
            vs.push(st.tup(&[x]));
            for &y in &base {
                vs.push(st.tup(&[x, y]));
                let t1 = st.tup(&[x]);
                vs.push(st.tup(&[t1, y]));
                vs.push(st.tup(&[x, y, x]));
            }
        }
        let e = st.empty;
        vs.push(e);
        let ee = st.tup(&[e]);
        vs.push(ee);
        for &a in &vs {
            for &b in &vs {
                let (ra, rb) = (st.repr(a), st.repr(b));
                assert_eq!(st.cmp_repr(a, b), ra.as_bytes().cmp(rb.as_bytes()), "{ra} / {rb}");
            }
        }
    }
}

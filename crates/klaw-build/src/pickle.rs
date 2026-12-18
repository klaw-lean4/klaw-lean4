//! 파이썬 피클의 작은 부분집합 (`_parse_cache.pkl` 용).
//!
//! `_parse_cache.pkl` 은 `(판, {sha256: (법령ID, 이름, 뼈대, 전체)})` 이다. 파이썬은 이것을 통째로 메모리에 올리지만,
//! 여기서는 바깥 dict 의 항목을 SETITEMS 묶음(파이썬은 1000개씩)마다 콜백으로 넘기고 버린다.
//! 메모(MEMOIZE·BINPUT)는 첫 번째 훑기에서 실제로 다시 불리는(BINGET) 번호만 골라 두 번째 훑기에서 그것만 들고 있는다
//! (주로 dict 열쇠 글과 법령ID 글).
//!
//! 쓰기는 프로토콜 4 의 연산만(FRAME·메모 없이) 쓴다. 파이썬 `pickle.load` 가 읽으면 같은 값(`==`)이다.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub enum PV {
    None,
    Bool(bool),
    Int(i64),
    /// LONG1/LONG4 의 바이트(작은 끝, 2의 보수)
    BigInt(Vec<u8>),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<PV>),
    Tuple(Vec<PV>),
    Dict(Vec<(PV, PV)>),
}

/// 읽는 동안의 값. 리스트·dict 는 피클 메모와 스택이 같은 객체를 가리키도록 공유 참조로 둔다 (#865).
/// 채움이 끝난 뒤 콜백에 넘길 때만 `snap_obj` 로 PV 나무를 만든다.
enum Obj {
    None,
    Bool(bool),
    Int(i64),
    BigInt(Vec<u8>),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Rc<RefCell<Vec<Obj>>>),
    Tuple(Vec<Obj>),
    Dict(Rc<RefCell<Vec<(Obj, Obj)>>>),
}

/// 깊은 튜플 중첩의 파생 Clone 재귀가 스택을 넘기지 않도록 반복으로 복제한다 (#876).
/// 리스트·dict 는 공유 참조라 얕게 복제하고, 튜플만 자식을 작업 목록으로 풀어 쌓는다.
impl Clone for Obj {
    fn clone(&self) -> Self {
        enum Task<'a> {
            Visit(&'a Obj),
            Tuple(usize),
        }
        let mut work = vec![Task::Visit(self)];
        let mut done: Vec<Obj> = Vec::new();
        while let Some(task) = work.pop() {
            match task {
                Task::Visit(o) => match o {
                    Obj::None => done.push(Obj::None),
                    Obj::Bool(b) => done.push(Obj::Bool(*b)),
                    Obj::Int(x) => done.push(Obj::Int(*x)),
                    Obj::BigInt(b) => done.push(Obj::BigInt(b.clone())),
                    Obj::Float(f) => done.push(Obj::Float(*f)),
                    Obj::Str(s) => done.push(Obj::Str(s.clone())),
                    Obj::Bytes(b) => done.push(Obj::Bytes(b.clone())),
                    Obj::List(rc) => done.push(Obj::List(rc.clone())),
                    Obj::Dict(rc) => done.push(Obj::Dict(rc.clone())),
                    Obj::Tuple(t) => {
                        work.push(Task::Tuple(t.len()));
                        for x in t.iter().rev() {
                            work.push(Task::Visit(x));
                        }
                    }
                },
                Task::Tuple(n) => {
                    let items = done.split_off(done.len() - n);
                    done.push(Obj::Tuple(items));
                }
            }
        }
        done.pop().expect("clone result")
    }
}

enum Slot {
    V(Obj),
    Mark,
    /// 바깥 dict (항목은 콜백으로 넘겼다)
    Top,
}

fn bad<T>(m: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, format!("pickle: {m}")))
}

struct Rd<R: Read> {
    r: R,
}

impl<R: Read> Rd<R> {
    fn u8(&mut self) -> io::Result<Option<u8>> {
        let mut b = [0u8; 1];
        match self.r.read(&mut b)? {
            0 => Ok(None),
            _ => Ok(Some(b[0])),
        }
    }
    fn checked_len(&mut self, width: usize) -> io::Result<usize> {
        const MAX: u64 = 1 << 30;
        let raw = self.le(width)?;
        if raw > MAX {
            return bad("length too large");
        }
        usize::try_from(raw).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "pickle: length too large"))
    }
    fn n(&mut self, n: usize) -> io::Result<Vec<u8>> {
        // 길이 접두사를 믿고 선할당하지 않는다. 실제 바이트가 오는 만큼만 자란다 (#768).
        const MAX: usize = 1 << 30;
        if n > MAX {
            return bad("length too large");
        }
        let mut v = Vec::new();
        let got = (&mut self.r).take(n as u64).read_to_end(&mut v)?;
        if got != n {
            return bad("eof");
        }
        Ok(v)
    }
    fn le(&mut self, n: usize) -> io::Result<u64> {
        let b = self.n(n)?;
        let mut x = 0u64;
        for (i, c) in b.iter().enumerate() {
            x |= (*c as u64) << (8 * i);
        }
        Ok(x)
    }
    fn line(&mut self) -> io::Result<Vec<u8>> {
        let mut v = Vec::new();
        loop {
            match self.u8()? {
                Some(b'\n') => return Ok(v),
                Some(c) => {
                    v.push(c);
                    if v.len() > (16 << 20) {
                        return bad("line too long");
                    }
                }
                None => return bad("eof in line"),
            }
        }
    }
    fn skip(&mut self, n: u64) -> io::Result<()> {
        let k = io::copy(&mut (&mut self.r).take(n), &mut io::sink())?;
        if k != n {
            return bad("eof");
        }
        Ok(())
    }
}

/// 첫 훑기: 형식이 맞는지(STOP 까지), 그리고 BINGET 으로 다시 불리는 메모 번호.
pub fn scan(path: &str) -> io::Result<HashSet<u64>> {
    let mut rd = Rd { r: BufReader::with_capacity(1 << 20, File::open(path)?) };
    let mut refs = HashSet::new();
    loop {
        let Some(op) = rd.u8()? else { return bad("no STOP") };
        match op {
            b'.' => {
                if rd.u8()?.is_some() {
                    return bad("trailing bytes after STOP");
                }
                return Ok(refs);
            }
            0x80 => rd.skip(1)?,
            0x95 => rd.skip(8)?,
            b'(' | b'0' | b'1' | b'2' | b'N' | b'R' | b'a' | b'b' | b'd' | b'}' | b'e' | b'l' | b']' | b'o' | b's' | b't' | b')'
            | b'u' | 0x81 | 0x85 | 0x86 | 0x87 | 0x88 | 0x89 | 0x8f | 0x90 | 0x91 | 0x92 | 0x93 | 0x94 | b'Q' => {}
            b'K' | b'q' | 0x82 => rd.skip(1)?,
            b'M' | 0x83 => rd.skip(2)?,
            b'J' | b'r' | 0x84 => rd.skip(4)?,
            b'G' => rd.skip(8)?,
            b'h' => {
                refs.insert(rd.le(1)?);
            }
            b'j' => {
                refs.insert(rd.le(4)?);
            }
            b'g' => {
                let l = rd.line()?;
                let s = String::from_utf8_lossy(&l);
                refs.insert(s.trim().parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "GET"))?);
            }
            b'F' | b'I' | b'L' | b'P' | b'S' | b'V' | b'p' => {
                rd.line()?;
            }
            b'c' | b'i' => {
                rd.line()?;
                rd.line()?;
            }
            b'X' | b'T' | b'B' => {
                let n = rd.le(4)?;
                rd.skip(n)?
            }
            b'U' | b'C' | 0x8c | 0x8a => {
                let n = rd.le(1)?;
                rd.skip(n)?
            }
            0x8b => {
                let n = rd.le(4)?;
                rd.skip(n)?
            }
            0x8d | 0x8e | 0x96 => {
                let n = rd.le(8)?;
                rd.skip(n)?
            }
            _ => return bad(&format!("op {op:#x}")),
        }
    }
}

fn pop_mark(st: &mut Vec<Slot>, marks: &mut Vec<usize>) -> io::Result<Vec<Slot>> {
    let Some(m) = marks.pop() else { return bad("no mark") };
    if m > st.len() {
        return bad("mark");
    }
    let v = st.split_off(m);
    // MARK 자리 자체
    match st.pop() {
        Some(Slot::Mark) => Ok(v),
        _ => bad("mark slot"),
    }
}

fn vals(v: Vec<Slot>) -> io::Result<Vec<Obj>> {
    v.into_iter().map(|s| match s {
        Slot::V(x) => Ok(x),
        Slot::Top => Ok(Obj::Dict(Rc::new(RefCell::new(Vec::new())))), // 끝의 (판, dict) 튜플: 값은 쓰지 않는다
        Slot::Mark => bad("value expected"),
    }).collect()
}

fn pop_v(st: &mut Vec<Slot>) -> io::Result<Obj> {
    match st.pop() {
        Some(Slot::V(x)) => Ok(x),
        _ => bad("stack"),
    }
}

/// 스냅샷 깊이·노드·바이트 상한. 공유 DAG 의 지수 전개와 깊은 중첩의 스택 넘침을 오류로 끊는다 (#876).
/// 노드 수만 세면 큰 문자열 잎을 공유하는 DAG 가 상한에 닿기 전에 메모리를 고갈시키므로
/// 잎 바이트도 함께 센다.
const MAX_SNAP_DEPTH: usize = 512;
const MAX_SNAP_NODES: usize = 1 << 20;
const MAX_SNAP_BYTES: usize = 64 << 20;

/// 공유 객체(리스트·dict)의 현재 내용을 PV 나무로 뜬다. 스스로를 참조하는 고리는 빈 컨테이너로 끊는다.
/// 깊이·노드·바이트 상한을 넘으면 패닉·스택 넘침 대신 오류를 돌려준다.
fn snap_obj(o: &Obj, active: &mut Vec<usize>, depth: usize, budget: &mut (usize, usize)) -> io::Result<PV> {
    if depth > MAX_SNAP_DEPTH || budget.0 == 0 {
        return bad("snapshot too deep or too large");
    }
    budget.0 -= 1;
    let leaf_bytes = match o {
        Obj::BigInt(b) | Obj::Bytes(b) => b.len(),
        Obj::Str(s) => s.len(),
        _ => 0,
    };
    if leaf_bytes > budget.1 {
        return bad("snapshot too deep or too large");
    }
    budget.1 -= leaf_bytes;
    Ok(match o {
        Obj::None => PV::None,
        Obj::Bool(b) => PV::Bool(*b),
        Obj::Int(x) => PV::Int(*x),
        Obj::BigInt(b) => PV::BigInt(b.clone()),
        Obj::Float(f) => PV::Float(*f),
        Obj::Str(s) => PV::Str(s.clone()),
        Obj::Bytes(b) => PV::Bytes(b.clone()),
        Obj::Tuple(t) => PV::Tuple(
            t.iter().map(|x| snap_obj(x, active, depth + 1, budget)).collect::<io::Result<_>>()?,
        ),
        Obj::List(rc) => {
            let id = Rc::as_ptr(rc) as *const () as usize;
            if active.contains(&id) {
                return Ok(PV::List(Vec::new()));
            }
            active.push(id);
            let items = rc.borrow().iter().map(|x| snap_obj(x, active, depth + 1, budget)).collect::<io::Result<_>>();
            active.pop();
            PV::List(items?)
        }
        Obj::Dict(rc) => {
            let id = Rc::as_ptr(rc) as *const () as usize;
            if active.contains(&id) {
                return Ok(PV::Dict(Vec::new()));
            }
            active.push(id);
            let items = rc
                .borrow()
                .iter()
                .map(|(k, v)| Ok((snap_obj(k, active, depth + 1, budget)?, snap_obj(v, active, depth + 1, budget)?)))
                .collect::<io::Result<_>>();
            active.pop();
            PV::Dict(items?)
        }
    })
}

fn snap(o: &Obj) -> io::Result<PV> {
    let mut budget = (MAX_SNAP_NODES, MAX_SNAP_BYTES);
    snap_obj(o, &mut Vec::new(), 0, &mut budget)
}

/// 깊은 중첩 값의 drop 재귀가 스택을 넘기지 않도록 자식을 작업 목록으로 풀어 버린다 (#876).
/// 스냅샷 깊이 상한은 PV 생성만 막으므로, 상한을 넘긴 Obj 나무 자체의 해제도 반복으로 해야 한다.
impl Drop for Obj {
    fn drop(&mut self) {
        fn drain(o: &mut Obj, work: &mut Vec<Obj>) {
            match o {
                Obj::Tuple(t) => work.append(t),
                Obj::List(rc) if Rc::strong_count(rc) == 1 => {
                    if let Ok(mut v) = rc.try_borrow_mut() {
                        work.append(&mut v);
                    }
                }
                Obj::Dict(rc) if Rc::strong_count(rc) == 1 => {
                    if let Ok(mut v) = rc.try_borrow_mut() {
                        for (k, val) in v.drain(..) {
                            work.push(k);
                            work.push(val);
                        }
                    }
                }
                _ => {}
            }
        }
        let mut work: Vec<Obj> = Vec::new();
        drain(self, &mut work);
        while let Some(mut o) = work.pop() {
            drain(&mut o, &mut work);
        }
    }
}

impl Drop for PV {
    fn drop(&mut self) {
        fn drain(p: &mut PV, work: &mut Vec<PV>) {
            match p {
                PV::List(v) | PV::Tuple(v) => work.append(v),
                PV::Dict(d) => {
                    for (k, val) in d.drain(..) {
                        work.push(k);
                        work.push(val);
                    }
                }
                _ => {}
            }
        }
        let mut work: Vec<PV> = Vec::new();
        drain(self, &mut work);
        while let Some(mut p) = work.pop() {
            drain(&mut p, &mut work);
        }
    }
}

/// 값 안에 자기참조 고리가 있는지 본다. 공유 DAG 는 고리가 아니다 (#876).
/// 스냅샷과 같은 깊이 상한을 넘으면 오류로 끊어, 깊은 튜플 중첩의
/// 재귀가 스택을 넘기지 않게 한다.
fn contains_cycle(o: &Obj, active: &mut Vec<usize>, depth: usize, budget: &mut usize) -> io::Result<bool> {
    if depth > MAX_SNAP_DEPTH || *budget == 0 {
        return bad("snapshot too deep or too large");
    }
    *budget -= 1;
    Ok(match o {
        Obj::Tuple(t) => {
            let mut found = false;
            for x in t {
                if contains_cycle(x, active, depth + 1, budget)? {
                    found = true;
                    break;
                }
            }
            found
        }
        Obj::List(rc) => {
            let id = Rc::as_ptr(rc) as *const () as usize;
            if active.contains(&id) {
                return Ok(true);
            }
            active.push(id);
            let mut found = false;
            for x in rc.borrow().iter() {
                if contains_cycle(x, active, depth + 1, budget)? {
                    found = true;
                    break;
                }
            }
            active.pop();
            found
        }
        Obj::Dict(rc) => {
            let id = Rc::as_ptr(rc) as *const () as usize;
            if active.contains(&id) {
                return Ok(true);
            }
            active.push(id);
            let mut found = false;
            for (k, v) in rc.borrow().iter() {
                if contains_cycle(k, active, depth + 1, budget)?
                    || contains_cycle(v, active, depth + 1, budget)?
                {
                    found = true;
                    break;
                }
            }
            active.pop();
            found
        }
        _ => false,
    })
}

fn same_container(a: &Obj, b: &Obj) -> bool {
    match (a, b) {
        (Obj::List(x), Obj::List(y)) => Rc::ptr_eq(x, y),
        (Obj::Dict(x), Obj::Dict(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

fn is_leaf(o: &Obj) -> bool {
    matches!(
        o,
        Obj::None | Obj::Bool(_) | Obj::Int(_) | Obj::BigInt(_) | Obj::Float(_) | Obj::Str(_) | Obj::Bytes(_)
    )
}

fn key_eq(a: &Obj, b: &Obj) -> io::Result<bool> {
    Ok(match (a, b) {
        (Obj::Str(x), Obj::Str(y)) => x == y,
        (Obj::Int(x), Obj::Int(y)) => x == y,
        (Obj::Bool(x), Obj::Bool(y)) => x == y,
        (Obj::BigInt(x), Obj::BigInt(y)) => x == y,
        (Obj::Float(x), Obj::Float(y)) => x == y,
        (Obj::Bytes(x), Obj::Bytes(y)) => x == y,
        (Obj::None, Obj::None) => true,
        // 종류가 다른 원시값끼리는 스냅샷 전체를 복제하지 않고 바로 다르다고 본다 (#876).
        // 원시값 대 컨테이너는 깊은·고리 컨테이너의 기존 오류·판정 경로를 유지한다.
        _ if is_leaf(a) && is_leaf(b) => false,
        _ => {
            if same_container(a, b) {
                return Ok(true);
            }
            // snap 은 고리를 빈 컨테이너로 끊으므로, 고리 모양과 우연히 같은
            // 별개 컨테이너를 동일 키로 오판할 수 있다. 고리가 있으면 같은
            // 객체일 때만 같다 (#876).
            let mut budget = MAX_SNAP_NODES;
            if contains_cycle(a, &mut Vec::new(), 0, &mut budget)?
                || contains_cycle(b, &mut Vec::new(), 0, &mut budget)?
            {
                return Ok(false);
            }
            snap(a)? == snap(b)?
        }
    })
}

/// 읽기가 끝난 뒤 도달 가능한 컨테이너 내용을 비워 자기참조 고리를 끊는다 (#876).
/// 고리가 남으면 Rc 참조 수가 0 이 되지 않아 반복 읽기마다 메모리가 샌다.
fn break_cycles(roots: Vec<Obj>) {
    let mut seen: HashSet<usize> = HashSet::new();
    let mut work = roots;
    while let Some(mut o) = work.pop() {
        match &mut o {
            Obj::Tuple(t) => work.append(t),
            Obj::List(rc) => {
                let id = Rc::as_ptr(rc) as *const () as usize;
                if seen.insert(id) {
                    if let Ok(mut v) = rc.try_borrow_mut() {
                        work.append(&mut v);
                    }
                }
            }
            Obj::Dict(rc) => {
                let id = Rc::as_ptr(rc) as *const () as usize;
                if seen.insert(id) {
                    if let Ok(mut v) = rc.try_borrow_mut() {
                        for (k, val) in v.drain(..) {
                            work.push(k);
                            work.push(val);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// 두 번째 훑기: `(판, dict)` 를 읽으며 dict 항목을 차례로 `f(열쇠, 값)` 에 넘긴다. 판 글을 돌려준다.
/// `ver_ok(판)` 이 거짓이면 항목을 넘기지 않고 `Ok(None)`.
/// 값은 바깥 dict 에 삽입되는 시점의 스냅샷이다. 묶음마다 넘기고 버리는 스트리밍이라,
/// 삽입 뒤 메모 별칭으로 같은 객체를 더 채우는 손으로 만든 피클은 그 뒤 변경이 반영되지 않는다 (#876).
/// 실제 피클러는 값을 완성한 뒤에야 바깥 dict 에 넣으므로 최종값과 같다.
pub fn stream_entries(path: &str, refs: &HashSet<u64>, ver_ok: &dyn Fn(&str) -> bool,
                      f: &mut dyn FnMut(PV, PV) -> io::Result<()>) -> io::Result<Option<String>> {
    let mut at = (0u64, 0u8);
    stream_inner(path, refs, ver_ok, f, &mut at).map_err(|x| io::Error::new(io::ErrorKind::InvalidData, format!("{x} (연산 {} {:#x})", at.0, at.1)))
}

fn stream_inner(path: &str, refs: &HashSet<u64>, ver_ok: &dyn Fn(&str) -> bool,
                f: &mut dyn FnMut(PV, PV) -> io::Result<()>, at: &mut (u64, u8)) -> io::Result<Option<String>> {
    let mut rd = Rd { r: BufReader::with_capacity(1 << 20, File::open(path)?) };
    let mut st: Vec<Slot> = Vec::new();
    let mut marks: Vec<usize> = Vec::new();
    let mut memo: HashMap<u64, Obj> = HashMap::new();
    let mut memo_len: u64 = 0;
    let mut ver: Option<String> = None;
    let mut seen_keys: HashSet<String> = HashSet::new();
    let result = (|| -> io::Result<Option<String>> {
    let put = |st: &Vec<Slot>, memo: &mut HashMap<u64, Obj>, idx: u64| -> io::Result<()> {
        if refs.contains(&idx) {
            match st.last() {
                Some(Slot::V(x)) => {
                    memo.insert(idx, x.clone());
                }
                _ => return bad("memo of non-value"),
            }
        }
        Ok(())
    };
    loop {
        let Some(op) = rd.u8()? else { return bad("no STOP") };
        at.0 += 1;
        at.1 = op;
        match op {
            b'.' => break,
            0x80 => {
                rd.skip(1)?;
            }
            0x95 => {
                rd.skip(8)?;
            }
            b'(' => {
                st.push(Slot::Mark);
                marks.push(st.len());
            }
            b'0' => match st.pop() {
                Some(Slot::V(_)) => {}
                Some(Slot::Mark) => {
                    let _ = marks.pop();
                }
                _ => return bad("pop"),
            },
            b'N' => st.push(Slot::V(Obj::None)),
            0x88 => st.push(Slot::V(Obj::Bool(true))),
            0x89 => st.push(Slot::V(Obj::Bool(false))),
            b'K' => {
                let x = rd.le(1)? as i64;
                st.push(Slot::V(Obj::Int(x)))
            }
            b'M' => {
                let x = rd.le(2)? as i64;
                st.push(Slot::V(Obj::Int(x)))
            }
            b'J' => {
                let x = rd.le(4)? as u32 as i32 as i64;
                st.push(Slot::V(Obj::Int(x)))
            }
            0x8a | 0x8b => {
                let n = rd.checked_len(if op == 0x8a { 1 } else { 4 })?;
                let b = rd.n(n)?;
                st.push(Slot::V(long_to_obj(b)))
            }
            b'G' => {
                let b = rd.n(8)?;
                st.push(Slot::V(Obj::Float(f64::from_be_bytes(b.try_into().unwrap()))))
            }
            b'X' | 0x8c | 0x8d => {
                let n = rd.checked_len(match op { b'X' => 4, 0x8c => 1, _ => 8 })?;
                let b = rd.n(n)?;
                let s = String::from_utf8(b).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "utf8"))?;
                st.push(Slot::V(Obj::Str(s)))
            }
            b'B' | b'C' | 0x8e => {
                let n = rd.checked_len(match op { b'B' => 4, b'C' => 1, _ => 8 })?;
                let b = rd.n(n)?;
                st.push(Slot::V(Obj::Bytes(b)))
            }
            b'}' => {
                if st.len() == 1 && marks.is_empty() && ver.is_none() {
                    // (판, dict) 의 dict
                    let v = match st.first() {
                        Some(Slot::V(Obj::Str(s))) => s.clone(),
                        _ => return bad("version"),
                    };
                    if !ver_ok(&v) {
                        return Ok(None);
                    }
                    ver = Some(v);
                    st.push(Slot::Top);
                } else {
                    st.push(Slot::V(Obj::Dict(Rc::new(RefCell::new(Vec::new())))))
                }
            }
            b']' => st.push(Slot::V(Obj::List(Rc::new(RefCell::new(Vec::new()))))),
            b')' => st.push(Slot::V(Obj::Tuple(Vec::new()))),
            0x85 | 0x86 | 0x87 => {
                let n = (op - 0x84) as usize;
                if st.len() < n {
                    return bad("tuple");
                }
                let v = vals(st.split_off(st.len() - n))?;
                st.push(Slot::V(Obj::Tuple(v)))
            }
            b't' => {
                let v = vals(pop_mark(&mut st, &mut marks)?)?;
                st.push(Slot::V(Obj::Tuple(v)))
            }
            b'l' => {
                let v = vals(pop_mark(&mut st, &mut marks)?)?;
                st.push(Slot::V(Obj::List(Rc::new(RefCell::new(v)))))
            }
            b'd' => {
                let v = vals(pop_mark(&mut st, &mut marks)?)?;
                if v.len() % 2 != 0 {
                    return bad("dict odd items");
                }
                let mut d = Vec::new();
                let mut it = v.into_iter();
                while let (Some(k), Some(x)) = (it.next(), it.next()) {
                    d.push((k, x));
                }
                st.push(Slot::V(Obj::Dict(Rc::new(RefCell::new(d)))))
            }
            b'a' => {
                let x = pop_v(&mut st)?;
                match st.last() {
                    Some(Slot::V(Obj::List(l))) => l.borrow_mut().push(x),
                    _ => return bad("append"),
                }
            }
            b'e' => {
                let v = vals(pop_mark(&mut st, &mut marks)?)?;
                match st.last() {
                    Some(Slot::V(Obj::List(l))) => l.borrow_mut().extend(v),
                    _ => return bad("appends"),
                }
            }
            b's' | b'u' => {
                let v = if op == b's' {
                    let x = pop_v(&mut st)?;
                    let k = pop_v(&mut st)?;
                    vec![k, x]
                } else {
                    vals(pop_mark(&mut st, &mut marks)?)?
                };
                if v.len() % 2 != 0 {
                    return bad("setitems");
                }
                match st.last() {
                    Some(Slot::Top) => {
                        let mut it = v.into_iter();
                        while let (Some(k), Some(x)) = (it.next(), it.next()) {
                            let Obj::Str(ks) = &k else {
                                return bad("non-str top-level key");
                            };
                            if !seen_keys.insert(ks.clone()) {
                                return bad("duplicate top-level key");
                            }
                            let ks = ks.clone();
                            f(PV::Str(ks), snap(&x)?)?;
                        }
                    }
                    Some(Slot::V(Obj::Dict(rc))) => {
                        let rc = rc.clone();
                        let mut it = v.into_iter();
                        while let (Some(k), Some(x)) = (it.next(), it.next()) {
                            // 키가 대상 dict 자신이거나 대상을 품으면 key_eq 의 snap 이 같은
                            // RefCell 을 다시 빌리므로, 위치 탐색은 borrow_mut 밖에서 한다 (#876).
                            let mut pos = None;
                            for (i, (a, _)) in rc.borrow().iter().enumerate() {
                                if key_eq(a, &k)? {
                                    pos = Some(i);
                                    break;
                                }
                            }
                            let mut d = rc.borrow_mut();
                            match pos {
                                Some(i) => d[i].1 = x,
                                None => d.push((k, x)),
                            }
                        }
                    }
                    _ => return bad("setitem target"),
                }
            }
            0x94 => {
                put(&st, &mut memo, memo_len)?;
                memo_len += 1;
            }
            b'q' | b'r' => {
                let idx = if op == b'q' { rd.le(1)? } else { rd.le(4)? };
                put(&st, &mut memo, idx)?;
                if idx >= memo_len {
                    memo_len = idx + 1;
                }
            }
            b'h' | b'j' => {
                let idx = if op == b'h' { rd.le(1)? } else { rd.le(4)? };
                match memo.get(&idx) {
                    Some(x) => st.push(Slot::V(x.clone())),
                    None => return bad("memo get"),
                }
            }
            _ => return bad(&format!("unsupported op {op:#x}")),
        }
    }
    if rd.u8()?.is_some() {
        return bad("trailing bytes after STOP");
    }
    match (st.len(), st.last()) {
        (1, Some(Slot::V(Obj::Tuple(t)))) if t.len() == 2 => {}
        _ => return bad("final stack shape"),
    }
    if ver.is_none() {
        return bad("missing version dict");
    }
    Ok(ver)
    })();
    let mut roots: Vec<Obj> = memo.values().cloned().collect();
    for slot in st {
        if let Slot::V(x) = slot {
            roots.push(x);
        }
    }
    break_cycles(roots);
    result
}

fn long_to_obj(b: Vec<u8>) -> Obj {
    if b.is_empty() {
        return Obj::Int(0);
    }
    if b.len() <= 8 {
        let neg = b[b.len() - 1] & 0x80 != 0;
        let mut x: u64 = if neg { u64::MAX } else { 0 };
        for (i, c) in b.iter().enumerate() {
            x &= !(0xffu64 << (8 * i));
            x |= (*c as u64) << (8 * i);
        }
        return Obj::Int(x as i64);
    }
    Obj::BigInt(b)
}

/// 피클 쓰기(프로토콜 4 연산, 메모 없음).
pub struct Writer<W: Write> {
    w: W,
    batch: usize,
}

pub fn enc(out: &mut Vec<u8>, v: &PV) {
    match v {
        PV::None => out.push(b'N'),
        PV::Bool(true) => out.push(0x88),
        PV::Bool(false) => out.push(0x89),
        PV::Int(x) => {
            let x = *x;
            if (0..256).contains(&x) {
                out.push(b'K');
                out.push(x as u8);
            } else if (0..65536).contains(&x) {
                out.push(b'M');
                out.extend_from_slice(&(x as u16).to_le_bytes());
            } else if x >= i32::MIN as i64 && x <= i32::MAX as i64 {
                out.push(b'J');
                out.extend_from_slice(&(x as i32).to_le_bytes());
            } else {
                let mut b = x.to_le_bytes().to_vec();
                // 최소 길이 2의 보수
                while b.len() > 1 {
                    let l = b[b.len() - 1];
                    let p = b[b.len() - 2];
                    if (l == 0 && p & 0x80 == 0) || (l == 0xff && p & 0x80 != 0) {
                        b.pop();
                    } else {
                        break;
                    }
                }
                out.push(0x8a);
                out.push(b.len() as u8);
                out.extend_from_slice(&b);
            }
        }
        PV::BigInt(b) => {
            if b.len() < 256 {
                out.push(0x8a);
                out.push(b.len() as u8);
            } else {
                out.push(0x8b);
                out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            }
            out.extend_from_slice(b);
        }
        PV::Float(f) => {
            out.push(b'G');
            out.extend_from_slice(&f.to_be_bytes());
        }
        PV::Str(s) => {
            let b = s.as_bytes();
            if b.len() < 256 {
                out.push(0x8c);
                out.push(b.len() as u8);
            } else {
                out.push(b'X');
                out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            }
            out.extend_from_slice(b);
        }
        PV::Bytes(b) => {
            out.push(b'B');
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(b);
        }
        PV::List(l) => {
            out.push(b']');
            for ch in l.chunks(1000) {
                out.push(b'(');
                for x in ch {
                    enc(out, x);
                }
                out.push(b'e');
            }
        }
        PV::Tuple(t) => match t.len() {
            0 => out.push(b')'),
            1..=3 => {
                for x in t {
                    enc(out, x);
                }
                out.push(0x84 + t.len() as u8);
            }
            _ => {
                out.push(b'(');
                for x in t {
                    enc(out, x);
                }
                out.push(b't');
            }
        },
        PV::Dict(d) => {
            out.push(b'}');
            for ch in d.chunks(1000) {
                out.push(b'(');
                for (k, x) in ch {
                    enc(out, k);
                    enc(out, x);
                }
                out.push(b'u');
            }
        }
    }
}

impl Writer<BufWriter<File>> {
    /// `(ver, {` 를 연다.
    pub fn create(path: &str, ver: &str) -> io::Result<Self> {
        let mut w = BufWriter::with_capacity(1 << 20, std::fs::OpenOptions::new().create_new(true).write(true).open(path)?);
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str(ver.to_string()));
        b.push(b'}');
        w.write_all(&b)?;
        Ok(Writer { w, batch: 0 })
    }
}

impl<W: Write> Writer<W> {
    pub fn entry(&mut self, k: &PV, v: &PV) -> io::Result<()> {
        let mut b = Vec::new();
        if self.batch == 0 {
            b.push(b'(');
        }
        enc(&mut b, k);
        enc(&mut b, v);
        self.batch += 1;
        if self.batch == 1000 {
            b.push(b'u');
            self.batch = 0;
        }
        self.w.write_all(&b)
    }
    pub fn finish(mut self) -> io::Result<()> {
        if self.batch > 0 {
            self.w.write_all(b"u")?;
        }
        self.w.write_all(&[0x86, b'.'])?;
        self.w.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tmp_pickle(tag: &str, bytes: &[u8]) -> String {
        let p = std::env::temp_dir().join(format!("klaw_pickle_{tag}_{}.pkl", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().into_owned()
    }
    fn collect(path: &str) -> io::Result<Vec<(PV, PV)>> {
        let refs = scan(path)?;
        let mut out = Vec::new();
        let _ = stream_entries(path, &refs, &|_| true, &mut |k, v| {
            out.push((k, v));
            Ok(())
        })?;
        Ok(out)
    }
    #[test]
    fn scan_rejects_trailing_and_huge_length() {
        // (ver, {}) + STOP + 쓰레기
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}');
        b.extend_from_slice(&[0x86, b'.', b'X']);
        let p = tmp_pickle("trail", &b);
        assert!(scan(&p).is_err());
        // 거대 길이 문자열: 선할당 없이 eof/상한 오류
        let mut b = vec![0x80, 4, 0x8d];
        b.extend_from_slice(&u64::MAX.to_le_bytes());
        b.push(b'.');
        let p = tmp_pickle("huge", &b);
        assert!(scan(&p).is_err());
        let refs = HashSet::new();
        assert!(stream_entries(&p, &refs, &|_| true, &mut |_, _| Ok(())).is_err());
    }
    #[test]
    fn stream_rejects_duplicate_keys_and_bad_stack() {
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}');
        b.push(b'(');
        enc(&mut b, &PV::Str("k".into()));
        enc(&mut b, &PV::Int(1));
        enc(&mut b, &PV::Str("k".into()));
        enc(&mut b, &PV::Int(2));
        b.extend_from_slice(b"u\x86.");
        let p = tmp_pickle("dup", &b);
        let refs = scan(&p).unwrap();
        assert!(stream_entries(&p, &refs, &|_| true, &mut |_, _| Ok(())).is_err());
        // 최종 스택이 (ver, dict) 튜플이 아님
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'.');
        let p = tmp_pickle("stack", &b);
        let refs = scan(&p).unwrap();
        assert!(stream_entries(&p, &refs, &|_| true, &mut |_, _| Ok(())).is_err());
    }
    #[test]
    fn memo_aliases_see_later_appends_and_setitems() {
        // 파이썬 피클러처럼 빈 리스트·dict 를 메모에 넣은 뒤 APPENDS·SETITEM 으로 채우고,
        // 나중에 BINGET 으로 꺼내 Top["k"] 에 넣는 스트림 (#865).
        let mut outer = vec![0x80, 4];
        enc(&mut outer, &PV::Str("v".into()));
        outer.push(b'}'); // Top
        outer.push(b']');
        outer.push(b'q');
        outer.push(0);
        outer.push(b'(');
        enc(&mut outer, &PV::Str("x".into()));
        enc(&mut outer, &PV::Str("y".into()));
        outer.push(b'e');
        outer.push(b'0'); // POP 리스트 (메모 0 에 남음)
        outer.push(b'}'); // inner dict (stack [ver, Top, dict])
        outer.push(b'q');
        outer.push(1);
        outer.push(b'(');
        enc(&mut outer, &PV::Str("l".into()));
        outer.push(b'h');
        outer.push(0);
        outer.push(b'u');
        outer.push(b'0'); // POP 원본 dict (메모 1 에 남음)
        enc(&mut outer, &PV::Str("k".into()));
        outer.push(b'h');
        outer.push(1); // BINGET 1: 채워진 dict
        outer.push(b's'); // SETITEM Top["k"] = dict
        outer.extend_from_slice(&[0x86, b'.']);
        let op = tmp_pickle("alias_outer", &outer);
        let got = collect(&op).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, PV::Str("k".into()));
        let expected_dict = PV::Dict(vec![(
            PV::Str("l".into()),
            PV::List(vec![PV::Str("x".into()), PV::Str("y".into())]),
        )]);
        assert_eq!(got[0].1, expected_dict, "메모 복사본이 아니라 나중에 채운 내용이 보여야 한다");
    }

    #[test]
    fn memo_aliases_share_filled_list_and_nested_dict_in_list() {
        // Top["v"] = list(7, 8, dict{"a":1,"b":"c"}) — list 와 dict 모두 빈 채로 메모된 뒤 채워진다
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}'); // Top
        // inner dict (stack [ver, Top, dict])
        b.push(b'}');
        b.push(b'q');
        b.push(0);
        b.push(b'(');
        enc(&mut b, &PV::Str("a".into()));
        enc(&mut b, &PV::Int(1));
        enc(&mut b, &PV::Str("b".into()));
        enc(&mut b, &PV::Str("c".into()));
        b.push(b'u'); // SETITEMS dict
        b.push(b'0'); // POP dict
        // list memo 1
        b.push(b']');
        b.push(b'q');
        b.push(1);
        b.push(b'(');
        enc(&mut b, &PV::Int(7));
        enc(&mut b, &PV::Int(8));
        b.push(b'e');
        b.push(b'h');
        b.push(0); // BINGET 0 dict (filled)
        b.push(b'a'); // APPEND to list
        b.push(b'0'); // POP list (메모 1 에 남음)
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'h');
        b.push(1); // BINGET 1 list (filled)
        b.push(b's'); // Top["v"] = list
        b.extend_from_slice(&[0x86, b'.']);
        let p = tmp_pickle("alias_nested", &b);
        let got = collect(&p).unwrap();
        assert_eq!(got.len(), 1);
        let expected_dict = PV::Dict(vec![
            (PV::Str("a".into()), PV::Int(1)),
            (PV::Str("b".into()), PV::Str("c".into())),
        ]);
        assert_eq!(
            got[0].1,
            PV::List(vec![PV::Int(7), PV::Int(8), expected_dict]),
            "리스트와 중첩 dict 의 늦은 채움이 모두 보존되어야 한다"
        );
    }

    #[test]
    fn self_referential_list_terminates() {
        // a = []; a.append(a) — 고리는 빈 컨테이너로 끊되, 바깥 리스트가 비지는 않는다
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b']');
        b.push(b'q');
        b.push(0);
        b.push(b'h');
        b.push(0);
        b.push(b'a'); // list.append(self)
        b.push(b'0'); // POP list (memo 0 에 남음)
        b.push(b'}'); // Top
        enc(&mut b, &PV::Str("cyc".into()));
        b.push(b'h');
        b.push(0);
        b.push(b's');
        b.extend_from_slice(&[0x86, b'.']);
        let p = tmp_pickle("selfref", &b);
        let got = collect(&p).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, PV::List(vec![PV::List(vec![])]));
    }

    #[test]
    fn self_referential_dict_key_does_not_panic() {
        // inner dict 를 자기 자신을 키로 두 번 넣는다. 기존 항목이 있어야 키 비교 경로를 탄다 (#876).
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}'); // Top
        b.push(b'}'); // inner dict
        b.push(b'q');
        b.push(0);
        b.push(b'(');
        enc(&mut b, &PV::Str("a".into()));
        enc(&mut b, &PV::Int(1));
        b.push(b'u'); // inner["a"] = 1
        b.push(b'h');
        b.push(0);
        enc(&mut b, &PV::Int(2));
        b.push(b's'); // inner[inner] = 2
        b.push(b'(');
        b.push(b'h');
        b.push(0);
        enc(&mut b, &PV::Int(3));
        b.push(b'u'); // inner[inner] = 3 (기존 자기 키와 비교)
        b.push(b'0'); // POP inner
        enc(&mut b, &PV::Str("k".into()));
        b.push(b'h');
        b.push(0);
        b.push(b's'); // Top["k"] = inner
        b.extend_from_slice(&[0x86, b'.']);
        let p = tmp_pickle("selfkey", &b);
        let got = collect(&p).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].1,
            PV::Dict(vec![
                (PV::Str("a".into()), PV::Int(1)),
                (PV::Dict(vec![]), PV::Int(3)),
            ])
        );
    }

    #[test]
    fn cyclic_key_does_not_equal_empty_nested_list_key() {
        // a = []; a.append(a) 인 키와 [[]] 키는 snap 모양이 같아도 별개 키다 (#876)
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}'); // Top
        b.push(b'}'); // inner dict
        b.push(b'q');
        b.push(1); // memo 1 = inner
        b.push(b']'); // cyclic list
        b.push(b'q');
        b.push(0);
        b.push(b'h');
        b.push(0);
        b.push(b'a');
        enc(&mut b, &PV::Int(1));
        b.push(b's'); // inner[cyclic] = 1
        b.push(b']');
        b.push(b']');
        b.push(b'a'); // [[]]
        enc(&mut b, &PV::Int(2));
        b.push(b's'); // inner[[[]]] = 2
        b.push(b'0'); // POP inner (메모 1 에 남음)
        enc(&mut b, &PV::Str("k".into()));
        b.push(b'h');
        b.push(1);
        b.push(b's'); // Top["k"] = inner
        b.extend_from_slice(&[0x86, b'.']);
        let p = tmp_pickle("cyckey", &b);
        let got = collect(&p).unwrap();
        assert_eq!(got.len(), 1);
        match &got[0].1 {
            PV::Dict(items) => assert_eq!(items.len(), 2, "고리 키와 [[]] 키가 합쳐지면 안 됨: {items:?}"),
            other => panic!("dict 여야 함: {other:?}"),
        }
    }

    #[test]
    fn break_cycles_releases_self_referential_containers() {
        let rc = Rc::new(RefCell::new(Vec::new()));
        let weak = Rc::downgrade(&rc);
        rc.borrow_mut().push(Obj::List(rc.clone()));
        break_cycles(vec![Obj::List(rc)]);
        assert!(weak.upgrade().is_none(), "고리를 끊으면 Rc 가 해제되어야 함");
    }


    #[test]
    fn deep_tuple_key_and_memoize_error_instead_of_overflow() {
        // 내부 dict 키 비교(key_eq -> contains_cycle) 경로의 깊은 튜플
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}'); // Top
        b.push(b'}'); // inner
        enc(&mut b, &PV::Int(0));
        enc(&mut b, &PV::Int(1));
        b.push(b's'); // inner[0] = 1
        enc(&mut b, &PV::Int(1));
        for _ in 0..100_000 {
            b.push(0x85); // TUPLE1
        }
        enc(&mut b, &PV::Int(2));
        b.push(b's'); // inner[deep] = 2: 기존 키와 비교한다
        b.push(b'0');
        enc(&mut b, &PV::Str("k".into()));
        enc(&mut b, &PV::Int(1));
        b.push(b's');
        b.extend_from_slice(&[0x86, b'.']);
        let p = tmp_pickle("deepkey", &b);
        assert!(collect(&p).is_err(), "깊은 튜플 키 비교는 스택 넘침이 아니라 오류여야 함");

        // 메모이즈(Clone) 경로의 깊은 튜플: BINGET 으로 다시 불러 Top 값으로 쓴다
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}'); // Top
        enc(&mut b, &PV::Int(1));
        for _ in 0..100_000 {
            b.push(0x85);
        }
        b.extend_from_slice(&[b'q', 0, b'0']); // memo 0 = deep, POP
        enc(&mut b, &PV::Str("k".into()));
        b.extend_from_slice(&[b'h', 0, b's', 0x86, b'.']);
        let p = tmp_pickle("deepmemo", &b);
        assert!(collect(&p).is_err(), "깊은 튜플 메모 복제는 스택 넘침이 아니라 오류여야 함");

        // Bytes 키와 이종 원시 키는 종류를 엄격히 구분한다
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}');
        b.push(b'}'); // inner
        for (k, v) in [
            (PV::Bytes(b"abc".to_vec()), 1),
            (PV::Bytes(b"abc".to_vec()), 2),
            (PV::Str("abc".into()), 3),
            (PV::Int(1), 4),
            (PV::Bool(true), 5),
        ] {
            enc(&mut b, &k);
            enc(&mut b, &PV::Int(v));
            b.push(b's');
        }
        b.push(b'q');
        b.push(0); // memo 0 = inner
        b.push(b'0');
        enc(&mut b, &PV::Str("k".into()));
        b.extend_from_slice(&[b'h', 0, b's', 0x86, b'.']);
        let p = tmp_pickle("byteskey", &b);
        let got = collect(&p).unwrap();
        match &got[0].1 {
            PV::Dict(items) => {
                assert_eq!(items.len(), 4, "같은 Bytes 키만 합쳐져야 함: {items:?}");
                assert!(items.contains(&(PV::Bytes(b"abc".to_vec()), PV::Int(2))));
            }
            other => panic!("dict 여야 함: {other:?}"),
        }
    }

    #[test]
    fn snapshot_depth_and_dag_limits_error_instead_of_overflow() {
        // 깊은 튜플 중첩: 상한에서 오류로 끊긴다
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}');
        enc(&mut b, &PV::Str("k".into()));
        enc(&mut b, &PV::Int(1));
        for _ in 0..600 {
            b.push(0x85); // TUPLE1
        }
        b.extend_from_slice(&[b's', 0x86, b'.']);
        let p = tmp_pickle("deep", &b);
        assert!(collect(&p).is_err(), "깊은 중첩은 스택 넘침이 아니라 오류여야 함");

        // 공유 DAG: a_{i+1} = [a_i, a_i] 를 메모로 쌓으면 전개 노드가 지수로 는다
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}');
        b.push(b']');
        b.push(b'q');
        b.push(0);
        enc(&mut b, &PV::Int(1));
        b.push(b'a'); // a0 = [1]
        b.push(b'0');
        for i in 1..22u8 {
            b.push(b']');
            b.push(b'q');
            b.push(i);
            b.push(b'(');
            b.push(b'h');
            b.push(i - 1);
            b.push(b'h');
            b.push(i - 1);
            b.push(b'e'); // a_i = [a_{i-1}, a_{i-1}]
            b.push(b'0');
        }
        enc(&mut b, &PV::Str("k".into()));
        b.push(b'h');
        b.push(21);
        b.push(b's');
        b.extend_from_slice(&[0x86, b'.']);
        let p = tmp_pickle("dag", &b);
        assert!(collect(&p).is_err(), "공유 DAG 전개는 노드 상한에서 오류여야 함");

        // 큰 잎을 공유하는 DAG: 노드 상한 전에 바이트 예산에서 오류여야 한다
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}');
        b.push(b']');
        b.push(b'q');
        b.push(0);
        enc(&mut b, &PV::Str("x".repeat(1 << 20)));
        b.push(b'a'); // a0 = [1MiB 문자열]
        b.push(b'0');
        for i in 1..12u8 {
            b.push(b']');
            b.push(b'q');
            b.push(i);
            b.push(b'(');
            b.push(b'h');
            b.push(i - 1);
            b.push(b'h');
            b.push(i - 1);
            b.push(b'e');
            b.push(b'0');
        }
        enc(&mut b, &PV::Str("k".into()));
        b.push(b'h');
        b.push(11);
        b.push(b's');
        b.extend_from_slice(&[0x86, b'.']);
        let p = tmp_pickle("dagbytes", &b);
        assert!(collect(&p).is_err(), "큰 잎 공유 DAG 는 바이트 예산에서 오류여야 함");

        // 아주 깊은 중첩: 스냅샷 오류 뒤 Obj 해제도 스택 넘침 없이 끝나야 한다
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Str("v".into()));
        b.push(b'}');
        enc(&mut b, &PV::Str("k".into()));
        enc(&mut b, &PV::Int(1));
        for _ in 0..100_000 {
            b.push(0x85); // TUPLE1
        }
        b.extend_from_slice(&[b's', 0x86, b'.']);
        let p = tmp_pickle("verydeep", &b);
        assert!(collect(&p).is_err(), "아주 깊은 중첩은 오류로 끝나야 함");

        // 깊은 PV 나무의 drop 도 반복으로 풀린다
        let mut pv = PV::Int(1);
        for _ in 0..100_000 {
            pv = PV::Tuple(vec![pv]);
        }
        drop(pv);
    }
}

//! 법령별 레코드 캐시 파일(`sem/_rec/<법령>.pkl`, #180·#186)을 파이썬 pickle 로 쓰고, 색인(`sem/_rec_index.pkl`)을 읽고 쓴다.
//!
//! 파이썬 `ksemcheck._worker_disk` 가 쓰는 것과 같은 값을 쓴다:
//! `(ver_key, sha, csig, st, recs)`
//! - ver_key = `(VERSION, REC_VERSION, np_avail)` (부르는 쪽이 JSON 배열로 준다)
//! - csig = `_ctx_sig(law_ctx(l, chains))` = `(fam, level, tuple(sorted(skip_arts)), tuple(chain or ()))`
//! - st 의 `_COUNTER_STATS` 칸은 `collections.Counter`(열쇠가 목록이면 튜플), recs 는 다섯 목록의 튜플이고
//!   규범(norms)의 `conds` 원소는 튜플이다(`_st_from_rec`, `_recs_from_rec` 와 같음).
//!
//! 색인은 `(ver_key, {lid: (sha, csig)})`. 읽을 때는 작은 pickle 부분집합(파이썬 pickle 이 이 꼴에 쓰는 op)만 받는다.
//! 레코드 파일은 한 법령씩 쓰고, 어느 프로세스도 모든 법령의 레코드를 쥐지 않는다.

use crate::rec::{law_ctx, Records};
use crate::util::R;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COUNTER_STATS: &[&str] = &["unit", "level", "mod", "rule", "fail", "tail", "at", "tags", "expired"];

/// `_rec_path(rec_dir, lid)`: 이름으로 쓰기 어려운 법령ID 는 sha256 을 쓴다
pub fn rec_path(dir: &Path, lid: &str) -> PathBuf {
    let ok = !lid.is_empty()
        && lid.chars().count() <= 120
        && lid.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
        && !lid.starts_with('.');
    let name = if ok {
        lid.to_string()
    } else {
        let d = Sha256::digest(lid.as_bytes());
        let mut s = String::from("h");
        for b in d {
            s.push_str(&format!("{b:02x}"));
        }
        s
    };
    dir.join(format!("{name}.pkl"))
}

/// pickle 값(쓰기·읽기 공용). Counter 는 `collections.Counter(dict)`.
#[derive(Clone, Debug, PartialEq)]
pub enum P {
    None,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
    List(Vec<P>),
    Tuple(Vec<P>),
    Dict(Vec<(P, P)>),
    Counter(Vec<(P, P)>),
}

impl P {
    pub fn from_json(v: &Value) -> P {
        match v {
            Value::Null => P::None,
            Value::Bool(b) => P::Bool(*b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    P::Int(i)
                } else if let Some(u) = n.as_u64() {
                    P::UInt(u)
                } else {
                    P::Float(n.as_f64().unwrap())
                }
            }
            Value::String(s) => P::Str(s.clone()),
            Value::Array(a) => P::List(a.iter().map(P::from_json).collect()),
            Value::Object(m) => P::Dict(m.iter().map(|(k, v)| (P::Str(k.clone()), P::from_json(v))).collect()),
        }
    }

    /// JSON 배열은 튜플로 (한 단계만)
    pub fn tuple_of(v: &Value) -> P {
        match v {
            Value::Array(a) => P::Tuple(a.iter().map(P::from_json).collect()),
            x => P::from_json(x),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            P::None => Value::Null,
            P::Bool(b) => Value::Bool(*b),
            P::Int(i) => Value::Number((*i).into()),
            P::UInt(u) => Value::Number((*u).into()),
            P::Float(f) => serde_json::Number::from_f64(*f).map(Value::Number).unwrap_or(Value::Null),
            P::Str(s) => Value::String(s.clone()),
            P::List(items) | P::Tuple(items) => Value::Array(items.iter().map(P::to_json).collect()),
            P::Dict(items) => {
                let mut m = serde_json::Map::with_capacity(items.len());
                for (k, v) in items {
                    let ks = match k {
                        P::Str(s) => s.clone(),
                        other => other.to_json().to_string(),
                    };
                    m.insert(ks, v.to_json());
                }
                Value::Object(m)
            }
            P::Counter(items) => Value::Array(
                items.iter().map(|(k, v)| Value::Array(vec![k.to_json(), v.to_json()])).collect(),
            ),
        }
    }
}

/// `st_pickle` 의 역변환: `collections.Counter` 를 `[[k, v], ...]` 배열로 복원한다.
pub fn st_from_pickle(p: &P) -> R<Value> {
    let P::Dict(items) = p else {
        return Err("recpkl: st is not a dict".into());
    };
    let mut m = serde_json::Map::with_capacity(items.len());
    for (k, v) in items {
        let P::Str(ks) = k else {
            return Err("recpkl: st key is not a str".into());
        };
        let jv = if COUNTER_STATS.contains(&ks.as_str()) {
            match v {
                P::Counter(entries) | P::Dict(entries) => Value::Array(
                    entries.iter().map(|(ek, ev)| Value::Array(vec![ek.to_json(), ev.to_json()])).collect(),
                ),
                other => other.to_json(),
            }
        } else {
            v.to_json()
        };
        m.insert(ks.clone(), jv);
    }
    Ok(Value::Object(m))
}

/// `recs_pickle` 의 역변환: 5-원소 튜플을 `Records` 로 복원한다.
pub fn recs_from_pickle(p: &P) -> R<Records> {
    let P::Tuple(items) = p else {
        return Err("recpkl: recs is not a tuple".into());
    };
    if items.len() != 5 {
        return Err(format!("recpkl: recs len {} != 5", items.len()));
    }
    let to_vec = |p: &P| -> R<Vec<Value>> {
        match p {
            P::List(xs) | P::Tuple(xs) => Ok(xs.iter().map(P::to_json).collect()),
            _ => Err("recpkl: recs slot is not a list".into()),
        }
    };
    Ok(Records {
        norms: to_vec(&items[0])?,
        qtys: to_vec(&items[1])?,
        defs: to_vec(&items[2])?,
        typing: to_vec(&items[3])?,
        dls: to_vec(&items[4])?,
        qty_dropped: 0,
        local_reserve: indexmap::IndexMap::new(),
    })
}

/// `_st_from_rec(st)`
pub fn st_pickle(st: &Value) -> R<P> {
    let m = st.as_object().ok_or("st is not an object")?;
    let mut out = Vec::with_capacity(m.len());
    for (k, v) in m {
        let pv = if COUNTER_STATS.contains(&k.as_str()) {
            let arr = v.as_array().ok_or_else(|| format!("st[{k}] is not a list"))?;
            let mut items = Vec::with_capacity(arr.len());
            for x in arr {
                let pair = x.as_array().filter(|p| p.len() == 2).ok_or_else(|| format!("st[{k}] item is not a pair"))?;
                items.push((P::tuple_of(&pair[0]), P::from_json(&pair[1])));
            }
            P::Counter(items)
        } else {
            P::from_json(v)
        };
        out.push((P::Str(k.clone()), pv));
    }
    Ok(P::Dict(out))
}

/// `_recs_from_rec(recs)`: 바깥은 튜플, 규범의 conds 원소는 튜플
pub fn recs_pickle(r: &Records) -> P {
    let norms = r
        .norms
        .iter()
        .map(|n| match n {
            Value::Object(m) if m.contains_key("conds") => P::Dict(
                m.iter()
                    .map(|(k, v)| {
                        let pv = if k == "conds" {
                            match v {
                                Value::Array(a) => P::List(a.iter().map(P::tuple_of).collect()),
                                x => P::from_json(x),
                            }
                        } else {
                            P::from_json(v)
                        };
                        (P::Str(k.clone()), pv)
                    })
                    .collect(),
            ),
            x => P::from_json(x),
        })
        .collect();
    let list = |v: &[Value]| P::List(v.iter().map(P::from_json).collect());
    P::Tuple(vec![P::List(norms), list(&r.qtys), list(&r.defs), list(&r.typing), list(&r.dls)])
}

/// `_ctx_sig(law_ctx(l, chains, ord_deleg))`
pub fn ctx_sig(
    law: &Value,
    chains: Option<&serde_json::Map<String, Value>>,
    ord_deleg: Option<&std::sync::Arc<crate::rec::OrdDeleg>>,
) -> R<P> {
    let c = law_ctx(law, chains, ord_deleg)?;
    let mut skip: Vec<i64> = c.skip_arts.iter().copied().collect();
    skip.sort();
    let chain = match &c.chain {
        Some(Value::Array(a)) => P::Tuple(a.iter().map(P::from_json).collect()),
        _ => P::Tuple(vec![]),
    };
    let expired = P::Tuple(
        c.expired
            .into_iter()
            .map(|(a, p, it, d, b)| {
                P::Tuple(vec![
                    P::Int(a),
                    P::Int(p),
                    P::Int(it),
                    P::Tuple(vec![P::Int(d[0]), P::Int(d[1]), P::Int(d[2])]),
                    P::Bool(b),
                ])
            })
            .collect(),
    );
    let mut items = vec![
        P::Str(c.fam),
        P::Int(c.level),
        P::Tuple(skip.into_iter().map(P::Int).collect()),
        chain,
        expired,
    ];
    if !c.doc.is_empty() {
        items.push(P::Str(c.doc));
        items.push(match c.case_atom {
            Some(a) => P::Str(a),
            None => P::None,
        });
        items.push(P::Tuple(c.fams.unwrap_or_default().into_iter().map(P::Str).collect()));
    }
    if let Some(od) = c.ord_deleg {
        items.push(P::Str(od.sig.clone()));
    }
    Ok(P::Tuple(items))
}

// ---------------------------------------------------------------- 쓰기 (protocol 4, memo 없음)

fn enc(b: &mut Vec<u8>, v: &P) {
    match v {
        P::None => b.push(b'N'),
        P::Bool(true) => b.push(0x88),
        P::Bool(false) => b.push(0x89),
        P::Int(i) => enc_int(b, *i as i128),
        P::UInt(u) => enc_int(b, *u as i128),
        P::Float(f) => {
            b.push(b'G');
            b.extend_from_slice(&f.to_be_bytes());
        }
        P::Str(s) => enc_str(b, s),
        P::List(items) => {
            b.push(b']');
            for ch in items.chunks(1000) {
                if ch.len() == 1 {
                    enc(b, &ch[0]);
                    b.push(b'a');
                } else {
                    b.push(b'(');
                    for x in ch {
                        enc(b, x);
                    }
                    b.push(b'e');
                }
            }
        }
        P::Tuple(items) => match items.len() {
            0 => b.push(b')'),
            1..=3 => {
                for x in items {
                    enc(b, x);
                }
                b.push([0x85, 0x86, 0x87][items.len() - 1]);
            }
            _ => {
                b.push(b'(');
                for x in items {
                    enc(b, x);
                }
                b.push(b't');
            }
        },
        P::Dict(items) => enc_dict(b, items),
        P::Counter(items) => {
            enc_str(b, "collections");
            enc_str(b, "Counter");
            b.push(0x93); // STACK_GLOBAL
            enc_dict(b, items);
            b.push(0x85); // TUPLE1
            b.push(b'R'); // REDUCE
        }
    }
}

fn enc_dict(b: &mut Vec<u8>, items: &[(P, P)]) {
    b.push(b'}');
    for ch in items.chunks(1000) {
        if ch.len() == 1 {
            enc(b, &ch[0].0);
            enc(b, &ch[0].1);
            b.push(b's');
        } else {
            b.push(b'(');
            for (k, v) in ch {
                enc(b, k);
                enc(b, v);
            }
            b.push(b'u');
        }
    }
}

fn enc_str(b: &mut Vec<u8>, s: &str) {
    let n = s.len();
    if n < 256 {
        b.push(0x8c);
        b.push(n as u8);
    } else if n <= u32::MAX as usize {
        b.push(b'X');
        b.extend_from_slice(&(n as u32).to_le_bytes());
    } else {
        b.push(0x8d);
        b.extend_from_slice(&(n as u64).to_le_bytes());
    }
    b.extend_from_slice(s.as_bytes());
}

fn enc_int(b: &mut Vec<u8>, i: i128) {
    if (0..256).contains(&i) {
        b.push(b'K');
        b.push(i as u8);
    } else if (0..65536).contains(&i) {
        b.push(b'M');
        b.extend_from_slice(&(i as u16).to_le_bytes());
    } else if i >= i32::MIN as i128 && i <= i32::MAX as i128 {
        b.push(b'J');
        b.extend_from_slice(&(i as i32).to_le_bytes());
    } else {
        // LONG1: 2 의 보수 little-endian, 가장 짧게
        let bytes = i.to_le_bytes();
        let mut n = 16;
        while n > 1 {
            let top = bytes[n - 1];
            let next_sign = bytes[n - 2] & 0x80;
            if (top == 0 && next_sign == 0) || (top == 0xff && next_sign != 0) {
                n -= 1;
            } else {
                break;
            }
        }
        b.push(0x8a);
        b.push(n as u8);
        b.extend_from_slice(&bytes[..n]);
    }
}

pub fn dumps(v: &P) -> Vec<u8> {
    let mut b = vec![0x80, 4];
    enc(&mut b, v);
    b.push(b'.');
    b
}

/// 임시 파일에 쓰고 이름을 바꾼다 (`f"{path}.{pid}.tmp"` → path)
pub fn write_atomic(path: &Path, bytes: &[u8]) -> R<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    {
        let mut f = std::fs::File::create(&tmp).map_err(|e| format!("OSError: {e}"))?;
        f.write_all(bytes).map_err(|e| format!("OSError: {e}"))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("OSError: {e}"))
}

/// 법령 하나의 레코드 캐시 파일을 쓴다 (`_worker_disk`)
pub fn write_rec(dir: &Path, ver: &P, law: &Value, csig: P, st: &Value, recs: &Records) -> R<()> {
    let lid = crate::text::py_str(law.get("id").unwrap_or(&Value::Null));
    let sha = P::from_json(law.get("sha256").unwrap_or(&Value::Null));
    let v = P::Tuple(vec![ver.clone(), sha, csig, st_pickle(st)?, recs_pickle(recs)]);
    write_atomic(&rec_path(dir, &lid), &dumps(&v))
}

/// 법령 하나의 레코드 캐시 파일(`sem/_rec/<법령>.pkl`)을 읽어 `(st, recs)` 를 복원한다 (#383).
/// 파일이 없거나 손상되었거나 `(ver, sha, csig)` 가 맞지 않으면 `Ok(None)` 을 돌려주어 재계산으로 폴백한다.
pub fn read_rec(dir: &Path, ver: &P, law: &Value, csig: &P) -> R<Option<(Value, Records)>> {
    let lid = crate::text::py_str(law.get("id").unwrap_or(&Value::Null));
    let path = rec_path(dir, &lid);
    let Ok(data) = std::fs::read(&path) else {
        return Ok(None);
    };
    let Ok(P::Tuple(t)) = loads(&data) else {
        return Ok(None);
    };
    if t.len() != 5 {
        return Ok(None);
    }
    let sha = P::from_json(law.get("sha256").unwrap_or(&Value::Null));
    if &t[0] != ver || t[1] != sha || &t[2] != csig {
        return Ok(None);
    }
    let Ok(st) = st_from_pickle(&t[3]) else {
        return Ok(None);
    };
    let Ok(recs) = recs_from_pickle(&t[4]) else {
        return Ok(None);
    };
    Ok(Some((st, recs)))
}

// ---------------------------------------------------------------- 색인 읽기

/// 파이썬 pickle 의 부분집합을 읽는다(색인처럼 None·bool·int·float·str·tuple·list·dict 만 든 것).
/// 모르는 op 를 만나면 오류(부르는 쪽은 빈 색인으로 본다: 파이썬도 읽지 못하면 빈 색인).
pub fn loads(data: &[u8]) -> R<P> {
    enum S {
        V(P),
        Mark,
    }
    let mut st: Vec<S> = vec![];
    let mut memo: HashMap<u32, P> = HashMap::new();
    let mut i = 0usize;
    let take = |i: &mut usize, n: usize| -> R<&[u8]> {
        if *i + n > data.len() {
            return Err("pickle: truncated".into());
        }
        let s = &data[*i..*i + n];
        *i += n;
        Ok(s)
    };
    fn pop_mark(st: &mut Vec<S>) -> R<Vec<P>> {
        let mut out = vec![];
        loop {
            match st.pop() {
                Some(S::V(v)) => out.push(v),
                Some(S::Mark) => break,
                None => return Err("pickle: no mark".into()),
            }
        }
        out.reverse();
        Ok(out)
    }
    fn pop_v(st: &mut Vec<S>) -> R<P> {
        match st.pop() {
            Some(S::V(v)) => Ok(v),
            _ => Err("pickle: value expected".into()),
        }
    }
    loop {
        let op = take(&mut i, 1)?[0];
        match op {
            0x80 => {
                take(&mut i, 1)?;
            }
            0x95 => {
                take(&mut i, 8)?;
            } // FRAME
            b'.' => return pop_v(&mut st),
            b'N' => st.push(S::V(P::None)),
            0x88 => st.push(S::V(P::Bool(true))),
            0x89 => st.push(S::V(P::Bool(false))),
            b'K' => {
                let v = take(&mut i, 1)?[0];
                st.push(S::V(P::Int(v as i64)))
            }
            b'M' => {
                let v = take(&mut i, 2)?;
                st.push(S::V(P::Int(u16::from_le_bytes([v[0], v[1]]) as i64)))
            }
            b'J' => {
                let v = take(&mut i, 4)?;
                st.push(S::V(P::Int(i32::from_le_bytes([v[0], v[1], v[2], v[3]]) as i64)))
            }
            0x8a => {
                let n = take(&mut i, 1)?[0] as usize;
                let v = take(&mut i, n)?;
                if n > 8 {
                    return Err("pickle: long too big".into());
                }
                let mut x: i64 = 0;
                for (k, byte) in v.iter().enumerate() {
                    x |= (*byte as i64) << (8 * k);
                }
                if n > 0 && n < 8 && v[n - 1] & 0x80 != 0 {
                    x -= 1i64 << (8 * n);
                }
                st.push(S::V(P::Int(x)))
            }
            b'G' => {
                let v = take(&mut i, 8)?;
                st.push(S::V(P::Float(f64::from_be_bytes(v.try_into().unwrap()))))
            }
            0x8c | b'X' | 0x8d => {
                let n = match op {
                    0x8c => take(&mut i, 1)?[0] as usize,
                    b'X' => u32::from_le_bytes(take(&mut i, 4)?.try_into().unwrap()) as usize,
                    _ => u64::from_le_bytes(take(&mut i, 8)?.try_into().unwrap()) as usize,
                };
                let s = std::str::from_utf8(take(&mut i, n)?).map_err(|e| e.to_string())?;
                st.push(S::V(P::Str(s.to_string())))
            }
            b')' => st.push(S::V(P::Tuple(vec![]))),
            0x85 | 0x86 | 0x87 => {
                let n = (op - 0x84) as usize;
                let mut v = vec![];
                for _ in 0..n {
                    v.push(pop_v(&mut st)?);
                }
                v.reverse();
                st.push(S::V(P::Tuple(v)))
            }
            b'(' => st.push(S::Mark),
            b't' => {
                let v = pop_mark(&mut st)?;
                st.push(S::V(P::Tuple(v)))
            }
            b']' => st.push(S::V(P::List(vec![]))),
            b'}' => st.push(S::V(P::Dict(vec![]))),
            b'a' => {
                let x = pop_v(&mut st)?;
                match st.last_mut() {
                    Some(S::V(P::List(l))) => l.push(x),
                    _ => return Err("pickle: append".into()),
                }
            }
            b'e' => {
                let xs = pop_mark(&mut st)?;
                match st.last_mut() {
                    Some(S::V(P::List(l))) => l.extend(xs),
                    _ => return Err("pickle: appends".into()),
                }
            }
            b's' => {
                let v = pop_v(&mut st)?;
                let k = pop_v(&mut st)?;
                match st.last_mut() {
                    Some(S::V(P::Dict(d))) => d.push((k, v)),
                    _ => return Err("pickle: setitem".into()),
                }
            }
            b'u' => {
                let xs = pop_mark(&mut st)?;
                match st.last_mut() {
                    Some(S::V(P::Dict(d))) => {
                        let mut it = xs.into_iter();
                        while let (Some(k), Some(v)) = (it.next(), it.next()) {
                            d.push((k, v));
                        }
                    }
                    _ => return Err("pickle: setitems".into()),
                }
            }
            0x94 => {
                // MEMOIZE
                let v = match st.last() {
                    Some(S::V(v)) => v.clone(),
                    _ => return Err("pickle: memoize".into()),
                };
                memo.insert(memo.len() as u32, v);
            }
            b'q' => {
                let k = take(&mut i, 1)?[0] as u32;
                let v = match st.last() {
                    Some(S::V(v)) => v.clone(),
                    _ => return Err("pickle: put".into()),
                };
                memo.insert(k, v);
            }
            b'r' => {
                let k = u32::from_le_bytes(take(&mut i, 4)?.try_into().unwrap());
                let v = match st.last() {
                    Some(S::V(v)) => v.clone(),
                    _ => return Err("pickle: put".into()),
                };
                memo.insert(k, v);
            }
            b'h' => {
                let k = take(&mut i, 1)?[0] as u32;
                st.push(S::V(memo.get(&k).cloned().ok_or("pickle: memo")?))
            }
            b'j' => {
                let k = u32::from_le_bytes(take(&mut i, 4)?.try_into().unwrap());
                st.push(S::V(memo.get(&k).cloned().ok_or("pickle: memo")?))
            }
            0x93 => {
                // STACK_GLOBAL: module, name
                let name = pop_v(&mut st)?;
                let module = pop_v(&mut st)?;
                st.push(S::V(P::Tuple(vec![P::Str("__global__".into()), module, name])));
            }
            b'R' => {
                // REDUCE: callable, args_tuple
                let args = pop_v(&mut st)?;
                let func = pop_v(&mut st)?;
                match (&func, args) {
                    (P::Tuple(g), P::Tuple(mut a))
                        if g.len() == 3
                            && g[0] == P::Str("__global__".into())
                            && g[1] == P::Str("collections".into())
                            && g[2] == P::Str("Counter".into())
                            && a.len() == 1 =>
                    {
                        match a.pop().unwrap() {
                            P::Dict(items) => st.push(S::V(P::Counter(items))),
                            _ => return Err("pickle: Counter arg is not dict".into()),
                        }
                    }
                    _ => return Err("pickle: unsupported REDUCE".into()),
                }
            }
            _ => return Err(format!("pickle: unsupported op 0x{op:02x}")),
        }
    }
}

/// 색인: 법령 → (sha, csig). 판(ver_key)이 다르거나 읽지 못하면 빈 색인(파이썬 run_sem 과 같음).
/// 값이 MEMOIZE 로 공유되어도 여기서는 복사한다(색인은 작다: 법령 수만큼의 짧은 튜플).
pub struct Index {
    pub ver: P,
    pub map: indexmap::IndexMap<String, P>,
}

impl Index {
    pub fn load(path: &Path, ver: &P) -> Index {
        let mut map = indexmap::IndexMap::new();
        if let Ok(data) = std::fs::read(path) {
            if let Ok(P::Tuple(t)) = loads(&data) {
                if t.len() == 2 && &t[0] == ver {
                    if let P::Dict(d) = &t[1] {
                        for (k, v) in d {
                            if let P::Str(k) = k {
                                map.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
            }
        }
        Index { ver: ver.clone(), map }
    }

    pub fn save(&self, path: &Path) -> R<()> {
        let d = P::Dict(self.map.iter().map(|(k, v)| (P::Str(k.clone()), v.clone())).collect());
        write_atomic(path, &dumps(&P::Tuple(vec![self.ver.clone(), d])))
    }
}

/// ver_key JSON(`["VERSION", "REC_VERSION", true]`) → 튜플
pub fn ver_of(s: &str) -> R<P> {
    let v: Value = serde_json::from_str(s).map_err(|e| format!("rec-ver: {e}"))?;
    Ok(P::tuple_of(&v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        for i in [0i64, 255, 256, 65535, 65536, -1, -129, i32::MAX as i64 + 1, i64::MIN, i64::MAX, -(1 << 40)] {
            let b = dumps(&P::Int(i));
            assert_eq!(loads(&b).unwrap(), P::Int(i), "{i}");
        }
        let v = P::Tuple(vec![P::Str("가".repeat(300)), P::List(vec![P::None; 2500]), P::Dict(vec![(P::Str("a".into()), P::Float(1.5))])]);
        assert_eq!(loads(&dumps(&v)).unwrap(), v);
    }

    #[test]
    fn names() {
        assert_eq!(rec_path(Path::new("d"), "001234"), PathBuf::from("d/001234.pkl"));
        assert!(rec_path(Path::new("d"), ".x").to_str().unwrap().starts_with("d/h"));
        assert!(rec_path(Path::new("d"), "법").to_str().unwrap().starts_with("d/h"));
    }

    #[test]
    fn write_and_read_rec_roundtrip() {
        let dir = std::env::temp_dir().join(format!("klaw_recpkl_rt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ver = ver_of(r#"["v1","v2",true]"#).unwrap();
        let law = serde_json::json!({"id": "001234", "sha256": "deadbeef"});
        let csig = P::Tuple(vec![P::Str("fam".into()), P::Int(2)]);
        let st = serde_json::json!({
            "unit": [["text", 3], ["item", 1]],
            "level": [[2, 4]],
            "mod": [["must", 2]],
            "rule": [["R1", 2]],
            "fail": [],
            "tail": [[["a", "b"], 1]],
            "at": [],
            "tags": [],
            "expired": [["norm", 1]],
            "total": 4
        });
        let recs = Records {
            norms: vec![serde_json::json!({
                "fam": "시험법",
                "act": "신고",
                "conds": [["if", "x"], ["unless", "y"]],
                "expired": "20201231"
            })],
            qtys: vec![serde_json::json!({"fam": "시험법", "val": 10})],
            defs: vec![serde_json::json!({"fam": "시험법", "term": "갑"})],
            typing: vec![serde_json::json!({"fam": "시험법", "law_delegates": true})],
            dls: vec![serde_json::json!({"fam": "시험법", "days": 30})],
            qty_dropped: 0,
            local_reserve: indexmap::IndexMap::new(),
        };

        write_rec(&dir, &ver, &law, csig.clone(), &st, &recs).unwrap();
        let got = read_rec(&dir, &ver, &law, &csig).unwrap().expect("cache hit");
        assert_eq!(got.0, st);
        assert_eq!(got.1.norms, recs.norms);
        assert_eq!(got.1.qtys, recs.qtys);
        assert_eq!(got.1.defs, recs.defs);
        assert_eq!(got.1.typing, recs.typing);
        assert_eq!(got.1.dls, recs.dls);

        // 버전·sha·csig 중 하나라도 다르면 None 반환
        let wrong_ver = ver_of(r#"["v1","v2",false]"#).unwrap();
        assert!(read_rec(&dir, &wrong_ver, &law, &csig).unwrap().is_none());
        let wrong_law = serde_json::json!({"id": "001234", "sha256": "cafebabe"});
        assert!(read_rec(&dir, &ver, &wrong_law, &csig).unwrap().is_none());
        let wrong_csig = P::Tuple(vec![P::Str("fam".into()), P::Int(3)]);
        assert!(read_rec(&dir, &ver, &law, &wrong_csig).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

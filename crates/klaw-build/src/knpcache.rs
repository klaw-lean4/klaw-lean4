//! `sem/_knp_cache.pkl`(명사구 템플릿 캐시, `knp.save_disk_cache`)에 새 템플릿을 흘려 덧붙인다 (#180).
//!
//! 파이썬 `ksemcheck.knp_cache_add` 는 캐시 피클을 통째로 읽고(전체 빌드에서 피클 0.25 GB → 메모리 수 GB) 새 템플릿을 더해
//! 다시 씁니다. 여기서는 옛 피클을 연산 하나씩 읽으며 새 파일로 그대로 옮기고(FRAME 연산만 뺌. 프레임은 선택 사항),
//! 바깥 dict 의 열쇠만 모읍니다. 값(템플릿 결과)은 만들지 않고 건너뜁니다. 그 뒤 옛 캐시에 없는 새 템플릿을 같은 dict 에
//! `SETITEMS` 로 덧붙이고 `(ver, dict)` 튜플을 닫습니다. 파이썬이 읽으면 `_TEMPLATE_CACHE.update(새 템플릿)` 뒤와 같은 내용입니다.
//!
//! 파이썬과 같게 맞춘 것:
//! - 읽지 못하거나 판 `(KIWI_VERSION, _KNP_HASH)` 이 다르면 옛 캐시는 없는 것으로 보고, 새 템플릿만으로 새 파일을 씁니다.
//! - 새 템플릿은 `--knp-templates` 줄 차례로, 옛 캐시와 앞 줄에 없는 열쇠만(`_knp_templates`). 더할 것이 없으면 파일을 건드리지 않습니다.
//! - 고유 임시 파일에 쓰고 이름을 바꿉니다.

use klaw_pack::conv::json_to_pv;
use crate::env_flag;
use klaw_pack::pickle::{enc, PV};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

/// 열쇠를 이루는 작은 값(문자열·정수·튜플). 그 밖의 것(목록·dict, 그 안의 값)은 Opaque.
#[derive(Clone, Debug, PartialEq)]
enum K {
    Str(String),
    Int(i64),
    Bool(bool),
    Float(f64),
    BigInt(String),
    Bytes(Vec<u8>),
    None,
    Tuple(Vec<K>),
    Opaque,
    /// 첫 훑기: 내용은 버린 문자열·정수 자리
    Fresh,
    /// 첫 훑기: 메모 i 에서 가져온 값
    Ref(u32),
}

/// 첫 훑기(Scan)는 열쇠 자리에 메모에서 가져온 값이 오는 메모 번호만 모으고, 두 번째(Copy)는 그 번호의 값만 메모에 쥔다.
/// 전체 빌드 피클에는 메모가 2천만 개(문자열만 370만 개) 있어, 모두 쥐면 0.8~2 GB 가 된다.
enum Plan<'a> {
    Scan,
    Copy(&'a HashSet<u32>),
}

enum Got {
    Needed(HashSet<u32>),
    Keys(HashSet<String>),
    OtherVersion,
}

fn refs_of(k: &K, out: &mut Vec<u32>) {
    match k {
        K::Ref(i) => out.push(*i),
        K::Tuple(t) => t.iter().for_each(|x| refs_of(x, out)),
        _ => {}
    }
}

enum S {
    Mark,
    V(K),
    Top,
}

fn canon_f64(f: f64) -> Option<Value> {
    if !f.is_finite() {
        return None;
    }
    if f == 0.0 {
        return Some(Value::from(0i64));
    }
    // 주의: i64::MAX as f64 는 2^63(9223372036854775808.0)으로 반올림되므로 strict '<' 로 검사해야 포화(2^63-1) 충돌이 없다.
    const TWO63: f64 = 9223372036854775808.0;
    const TWO127: f64 = 170141183460469231731687303715884105728.0;
    if f.fract() == 0.0 {
        if f >= (i64::MIN as f64) && f < TWO63 {
            return Some(Value::from(f as i64));
        }
        if f >= (i128::MIN as f64) && f < TWO127 {
            return serde_json::from_str::<Value>(&(f as i128).to_string()).ok();
        }
    }
    serde_json::Number::from_f64(f).map(Value::Number)
}

fn key_json(k: &K) -> Option<Value> {
    // 파이썬 dict 동등성: True == 1, 1.0 == 1, -0.0 == 0 (#768).
    // 종류 태그를 붙인 배열로 직렬화해 bytes 열쇠가 같은 꼴의 문자열·튜플 열쇠와 충돌하지 않게 한다 (#826 재리뷰).
    Some(match k {
        K::Str(s) => Value::Array(vec![Value::String("s".into()), Value::String(s.clone())]),
        K::Int(i) => Value::Array(vec![Value::String("n".into()), Value::from(*i)]),
        K::Bool(b) => Value::Array(vec![Value::String("n".into()), Value::from(*b as i64)]),
        K::Float(f) => Value::Array(vec![Value::String("n".into()), canon_f64(*f)?]),
        K::BigInt(d) => Value::Array(vec![
            Value::String("n".into()),
            serde_json::from_str::<Value>(d).ok()?,
        ]),
        K::Bytes(b) => Value::Array(vec![
            Value::String("b".into()),
            Value::String(b.iter().map(|x| format!("{x:02x}")).collect::<String>()),
        ]),
        K::None => Value::Array(vec![Value::String("z".into())]),
        K::Tuple(t) => Value::Array(vec![
            Value::String("t".into()),
            Value::Array(t.iter().map(key_json).collect::<Option<_>>()?),
        ]),
        K::Opaque | K::Fresh | K::Ref(_) => return None,
    })
}

/// 새 템플릿 JSON 열쇠도 같은 동등성·태그로 정규화한다.
fn canon_json_key(v: &Value) -> Value {
    match v {
        Value::Bool(b) => Value::Array(vec![Value::String("n".into()), Value::from(*b as i64)]),
        Value::Number(n) => {
            let s = n.to_string();
            // arbitrary_precision 에서 정수 토큰(2^53 초과·2^63 이상 큰 정수 포함)은 f64 로 내리지 않고 그대로 보존한다.
            let num = if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                if s == "-0" {
                    Value::from(0i64)
                } else {
                    v.clone()
                }
            } else if let Some(c) = n.as_f64().and_then(canon_f64) {
                c
            } else {
                v.clone()
            };
            Value::Array(vec![Value::String("n".into()), num])
        }
        Value::String(s) => Value::Array(vec![Value::String("s".into()), Value::String(s.clone())]),
        Value::Null => Value::Array(vec![Value::String("z".into())]),
        Value::Array(a) => Value::Array(vec![
            Value::String("t".into()),
            Value::Array(a.iter().map(canon_json_key).collect()),
        ]),
        // dict 는 해시 불가라 열쇠 원소가 될 수 없지만, 태그를 붙여 다른 종류와 겹치지 않게 둔다.
        Value::Object(_) => Value::Array(vec![Value::String("o".into()), v.clone()]),
    }
}

fn long_decimal(b: &[u8]) -> String {
    if b.is_empty() {
        return "0".into();
    }
    let neg = b[b.len() - 1] & 0x80 != 0;
    let mut mag: Vec<u8> = b.to_vec();
    if neg {
        // 2의 보수 절댓값
        let mut carry = 1i32;
        for x in mag.iter_mut() {
            let v = (!*x) as i32 + carry;
            *x = (v & 0xff) as u8;
            carry = v >> 8;
        }
    }
    // 작은 끝 바이트 → 십진 문자열
    let mut digits: Vec<u8> = vec![0];
    for &byte in mag.iter().rev() {
        let mut carry = byte as u32;
        for d in digits.iter_mut() {
            let v = (*d as u32) * 256 + carry;
            *d = (v % 10) as u8;
            carry = v / 10;
        }
        while carry > 0 {
            digits.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    while digits.len() > 1 && *digits.last().unwrap() == 0 {
        digits.pop();
    }
    let body: String = digits.iter().rev().map(|d| char::from(b'0' + d)).collect();
    if neg && body != "0" { format!("-{body}") } else { body }
}

fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.to_string())
}

/// 옛 피클을 연산 하나씩 읽는다. Copy 면 out 으로 옮기며(바깥 튜플을 닫는 연산 앞까지, FRAME 은 뺌) 바깥 dict 의 열쇠(JSON 글)를 모은다.
fn walk<R: Read, W: Write>(rd: &mut R, out: &mut W, want_ver: &K, plan: Plan) -> io::Result<Got> {
    let scan = matches!(plan, Plan::Scan);
    let keep = |i: u32| match &plan {
        Plan::Scan => false,
        Plan::Copy(n) => n.contains(&i),
    };
    let mut deps: HashMap<u32, Vec<u32>> = HashMap::new(); // Scan: 튜플 메모 → 그 안의 메모 번호
    let mut needed: HashSet<u32> = HashSet::new();
    let mut st: Vec<S> = Vec::new();
    let mut memo: HashMap<u32, K> = HashMap::new();
    let mut keys: HashSet<String> = HashSet::new();
    let mut buf: Vec<u8> = Vec::with_capacity(256);
    let mut one = [0u8; 1];
    let mut maxst = 0usize;
    // 메모: 열쇠가 될 수 있는 값(문자열·정수·튜플)만 쥔다. 목록·dict 자리는 번호만 센다(전체 빌드 피클에 메모 2천만 개)
    let mut memo_n: u32 = 0;
    fn pop_mark(st: &mut Vec<S>) -> io::Result<Vec<S>> {
        let mut v = Vec::new();
        loop {
            match st.pop() {
                Some(S::Mark) => break,
                Some(x) => v.push(x),
                None => return Err(bad("mark")),
            }
        }
        v.reverse();
        Ok(v)
    }
    let kv = |s: S| match s {
        S::V(k) => k,
        _ => K::Opaque,
    };
    let mut first = true;
    loop {
        rd.read_exact(&mut one)?;
        let op = one[0];
        if first && op != 0x80 {
            // 피클이 아님(파이썬 pickle.load 도 실패해 빈 캐시로 봄)
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "not a pickle"));
        }
        first = false;
        buf.clear();
        buf.push(op);
        let mut arg = |n: usize, buf: &mut Vec<u8>| -> io::Result<Vec<u8>> {
            // 길이 접두사를 믿고 선할당하지 않는다 (#768).
            if n > (1 << 30) {
                return Err(bad("length too large"));
            }
            let mut a = Vec::new();
            let got = (&mut *rd).take(n as u64).read_to_end(&mut a)?;
            if got != n {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            buf.extend_from_slice(&a);
            Ok(a)
        };
        let mut write = true;
        match op {
            0x80 => {
                arg(1, &mut buf)?;
            }
            0x95 => {
                arg(8, &mut buf)?;
                write = false; // FRAME: 빼도 같은 연산 흐름
            }
            b'.' => return Err(bad("STOP before the top tuple closed")),
            0x8c | b'X' | 0x8d => {
                let raw_n = match op {
                    0x8c => arg(1, &mut buf)?[0] as u64,
                    b'X' => u32::from_le_bytes(arg(4, &mut buf)?.try_into().unwrap()) as u64,
                    _ => u64::from_le_bytes(arg(8, &mut buf)?.try_into().unwrap()),
                };
                if raw_n > (1 << 30) {
                    return Err(bad("length too large"));
                }
                let n = usize::try_from(raw_n).map_err(|_| bad("length too large"))?;
                let a = arg(n, &mut buf)?;
                if scan {
                    st.push(S::V(K::Fresh));
                } else {
                    st.push(S::V(K::Str(String::from_utf8(a).map_err(|_| bad("utf8"))?)));
                }
            }
            b'K' => {
                let a = arg(1, &mut buf)?;
                st.push(S::V(K::Int(a[0] as i64)));
            }
            b'M' => {
                let a = arg(2, &mut buf)?;
                st.push(S::V(K::Int(u16::from_le_bytes([a[0], a[1]]) as i64)));
            }
            b'J' => {
                let a = arg(4, &mut buf)?;
                st.push(S::V(K::Int(i32::from_le_bytes(a.try_into().unwrap()) as i64)));
            }
            0x8a | 0x8b => {
                let n = if op == 0x8a { arg(1, &mut buf)?[0] as usize }
                    else { u32::from_le_bytes(arg(4, &mut buf)?.try_into().unwrap()) as usize };
                if n > 4096 {
                    return Err(bad("bigint too large"));
                }
                let a = arg(n, &mut buf)?;
                let d = long_decimal(&a);
                match d.parse::<i64>() {
                    Ok(i) => st.push(S::V(K::Int(i))),
                    Err(_) => st.push(S::V(K::BigInt(d))),
                }
            }
            b'G' => {
                let a = arg(8, &mut buf)?;
                st.push(S::V(K::Float(f64::from_be_bytes(a.try_into().unwrap()))));
            }
            b'B' | b'C' | 0x8e => {
                let raw_n = match op {
                    b'C' => arg(1, &mut buf)?[0] as u64,
                    b'B' => u32::from_le_bytes(arg(4, &mut buf)?.try_into().unwrap()) as u64,
                    _ => u64::from_le_bytes(arg(8, &mut buf)?.try_into().unwrap()),
                };
                if raw_n > (1 << 30) {
                    return Err(bad("length too large"));
                }
                let n = usize::try_from(raw_n).map_err(|_| bad("length too large"))?;
                let a = arg(n, &mut buf)?;
                st.push(S::V(if scan { K::Fresh } else { K::Bytes(a) }));
            }
            b'N' => st.push(S::V(K::None)),
            0x88 => st.push(S::V(K::Bool(true))),
            0x89 => st.push(S::V(K::Bool(false))),
            b')' => st.push(S::V(K::Tuple(vec![]))),
            b']' => st.push(S::V(K::Opaque)),
            b'}' => {
                // 바깥 dict: 스택이 [ver] 일 때
                if st.len() == 1 && matches!(st[0], S::V(_)) {
                    st.push(S::Top);
                } else {
                    st.push(S::V(K::Opaque));
                }
            }
            b'(' => st.push(S::Mark),
            0x85 | 0x86 | 0x87 => {
                let n = (op - 0x84) as usize;
                if st.len() < n {
                    return Err(bad("tuple"));
                }
                if n == 2 && st.len() == 2 && matches!(st[1], S::Top) {
                    // (ver, dict) 를 닫는 자리: 여기까지 옮기고 멈춘다
                    let ver = match &st[0] {
                        S::V(k) => k.clone(),
                        _ => K::Opaque,
                    };
                    if env_flag("KLAW_KNP_DEBUG", false) {
                        eprintln!("knp-add {}: memo {} of {}, needed {}, keys {}, max stack {}", if scan { "scan" } else { "copy" },
                                  memo.len(), memo_n, needed.len(), keys.len(), maxst);
                    }
                    // 파이썬 pickle.dump 는 바깥 TUPLE2(0x86) 뒤에 MEMOIZE(0x94) 또는 BINPUT(q/r) 을 찍은 뒤 STOP('.')을 쓴다.
                    loop {
                        let mut tail = [0u8; 1];
                        rd.read_exact(&mut tail)?;
                        match tail[0] {
                            0x94 => continue,
                            b'q' => {
                                rd.read_exact(&mut [0u8; 1])?;
                                continue;
                            }
                            b'r' => {
                                rd.read_exact(&mut [0u8; 4])?;
                                continue;
                            }
                            0x95 => {
                                rd.read_exact(&mut [0u8; 8])?;
                                continue;
                            }
                            b'.' => break,
                            _ => return Err(bad("missing STOP")),
                        }
                    }
                    let mut extra = [0u8; 1];
                    if rd.read(&mut extra)? != 0 {
                        return Err(bad("trailing bytes after STOP"));
                    }
                    if scan {
                        return Ok(Got::Needed(needed));
                    }
                    return Ok(if &ver == want_ver { Got::Keys(keys) } else { Got::OtherVersion });
                }
                let items: Vec<S> = st.split_off(st.len() - n);
                let ks: Vec<K> = items.into_iter().map(kv).collect();
                let t = if ks.iter().any(|x| matches!(x, K::Opaque)) { K::Opaque } else { K::Tuple(ks) };
                st.push(S::V(t));
            }
            b't' => {
                let items = pop_mark(&mut st)?;
                let ks: Vec<K> = items.into_iter().map(kv).collect();
                let t = if ks.iter().any(|x| matches!(x, K::Opaque)) { K::Opaque } else { K::Tuple(ks) };
                st.push(S::V(t));
            }
            b'a' => {
                st.pop().ok_or_else(|| bad("append"))?;
                if !matches!(st.last(), Some(S::V(_))) {
                    return Err(bad("append target"));
                }
            }
            b'e' => {
                pop_mark(&mut st)?;
                if !matches!(st.last(), Some(S::V(_))) {
                    return Err(bad("appends target"));
                }
            }
            b's' | b'u' => {
                let items = if op == b's' {
                    if st.len() < 3 {
                        return Err(bad("setitem"));
                    }
                    st.split_off(st.len() - 2)
                } else {
                    pop_mark(&mut st)?
                };
                if items.len() % 2 != 0 {
                    return Err(bad("setitems odd"));
                }
                if matches!(st.last(), Some(S::Top)) {
                    let mut it = items.into_iter();
                    while let (Some(k), Some(_)) = (it.next(), it.next()) {
                        let k = kv(k);
                        if scan {
                            // 열쇠 안의 메모 번호와, 그것이 튜플이면 그 안의 번호까지
                            let mut todo = vec![];
                            refs_of(&k, &mut todo);
                            while let Some(i) = todo.pop() {
                                if needed.insert(i) {
                                    if let Some(d) = deps.get(&i) {
                                        todo.extend(d.iter().copied());
                                    }
                                }
                            }
                        } else {
                            let j = key_json(&k).ok_or_else(|| bad("key"))?;
                            keys.insert(serde_json::to_string(&j).unwrap());
                        }
                    }
                } else if !matches!(st.last(), Some(S::V(_))) {
                    return Err(bad("setitems target"));
                }
            }
            0x94 => {
                let v = match st.last() {
                    Some(S::V(k)) => k.clone(),
                    Some(S::Top) => K::Opaque,
                    _ => return Err(bad("memoize")),
                };
                if scan {
                    if matches!(v, K::Tuple(_)) {
                        let mut d = vec![];
                        refs_of(&v, &mut d);
                        if !d.is_empty() {
                            deps.insert(memo_n, d);
                        }
                    }
                } else if !matches!(v, K::Opaque) && keep(memo_n) {
                    memo.insert(memo_n, v);
                }
                memo_n += 1;
            }
            b'q' | b'r' => {
                let i = if op == b'q' { arg(1, &mut buf)?[0] as u32 } else { u32::from_le_bytes(arg(4, &mut buf)?.try_into().unwrap()) };
                let v = match st.last() {
                    Some(S::V(k)) => k.clone(),
                    Some(S::Top) => K::Opaque,
                    _ => return Err(bad("put")),
                };
                if scan {
                    if matches!(v, K::Tuple(_)) {
                        let mut d = vec![];
                        refs_of(&v, &mut d);
                        deps.insert(i, d);
                    } else {
                        deps.remove(&i);
                    }
                } else if matches!(v, K::Opaque) || !keep(i) {
                    memo.remove(&i);
                } else {
                    memo.insert(i, v);
                }
                if i >= memo_n {
                    memo_n = i + 1;
                }
            }
            b'h' | b'j' => {
                let i = if op == b'h' { arg(1, &mut buf)?[0] as u32 } else { u32::from_le_bytes(arg(4, &mut buf)?.try_into().unwrap()) };
                if i >= memo_n && !memo.contains_key(&i) {
                    return Err(bad("memo"));
                }
                // 메모에 없으면 열쇠 자리에 오지 않는 값(첫 훑기에서 그렇게 골랐다)
                let v = if scan { K::Ref(i) } else { memo.get(&i).cloned().unwrap_or(K::Opaque) };
                st.push(S::V(v));
            }
            _ => return Err(bad(&format!("unsupported op 0x{op:02x}"))),
        }
        if write && !scan {
            out.write_all(&buf)?;
        }
        maxst = maxst.max(st.len());
    }
}

/// 새 템플릿 줄을 (옛 열쇠·앞 줄에 없는 것만) `MARK k v … SETITEMS` 로 쓴다. 쓴 수를 돌려준다.
fn append_new<W: Write>(tpl: &Path, old: &HashSet<String>, out: &mut W) -> io::Result<usize> {
    let mut seen: HashSet<String> = HashSet::new();
    let (mut n, mut batch) = (0usize, 0usize);
    let mut b = Vec::with_capacity(4096);
    for ln in BufReader::new(File::open(tpl)?).lines() {
        let ln = ln?;
        if ln.trim().is_empty() {
            continue;
        }
        let r: Value = serde_json::from_str(&ln).map_err(|e| bad(&format!("template json: {e}")))?;
        let key = r.get("key").ok_or_else(|| bad("template key"))?;
        let ks = serde_json::to_string(&canon_json_key(key)).unwrap();
        if old.contains(&ks) || seen.contains(&ks) {
            continue;
        }
        seen.insert(ks);
        let mut kp = json_to_pv(key)?;
        let kp = match &mut kp {
            PV::List(l) => PV::Tuple(std::mem::take(l)),
            _ => return Err(bad("template key is not a list")),
        };
        let vp = json_to_pv(r.get("res").ok_or_else(|| bad("template res"))?)?;
        b.clear();
        if batch == 0 {
            b.push(b'(');
        }
        enc(&mut b, &kp);
        enc(&mut b, &vp);
        batch += 1;
        n += 1;
        if batch == 1000 {
            b.push(b'u');
            batch = 0;
        }
        out.write_all(&b)?;
    }
    if batch > 0 {
        out.write_all(b"u")?;
    }
    Ok(n)
}

/// 같은 캐시에 동시에 덧붙이지 않도록 읽기부터 이름 바꾸기까지 잠그는 파일 잠금 (#865).
/// 표준 라이브러리 파일 잠금(Rust 1.89+)이라 비유닉스에서도 stale 잠금 파일이 남지 않는다 (#876).
struct AddLock {
    _file: File,
}

/// 경로 뒤에 접미사를 비UTF-8 치환 없이 붙인다 (#876).
fn append_suffix(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    std::path::PathBuf::from(os)
}

/// 경로의 존재하는 가장 긴 앞부분을 실경로로 해소하고 나머지를 붙인다 (#876).
fn resolve_existing_prefix(path: &Path) -> std::path::PathBuf {
    if path.as_os_str().is_empty() {
        return path.to_path_buf();
    }
    // 구성 요소를 왼쪽부터 처리한다. 존재하는 구성 요소는 그 자리에서
    // 실경로로 바꾸므로 심볼릭 링크 뒤 `..` 는 링크 대상의 부모를 따르고,
    // 미존재 구성 요소 뒤 `..` 만 어휘적으로 접힌다. 단일 파일명도
    // 현재 폴더 실경로 아래로 맞춰 표기만 다른 같은 항목의 잠금이
    // 갈라지거나 없는 폴더가 만들어지는 일을 막는다 (#876).
    let mut cur = if path.is_relative() {
        std::fs::canonicalize(".").unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else {
        std::path::PathBuf::new()
    };
    for c in path.components() {
        match c {
            std::path::Component::Prefix(p) => cur.push(p.as_os_str()),
            std::path::Component::RootDir => cur.push(c.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                cur.pop();
            }
            std::path::Component::Normal(name) => {
                cur.push(name);
                if let Ok(x) = std::fs::canonicalize(&cur) {
                    cur = x;
                }
            }
        }
    }
    cur
}

impl AddLock {
    fn acquire(cache: &Path) -> io::Result<Self> {
        let lock_p = append_suffix(cache, ".lock");
        let f = std::fs::OpenOptions::new().create(true).read(true).write(true).open(&lock_p)?;
        f.lock()?;
        Ok(AddLock { _file: f })
    }
}

/// 캐시 경로의 별칭(심볼릭 링크·디렉터리 링크·상대 경로)을 실경로로 해소한다 (#876).
/// 잠금·임시 파일·rename 이 모두 같은 실경로를 써야 직렬화가 우회되지 않고,
/// rename 이 링크 자체를 일반 파일로 교체해 원본이 안 바뀌는 일도 없다.
/// 대상이 아직 없는 깨진 링크는 링크 대상 경로를 읽어 해소하고, 하드링크 별칭은
/// rename 뒤 두 이름이 서로 다른 파일로 갈라지므로 오류로 드러낸다.
fn canonical_cache(cache: &Path) -> io::Result<std::path::PathBuf> {
    let mut cur = cache.to_path_buf();
    for _ in 0..40 {
        if let Ok(c) = std::fs::canonicalize(&cur) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if std::fs::metadata(&c).is_ok_and(|m| m.is_file() && m.nlink() > 1) {
                    return Err(bad("cache has hard links; refusing to split aliases"));
                }
            }
            return Ok(c);
        }
        // canonicalize 실패: 깨진 심볼릭 링크면 대상 경로로 한 단계 따라간다.
        let md = std::fs::symlink_metadata(&cur);
        if md.is_ok_and(|m| m.file_type().is_symlink()) {
            let target = std::fs::read_link(&cur)?;
            cur = if target.is_absolute() {
                target
            } else {
                // 상대 대상은 링크가 있는 폴더의 실경로 기준으로 붙인다.
                // 부모가 별칭이면 표기만 다른 같은 대상의 잠금이 갈라진다 (#876).
                let parent = cur.parent().filter(|x| !x.as_os_str().is_empty()).unwrap_or(Path::new("."));
                resolve_existing_prefix(parent).join(target)
            };
            continue;
        }
        // 아직 없는 캐시: 존재하는 앞부분(부모 별칭 포함)만이라도 해소한다.
        return Ok(resolve_existing_prefix(&cur));
    }
    Err(bad("cache symlink loop"))
}

/// `knp_cache_add(out, tpl)` 의 Rust 판. ver 는 `[KIWI_VERSION, _KNP_HASH]`. (더한 수, 옛 캐시를 이어 썼는지)
pub fn add(cache: &Path, tpl: &Path, ver: &[String]) -> io::Result<(usize, bool)> {
    let cache_buf = canonical_cache(cache)?;
    let cache = &cache_buf;
    if !tpl.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("templates: {}", tpl.display())));
    }
    let same = cache == tpl || match (std::fs::canonicalize(cache), std::fs::canonicalize(tpl)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if same {
        return Err(bad("cache and templates are the same file"));
    }
    let _lock = AddLock::acquire(cache)?;
    // 예측 가능한 이름·심볼릭 링크를 따라가지 않는 고유 임시 파일 (#768).
    let mut tmp = None;
    for n in 0..100u32 {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let cand = append_suffix(cache, &format!(".{}.{n}.{t}.tmp", std::process::id()));
        match std::fs::OpenOptions::new().create_new(true).write(true).open(&cand) {
            Ok(_) => {
                tmp = Some(cand);
                break;
            }
            Err(x) if x.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(x) => return Err(x),
        }
    }
    let tmp = tmp.ok_or_else(|| bad("tmp"))?;
    let r = add_inner(cache, tpl, ver, &tmp);
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn add_inner(cache: &Path, tpl: &Path, ver: &[String], tmp: &Path) -> io::Result<(usize, bool)> {
    let want = K::Tuple(ver.iter().map(|s| K::Str(s.clone())).collect());
    let mut w = BufWriter::with_capacity(1 << 20,
        std::fs::OpenOptions::new().write(true).truncate(true).open(tmp)?);
    // 1. 옛 캐시를 두 번 훑는다: 열쇠 자리에 쓰이는 메모 번호를 고르고, 옮기며 열쇠만 모은다.
    //    끝이 잘린 파일(파이썬 pickle.load 가 실패)은 없는 것으로, 이 판독기가 모르는 꼴은 오류로 멈춘다(조용히 지우지 않음)
    let mut kept = None;
    let open = || File::open(cache).map(|f| BufReader::with_capacity(1 << 20, f));
    if let Ok(mut rd) = open() {
        let soft = |x: io::Error| if x.kind() == io::ErrorKind::UnexpectedEof { Ok(()) } else { Err(x) };
        let needed = match walk(&mut rd, &mut io::sink(), &want, Plan::Scan) {
            Ok(Got::Needed(n)) => Some(n),
            Ok(_) => None,
            Err(x) => {
                soft(x)?;
                None
            }
        };
        if let Some(n) = needed {
            match walk(&mut open()?, &mut w, &want, Plan::Copy(&n)) {
                Ok(Got::Keys(keys)) => kept = Some(keys),
                Ok(_) => {}
                Err(x) => soft(x)?,
            }
        }
    }
    // 2. 옛 캐시를 못 쓰면 새로 시작: (ver, {
    if kept.is_none() {
        drop(w);
        w = BufWriter::with_capacity(1 << 20,
            std::fs::OpenOptions::new().write(true).truncate(true).open(tmp)?);
        let mut b = vec![0x80, 4];
        enc(&mut b, &PV::Tuple(ver.iter().map(|s| PV::Str(s.clone())).collect()));
        b.push(b'}');
        w.write_all(&b)?;
    }
    let empty = HashSet::new();
    let n = append_new(tpl, kept.as_ref().unwrap_or(&empty), &mut w)?;
    if n == 0 {
        drop(w);
        let _ = std::fs::remove_file(tmp);
        return Ok((0, kept.is_some()));
    }
    w.write_all(&[0x86, b'.'])?;
    w.flush()?;
    drop(w);
    std::fs::rename(tmp, cache)?;
    Ok((n, kept.is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_proto4_and_binput_tail_memo_and_key_equiv() {
        let dir = std::env::temp_dir().join(format!("klaw_knpcache_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1) 실제 Python protocol 4 꼴: TUPLE2(0x86) 뒤에 MEMOIZE(0x94) + STOP('.')
        //    바깥 dict 열쇠: ("가", True, 1.5, 9223372036854775808)
        let cache = dir.join("_knp_cache.pkl");
        let mut pkl = vec![0x80, 4];
        enc(&mut pkl, &PV::Str("0.25.1".into()));
        pkl.push(0x94);
        enc(&mut pkl, &PV::Str("mh1".into()));
        pkl.push(0x94);
        pkl.extend_from_slice(&[0x86, 0x94, b'}', 0x94]);
        // BINPUT(q 10) 으로 비보존 목록 값을 메모에 넣고 BINGET(h 10) 으로 재참조 (memo_n 갱신 검증)
        pkl.push(b'('); // SETITEMS 용 바깥 MARK
        pkl.push(b'('); // 4-튜플 열쇠(t) 용 안쪽 MARK
        enc(&mut pkl, &PV::Str("가".into()));
        pkl.push(0x88); // True
        enc(&mut pkl, &PV::Float(1.5));
        // 2^63 (LONG1: 9바이트 2의 보수: [0,0,0,0,0,0,0,0x80,0])
        pkl.extend_from_slice(&[0x8a, 9, 0, 0, 0, 0, 0, 0, 0, 0x80, 0]);
        pkl.push(b't');
        pkl.extend_from_slice(&[b']', b'q', 10, b'K', 7, b'a', b'u']);
        // 두 번째 항목: 열쇠 ("나", -0.0), 값은 h 10 (비열쇠 BINGET)
        pkl.push(b'(');
        enc(&mut pkl, &PV::Str("나".into()));
        enc(&mut pkl, &PV::Float(-0.0));
        pkl.extend_from_slice(&[0x86, b'q', 11, b'h', 10, b'u']);
        // 바깥 튜플 닫기 + Python 의 MEMOIZE(0x94) + STOP('.')
        pkl.extend_from_slice(&[0x86, 0x94, b'.']);
        std::fs::write(&cache, &pkl).unwrap();

        let tpl = dir.join("tpl.jsonl");
        // - 첫 줄: ("가", 1, 1.50, 9223372036854775808) -> True==1, 1.50==1.5, 2^63 일치하므로 중복 건너뜀
        // - 둘째 줄: ("가", 1, 1.5, 9223372036854775807) -> 2^63-1 은 2^63 과 구분되어야 함 (추가됨!)
        // - 셋째 줄: ("나", 0) -> -0.0 == 0 일치하므로 중복 건너뜀
        let lines = concat!(
            r#"{"key": ["가", 1, 1.50, 9223372036854775808], "res": [1]}"#, "\n",
            r#"{"key": ["가", 1, 1.5, 9223372036854775807], "res": [2]}"#, "\n",
            r#"{"key": ["나", 0], "res": [3]}"#, "\n",
        );
        std::fs::write(&tpl, lines).unwrap();

        let ver = vec!["0.25.1".to_string(), "mh1".to_string()];
        let (added, kept) = add(&cache, &tpl, &ver).unwrap();
        assert!(kept, "Python TUPLE2+MEMOIZE+STOP 캐시를 정상 이어 써야 함");
        assert_eq!(added, 1, "동등 키 2건은 건너뛰고 2^63-1 1건만 추가되어야 함");

        // 다시 같은 템플릿을 넣으면 0건 추가
        let (added2, kept2) = add(&cache, &tpl, &ver).unwrap();
        assert!(kept2);
        assert_eq!(added2, 0);

        // 2) STOP 뒤 쓰레기 바이트는 오류로 거부
        let mut bad_pkl = std::fs::read(&cache).unwrap();
        bad_pkl.push(b'X');
        std::fs::write(&cache, &bad_pkl).unwrap();
        assert!(add(&cache, &tpl, &ver).is_err());

        // 3) 없는 템플릿 및 동일 경로 거부
        assert!(add(&cache, &dir.join("missing.jsonl"), &ver).is_err());
        std::fs::write(&cache, &pkl).unwrap();
        assert!(add(&cache, &cache, &ver).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bytes_key_does_not_collide_with_string_or_tuple_key() {
        // 옛 직렬화 "\0bytes:<hex>" 와 같은 꼴의 문자열 열쇠, 태그 꼴 튜플 열쇠와 모두 구분되어야 한다 (#826 재리뷰).
        let bytes = key_json(&K::Bytes(vec![0xab, 0xcd])).unwrap();
        let string = key_json(&K::Str("\u{0}bytes:abcd".into())).unwrap();
        let tuple = key_json(&K::Tuple(vec![K::Str("b".into()), K::Str("abcd".into())])).unwrap();
        assert_ne!(bytes, string);
        assert_ne!(bytes, tuple);
        assert_ne!(bytes, canon_json_key(&Value::String("\u{0}bytes:abcd".into())));
        assert_ne!(
            bytes,
            canon_json_key(&Value::Array(vec![Value::String("b".into()), Value::String("abcd".into())]))
        );
        // 같은 값은 종류가 같을 때만 같다: 문자열·튜플·None·숫자 동등성은 유지된다.
        assert_eq!(key_json(&K::Str("가".into())).unwrap(), canon_json_key(&Value::String("가".into())));
        assert_eq!(
            key_json(&K::Tuple(vec![K::Bool(true), K::None])).unwrap(),
            canon_json_key(&Value::Array(vec![Value::from(1), Value::Null]))
        );
    }

    #[test]
    fn concurrent_adds_serialize_and_do_not_lose_templates() {
        let dir = std::env::temp_dir().join(format!("klaw_knpcache_lock_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = dir.join("_knp_cache.pkl");
        let t1 = dir.join("t1.jsonl");
        let t2 = dir.join("t2.jsonl");
        std::fs::write(&t1, "{\"key\": [\"첫째\"], \"res\": [1]}\n").unwrap();
        std::fs::write(&t2, "{\"key\": [\"둘째\"], \"res\": [2]}\n").unwrap();
        let ver = vec!["0.25.1".to_string(), "mh1".to_string()];
        let bar = std::sync::Arc::new(std::sync::Barrier::new(2));
        let c1 = cache.clone();
        let c2 = cache.clone();
        let v1 = ver.clone();
        let v2 = ver.clone();
        let b1 = bar.clone();
        let b2 = bar.clone();
        let h1 = std::thread::spawn(move || {
            b1.wait();
            add(&c1, &t1, &v1)
        });
        let h2 = std::thread::spawn(move || {
            b2.wait();
            add(&c2, &t2, &v2)
        });
        let r1 = h1.join().unwrap().unwrap();
        let r2 = h2.join().unwrap().unwrap();
        assert_eq!(r1.0, 1);
        assert_eq!(r2.0, 1);
        let mut kept_flags = [r1.1, r2.1];
        kept_flags.sort();
        assert_eq!(kept_flags, [false, true], "두 번째 추가는 첫 번째 결과를 이어 써야 한다 (잠금으로 직렬화)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn add_via_symlink_alias_updates_target_and_keeps_link() {
        // 링크 별칭으로 써도 원본이 갱신되고 링크가 일반 파일로 교체되지 않는다 (#876).
        let dir = std::env::temp_dir().join(format!("klaw_knpcache_alias_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = dir.join("_knp_cache.pkl");
        let t1 = dir.join("t1.jsonl");
        let t2 = dir.join("t2.jsonl");
        std::fs::write(&t1, "{\"key\": [\"첫째\"], \"res\": [1]}\n").unwrap();
        std::fs::write(&t2, "{\"key\": [\"둘째\"], \"res\": [2]}\n").unwrap();
        let ver = vec!["0.25.1".to_string(), "mh1".to_string()];
        assert_eq!(add(&cache, &t1, &ver).unwrap(), (1, false));
        let alias = dir.join("alias.pkl");
        std::os::unix::fs::symlink(&cache, &alias).unwrap();
        // 남은 빈 .lock 파일(stale 센티넬)이 있어도 막히지 않는다
        std::fs::write(dir.join("_knp_cache.pkl.lock"), b"").unwrap();
        assert_eq!(add(&alias, &t2, &ver).unwrap(), (1, true), "별칭 추가는 원본을 이어 써야 한다");
        assert!(
            std::fs::symlink_metadata(&alias).unwrap().file_type().is_symlink(),
            "링크가 일반 파일로 교체되면 안 된다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn add_via_broken_symlink_creates_target_and_hard_link_errors() {
        // 깨진 링크 별칭은 대상 경로를 만들어야 하고 링크가 교체되면 안 된다 (#876).
        // 하드링크 별칭은 rename 뒤 갈라지므로 오류로 드러내고 원본을 건드리지 않는다.
        let dir = std::env::temp_dir().join(format!("klaw_knpcache_broken_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tpl = dir.join("t1.jsonl");
        std::fs::write(&tpl, "{\"key\": [\"첫째\"], \"res\": [1]}\n").unwrap();
        let ver = vec!["0.25.1".to_string(), "mh1".to_string()];
        let target = dir.join("real_cache.pkl");
        let alias = dir.join("alias.pkl");
        std::os::unix::fs::symlink(&target, &alias).unwrap();
        assert_eq!(add(&alias, &tpl, &ver).unwrap(), (1, false));
        assert!(target.is_file(), "깨진 링크의 대상이 생성되어야 한다");
        assert!(
            std::fs::symlink_metadata(&alias).unwrap().file_type().is_symlink(),
            "링크가 일반 파일로 교체되면 안 된다"
        );
        let hard = dir.join("hard.pkl");
        std::fs::hard_link(&target, &hard).unwrap();
        let before = std::fs::read(&target).unwrap();
        assert!(add(&hard, &tpl, &ver).is_err(), "하드링크 별칭은 오류여야 한다");
        assert_eq!(std::fs::read(&target).unwrap(), before, "오류 시 원본이 바뀌면 안 된다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn add_non_utf8_cache_path_and_broken_link_parent_alias() {
        use std::os::unix::ffi::OsStrExt;
        let dir = std::env::temp_dir().join(format!("klaw_knpcache_nonutf8_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tpl = dir.join("t1.jsonl");
        std::fs::write(&tpl, "{\"key\": [\"첫째\"], \"res\": [1]}\n").unwrap();
        let ver = vec!["0.25.1".to_string(), "mh1".to_string()];
        // 비UTF-8 캐시 이름도 잠금·임시 경로 치환 없이 동작한다
        let cache = dir.join(std::ffi::OsStr::from_bytes(b"cache_\xff.pkl"));
        assert_eq!(add(&cache, &tpl, &ver).unwrap(), (1, false));
        assert!(cache.is_file());
        assert!(append_suffix(&cache, ".lock").is_file(), "잠금 파일이 실제 이름으로 생겨야 함");
        // 깨진 링크의 상대 대상은 링크 폴더의 실경로 기준으로 해소된다
        let real = dir.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let alias_dir = dir.join("aliasdir");
        std::os::unix::fs::symlink(&real, &alias_dir).unwrap();
        let link = alias_dir.join("link.pkl");
        std::os::unix::fs::symlink("sub/cache.pkl", &link).unwrap();
        let resolved = canonical_cache(&link).unwrap();
        assert_eq!(resolved, std::fs::canonicalize(&real).unwrap().join("sub/cache.pkl"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests_903 {
    use super::*;

    #[test]
    fn issue_903_knp_debug_env_flag_tokens() {
        let key = "KLAW_KNP_TEST_DEBUG_903";
        for off in ["0", "false", "off", "disabled", ""] {
            std::env::set_var(key, off);
            assert!(!env_flag(key, true) || off.is_empty(), "{off}");
        }
        std::env::set_var(key, "1");
        assert!(env_flag(key, false));
        std::env::remove_var(key);
    }
}

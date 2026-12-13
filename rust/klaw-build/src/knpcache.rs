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
//! - 임시 파일 `{path}.{pid}.tmp` 에 쓰고 이름을 바꿉니다.

use crate::conv::json_to_pv;
use crate::pickle::{enc, PV};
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

fn key_json(k: &K) -> Option<Value> {
    Some(match k {
        K::Str(s) => Value::String(s.clone()),
        K::Int(i) => Value::from(*i),
        K::Bool(b) => Value::Bool(*b),
        K::None => Value::Null,
        K::Tuple(t) => Value::Array(t.iter().map(key_json).collect::<Option<_>>()?),
        K::Opaque | K::Fresh | K::Ref(_) => return None,
    })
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
            let mut a = vec![0u8; n];
            rd.read_exact(&mut a)?;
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
                let n = match op {
                    0x8c => arg(1, &mut buf)?[0] as usize,
                    b'X' => u32::from_le_bytes(arg(4, &mut buf)?.try_into().unwrap()) as usize,
                    _ => u64::from_le_bytes(arg(8, &mut buf)?.try_into().unwrap()) as usize,
                };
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
            0x8a => {
                let n = arg(1, &mut buf)?[0] as usize;
                arg(n, &mut buf)?;
                st.push(S::V(K::Opaque));
            }
            b'G' => {
                arg(8, &mut buf)?;
                st.push(S::V(K::Opaque));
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
                    if std::env::var_os("KLAW_KNP_DEBUG").is_some() {
                        eprintln!("knp-add {}: memo {} of {}, needed {}, keys {}, max stack {}", if scan { "scan" } else { "copy" },
                                  memo.len(), memo_n, needed.len(), keys.len(), maxst);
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
            }
            b'e' => {
                pop_mark(&mut st)?;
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
                    }
                } else if matches!(v, K::Opaque) || !keep(i) {
                    memo.remove(&i);
                } else {
                    memo.insert(i, v);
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
        let ks = serde_json::to_string(key).unwrap();
        if old.contains(&ks) || seen.contains(&ks) {
            continue;
        }
        seen.insert(ks);
        let kp = match json_to_pv(key)? {
            PV::List(l) => PV::Tuple(l),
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

/// `knp_cache_add(out, tpl)` 의 Rust 판. ver 는 `[KIWI_VERSION, _KNP_HASH]`. (더한 수, 옛 캐시를 이어 썼는지)
pub fn add(cache: &Path, tpl: &Path, ver: &[String]) -> io::Result<(usize, bool)> {
    if !tpl.exists() {
        return Ok((0, false));
    }
    let tmp = std::path::PathBuf::from(format!("{}.{}.tmp", cache.display(), std::process::id()));
    let r = add_inner(cache, tpl, ver, &tmp);
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn add_inner(cache: &Path, tpl: &Path, ver: &[String], tmp: &Path) -> io::Result<(usize, bool)> {
    let want = K::Tuple(ver.iter().map(|s| K::Str(s.clone())).collect());
    let mut w = BufWriter::with_capacity(1 << 20, File::create(tmp)?);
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
        w = BufWriter::with_capacity(1 << 20, File::create(tmp)?);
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

//! `ksemcheck.sem_law(law)` 와 `_worker(job)` 의 sem 캐시 처리.

use crate::pyjson::{self, Style};
use klaw_rec::rec::KnpTable;
use klaw_rec::util::{truthy, R};
use ksem_front::V;
use num_traits::ToPrimitive;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

/// `ksemcheck.law_input_sig(law)`: `file`·`expired` 를 뺀 법령 AST 의 sha256 앞 16자 (#300)
pub fn law_input_sig(law: &Value) -> String {
    // 객체가 아닌 법령을 빈 객체로 해시하면 서로 다른 입력이 같은 서명이 된다 (#760).
    let b = match law.as_object() {
        Some(o) => {
            let mut m = Map::new();
            for (k, v) in o {
                if k != "file" && k != "expired" {
                    m.insert(k.clone(), v.clone());
                }
            }
            pyjson::sorted_std_bytes(&Value::Object(m))
        }
        None => {
            let mut b = b"non-object:".to_vec();
            b.extend(pyjson::sorted_std_bytes(law));
            b
        }
    };
    let d = Sha256::digest(&b);
    let mut hex = String::with_capacity(16);
    for byte in &d[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// ksem-front 의 값(삽입 순서 dict) → serde 값. orjson 은 64비트(부호 있는 i64 와 u64)를 넘는 정수에서
/// `JSONEncodeError: Integer exceeds 64-bit range` 를 낸다. 이 판은 두 꼴 모두에서 그 오류를 낸다
/// (`json.dumps` 꼴은 큰 정수를 그대로 쓰지만 serde 값이 담지 못한다: README "남은 것").
pub fn v_to_json(v: V) -> R<Value> {
    v_to_json_at(v, 0)
}

/// 깊은 중첩은 스택을 터뜨리므로 한계를 둔다 (#760)
const MAX_JSON_DEPTH: usize = 200;

fn v_to_json_at(v: V, depth: usize) -> R<Value> {
    if depth > MAX_JSON_DEPTH {
        return Err(format!("RecursionError: 중첩이 {MAX_JSON_DEPTH}단을 넘습니다"));
    }
    Ok(match v {
        V::Null => Value::Null,
        V::Bool(b) => Value::Bool(b),
        V::Int(i) => {
            if let Some(x) = i.to_i64() {
                Value::from(x)
            } else if let Some(x) = i.to_u64() {
                Value::from(x)
            } else {
                return Err("JSONEncodeError: Integer exceeds 64-bit range".into());
            }
        }
        V::Str(s) => Value::String(s),
        V::List(xs) => Value::Array(xs.into_iter().map(|x| v_to_json_at(x, depth + 1)).collect::<R<Vec<_>>>()?),
        V::Dict(es) => {
            let mut m = Map::with_capacity(es.len());
            for (k, x) in es {
                // 같은 열쇠가 둘이면 앞의 값이 조용히 덮어써진다 (#760)
                if m.insert(k.clone(), v_to_json_at(x, depth + 1)?).is_some() {
                    return Err(format!("ValueError: dict 열쇠가 중복됩니다: {k}"));
                }
            }
            Value::Object(m)
        }
    })
}

fn key<'a>(d: &'a Value, k: &str) -> R<&'a Value> {
    d.get(k).ok_or_else(|| format!("KeyError: '{k}'"))
}

fn text_of(d: &Value) -> R<&str> {
    key(d, "text")?.as_str().ok_or_else(|| "TypeError: text is not a str".to_string())
}

fn list_of<'a>(d: &'a Value, k: &str) -> R<&'a Vec<Value>> {
    key(d, k)?.as_array().ok_or_else(|| format!("TypeError: {k} is not a list"))
}

/// `put(res, a, p, i, m, unit)`: `res.update({"law", "art", "para", "item", "mok", "unit"})`
fn put(out: &mut Vec<Value>, res: V, law_id: &Value, a: &Value, p: &Value, i: &Value, m: &Value, unit: &str) -> R<()> {
    let mut r = v_to_json(res)?;
    let o = r.as_object_mut().ok_or("analyze 결과가 dict 가 아님")?;
    o.insert("law".into(), law_id.clone());
    o.insert("art".into(), a.clone());
    o.insert("para".into(), p.clone());
    o.insert("item".into(), i.clone());
    o.insert("mok".into(), m.clone());
    o.insert("unit".into(), Value::String(unit.into()));
    out.push(r);
    Ok(())
}

/// `sem_law(law)`: 조·항·호·목을 파이썬과 같은 순서·조건으로 ksem 에 보낸다.
pub fn sem_law(law: &Value) -> R<Vec<Value>> {
    let mut out = vec![];
    let id = key(law, "id")?;
    let zero = Value::from(0);
    for art in list_of(law, "articles")? {
        if flag_on(art.get("deleted")) || flag_on(art.get("future")) {
            continue;
        }
        let a = key(art, "code")?;
        let at = text_of(art)?;
        if !truthy(art.get("no_sem")) && !ksem_front::clean(at, true).is_empty() {
            for r in ksem_front::analyze_text(at, true) {
                put(&mut out, r, id, a, &zero, &zero, &zero, "article")?;
            }
        }
        for para in list_of(art, "paras")? {
            if flag_on(para.get("deleted")) {
                continue;
            }
            let pt = text_of(para)?;
            let pno = key(para, "no")?;
            if !pt.is_empty() {
                for r in ksem_front::analyze_text(pt, false) {
                    put(&mut out, r, id, a, pno, &zero, &zero, "para")?;
                }
            }
            for it in list_of(para, "items")? {
                let itext = text_of(it)?;
                let t = ksem_front::clean(itext, false);
                // 삭제된 호는 그 목도 보내지 않는다(본문이 `삭제` 인 경우 포함, #760)
                let ideleted = flag_on(it.get("deleted")) || t == "삭제";
                if !ideleted && !t.is_empty() {
                    let (ok, mut r) = ksem_front::analyze_item(itext);
                    r.set("ok", V::Bool(ok));
                    r.set("text", V::Str(t));
                    put(&mut out, r, id, a, pno, key(it, "no")?, &zero, "item")?;
                }
                if ideleted {
                    continue;
                }
                let subs = match it.get("subs") {
                    None => continue,
                    Some(Value::Array(s)) => s,
                    Some(_) => return Err("TypeError: subs is not a list".into()),
                };
                for sub in subs {
                    let stext = text_of(sub)?;
                    let t = ksem_front::clean(stext, false);
                    if !flag_on(sub.get("deleted")) && !t.is_empty() && t != "삭제" {
                        let (ok, mut r) = ksem_front::analyze_item(stext);
                        r.set("ok", V::Bool(ok));
                        r.set("text", V::Str(t));
                        put(&mut out, r, id, a, pno, key(it, "no")?, key(sub, "no")?, "mok")?;
                    }
                }
            }
        }
    }
    Ok(out)
}

/// 표지 칸(`deleted`·`future`·`expired` 등)의 참 판정. 생산자는 불리언이나 날짜 배열을 쓰므로
/// `"false"` 문자열이 참으로 읽히면 삭제·만료가 뒤집힌다 (#760 리뷰).
pub fn flag_on(v: Option<&Value>) -> bool {
    match v {
        Some(Value::String(s)) => !s.is_empty() && s != "false",
        other => truthy(other),
    }
}

/// `volatile = any(x.get("future") for x in law["articles"])`
pub fn volatile(law: &Value) -> bool {
    law.get("articles").and_then(|a| a.as_array()).map(|a| a.iter().any(|x| flag_on(x.get("future")))).unwrap_or(false)
}

/// 캐시 읽기. `Ok(None)` 은 파이썬의 `FileNotFoundError`/`ValueError`(다시 분석), `Err` 는 그 밖의 예외(법령 오류).
///
/// `_meta` 는 참 거짓이 아니라 **리터럴 `true`** 여야 하고(`"false"` 문자열 거부), 쓰인 행 수(`rows`)와
/// 마지막 줄바꿈으로 절단을 가른다 (#760).
fn read_cache(path: &Path, law: &Value, version: &str, sig: &str) -> R<Option<Vec<Value>>> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("OSError: {e}")),
    };
    let mut rd = BufReader::new(f);
    let mut line = Vec::new();
    rd.read_until(b'\n', &mut line).map_err(|e| format!("OSError: {e}"))?;
    if line.last() != Some(&b'\n') {
        return Ok(None); // 메타 줄도 끝나지 않은 잘린 파일
    }
    let meta: Value = match serde_json::from_slice(&line) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let mo = match &meta {
        Value::Object(o) => o,
        _ => return Ok(None),
    };
    if mo.get("_meta") != Some(&Value::Bool(true)) || flag_on(mo.get("volatile")) {
        return Ok(None);
    }
    let sha = key(law, "sha256")?;
    if mo.get("sha256") != Some(sha)
        || mo.get("version").and_then(|v| v.as_str()) != Some(version)
        || mo.get("ast").and_then(|v| v.as_str()) != Some(sig)
    {
        return Ok(None);
    }
    // `rows` 가 없거나 정수가 아니면(구버전·손상 메타) 행 수 대조를 건너뛰지 않고 다시 분석한다 (#760 리뷰)
    let Some(expect_rows) = mo.get("rows").and_then(|v| v.as_u64()) else {
        return Ok(None);
    };
    let mut res = vec![];
    let mut truncated = false;
    loop {
        line.clear();
        let n = rd.read_until(b'\n', &mut line).map_err(|e| format!("OSError: {e}"))?;
        if n == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            truncated = true;
            break;
        }
        match serde_json::from_slice::<Value>(&line) {
            Ok(v) => res.push(v),
            Err(_) => return Ok(None),
        }
    }
    // 줄 경계에서 잘린 캐시는 행 수가 메타와 다르다(메타만 남은 경우 포함, #760)
    if truncated {
        return Ok(None);
    }
    if expect_rows != res.len() as u64 {
        return Ok(None);
    }
    Ok(Some(res))
}

/// 작업자 하나의 결과 (`_worker` 가 돌려주는 것에서 부모가 쓰는 것)
pub struct WorkOut {
    pub st: Option<Value>,
    pub shard_lines: Vec<(&'static str, u32, Vec<u8>)>,
    pub typing: Vec<Value>,
    pub expired: [(&'static str, i64); 5],
    pub cached: bool,
    pub err: Option<String>,
}

/// `absorb` 의 샤드 줄: norms → qtys → defs → dls.
/// 효력 기한이 지난 조항(#214, #643): 규범은 표지를 단 채 보내고, 수치·정의·기한·법률유보(typing)는 여기서 빼고 집계한다.
pub fn shard_lines(r: &klaw_rec::rec::Records, style: Style) -> R<(Vec<(&'static str, u32, Vec<u8>)>, [(&'static str, i64); 5])> {
    let g = |v: &Value, k: &str| -> R<String> { Ok(klaw_rec::text::py_str(key(v, k)?)) };
    // `expired: false`·`null` 은 만료가 아니다: 키의 존재가 아니라 참값으로 가른다 (#760)
    let is_exp = |x: &Value| flag_on(x.get("expired"));
    let count_exp = |rows: &[Value]| rows.iter().filter(|x| is_exp(x)).count() as i64;
    let exp = [
        ("norm", count_exp(&r.norms)),
        ("qty", count_exp(&r.qtys)),
        ("def", count_exp(&r.defs)),
        ("deadline", count_exp(&r.dls)),
        ("typing", count_exp(&r.typing)),
    ];
    let mut out = Vec::with_capacity(r.norms.len() + r.qtys.len() + r.defs.len() + r.dls.len());
    for n in &r.norms {
        out.push(("norm", klaw_rec::shard_of(&format!("{}|{}|{}", g(n, "fam")?, g(n, "subj")?, g(n, "act")?)), pyjson::line(n, style)));
    }
    for q in &r.qtys {
        if !is_exp(q) {
            out.push(("qty", klaw_rec::shard_of(&format!("{}|{}|{}|{}", g(q, "fam")?, g(q, "subj")?, g(q, "act")?, g(q, "kind")?)), pyjson::line(q, style)));
        }
    }
    for d in &r.defs {
        if !is_exp(d) {
            out.push(("def", klaw_rec::shard_of(&format!("{}|{}", g(d, "fam")?, g(d, "term")?)), pyjson::line(d, style)));
        }
    }
    for d in &r.dls {
        if !is_exp(d) {
            out.push(("dl", klaw_rec::shard_of(&g(d, "fam")?), pyjson::line(d, style)));
        }
    }
    Ok((out, exp))
}

pub struct Env<'a> {
    pub sem_dir: &'a Path,
    pub version: &'a str,
    pub style: Style,
    pub chains: Option<&'a Map<String, Value>>,
    pub knp: Option<&'a KnpTable>,
    pub ord_deleg: Option<&'a std::sync::Arc<klaw_rec::rec::OrdDeleg>>,
    /// 법령별 레코드 캐시(#180): 다시 분석한 법령(todo)의 (st, recs) 를 sem/_rec/<법령>.pkl 로 쓴다
    pub rec: Option<RecOut<'a>>,
}

pub struct RecOut<'a> {
    pub dir: &'a Path,
    pub ver: &'a klaw_rec::recpkl::P,
    pub todo: &'a std::collections::HashSet<String>,
}

fn work_inner(law: &Value, env: &Env) -> R<WorkOut> {
    let id = klaw_rec::text::py_str(key(law, "id")?);
    // id 는 캐시 파일 이름이 된다: 경로를 벗어나는 id 는 법령 오류로 돌려준다 (#760)
    crate::check_law_id(&id)?;
    let path = env.sem_dir.join(format!("{id}.jsonl"));
    let vol = volatile(law);
    // 레코드 캐시 히트(#383): !vol 이고 todo 에 없으면 sem/<id>.jsonl 역직렬화와 process_rows 를 건너뛰고 즉시 복원한다.
    if !vol {
        if let Some(r) = &env.rec {
            if !r.todo.contains(&id) {
                let cs = klaw_rec::recpkl::ctx_sig(law, env.chains, env.ord_deleg)?;
                if let Some((st, recs)) = klaw_rec::recpkl::read_rec(r.dir, r.ver, law, &cs)? {
                    let (lines, exp) = shard_lines(&recs, env.style)?;
                    let active_typing = recs
                        .typing
                        .into_iter()
                        .filter(|t| !flag_on(t.get("expired")))
                        .collect();
                    return Ok(WorkOut {
                        st: Some(st),
                        shard_lines: lines,
                        typing: active_typing,
                        expired: exp,
                        cached: true,
                        err: None,
                    });
                }
            }
        }
    }
    let sig = law_input_sig(law);
    let mut cached = false;
    let mut processed = None;
    if !vol {
        match read_cache(&path, law, env.version, &sig)? {
            Some(cached_res) => {
                match klaw_rec::process_rows(law, &cached_res, env.chains, env.knp, env.ord_deleg) {
                    Ok(pair) => {
                        cached = true;
                        processed = Some(pair);
                    }
                    Err(_) => {
                        // 검증 전에 잘못 기록된 오염 캐시는 폐기하고 재분석한다 (#490).
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
            None => {
                // 버전·해시 불일치 또는 손상된 기존 캐시 파일이 재분석 실패 뒤에도 남지 않도록 미리 제거한다 (#490).
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    let (st, recs) = match processed {
        Some(pair) => pair,
        None => {
            let sha = key(law, "sha256")?.clone();
            let res = sem_law(law)?;
            let pair = klaw_rec::process_rows(law, &res, env.chains, env.knp, env.ord_deleg)?;
            let mut meta = Map::new();
            meta.insert("_meta".into(), Value::Bool(true));
            meta.insert("sha256".into(), sha);
            meta.insert("version".into(), Value::String(env.version.into()));
            meta.insert("ast".into(), Value::String(sig));
            // 행 수를 적어 두면 줄 경계에서 잘린 캐시를 다음 실행이 알아챈다 (#760)
            meta.insert("rows".into(), Value::from(res.len() as u64));
            if vol {
                meta.insert("volatile".into(), Value::Bool(true));
            }
            // 임시 파일 이름은 실행·호출마다 고유하다(같은 id 동시 실행 경합과 미리 놓은 심볼릭 링크 회피, #760)
            let mut tmp = path.clone().into_os_string();
            tmp.push(format!(".tmp-{}-{}", std::process::id(), next_tmp_seq()));
            let write_res = (|| -> R<()> {
                let f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp)
                    .map_err(|e| format!("OSError: {e}"))?;
                let mut f = std::io::BufWriter::new(f);
                f.write_all(&pyjson::line(&Value::Object(meta), env.style))
                    .map_err(|e| e.to_string())?;
                let mut buf = Vec::with_capacity(512);
                for r in &res {
                    buf.clear();
                    pyjson::write(&mut buf, r, env.style);
                    buf.push(b'\n');
                    f.write_all(&buf).map_err(|e| e.to_string())?;
                }
                f.flush().map_err(|e| e.to_string())?;
                let file = f.into_inner().map_err(|e| e.to_string())?;
                file.sync_all().map_err(|e| format!("OSError: {e}"))?;
                std::fs::rename(&tmp, &path).map_err(|e| format!("OSError: {e}"))?;
                Ok(())
            })();
            if let Err(e) = write_res {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            pair
        }
    };
    if let Some(r) = &env.rec {
        if r.todo.contains(&id) {
            let cs = klaw_rec::recpkl::ctx_sig(law, env.chains, env.ord_deleg)?;
            klaw_rec::recpkl::write_rec(r.dir, r.ver, law, cs, &st, &recs)?;
        }
    }
    let (lines, exp) = shard_lines(&recs, env.style)?;
    let active_typing = recs
        .typing
        .into_iter()
        .filter(|t| !flag_on(t.get("expired")))
        .collect();
    Ok(WorkOut { st: Some(st), shard_lines: lines, typing: active_typing, expired: exp, cached, err: None })
}

/// 캐시 임시 파일 이름에 붙일 실행 안 순번 (#760)
fn next_tmp_seq() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

/// `_worker((law, out, ctx))`. 실패한 법령은 err 만 채운다(파이썬은 `f"{type(e).__name__}: {e}"`).
///
/// 캐시 삭제는 데이터 오류일 때만 한다. 일시적인 입출력 오류로 캐시를 잃지 않게 하기 위해서다 (#760).
pub fn worker(law: &Value, env: &Env) -> WorkOut {
    match work_inner(law, env) {
        Ok(w) => w,
        Err(e) => {
            if let Ok(id_v) = key(law, "id") {
                let id = klaw_rec::text::py_str(id_v);
                if !e.starts_with("OSError") && crate::check_law_id(&id).is_ok() {
                    let _ = std::fs::remove_file(env.sem_dir.join(format!("{id}.jsonl")));
                    if let Some(r) = &env.rec {
                        let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(r.dir, &id));
                    }
                }
            }
            WorkOut {
                st: None,
                shard_lines: vec![],
                typing: vec![],
                expired: [("norm", 0), ("qty", 0), ("def", 0), ("deadline", 0), ("typing", 0)],
                cached: false,
                err: Some(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::{HashMap, HashSet};

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "klaw_sem_760_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sem")).unwrap();
        d
    }

    fn good_law() -> Value {
        json!({
            "id": "C760",
            "name": "캐시시험법",
            "kind": "법률",
            "sha256": "sha760",
            "articles": [{"code": 1000, "text": "제1조(목적) 시장은 계획을 수립하여야 한다.", "paras": []}]
        })
    }

    fn env_of<'a>(sem_dir: &'a Path, version: &'a str) -> Env<'a> {
        Env { sem_dir, version, style: Style::Std, chains: None, knp: None, ord_deleg: None, rec: None }
    }

    /// #760: 캐시 메타의 `_meta` 가 `"false"` 문자열이여도 참으로 읽혔다.
    #[test]
    fn issue_760_cache_meta_string_false_is_not_accepted() {
        let d = tmp_dir("meta_false");
        let sem = d.join("sem");
        let law = good_law();
        let sig = law_input_sig(&law);
        let body = format!(
            "{}\n{}\n",
            json!({"_meta": "false", "sha256": "sha760", "version": "v1", "ast": sig}),
            json!({"law": "C760", "art": 1000, "para": 0, "item": 0, "mok": 0, "unit": "article", "ok": true, "readings": 1, "ir": []})
        );
        std::fs::write(sem.join("C760.jsonl"), body).unwrap();
        let w = worker(&law, &env_of(&sem, "v1"));
        assert!(w.err.is_none(), "{:?}", w.err);
        assert!(!w.cached, "`_meta: \"false\"` 캐시를 히트로 치면 안 됨");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: 행 수·완결성 대조가 없어 줄 경계에서 절단된 캐시가 그대로 수용되었다.
    #[test]
    fn issue_760_truncated_cache_is_reanalyzed() {
        let d = tmp_dir("trunc");
        let sem = d.join("sem");
        let law = good_law();
        std::fs::write(sem.join("C760.jsonl"), "").unwrap();
        let first = worker(&law, &env_of(&sem, "v1"));
        assert!(first.err.is_none(), "{:?}", first.err);
        assert!(!first.cached, "첫 실행은 분석해야 함");
        let body = std::fs::read_to_string(sem.join("C760.jsonl")).unwrap();
        let mut lines: Vec<&str> = body.lines().collect();
        assert!(lines.len() > 1, "캐시에 데이터 줄이 있어야 함: {body}");
        let meta: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(meta["rows"], json!((lines.len() - 1) as u64), "메타에 행 수가 적혀야 함: {body}");

        let hit = worker(&law, &env_of(&sem, "v1"));
        assert!(hit.err.is_none(), "{:?}", hit.err);
        assert!(hit.cached, "행 수가 맞는 캐시는 히트여야 함");

        // 줄 경계에서 한 줄이 잘린 캐시는 다시 분석해야 한다.
        lines.pop();
        std::fs::write(sem.join("C760.jsonl"), format!("{}\n", lines.join("\n"))).unwrap();
        let miss = worker(&law, &env_of(&sem, "v1"));
        assert!(miss.err.is_none(), "{:?}", miss.err);
        assert!(!miss.cached, "절단된 캐시를 받아들이면 안 됨");

        // 메타만 남은 캐시도 마찬가지다.
        std::fs::write(sem.join("C760.jsonl"), format!("{}\n", lines[0])).unwrap();
        let miss2 = worker(&law, &env_of(&sem, "v1"));
        assert!(!miss2.cached, "메타만 있는 캐시를 받아들이면 안 됨");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: `sem_law` 는 호의 `deleted` 를 보지 않아 본문이 `삭제`인 호의 목이 그대로 분석되었다.
    #[test]
    fn issue_760_deleted_item_skips_its_subitems() {
        let law = json!({
            "id": "D760",
            "name": "삭제시험법",
            "kind": "법률",
            "articles": [{
                "code": 1000,
                "text": "",
                "paras": [{
                    "no": 1,
                    "text": "① 다음 각 호의 어느 하나에 해당하는 자는 신고하여야 한다.",
                    "items": [
                        {"no": 1000, "text": "1. 삭제", "deleted": true, "subs": [{"no": 1, "text": "가. 시장은 신고하여야 한다."}]},
                        {"no": 2000, "text": "2. 시장은 등록하여야 한다."}
                    ]
                }]
            }]
        });
        let rows = sem_law(&law).expect("sem_law");
        let items: Vec<i64> = rows
            .iter()
            .filter(|r| r.get("unit").and_then(|v| v.as_str()) == Some("mok"))
            .map(|r| r.get("item").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect();
        assert!(items.is_empty(), "삭제된 호의 목이 분석되면 안 됨: {rows:?}");
    }

    /// #760: 샤드 단계는 `expired` 키의 존재만으로 만료를 판정해 `expired: false` 행을 뺐다.
    #[test]
    fn issue_760_expired_false_row_is_not_expired() {
        let recs = klaw_rec::rec::Records {
            norms: vec![],
            qtys: vec![
                json!({"fam": "가", "subj": "을", "act": "병", "kind": "수치", "expired": false}),
                json!({"fam": "가", "subj": "을", "act": "병", "kind": "수치", "expired": null}),
                json!({"fam": "가", "subj": "을", "act": "병", "kind": "수치", "expired": [2020, 1, 1]}),
            ],
            defs: vec![],
            typing: vec![],
            dls: vec![],
            qty_dropped: 0,
            local_reserve: indexmap::IndexMap::new(),
        };
        let (lines, exp) = shard_lines(&recs, Style::Std).unwrap();
        let qty = lines.iter().filter(|(k, _, _)| *k == "qty").count();
        assert_eq!(qty, 2, "`expired: false`·`null` 행은 샤드로 나가야 함: {lines:?}");
        let exp_qty = exp.iter().find(|(k, _)| *k == "qty").map(|(_, n)| *n).unwrap_or(0);
        assert_eq!(exp_qty, 1, "실제로 만료된 행만 집계해야 함");
    }

    /// #760: 캐시 임시 파일 이름이 고정이라 미리 놓은 심볼릭 링크를 따라 밖 파일을 절삭할 수 있었다.
    #[test]
    fn issue_760_cache_write_does_not_follow_preexisting_tmp_symlink() {
        let d = tmp_dir("symlink");
        let sem = d.join("sem");
        let outside = d.join("outside.txt");
        std::fs::write(&outside, "보존되어야 하는 내용\n").unwrap();
        std::os::unix::fs::symlink(&outside, sem.join("C760.jsonl.tmp")).unwrap();
        let w = worker(&good_law(), &env_of(&sem, "v1"));
        assert!(w.err.is_none(), "{:?}", w.err);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "보존되어야 하는 내용\n", "심볼릭 링크 너머 파일이 절삭됨");
        assert!(sem.join("C760.jsonl").is_file(), "캐시가 쓰이지 않음");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: 워커 오류 시 sem 캐시를 무조건 지워 일시적 입출력 오류에도 캐시가 사라졌다.
    #[test]
    fn issue_760_transient_io_error_keeps_existing_cache() {
        let d = tmp_dir("ioerr");
        let sem = d.join("sem");
        let law = good_law();
        let sig = law_input_sig(&law);
        let cached = format!(
            "{}\n{}\n",
            json!({"_meta": true, "sha256": "sha760", "version": "v1", "ast": sig, "rows": 1}),
            json!({"law": "C760", "art": 1000, "para": 0, "item": 0, "mok": 0, "unit": "article", "ok": true, "readings": 1, "ir": []})
        );
        let p = sem.join("C760.jsonl");
        std::fs::write(&p, &cached).unwrap();
        // 다른 버전으로 돌려 캐시가 무효가 되게 하고, 디렉터리를 읽기 전용으로 만들어 쓰기를 실패시킨다.
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&sem).unwrap().permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(&sem, perms).unwrap();
        let w = worker(&law, &env_of(&sem, "v2"));
        let mut perms = std::fs::metadata(&sem).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&sem, perms).unwrap();
        assert!(w.err.is_some(), "쓰기 실패는 오류로 보고되어야 함");
        assert!(p.exists(), "일시적 입출력 오류로 기존 캐시를 지우면 안 됨");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), cached);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: `v_to_json` 이 중복 dict 열쇠를 덮어썼다.
    #[test]
    fn issue_760_v_to_json_rejects_duplicate_dict_keys() {
        let v = V::Dict(vec![("a".into(), V::Int(1.into())), ("a".into(), V::Int(2.into()))]);
        assert!(v_to_json(v).is_err(), "중복 dict 열쇠는 오류여야 함");
    }

    /// #760: `law_input_sig` 가 객체 아닌 법령을 빈 객체로 해시해 서로 다른 입력이 같은 서명이 되었다.
    #[test]
    fn issue_760_law_input_sig_distinguishes_non_object() {
        assert_ne!(law_input_sig(&json!("x")), law_input_sig(&json!({})), "비객체 입력이 빈 객체와 같은 서명");
        assert_ne!(law_input_sig(&json!([])), law_input_sig(&json!({})));
    }

    #[test]
    fn issue_643_expired_typing_excluded_and_counted_in_fresh_and_cached() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_sem_643_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sem_dir = dir.join("sem");
        let rec_dir = sem_dir.join("_rec");
        std::fs::create_dir_all(&rec_dir).unwrap();

        let law = json!({
            "id": "E643",
            "name": "테스트법 시행령",
            "kind": "대통령령",
            "sha256": "abc643",
            "expired": [[1000, 0, 0, [2020, 1, 1], true]],
            "articles": [
                {
                    "code": 1000,
                    "text": "제1조(만료 의무) 사업자는 영업비밀을 신고하여야 한다.",
                    "paras": []
                },
                {
                    "code": 2000,
                    "text": "제2조(현행 의무) 사업자는 시설현황을 보고하여야 한다.",
                    "paras": []
                }
            ]
        });

        let rec_ver = klaw_rec::recpkl::P::Int(1);
        let mut todo_all = HashSet::new();
        todo_all.insert("E643".to_string());
        let env_fresh = Env {
            sem_dir: &sem_dir,
            version: "test-v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: Some(RecOut { dir: &rec_dir, ver: &rec_ver, todo: &todo_all }),
        };
        let w1 = worker(&law, &env_fresh);
        assert!(w1.err.is_none(), "fresh err: {:?}", w1.err);
        assert_eq!(w1.typing.len(), 1, "만료 조문은 typing에서 제외돼야 함: {:?}", w1.typing);
        assert_eq!(w1.typing[0]["art"], json!(2000));
        assert!(w1.typing[0].get("expired").is_none());
        let exp1: HashMap<&str, i64> = w1.expired.into_iter().collect();
        assert_eq!(exp1.get("typing"), Some(&1), "expired_records[typing] 누락: {:?}", exp1);

        // 2차 실행: recpkl 캐시 히트 경로에서도 동일하게 만료 typing 제외·집계
        let empty_todo = HashSet::new();
        let env_cached = Env {
            sem_dir: &sem_dir,
            version: "test-v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: Some(RecOut { dir: &rec_dir, ver: &rec_ver, todo: &empty_todo }),
        };
        let w2 = worker(&law, &env_cached);
        assert!(w2.err.is_none(), "cached err: {:?}", w2.err);
        assert!(w2.cached, "recpkl 캐시 히트 기대");
        assert_eq!(w2.typing.len(), 1, "캐시 히트에서도 만료 typing 제외돼야 함: {:?}", w2.typing);
        assert_eq!(w2.typing[0]["art"], json!(2000));
        let exp2: HashMap<&str, i64> = w2.expired.into_iter().collect();
        assert_eq!(exp2.get("typing"), Some(&1));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_640_sem_law_to_records_end_to_end() {
        let law = json!({
            "id": "L640",
            "name": "전력망법",
            "kind": "법률",
            "org": "",
            "articles": [
                {
                    "code": 2000,
                    "text": "",
                    "paras": [
                        {
                            "no": 1,
                            "text": "① 이 항에서 사용하는 용어의 뜻은 다음과 같다.",
                            "items": [
                                {"no": 1000, "text": "1. \"전용구역\"이란 제1항의 관할 구역을 말한다."},
                                {"no": 2000, "text": "2. \"단서시설\"이란 토지에 정착하는 영구 구조물을 말한다. 다만, 임시천막은 제외한다."}
                            ]
                        },
                        {
                            "no": 2,
                            "text": "② 이 법에서 \"전역용어\"란 국가 전력망 설비를 말한다.",
                            "items": []
                        },
                        {
                            "no": 3,
                            "text": "③ 이 법에서 무인용어란 지역 배전망 설비를 말한다.",
                            "items": []
                        }
                    ]
                }
            ]
        });
        let rows = sem_law(&law).expect("sem_law");
        let (_st, recs) = klaw_rec::process_rows(&law, &rows, None, None, None).expect("process_rows");
        let by_term: HashMap<String, (&str, &str)> = recs
            .defs
            .iter()
            .map(|d| {
                (
                    d["term"].as_str().unwrap().to_string(),
                    (d["scope"].as_str().unwrap(), d["scope_key"].as_str().unwrap()),
                )
            })
            .collect();
        assert_eq!(by_term.get("전용구역"), Some(&("항", "L640:2000:1")), "defs: {:?}", recs.defs);
        assert_eq!(by_term.get("단서시설"), Some(&("항", "L640:2000:1")), "defs: {:?}", recs.defs);
        assert_eq!(by_term.get("전역용어"), Some(&("법", "")), "defs: {:?}", recs.defs);
        assert_eq!(by_term.get("무인용어"), Some(&("법", "")), "defs: {:?}", recs.defs);
    }

    /// #760 리뷰: 캐시 메타 `rows` 가 없거나 비정수면 행 수 대조를 건너뛰어 절단 캐시가 수용됐다.
    #[test]
    fn issue_760_cache_rows_must_be_integer() {
        for rows in [json!("1"), json!(1.0), json!(-1), Value::Null] {
            let d = tmp_dir("rows_bad");
            let sem = d.join("sem");
            let law = good_law();
            let sig = law_input_sig(&law);
            let mut meta = json!({"_meta": true, "sha256": "sha760", "version": "v1", "ast": sig});
            if !rows.is_null() {
                meta["rows"] = rows.clone();
            }
            let body = format!(
                "{}\n{}\n",
                meta,
                json!({"law": "C760", "art": 1000, "para": 0, "item": 0, "mok": 0, "unit": "article", "ok": true, "readings": 1, "ir": []})
            );
            std::fs::write(sem.join("C760.jsonl"), body).unwrap();
            let w = worker(&law, &env_of(&sem, "v1"));
            assert!(w.err.is_none(), "rows={rows}: {:?}", w.err);
            assert!(!w.cached, "rows={rows} 인 캐시를 히트로 치면 안 됨");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// #760 리뷰: `deleted: "false"`·`expired: "false"` 문자열이 참으로 읽혀 삭제·만료가 뒤집혔다.
    #[test]
    fn issue_760_string_false_flags_are_not_true() {
        assert!(!flag_on(Some(&json!("false"))));
        assert!(flag_on(Some(&json!(true))));
        assert!(flag_on(Some(&json!([2020, 1, 1]))), "만료 날짜 배열은 참이어야 함");
        let law = json!({
            "id": "F760", "sha256": "x",
            "articles": [{"code": 1000, "deleted": "false", "future": "false",
                "text": "제1조(목적) 시장은 계획을 수립하여야 한다.", "paras": []}]
        });
        let rows = sem_law(&law).expect("sem_law");
        assert!(!rows.is_empty(), "`deleted: \"false\"` 조문이 분석에서 빠지면 안 됨");
        assert!(!volatile(&law));
    }
}

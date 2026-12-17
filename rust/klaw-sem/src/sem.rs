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
    let mut m = Map::new();
    if let Some(o) = law.as_object() {
        for (k, v) in o {
            if k != "file" && k != "expired" {
                m.insert(k.clone(), v.clone());
            }
        }
    }
    let b = pyjson::sorted_std_bytes(&Value::Object(m));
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
        V::List(xs) => Value::Array(xs.into_iter().map(v_to_json).collect::<R<Vec<_>>>()?),
        V::Dict(es) => {
            let mut m = Map::with_capacity(es.len());
            for (k, x) in es {
                m.insert(k, v_to_json(x)?);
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
        if truthy(art.get("deleted")) || truthy(art.get("future")) {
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
            if truthy(para.get("deleted")) {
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
                if !t.is_empty() && t != "삭제" {
                    let (ok, mut r) = ksem_front::analyze_item(itext);
                    r.set("ok", V::Bool(ok));
                    r.set("text", V::Str(t));
                    put(&mut out, r, id, a, pno, key(it, "no")?, &zero, "item")?;
                }
                let subs = match it.get("subs") {
                    None => continue,
                    Some(Value::Array(s)) => s,
                    Some(_) => return Err("TypeError: subs is not a list".into()),
                };
                for sub in subs {
                    let stext = text_of(sub)?;
                    let t = ksem_front::clean(stext, false);
                    if !t.is_empty() && t != "삭제" {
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

/// `volatile = any(x.get("future") for x in law["articles"])`
pub fn volatile(law: &Value) -> bool {
    law.get("articles").and_then(|a| a.as_array()).map(|a| a.iter().any(|x| truthy(x.get("future")))).unwrap_or(false)
}

/// 캐시 읽기. `Ok(None)` 은 파이썬의 `FileNotFoundError`/`ValueError`(다시 분석), `Err` 는 그 밖의 예외(법령 오류).
fn read_cache(path: &Path, law: &Value, version: &str, sig: &str) -> R<Option<Vec<Value>>> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("OSError: {e}")),
    };
    let mut rd = BufReader::new(f);
    let mut line = Vec::new();
    rd.read_until(b'\n', &mut line).map_err(|e| format!("OSError: {e}"))?;
    let meta: Value = match serde_json::from_slice(&line) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let mo = match &meta {
        Value::Object(o) => o,
        _ => return Ok(None),
    };
    if !truthy(mo.get("_meta")) || truthy(mo.get("volatile")) {
        return Ok(None);
    }
    let sha = key(law, "sha256")?;
    if mo.get("sha256") != Some(sha)
        || mo.get("version").and_then(|v| v.as_str()) != Some(version)
        || mo.get("ast").and_then(|v| v.as_str()) != Some(sig)
    {
        return Ok(None);
    }
    let mut res = vec![];
    loop {
        line.clear();
        let n = rd.read_until(b'\n', &mut line).map_err(|e| format!("OSError: {e}"))?;
        if n == 0 {
            break;
        }
        match serde_json::from_slice::<Value>(&line) {
            Ok(v) => res.push(v),
            Err(_) => return Ok(None),
        }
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
    let count_exp = |rows: &[Value]| rows.iter().filter(|x| x.get("expired").is_some()).count() as i64;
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
        if q.get("expired").is_none() {
            out.push(("qty", klaw_rec::shard_of(&format!("{}|{}|{}|{}", g(q, "fam")?, g(q, "subj")?, g(q, "act")?, g(q, "kind")?)), pyjson::line(q, style)));
        }
    }
    for d in &r.defs {
        if d.get("expired").is_none() {
            out.push(("def", klaw_rec::shard_of(&format!("{}|{}", g(d, "fam")?, g(d, "term")?)), pyjson::line(d, style)));
        }
    }
    for d in &r.dls {
        if d.get("expired").is_none() {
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
                        .filter(|t| t.get("expired").is_none())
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
            if vol {
                meta.insert("volatile".into(), Value::Bool(true));
            }
            let mut tmp = path.clone().into_os_string();
            tmp.push(".tmp");
            let write_res = (|| -> R<()> {
                let mut f = std::io::BufWriter::new(
                    std::fs::File::create(&tmp).map_err(|e| format!("OSError: {e}"))?,
                );
                f.write_all(&pyjson::line(&Value::Object(meta), env.style))
                    .map_err(|e| e.to_string())?;
                let mut buf = Vec::with_capacity(512);
                for r in &res {
                    buf.clear();
                    pyjson::write(&mut buf, r, env.style);
                    buf.push(b'\n');
                    f.write_all(&buf).map_err(|e| e.to_string())?;
                }
                f.into_inner().map_err(|e| e.to_string())?;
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
        .filter(|t| t.get("expired").is_none())
        .collect();
    Ok(WorkOut { st: Some(st), shard_lines: lines, typing: active_typing, expired: exp, cached, err: None })
}

/// `_worker((law, out, ctx))`. 실패한 법령은 err 만 채운다(파이썬은 `f"{type(e).__name__}: {e}"`).
pub fn worker(law: &Value, env: &Env) -> WorkOut {
    match work_inner(law, env) {
        Ok(w) => w,
        Err(e) => {
            if let Ok(id_v) = key(law, "id") {
                let id = klaw_rec::text::py_str(id_v);
                let _ = std::fs::remove_file(env.sem_dir.join(format!("{id}.jsonl")));
                if let Some(r) = &env.rec {
                    let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(r.dir, &id));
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
}

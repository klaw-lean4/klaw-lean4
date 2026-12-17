//! klaw-rec: `ksem/ksemcheck.py` 의 레코드 추출(`_worker` 가 문장 분석 뒤에 하는 일)을 Rust 로 옮긴 것.
//!
//! 입력은 파이썬(또는 문장 파서 포팅)이 쓴 `OUT/sem/<law_id>.jsonl`(첫 줄 `_meta`, 그다음 IR 한 줄씩)과
//! 법령 dict, 위임 사슬(`delegation_chains`), 명사구 층 표(`knp.analyze` 결과)다.
//! 법령마다 `(st, recs)` 를 내고, 샤드 줄(`{norm,qty,def,dl}-NN.jsonl`)을 `run_sem.absorb` 와 같은 바이트로 쓴다.

pub mod pyre;
pub mod qty;
pub mod rec;
pub mod recpkl;
pub mod stats;
pub mod text;
pub mod util;

use md5::{Digest, Md5};
use rec::{law_ctx, law_records, KnpTable, Records};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use util::*;

pub const NSHARD: u32 = 64;

/// `shard_of(key)`: `int(md5(key).hexdigest()[:8], 16) % NSHARD`
pub fn shard_of(key: &str) -> u32 {
    let d = Md5::digest(key.as_bytes());
    let v = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
    v % NSHARD
}

/// `_dumps_bytes_line(obj)` (orjson: 빈칸 없는 구분자, 비 ASCII 그대로, 제어 문자만 이스케이프 — serde_json 과 같다)
pub fn dumps_line(v: &Value) -> Vec<u8> {
    let mut b = serde_json::to_vec(v).expect("json");
    b.push(b'\n');
    b
}

pub struct LawOut {
    pub id: Value,
    pub st: Option<Value>,
    pub recs: Option<Records>,
    pub err: Option<String>,
}

impl LawOut {
    pub fn to_json(&self) -> Value {
        let recs = match &self.recs {
            Some(r) => json!([r.norms, r.qtys, r.defs, r.typing, r.dls]),
            None => json!([[], [], [], [], []]),
        };
        json!({"id": self.id, "st": self.st, "recs": recs, "err": self.err})
    }
}

/// sem 캐시 읽기. `_meta` 의 sha256 이 법령의 것과 다르거나(있을 때) version 이 다르면(주었을 때) 오류.
pub fn read_sem(path: &std::path::Path, law: &Value, version: Option<&str>) -> R<Vec<Value>> {
    let f = std::fs::File::open(path).map_err(|e| format!("sem cache {}: {e}", path.display()))?;
    let mut rd = BufReader::new(f);
    let mut line = String::new();
    rd.read_line(&mut line).map_err(|e| e.to_string())?;
    let meta: Value = serde_json::from_str(&line).map_err(|e| format!("sem meta: {e}"))?;
    if !truthy(meta.get("_meta")) {
        return Err("sem cache: no _meta".into());
    }
    if let Some(sha) = law.get("sha256") {
        if meta.get("sha256") != Some(sha) {
            return Err("sem cache: sha256 mismatch".into());
        }
    }
    if let Some(v) = version {
        if meta.get("version").and_then(|x| x.as_str()) != Some(v) {
            return Err("sem cache: version mismatch".into());
        }
    }
    let mut res = vec![];
    for l in rd.lines() {
        let l = l.map_err(|e| e.to_string())?;
        res.push(serde_json::from_str(&l).map_err(|e| format!("sem row: {e}"))?);
    }
    Ok(res)
}

/// `_worker` 의 sem 뒤 부분: law_ctx → law_records → _stats (+ qty_drop)
pub fn process_rows(
    law: &Value,
    res: &[Value],
    chains: Option<&serde_json::Map<String, Value>>,
    knp: Option<&KnpTable>,
    ord_deleg: Option<&std::sync::Arc<rec::OrdDeleg>>,
) -> R<(Value, Records)> {
    let ctx = law_ctx(law, chains, ord_deleg)?;
    let recs = law_records(law, res, &ctx, knp)?;
    let st = stats::stats(law, res, ctx.level, recs.qty_dropped, &recs.local_reserve)?;
    Ok((st, recs))
}

pub fn process_law(
    law: &Value,
    sem_dir: &std::path::Path,
    version: Option<&str>,
    chains: Option<&serde_json::Map<String, Value>>,
    knp: Option<&KnpTable>,
    ord_deleg: Option<&std::sync::Arc<rec::OrdDeleg>>,
) -> LawOut {
    let id = law.get("id").cloned().unwrap_or(Value::Null);
    let path = sem_dir.join(format!("{}.jsonl", text::py_str(&id)));
    let r = read_sem(&path, law, version).and_then(|res| process_rows(law, &res, chains, knp, ord_deleg));
    match r {
        Ok((st, recs)) => LawOut { id, st: Some(st), recs: Some(recs), err: None },
        Err(e) => LawOut { id, st: None, recs: None, err: Some(e) },
    }
}

/// `absorb` 가 쓰는 샤드 줄: (종류, 샤드 번호, 바이트) 를 norms → qtys → defs → dls 순서로.
/// 효력 기한이 지난 조항(#214): 규범은 표지를 단 채 보내고, 수치·정의·기한은 여기서 뺀다.
pub fn shard_lines(r: &Records) -> R<Vec<(&'static str, u32, Vec<u8>)>> {
    let mut out = vec![];
    let g = |v: &Value, k: &str| -> R<String> { Ok(text::py_str(req(v, k)?)) };
    for n in &r.norms {
        out.push(("norm", shard_of(&format!("{}|{}|{}", g(n, "fam")?, g(n, "subj")?, g(n, "act")?)), dumps_line(n)));
    }
    for q in &r.qtys {
        if q.get("expired").is_none() {
            out.push(("qty", shard_of(&format!("{}|{}|{}|{}", g(q, "fam")?, g(q, "subj")?, g(q, "act")?, g(q, "kind")?)), dumps_line(q)));
        }
    }
    for d in &r.defs {
        if d.get("expired").is_none() {
            out.push(("def", shard_of(&format!("{}|{}", g(d, "fam")?, g(d, "term")?)), dumps_line(d)));
        }
    }
    for d in &r.dls {
        if d.get("expired").is_none() {
            out.push(("dl", shard_of(&g(d, "fam")?), dumps_line(d)));
        }
    }
    Ok(out)
}

/// knp 표 읽기: 줄마다 `{"text","ok","truncated","heads","keys"}`
pub fn read_knp(path: &std::path::Path) -> R<KnpTable> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut t = std::collections::HashMap::new();
    for l in BufReader::new(f).lines() {
        let l = l.map_err(|e| e.to_string())?;
        if l.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&l).map_err(|e| e.to_string())?;
        let strs = |x: &Value| -> R<Vec<String>> {
            x.as_array().ok_or("not a list")?.iter().map(|y| as_s(y).map(|z| z.to_string())).collect()
        };
        let heads = match v.get("heads") {
            Some(Value::Array(a)) => a.iter().map(strs).collect::<R<Vec<_>>>()?,
            _ => vec![],
        };
        let keys = match v.get("keys") {
            Some(k) => strs(k)?,
            None => vec![],
        };
        t.insert(
            as_s(req(&v, "text")?)?.to_string(),
            rec::Knp { ok: truthy(v.get("ok")), truncated: v.get("truncated").cloned().unwrap_or(Value::Bool(false)), heads, keys },
        );
    }
    Ok(KnpTable::from_table(t))
}

/// `--kiwi-model DIR` (와 `--kiwi-lib FILE`): 명사구 층을 표 없이 그 자리에서 klaw-knp(libkiwi)로 분석한다.
/// `--knp-templates FILE` 은 분석한 글의 템플릿을, `--knp-keep IDS.json`(법령 id 목록)이 있으면 그 법령의 글만 쓴다.
pub fn live_knp<S: std::hash::BuildHasher>(opt: &std::collections::HashMap<String, String, S>) -> Result<Option<KnpTable>, String> {
    let Some(model) = opt.get("kiwi-model") else { return Ok(None) };
    let an = klaw_knp::Analyzer::load(opt.get("kiwi-lib").map(|s| s.as_str()), Some(model))?;
    let keep = match opt.get("knp-keep") {
        Some(p) => {
            let v: Vec<String> = serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(p).map_err(|e| format!("knp-keep: {e}"))?))
                .map_err(|e| format!("knp-keep: {e}"))?;
            Some(v.into_iter().collect())
        }
        None => None,
    };
    Ok(Some(KnpTable::live(an, opt.contains_key("knp-templates"), keep)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shard_of_matches_python() {
        assert_eq!(shard_of("a|b|c"), 62);
        assert_eq!(shard_of("민법|채권자|이행|청구"), 56);
        assert_eq!(shard_of(""), 25);
    }

    #[test]
    fn quantities_like_python() {
        let (q, d) = qty::quantities_ex("위원의 임기는 1년 6개월 이내로 하며 3분의 2 이상, 5명 미만").unwrap();
        let got: Vec<String> = q.iter().map(|(k, v)| format!("{k} {} {:?} {} {}", v.lo, v.hi.as_ref().map(|h| h.to_string()), v.lo_o, v.hi_o)).collect();
        assert_eq!(got, vec!["month 0 Some(\"18\") false false", "person 0 Some(\"4\") false false", "ratio 2/3 None false false"]);
        assert_eq!(d, 0);
        let (q, d) = qty::quantities_ex("홍보 3명, 통계 1명").unwrap();
        assert!(q.is_empty());
        assert_eq!(d, 1);
    }

    #[test]
    fn conds_like_python() {
        let l = text::cond_lits("채무가 당사자쌍방의 책임없는 사유로 이행할 수 없게 된 경우").unwrap();
        assert_eq!(l, vec![("책임:채권자".to_string(), true), ("책임:채무자".to_string(), true), ("채무가이행할수없게".to_string(), false)]);
        assert_eq!(text::canon("공개하지"), "공개");
        assert_eq!(text::cond_atom("신고하지 아니한 경우"), ("신고".to_string(), true));
        // U+001C 는 파이썬에서 공백이다
        assert_eq!(text::canon("공개\u{1c}하지"), "공개");
    }

    #[test]
    fn case_records_isolate_fams_and_skip_qtys() {
        let law = json!({
            "id": "PREC99",
            "name": "판례 2025다1",
            "kind": "판례",
            "org": "",
            "doc": "prec",
            "level": 9,
            "case_atom": "사안: 판례 2025다1 (99)",
            "fams": ["갑법", "을법"],
            "articles": [{"code": 100_000_000, "title": "", "text": "", "deleted": false, "paras": [{"no": 1, "text": "피고는 30일 이내에 1억원을 지급하여야 한다.", "items": [], "deleted": false}]}]
        });
        let ctx = rec::law_ctx(&law, None, None).unwrap();
        assert!(ctx.fams.is_none(), "Case documents must not fan out into cited law fams");

        let rows = vec![json!({
            "law": "PREC99",
            "art": 200_000_000,
            "para": 1,
            "item": 0,
            "mok": 0,
            "sent": 1,
            "unit": "para",
            "role": "main",
            "ok": true,
            "text": "피고는 30일 이내에 1억원을 지급하여야 한다.",
            "refs": [],
            "readings": 1,
            "ir": [{
                "mod": "OBL",
                "subj": "피고",
                "act": "지급",
                "obj": "1억원",
                "args": ["30일 이내에"],
                "conds": [],
                "excs": []
            }]
        })];
        let (_st, recs) = process_rows(&law, &rows, None, None, None).unwrap();
        assert_eq!(recs.norms.len(), 1);
        assert_eq!(recs.norms[0].get("fam").and_then(|v| v.as_str()), Some("PREC99"));
        assert!(recs.qtys.is_empty(), "Case documents must not emit quantity conflict records");
        assert!(recs.defs.is_empty());
        assert!(recs.dls.is_empty());
    }

    #[test]
    fn quantities_compound_time_person_ranges_and_krw_work() {
        // #585: 시간+분 복합 단위, '인' 단위, 양끝 '부터~까지', '을 초과'
        let (q_hm, _) = qty::quantities_ex("회의는 1시간 30분 이내로 한다").unwrap();
        assert_eq!(q_hm.len(), 1);
        assert_eq!(q_hm[0].0, "minute");
        assert_eq!(q_hm[0].1.lo, num_bigint::BigInt::from(0).into());
        assert_eq!(q_hm[0].1.hi, Some(num_bigint::BigInt::from(90).into()));

        let (q_in, _) = qty::quantities_ex("위원은 15인 이내로 한다").unwrap();
        assert_eq!(q_in.len(), 1);
        assert_eq!(q_in[0].0, "person");
        assert_eq!(q_in[0].1.lo, num_bigint::BigInt::from(0).into());
        assert_eq!(q_in[0].1.hi, Some(num_bigint::BigInt::from(15).into()));

        let (q_rng, _) = qty::quantities_ex("15일부터 25일까지 제출한다").unwrap();
        assert_eq!(q_rng.len(), 1);
        assert_eq!(q_rng[0].0, "day");
        assert_eq!(q_rng[0].1.lo, num_bigint::BigInt::from(15).into());
        assert_eq!(q_rng[0].1.hi, Some(num_bigint::BigInt::from(25).into()));
        assert!(!q_rng[0].1.lo_o && !q_rng[0].1.hi_o);

        let (q_exc, _) = qty::quantities_ex("30일을 초과하여 보유할 수 없다").unwrap();
        assert_eq!(q_exc.len(), 1);
        assert_eq!(q_exc[0].0, "day");
        assert_eq!(q_exc[0].1.lo, num_bigint::BigInt::from(30).into());
        assert_eq!(q_exc[0].1.hi, None);
        assert!(q_exc[0].1.lo_o);

        // #603: 상위 단위 무원 복합 금액 ('1억 5,000만원', '1억 2천5백만원', '1만 500원') 및 제N조 보존
        for (txt, expected) in [
            ("사업자는 1억 5,000만원으로 납부한다.", 150_000_000i64),
            ("사업자는 2억 5,000만원으로 납부한다.", 250_000_000),
            ("사업자는 1억 500만원으로 납부한다.", 105_000_000),
            ("사업자는 1억 2천5백만원으로 납부한다.", 125_000_000),
            ("수수료는 1만 5,000원으로 한다.", 15_000),
            ("수수료는 1만 500원으로 한다.", 10_500),
            ("제1조 1억 5,000만원으로 한다.", 150_000_000),
        ] {
            let (qs, _) = qty::quantities_ex(txt).unwrap();
            assert_eq!(qs.len(), 1, "{txt}");
            assert_eq!(qs[0].0, "won", "{txt}");
            assert_eq!(qs[0].1.lo, num_bigint::BigInt::from(expected).into(), "{txt}");
            assert_eq!(qs[0].1.hi, Some(num_bigint::BigInt::from(expected).into()), "{txt}");
        }
    }

    #[test]
    fn deadlines_extract_haeya_and_item_units_with_ext_flag() {
        // #618: '~해야 한다' 종결형, 호('item') 단위, ext 표지 기록 및 folded 중복 배제
        let law = json!({
            "id": "L001",
            "name": "기한시험법",
            "kind": "법률",
            "org": "",
            "context": true,
            "articles": [{"code": 1000, "title": "", "text": "", "deleted": false, "paras": []}]
        });
        let rows = vec![
            json!({
                "law": "L001", "art": 1000, "para": 1, "item": 1000, "mok": 0, "sent": 0,
                "unit": "item", "role": "main", "ok": true,
                "text": "신청인은 신청일 10일 전까지 통보해야 한다.",
                "refs": [], "readings": 1, "ir": []
            }),
            json!({
                "law": "L001", "art": 1000, "para": 1, "item": 2000, "mok": 0, "sent": 0,
                "unit": "item", "role": "main", "ok": true,
                "text": "신청인은 통보한 날부터 5일 이내에 신청해야 한다.",
                "refs": [], "readings": 1, "ir": []
            }),
            json!({
                "law": "L001", "art": 1000, "para": 1, "item": 1000, "mok": 0, "sent": 0,
                "unit": "para", "role": "main", "ok": true, "folded": true,
                "text": "다음 각 호를 따른다. ⟨신청인은 신청일 10일 전까지 통보해야 한다.⟩",
                "refs": [], "readings": 1, "ir": []
            }),
        ];
        let (_st, recs) = process_rows(&law, &rows, None, None, None).unwrap();
        assert_eq!(recs.dls.len(), 2);
        assert_eq!(recs.dls[0]["item"], 1000);
        assert_eq!(recs.dls[0]["w"], -10);
        assert_eq!(recs.dls[0]["ext"], true);
        assert_eq!(recs.dls[1]["item"], 2000);
        assert_eq!(recs.dls[1]["w"], 5);
        assert_eq!(recs.dls[1]["ext"], true);
    }
}

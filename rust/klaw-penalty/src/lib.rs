//! 벌칙·과태료 조문이 인용한 조·항에 의무·금지 양상이 없는지 점검하고 `PenaltyTargets.lean` 을 생성한다
//! (`ksem/klawc.py penalty_targets` + `emit_penalty_targets` 포팅).
//!
//! 결정적 코드만 쓰며, 실행 중 LLM 을 호출하지 않는다.

use indexmap::IndexMap;
use klaw_rec::pyre::PyRe;
use klaw_rec::text::py_str;
use klaw_rec::util::truthy;
use klaw_xml::py::{decimal_value, is_space};
use rayon::prelude::*;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::sync::OnceLock;

pub type R<T> = Result<T, String>;

struct Rx {
    viol: PyRe,
    art: PyRe,
    para: PyRe,
}

fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        viol: PyRe::new(r"⟦R(\d+)⟧(?:의\s*규정)?(?:을|를)\s*위반"),
        art: PyRe::full(r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?"),
        para: PyRe::full(r"제(\d+)항"),
    })
}

#[inline]
fn norm_ws(s: &str) -> String {
    s.chars().filter(|&c| !is_space(c)).collect()
}

fn take_chars(s: &str, max_chars: usize) -> &str {
    if max_chars == 0 || s.is_empty() {
        return "";
    }
    match s.char_indices().nth(max_chars) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

fn parse_uint_usize(s: &str) -> Option<usize> {
    let mut v = 0usize;
    let mut seen = false;
    for ch in s.chars() {
        if let Some(d) = decimal_value(ch) {
            seen = true;
            v = v.checked_mul(10)?.checked_add(d as usize)?;
        }
    }
    if seen {
        Some(v)
    } else {
        None
    }
}

fn parse_int_i64(s: &str) -> i64 {
    let mut v = 0i64;
    for ch in s.chars() {
        if let Some(d) = decimal_value(ch) {
            v = v.saturating_mul(10).saturating_add(d as i64);
        }
    }
    v
}

#[inline]
pub fn artnum(no: &str, branch: &str) -> i64 {
    let n = if no.chars().all(klaw_xml::py::is_decimal) && !no.is_empty() {
        parse_int_i64(no)
    } else {
        0
    };
    let b = if branch.chars().all(klaw_xml::py::is_decimal) && !branch.is_empty() {
        parse_int_i64(branch)
    } else {
        0
    };
    n.saturating_mul(1000).saturating_add(b)
}

#[inline]
pub fn artlabel(code: i64) -> String {
    let n = code.div_euclid(1000);
    let b = code.rem_euclid(1000);
    if b != 0 {
        format!("제{n}조의{b}")
    } else {
        format!("제{n}조")
    }
}

#[inline]
pub fn lean_doc(t: &str) -> String {
    t.replace("/-", "/ -").replace("-/", "- /")
}

/// 내용이 다를 때만 임시 파일로 원자적 교체 (`klawc.write_if_changed` 포팅).
pub fn write_if_changed(path: &Path, text: &str) -> io::Result<bool> {
    if let Ok(prev) = std::fs::read_to_string(path) {
        if prev == text {
            return Ok(false);
        }
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp = Path::new(&format!("{}.tmp", path.display())).to_path_buf();
    std::fs::write(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, path)?;
    Ok(true)
}

#[derive(Clone, Debug)]
pub struct PenaltyLaw {
    pub id: Value,
    pub id_str: String,
    pub name: String,
    pub context: bool,
}

impl PenaltyLaw {
    pub fn from_value(v: &Value) -> R<Self> {
        let id = v.get("id").ok_or("law missing 'id'")?.clone();
        let id_str = py_str(&id);
        let name = v
            .get("name")
            .map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| py_str(x)))
            .unwrap_or_default();
        let context = truthy(v.get("context"));
        Ok(Self {
            id,
            id_str,
            name,
            context,
        })
    }
}

pub fn unwrap_law_line(line: &str) -> R<Option<PenaltyLaw>> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("law json: {e}"))?;
    if v.get("file").is_some()
        && v.get("law").is_some()
        && v.get("articles").is_none()
        && v.get("id").is_none()
    {
        match v.get("law") {
            Some(Value::Null) | None => Ok(None),
            Some(inner) => Ok(Some(PenaltyLaw::from_value(inner)?)),
        }
    } else {
        Ok(Some(PenaltyLaw::from_value(&v)?))
    }
}

pub fn read_laws_jsonl(reader: impl BufRead) -> R<Vec<PenaltyLaw>> {
    let mut out = Vec::new();
    for (idx, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("read laws line {}: {e}", idx + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(law) = unwrap_law_line(&line)? {
            out.push(law);
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PenaltyTarget {
    pub grade: &'static str,
    pub kind: &'static str,
    pub law: Value,
    pub law_name: String,
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub target_art: i64,
    pub target_para: i64,
    pub target_units: usize,
    pub target_mods: Vec<String>,
    pub quote: String,
    pub msg: String,
}

fn is_nonduty_mod(m: &str) -> bool {
    matches!(
        m,
        "DEF" | "DELEG" | "DELEG_PERM" | "PURPOSE" | "ENUM" | "EFFECTIVE" | "NOAPPLY" | "DEEM" | "PRESUME"
    )
}

fn lean_mod(m: &str) -> &'static str {
    match m {
        "OBL" => "some .obl",
        "PROH" => "some .proh",
        "PERM" => "some .perm",
        "NOPOWER" => "some .nopower",
        _ => "none",
    }
}

struct SemIr {
    subj: String,
    cond_texts: Vec<String>,
    mod_str: String,
}

struct SemRec {
    art: i64,
    para: i64,
    item: i64,
    ok: bool,
    mod_str: String,
    refs: Vec<String>,
    text: String,
    ir: Vec<SemIr>,
}

fn opt_str_or_empty(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn parse_sem_rec(v: &Value) -> R<Option<SemRec>> {
    if truthy(v.get("_meta")) {
        return Ok(None);
    }
    let art = v
        .get("art")
        .and_then(|x| x.as_i64())
        .ok_or("sem rec missing 'art'")?;
    let para = v.get("para").and_then(|x| x.as_i64()).unwrap_or(0);
    let item = v.get("item").and_then(|x| x.as_i64()).unwrap_or(0);
    let ok = truthy(v.get("ok"));
    let mod_str = opt_str_or_empty(v.get("mod"));
    let text = opt_str_or_empty(v.get("text"));
    let mut refs = Vec::new();
    if let Some(arr) = v.get("refs").and_then(|x| x.as_array()) {
        for x in arr {
            refs.push(x.as_str().map(str::to_string).unwrap_or_else(|| py_str(x)));
        }
    }
    let mut ir = Vec::new();
    if let Some(arr) = v.get("ir").and_then(|x| x.as_array()) {
        for rdv in arr {
            let subj = opt_str_or_empty(rdv.get("subj"));
            let r_mod = opt_str_or_empty(rdv.get("mod"));
            let mut cond_texts = Vec::new();
            if let Some(carr) = rdv.get("conds").and_then(|x| x.as_array()) {
                for c in carr {
                    match c {
                        Value::String(s) => cond_texts.push(s.clone()),
                        other => cond_texts.push(serde_json::to_string(other).expect("json")),
                    }
                }
            }
            ir.push(SemIr {
                subj,
                cond_texts,
                mod_str: r_mod,
            });
        }
    }
    Ok(Some(SemRec {
        art,
        para,
        item,
        ok,
        mod_str,
        refs,
        text,
        ir,
    }))
}

fn scan_one_law(sem_dir: &Path, l: &PenaltyLaw) -> R<(Vec<PenaltyTarget>, Vec<&'static str>)> {
    if l.context {
        return Ok((Vec::new(), Vec::new()));
    }
    let fp = sem_dir.join(format!("{}.jsonl", l.id_str));
    if !fp.exists() {
        return Ok((Vec::new(), Vec::new()));
    }
    let f = File::open(&fp).map_err(|e| format!("open {}: {e}", fp.display()))?;
    let rd = BufReader::new(f);
    let mut recs = Vec::new();
    for (idx, line) in rd.lines().enumerate() {
        let line = line.map_err(|e| format!("read {}:{}: {e}", fp.display(), idx + 1))?;
        if line.is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line)
            .map_err(|e| format!("json {}:{}: {e}", fp.display(), idx + 1))?;
        if let Some(rec) = parse_sem_rec(&v)? {
            recs.push(rec);
        }
    }

    let r_set = rx();
    let mut out = Vec::new();
    let mut stat_events = Vec::new();

    for r in &recs {
        if !matches!(r.mod_str.as_str(), "PENALTY" | "SANCTION") || !r.ok {
            continue;
        }
        let mut idxs = BTreeSet::new();
        for ir in &r.ir {
            if ir.subj.contains('⟦') {
                for m in r_set.viol.captures_all(&ir.subj) {
                    if let Some(k) = parse_uint_usize(m.get(1).unwrap().as_str()) {
                        idxs.insert(k);
                    }
                }
            }
            for cond in &ir.cond_texts {
                if cond.contains('⟦') {
                    for m in r_set.viol.captures_all(cond) {
                        if let Some(k) = parse_uint_usize(m.get(1).unwrap().as_str()) {
                            idxs.insert(k);
                        }
                    }
                }
            }
        }
        for k in idxs {
            if k >= r.refs.len() {
                continue;
            }
            let lab = norm_ws(&r.refs[k]);
            stat_events.push("penalty_refs");
            let (ta, tp) = if let Some(m) = r_set.art.captures(&lab) {
                (
                    artnum(
                        m.get(1).unwrap().as_str(),
                        m.get(2).map(|x| x.as_str()).unwrap_or(""),
                    ),
                    m.get(3).map(|x| parse_int_i64(x.as_str())).unwrap_or(0),
                )
            } else if let Some(m) = r_set.para.captures(&lab) {
                (r.art, parse_int_i64(m.get(1).unwrap().as_str()))
            } else {
                stat_events.push("out_of_scope");
                continue;
            };

            let tg: Vec<&SemRec> = recs
                .iter()
                .filter(|x| x.art == ta && (tp == 0 || x.para == tp))
                .collect();
            if tg.is_empty() {
                stat_events.push("no_target");
                continue;
            }
            if !tg.iter().all(|x| x.ok) {
                stat_events.push("held_failed");
                continue;
            }
            let mut mod_set = BTreeSet::new();
            for x in &tg {
                if !x.mod_str.is_empty() {
                    mod_set.insert(x.mod_str.clone());
                }
                for ir in &x.ir {
                    if !ir.mod_str.is_empty() {
                        mod_set.insert(ir.mod_str.clone());
                    }
                }
            }
            if mod_set.is_empty() {
                stat_events.push("held_failed");
                continue;
            }
            if !mod_set.iter().all(|m| is_nonduty_mod(m)) {
                stat_events.push("has_duty_or_other");
                continue;
            }
            stat_events.push("candidates");
            let mods: Vec<String> = mod_set.into_iter().collect();
            let mut label = artlabel(ta);
            if tp != 0 {
                label.push_str(&format!("제{tp}항"));
            }
            let msg = format!(
                "벌칙 조문이 인용한 {label}의 IR에 의무·금지 양상이 없다 (양상: {})",
                mods.join(", ")
            );
            out.push(PenaltyTarget {
                grade: "M",
                kind: "penaltyTargetNoDuty",
                law: l.id.clone(),
                law_name: l.name.clone(),
                art: r.art,
                para: r.para,
                item: r.item,
                target_art: ta,
                target_para: tp,
                target_units: tg.len(),
                target_mods: mods,
                quote: take_chars(&r.text, 160).to_string(),
                msg,
            });
        }
    }
    Ok((out, stat_events))
}

/// `klawc.penalty_targets(sem_dir, laws)` 포팅.
pub fn penalty_targets(
    sem_dir: &Path,
    laws: &[PenaltyLaw],
) -> R<(Vec<PenaltyTarget>, IndexMap<&'static str, usize>)> {
    let per_law: Vec<R<(Vec<PenaltyTarget>, Vec<&'static str>)>> = laws
        .par_iter()
        .map(|l| scan_one_law(sem_dir, l))
        .collect();
    let mut rows = Vec::new();
    let mut stats: IndexMap<&'static str, usize> = IndexMap::new();
    for item in per_law {
        let (r, evs) = item?;
        rows.extend(r);
        for k in evs {
            *stats.entry(k).or_insert(0) += 1;
        }
    }
    Ok((rows, stats))
}

/// `klawc.emit_penalty_targets(rows, out, write_if_changed)` 포팅.
pub fn emit_penalty_targets(rows: &[PenaltyTarget], out_dir: &Path) -> io::Result<Vec<&'static str>> {
    let path = out_dir.join("lean").join("KLawC").join("PenaltyTargets.lean");
    if rows.is_empty() {
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        return Ok(Vec::new());
    }
    let mut lines = Vec::with_capacity(4 + rows.len() * 2 + 1);
    lines.push("import KLawC.Core.Deontic\nset_option linter.all false\n".to_string());
    lines.push(
        "/-! 벌칙이 인용한 조·항의 양상 목록. 생성됨: 손으로 고치지 말 것. 어느 조문인지는 penalty_targets.jsonl. -/"
            .to_string(),
    );
    lines.push("namespace KLawC.PenaltyTargets\nopen KLawC.Deontic\n".to_string());
    lines.push(
        "def noDuty (ms : List (Option Mod)) : Bool := ms.all (fun m => m != some .obl && m != some .proh)\n"
            .to_string(),
    );
    for (i, r) in rows.iter().enumerate() {
        let ms: Vec<&'static str> = r.target_mods.iter().map(|m| lean_mod(m)).collect();
        lines.push(format!(
            "/-- 「{}」 {}: {} -/",
            lean_doc(&r.law_name),
            artlabel(r.art),
            lean_doc(&r.msg)
        ));
        lines.push(format!(
            "theorem target_{i} : noDuty ([{}] : List (Option Mod)) = true := by decide\n",
            ms.join(", ")
        ));
    }
    lines.push("end KLawC.PenaltyTargets\n".to_string());
    write_if_changed(&path, &lines.join("\n"))?;
    Ok(vec!["KLawC.PenaltyTargets"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let p = std::env::temp_dir().join(format!("klaw_penalty_{tag}_{}_{ns}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sem_row(law: &str, art: i64, para: i64, mod_s: &str, refs: &[&str], subj: Option<&str>, ok: bool) -> Value {
        let mut obj = json!({
            "law": law, "art": art, "para": para, "item": 0,
            "ok": ok, "refs": refs, "text": format!("{art}"),
            "ir": [{"mod": mod_s, "subj": subj, "conds": []}],
        });
        if mod_s != "DEF" {
            obj["mod"] = json!(mod_s);
        }
        obj
    }

    #[test]
    fn regression_penalty_targets_and_lean() {
        let tmp = TempDir::new("reg");
        let sem_dir = tmp.0.join("sem");
        std::fs::create_dir_all(&sem_dir).unwrap();
        let rows = vec![
            sem_row("92", 1000, 0, "DEF", &[], None, true),
            sem_row("92", 2000, 0, "OBL", &[], None, true),
            sem_row("92", 3000, 1, "DELEG", &[], None, true),
            sem_row("92", 3000, 2, "DECL", &[], None, true),
            sem_row("92", 6000, 0, "DEF", &[], None, false),
            sem_row("92", 4000, 0, "PENALTY", &["제1조"], Some("⟦R0⟧를 위반한 자"), true),
            sem_row("92", 4000, 1, "PENALTY", &["제2조"], Some("⟦R0⟧를 위반한 자"), true),
            sem_row("92", 4000, 2, "PENALTY", &["제3조제1항"], Some("⟦R0⟧의 규정을 위반한 자"), true),
            sem_row("92", 4000, 3, "PENALTY", &["제3조"], Some("⟦R0⟧를 위반한 자"), true),
            sem_row("92", 4000, 4, "SANCTION", &["제6조"], Some("⟦R0⟧를 위반한 자"), true),
            sem_row("92", 4000, 5, "PENALTY", &["「갑법」제2조"], Some("⟦R0⟧를 위반한 자"), true),
        ];
        {
            let mut fh = File::create(sem_dir.join("92.jsonl")).unwrap();
            writeln!(fh, "{}", json!({"_meta": true})).unwrap();
            for r in &rows {
                writeln!(fh, "{}", serde_json::to_string(r).unwrap()).unwrap();
            }
        }
        let law = PenaltyLaw::from_value(&json!({"id": "92", "name": "벌칙시험법"})).unwrap();
        let (pt, pst) = penalty_targets(&sem_dir, &[law]).unwrap();
        let got_pairs: Vec<(i64, i64)> = {
            let mut v: Vec<_> = pt.iter().map(|r| (r.target_art, r.target_para)).collect();
            v.sort();
            v
        };
        assert_eq!(got_pairs, vec![(1000, 0), (3000, 1)]);
        assert_eq!(pst.get("penalty_refs"), Some(&6));
        assert_eq!(pst.get("candidates"), Some(&2));
        assert_eq!(pst.get("has_duty_or_other"), Some(&2));
        assert_eq!(pst.get("held_failed"), Some(&1));
        assert_eq!(pst.get("out_of_scope"), Some(&1));
        assert_eq!(pst.get("no_target"), None);

        let mods = emit_penalty_targets(&pt, &tmp.0).unwrap();
        assert_eq!(mods, vec!["KLawC.PenaltyTargets"]);
        let lean_path = tmp.0.join("lean").join("KLawC").join("PenaltyTargets.lean");
        let content = std::fs::read_to_string(&lean_path).unwrap();
        assert_eq!(content.matches("theorem target_").count(), 2);
        assert!(content.contains("noDuty ([none] : List (Option Mod)) = true := by decide"));
        assert!(!content.contains("/-- /-")); // lean_doc break test clean

        // 빈 목록이면 기존 PenaltyTargets.lean 을 삭제한다.
        let empty_mods = emit_penalty_targets(&[], &tmp.0).unwrap();
        assert!(empty_mods.is_empty());
        assert!(!lean_path.exists());
    }

    #[test]
    fn edge_cases_conds_no_target_and_lean_doc_escape() {
        let tmp = TempDir::new("edge");
        let sem_dir = tmp.0.join("sem");
        std::fs::create_dir_all(&sem_dir).unwrap();
        let rows = vec![
            json!({
                "law": 99, "art": 1002, "para": 2, "item": 0, "ok": true,
                "refs": [], "text": "위임",
                "ir": [{"mod": "PRESUME", "subj": "x", "conds": []}]
            }),
            json!({
                "law": 99, "art": 1002, "para": 1, "item": 0, "ok": true,
                "refs": ["제2항", "제99조"],
                "text": "벌칙 /-주석탈출-/ 테스트",
                "ir": [{"mod": "PENALTY", "subj": null, "conds": [["⟦R0⟧을 위반", false], "⟦R1⟧를 위반", "⟦R9⟧를 위반"]}],
                "mod": "PENALTY"
            }),
        ];
        {
            let mut fh = File::create(sem_dir.join("99.jsonl")).unwrap();
            writeln!(fh, "{}", json!({"_meta": true})).unwrap();
            for r in &rows {
                writeln!(fh, "{}", serde_json::to_string(r).unwrap()).unwrap();
            }
        }
        let law = PenaltyLaw::from_value(&json!({"id": 99, "name": "시험/-법-/"})).unwrap();
        let (pt, pst) = penalty_targets(&sem_dir, &[law]).unwrap();
        assert_eq!(pt.len(), 1);
        assert_eq!(pt[0].target_art, 1002);
        assert_eq!(pt[0].target_para, 2);
        assert_eq!(pst.get("penalty_refs"), Some(&2));
        assert_eq!(pst.get("no_target"), Some(&1));
        assert_eq!(pst.get("candidates"), Some(&1));

        emit_penalty_targets(&pt, &tmp.0).unwrap();
        let content = std::fs::read_to_string(tmp.0.join("lean/KLawC/PenaltyTargets.lean")).unwrap();
        assert!(content.contains("「시험/ -법- /」 제1조의2:"));
        assert!(content.contains("([none] : List (Option Mod))"));
    }
}

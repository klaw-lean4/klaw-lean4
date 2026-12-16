//! 위임 근거 대조 (ksem/kdeleg.py 포팅, #205 · #331).
//!
//! `klaw-tables deleg --laws LAWS.jsonl --out OUT [--date YYYYMMDD] [--no-lean] [--jobs N]`
//! OUT 에 `deleg.jsonl` 과 (--no-lean 이 아니면) `lean/KLawC/Delegs.lean` 을 쓰고,
//! 표준 출력에 `{"mods": [...], "line": "..."}` JSON 한 줄을 낸다.

use crate::json::J;
use crate::law::{truthy, units, Article, Law};
use crate::lean::{artlabel, lean_doc, write_if_changed};
use crate::py::is_space;
use crate::re::rx;
use rayon::prelude::*;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

struct Rx {
    pat: Regex,
    item_del: Regex,
    spell: Regex,
}

fn rxs() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| {
        let rank_word = r"(?:대통령령|총리령|[가-힣]*부령)";
        let deleg = format!("{rank_word}(?:으로|이)\\s*정하는");
        // negative lookbehind `(?<![가-힣」])` 는 매치 시작 직전 문자로 직접 검사한다.
        let loc = concat!(
            r"(?P<which>법|영)\s*제(?P<a>\d+)조(?:의(?P<ab>\d+))?(?:\s*제(?P<p>\d+)항)?",
            r"(?:\s*제(?P<i>\d+)호(?:의(?P<ib>\d+))?)?",
            r"(?:\s*각\s*(?P<excl>호|목)\s*외의\s*부분)?(?:\s*(?:본문|단서|전단|후단))?"
        );
        let pat_s = format!(r#"{loc}\s*(?:에서|에\s*따른)\s*["“]\s*(?P<q>{deleg}[^"”]{{0,80}}?)\s*["”]"#);
        Rx {
            pat: rx(&pat_s),
            item_del: rx(r"^\s*\d+(?:의\d+)?\.\s*삭제\s*(?:<|〈|\[|$)"),
            spell: rx(r"(?:대통령령|총리령|[가-힣]*부령)(?:으로|이)정하는"),
        }
    })
}

/// 중첩 괄호(`(A(B)C)`)까지 균형 있게 제거한다 (#561).
fn strip_parens(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                if depth > 0 {
                    depth -= 1;
                } else {
                    out.push(c);
                }
            }
            _ => {
                if depth == 0 {
                    out.push(c);
                }
            }
        }
    }
    out
}

const MARKS_0: &[&str] = &[
    "대통령령으로", "대통령령이", "대통령령(", "대통령령또는", "대통령령및", "대통령령ㆍ", "대통령령·", "대통령령,",
];
const MARKS_1: &[&str] = &[
    "부령으로", "부령이", "부령(", "부령또는", "부령및", "부령ㆍ", "부령·", "부령,",
    "총리령으로", "총리령이", "총리령(", "총리령또는", "총리령및", "총리령ㆍ", "총리령·", "총리령,",
];

fn ns(s: &str) -> String {
    s.chars().filter(|&c| !is_space(c)).collect()
}

fn rank_of(q: &str) -> i64 {
    if q.starts_with("대통령령") { 0 } else { 1 }
}

fn spelling_key(s: &str) -> String {
    rxs().spell.replace_all(s, |caps: &regex::Captures| {
        if caps[0].starts_with("대통령령") { "<대통령령>" } else { "<부령>" }
    }).into_owned()
}

fn verdict(rank: i64, phrase: &str, cited: &str, wit: &str) -> &'static str {
    if cited.contains(phrase) {
        return "exact";
    }
    if !phrase.is_empty() && wit.contains(phrase) {
        return "misplaced";
    }
    let marks = if rank == 0 { MARKS_0 } else { MARKS_1 };
    if marks.iter().any(|m| cited.contains(m)) {
        return "drift";
    }
    "noDeleg"
}

fn artnum(no: &str, branch: &str) -> i64 {
    let n: i64 = no.parse().unwrap_or(0);
    let b: i64 = if branch.is_empty() { 0 } else { branch.parse().unwrap_or(0) };
    n * 1000 + b
}

fn itemlabel(n: i64) -> String {
    let (a, b) = (n.div_euclid(1000), n.rem_euclid(1000));
    if b != 0 { format!("제{a}호의{b}") } else { format!("제{a}호") }
}

fn parent_names(name: &str) -> Vec<(&'static str, String)> {
    let n = ns(name);
    let mut out = Vec::new();
    if let Some(stem) = n.strip_suffix("시행령") {
        out.push(("법", stem.to_string()));
    }
    // 조례시행규칙의 "조례" 는 kdeleg.py 에서 pop("조례", None) 로 제거됨
    if let Some(stem) = n.strip_suffix("시행규칙") {
        out.push(("영", format!("{stem}시행령")));
        out.push(("법", stem.to_string()));
    }
    out
}

fn art_text(art: &Article, para: Option<i64>, item: Option<i64>, excl: Option<&str>) -> String {
    let mut out: Vec<&str> = Vec::new();
    if para.is_none() {
        out.push(&art.text);
    }
    for p in &art.paras {
        if let Some(pn) = para {
            if p.no != pn { continue; }
        }
        if item.is_none() {
            out.push(&p.text);
        }
        // `각 호 외의 부분`이면 항 본문만 남기고 호·목 본문은 제외한다 (#561).
        if excl == Some("호") && item.is_none() {
            continue;
        }
        for it in &p.items {
            if let Some(ino) = item {
                if it.no != ino { continue; }
            }
            out.push(&it.text);
            // `각 목 외의 부분`이면 호 본문만 남기고 목 본문은 제외한다 (#561).
            if excl == Some("목") {
                continue;
            }
            for s in &it.subs {
                out.push(&s.text);
            }
        }
    }
    ns(&out.join(" "))
}

fn parent_units(law: &Law) -> Vec<(String, String, i64)> {
    let mut out = Vec::new();
    for a in &law.articles {
        if truthy(&a.deleted) { continue; }
        let lab = artlabel(a.code);
        out.push((lab.clone(), ns(&a.text), a.code));
        for p in &a.paras {
            if truthy(&p.deleted) { continue; }
            let pl = if p.no != 0 && !p.text.trim().is_empty() {
                format!("{lab}제{}항", p.no)
            } else {
                lab.clone()
            };
            out.push((pl.clone(), ns(&p.text), a.code));
            for it in &p.items {
                let mut combined = it.text.clone();
                combined.push(' ');
                for (si, s) in it.subs.iter().enumerate() {
                    if si > 0 { combined.push(' '); }
                    combined.push_str(&s.text);
                }
                out.push((format!("{pl}{}", itemlabel(it.no)), ns(&combined), a.code));
            }
        }
    }
    out
}

fn after_date(v: &Value, date: &str) -> bool {
    if date.is_empty() { return false; }
    let Some(s) = v.as_str() else { return false };
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.len() == 8 && digits.as_str() > date
}

fn is_blocked_before(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c) || c == '」'
}

fn val_to_j(v: &Value) -> J {
    match v {
        Value::String(s) => J::Str(s.clone()),
        Value::Number(n) => J::I(n.as_i64().unwrap_or(0)),
        _ => J::Null,
    }
}

pub struct Rec {
    pub dec: Value,
    pub dec_name: String,
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub parent: Value,
    pub parent_name: String,
    pub which: String,
    pub loc: String,
    pub quote: String,
    pub rank: i64,
    pub verdict: &'static str,
    pub spelling: bool,
    pub skew: bool,
    pub grade: &'static str,
    pub wit_loc: String,
    pub phrase: String,
    pub cited: String,
    pub wit: String,
}

struct ParentIdx {
    art_by_code: HashMap<i64, usize>,
    units: OnceLock<Vec<(String, String, i64)>>,
}

pub fn scan(laws: &[Law], date: &str) -> (Vec<Rec>, BTreeMap<&'static str, i64>) {
    // 비문맥(!context) 대상 법령이 이미 있으면 뒤따르는 문맥(context) 그림자가 덮어쓰지 못하게 한다 (#519).
    let mut by_name: HashMap<String, usize> = HashMap::with_capacity(laws.len());
    for (idx, l) in laws.iter().enumerate() {
        let k = l.lname();
        let keep_existing = by_name.get(&k).is_some_and(|&prev| !laws[prev].is_context() && l.is_context());
        if !keep_existing {
            by_name.insert(k, idx);
        }
    }
    // 상위 법령으로 참조될 수 있는 법령의 조문 색인만 미리 준비
    let parent_indices: Vec<ParentIdx> = laws
        .par_iter()
        .map(|l| {
            let mut art_by_code = HashMap::with_capacity(l.articles.len());
            for (ai, a) in l.articles.iter().enumerate() {
                art_by_code.entry(a.code).or_insert(ai);
            }
            ParentIdx { art_by_code, units: OnceLock::new() }
        })
        .collect();

    let rx = rxs();
    let per_law: Vec<(Vec<Rec>, BTreeMap<&'static str, i64>)> = laws
        .par_iter()
        .map(|dec| {
            let mut recs = Vec::new();
            let mut why: BTreeMap<&'static str, i64> = BTreeMap::new();
            if dec.is_context() {
                return (recs, why);
            }
            let parents = parent_names(&dec.name);
            if parents.is_empty() {
                return (recs, why);
            }
            for (art_code, pno, ino, text) in units(dec) {
                let mut pos = 0usize;
                while pos < text.len() {
                    let Some(m) = rx.pat.captures_at(&text, pos) else { break };
                    let full = m.get(0).unwrap();
                    let start = full.start();
                    if let Some(prev) = text[..start].chars().next_back() {
                        if is_blocked_before(prev) {
                            let step = text[start..].chars().next().map_or(1, |c| c.len_utf8());
                            pos = start + step;
                            continue;
                        }
                    }
                    pos = full.end();
                    let which = m.name("which").unwrap().as_str();
                    let q = m.name("q").unwrap().as_str();
                    let pn = parents.iter().rev().find(|(k, _)| *k == which).map(|(_, v)| v.as_str());
                    let Some(&pidx) = pn.and_then(|name| by_name.get(name)) else {
                        *why.entry("parentMissing").or_insert(0) += 1;
                        continue;
                    };
                    let parent = &laws[pidx];
                    if parent.is_context() {
                        *why.entry("parentContext").or_insert(0) += 1;
                        continue;
                    }
                    let tcode = artnum(m.name("a").unwrap().as_str(), m.name("ab").map_or("", |x| x.as_str()));
                    let para: Option<i64> = m.name("p").and_then(|x| x.as_str().parse().ok());
                    let item: Option<i64> = m.name("i").map(|x| artnum(x.as_str(), m.name("ib").map_or("", |y| y.as_str())));
                    let excl: Option<&str> = m.name("excl").map(|x| x.as_str());
                    let Some(&ai) = parent_indices[pidx].art_by_code.get(&tcode) else {
                        *why.entry("articleMissing").or_insert(0) += 1;
                        continue;
                    };
                    let a_ref = &parent.articles[ai];
                    if truthy(&a_ref.deleted) {
                        *why.entry("targetDeleted").or_insert(0) += 1;
                        continue;
                    }
                    if let Some(pn_no) = para {
                        let ps: Vec<_> = a_ref.paras.iter().filter(|p| p.no == pn_no).collect();
                        if ps.is_empty() {
                            *why.entry("paraMissing").or_insert(0) += 1;
                            continue;
                        }
                        if truthy(&ps[0].deleted) {
                            *why.entry("targetDeleted").or_insert(0) += 1;
                            continue;
                        }
                    }
                    if let Some(ino_t) = item {
                        let its: Vec<_> = a_ref.paras.iter()
                            .filter(|p| para.is_none() || Some(p.no) == para)
                            .flat_map(|p| p.items.iter().filter(|it| it.no == ino_t))
                            .collect();
                        if its.is_empty() {
                            *why.entry("itemMissing").or_insert(0) += 1;
                            continue;
                        }
                        if its.iter().all(|it| rx.item_del.is_match(&it.text)) {
                            *why.entry("targetDeleted").or_insert(0) += 1;
                            continue;
                        }
                    }
                    let mut cited = art_text(a_ref, para, item, excl);
                    let phrase = ns(q);
                    let rank = rank_of(q);
                    let bare = strip_parens(&cited);
                    if !cited.contains(&phrase) && bare.contains(&phrase) {
                        cited = bare;
                    }
                    let (mut wit_loc, mut wit) = (String::new(), String::new());
                    if !cited.contains(&phrase) {
                        let punits = parent_indices[pidx].units.get_or_init(|| parent_units(parent));
                        let hits: Vec<_> = punits.iter().filter(|(_, t, _)| t.contains(&phrase)).collect();
                        let same: Vec<_> = hits.iter().copied().filter(|(_, _, c)| *c == tcode).collect();
                        let pick = if same.len() == 1 {
                            Some(same[0])
                        } else if hits.len() == 1 {
                            Some(hits[0])
                        } else {
                            None
                        };
                        if let Some((wl, wt, _)) = pick {
                            wit_loc = wl.clone();
                            wit = wt.clone();
                        }
                    }
                    let v = verdict(rank, &phrase, &cited, &wit);
                    let skew = after_date(&parent.effective, date)
                        || after_date(&a_ref.effective, date)
                        || truthy(&a_ref.future);
                    let spelling = v == "drift" && spelling_key(&cited).contains(&spelling_key(&phrase));
                    let grade = if v == "exact" || spelling {
                        ""
                    } else if v == "noDeleg" && !skew {
                        "A"
                    } else {
                        "M"
                    };
                    let mut loc = artlabel(tcode);
                    if let Some(pn_no) = para {
                        if pn_no != 0 {
                            loc.push_str(&format!("제{pn_no}항"));
                        }
                    }
                    if let Some(ino_t) = item {
                        if ino_t != 0 {
                            loc.push_str(&itemlabel(ino_t));
                        }
                    }
                    recs.push(Rec {
                        dec: dec.id.clone(),
                        dec_name: dec.name.clone(),
                        art: art_code,
                        para: pno,
                        item: ino,
                        parent: parent.id.clone(),
                        parent_name: parent.name.clone(),
                        which: which.to_string(),
                        loc,
                        quote: q.to_string(),
                        rank,
                        verdict: v,
                        spelling,
                        skew,
                        grade,
                        wit_loc,
                        phrase,
                        cited: if v != "exact" { cited } else { String::new() },
                        wit: if v == "misplaced" { wit } else { String::new() },
                    });
                }
            }
            (recs, why)
        })
        .collect();

    let mut all_recs = Vec::new();
    let mut all_why: BTreeMap<&'static str, i64> = BTreeMap::new();
    for (rs, ws) in per_law {
        all_recs.extend(rs);
        for (k, v) in ws {
            *all_why.entry(k).or_insert(0) += v;
        }
    }
    (all_recs, all_why)
}

fn nat_list(s: &str) -> String {
    let mut out = String::from("[");
    for (i, c) in s.chars().enumerate() {
        if i > 0 { out.push_str(", "); }
        out.push_str(&(c as u32).to_string());
    }
    out.push(']');
    out
}

fn kind_of(v: &str) -> &'static str {
    match v {
        "misplaced" => "delegationPhraseMisplaced",
        "drift" => "delegationPhraseDrift",
        _ => "delegationBasisMissing",
    }
}

pub fn emit(recs: &[Rec], out: &Path) -> Vec<&'static str> {
    let dpath = out.join("lean").join("KLawC").join("Delegs.lean");
    let fs: Vec<&Rec> = recs.iter().filter(|r| r.verdict != "exact" && !r.spelling).collect();
    if fs.is_empty() {
        if dpath.exists() {
            let _ = std::fs::remove_file(&dpath);
        }
        return vec![];
    }
    let mut lines: Vec<String> = vec![
        "import KLawC.Core".into(),
        "".into(),
        "/-! 하위 법령이 인용한 위임 근거 대조의 발견 (#205). 생성됨: 손으로 고치지 말 것. -/".into(),
        "namespace KLawC.Delegs".into(),
        "open KLawC.Deleg".into(),
        "".into(),
    ];
    for (k, r) in fs.iter().enumerate() {
        let where_s = if r.verdict == "misplaced" { format!(" (증인: {})", r.wit_loc) } else { String::new() };
        let q80: String = r.quote.chars().take(80).collect();
        let skew_s = if r.skew { " (시행일이 기준일 뒤)" } else { "" };
        lines.push(format!(
            "/-- [{}·{}] 「{}」 {}: {} {}에서 \"{}\" → 「{}」{}{} -/",
            r.grade, kind_of(r.verdict), lean_doc(&r.dec_name), artlabel(r.art),
            r.which, r.loc, lean_doc(&q80), lean_doc(&r.parent_name), where_s, skew_s
        ));
        lines.push(format!("def d{k} : Item := ⟨{}, {}, {}, {}⟩", r.rank, nat_list(&r.phrase), nat_list(&r.cited), nat_list(&r.wit)));
        lines.push(format!("theorem v{k} : d{k}.verdict = .{} := by decide +kernel", r.verdict));
        let thm = match r.verdict {
            "misplaced" => "misplaced_sound",
            "drift" => "drift_sound",
            _ => "noDeleg_sound",
        };
        lines.push(format!("example := {thm} d{k} v{k}\n"));
    }
    lines.push("end KLawC.Delegs\n".into());
    write_if_changed(&out.join("lean").join("KLawC").join("Delegs.lean"), &lines.join("\n"));
    vec!["KLawC.Delegs"]
}

pub fn summary(recs: &[Rec], why: &BTreeMap<&'static str, i64>) -> String {
    let (mut exact, mut misplaced, mut drift, mut no_deleg, mut sp, mut a) = (0i64, 0, 0, 0, 0, 0);
    for r in recs {
        match r.verdict {
            "exact" => exact += 1,
            "misplaced" => misplaced += 1,
            "drift" => drift += 1,
            "noDeleg" => no_deleg += 1,
            _ => {}
        }
        if r.spelling { sp += 1; }
        if !r.spelling && r.grade == "A" { a += 1; }
    }
    let tail = if why.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = why.iter().map(|(k, v)| format!("{k} {v}")).collect();
        format!(" (대조 못 함: {})", parts.join(", "))
    };
    format!(
        "[4c deleg] 따옴표 위임 문구 {}건 대조: 일치 {exact}, 다른 위치 {misplaced}, 문언 차이 {} (표기 차이 {sp} 따로), 위임 문언 없음 {no_deleg} (A {a}){tail}",
        recs.len(), drift - sp
    )
}

pub fn write_jsonl(recs: &[Rec], out: &Path) {
    let mut f = BufWriter::new(File::create(out.join("deleg.jsonl")).expect("deleg.jsonl 을 열지 못함"));
    let mut line = String::new();
    for r in recs {
        line.clear();
        J::Obj(vec![
            ("dec", val_to_j(&r.dec)),
            ("dec_name", J::s(&r.dec_name)),
            ("art", J::I(r.art)),
            ("para", J::I(r.para)),
            ("item", J::I(r.item)),
            ("parent", val_to_j(&r.parent)),
            ("parent_name", J::s(&r.parent_name)),
            ("which", J::s(&r.which)),
            ("loc", J::s(&r.loc)),
            ("quote", J::s(&r.quote)),
            ("rank", J::I(r.rank)),
            ("verdict", J::s(r.verdict)),
            ("spelling", J::Bool(r.spelling)),
            ("skew", J::Bool(r.skew)),
            ("grade", J::s(r.grade)),
            ("wit_loc", J::s(&r.wit_loc)),
        ]).write(&mut line);
        line.push('\n');
        f.write_all(line.as_bytes()).unwrap();
    }
    f.flush().unwrap();
}

pub fn main(args: &[String]) {
    let (mut laws_path, mut out, mut date, mut no_lean, mut jobs) = (None, None, String::new(), false, 0usize);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--laws" => { laws_path = Some(args[i + 1].clone()); i += 1; }
            "--out" => { out = Some(PathBuf::from(&args[i + 1])); i += 1; }
            "--date" => { date = args[i + 1].clone(); i += 1; }
            "--jobs" => { jobs = args[i + 1].parse().unwrap(); i += 1; }
            "--no-lean" => no_lean = true,
            a => { eprintln!("모르는 인자 {a}"); std::process::exit(2); }
        }
        i += 1;
    }
    let out = out.expect("--out");
    let laws_path = laws_path.expect("--laws");
    if jobs > 0 {
        let _ = rayon::ThreadPoolBuilder::new().num_threads(jobs).build_global();
    }
    std::fs::create_dir_all(&out).unwrap();
    let f = BufReader::with_capacity(1 << 20, File::open(&laws_path).expect("법령 JSONL 을 열지 못함"));
    let mut laws = Vec::new();
    for ln in f.lines() {
        let ln = ln.expect("입력을 읽지 못함");
        if ln.trim().is_empty() { continue; }
        if let Some(l) = Law::from_line(&ln).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(2); }) {
            laws.push(l);
        }
    }
    let (recs, why) = scan(&laws, &date);
    write_jsonl(&recs, &out);
    let mods = if no_lean { vec![] } else { emit(&recs, &out) };
    let line = summary(&recs, &why);
    let out_j = J::Obj(vec![
        ("mods", J::Arr(mods.into_iter().map(J::s).collect())),
        ("line", J::Str(line)),
    ]);
    println!("{}", out_j.dumps());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_preserves_non_context_parent_over_later_context_shadow() {
        let parent_raw = Law::from_line(
            r#"{"id":"ACT_RAW","name":"시험위임법","kind":"법률","context":false,"articles":[{"code":2000,"text":"제2조(위임) 세부 기준은 대통령령으로 정하는 기준에 따른다.","paras":[]}]}"#,
        )
        .unwrap()
        .unwrap();
        let dec_raw = Law::from_line(
            r#"{"id":"DEC_RAW","name":"시험위임법 시행령","kind":"대통령령","context":false,"articles":[{"code":2000,"text":"제2조(기준) 법 제2조에 따른 “대통령령으로 정하는 기준”은 다음과 같다.","paras":[]}]}"#,
        )
        .unwrap()
        .unwrap();
        let parent_ctx = Law::from_line(
            r#"{"id":"ACT_CTX","name":"시험위임법","kind":"법률","context":true,"articles":[{"code":2000,"text":"","paras":[]}]}"#,
        )
        .unwrap()
        .unwrap();
        let (recs, why) = scan(&[parent_raw, dec_raw, parent_ctx], "");
        assert_eq!(recs.len(), 1, "trailing context parent skeleton must not shadow raw parent");
        assert_eq!(recs[0].verdict, "exact");
        assert_eq!(why.get("parentContext"), None);
    }

    #[test]
    fn emit_removes_stale_delegs_lean_when_findings_become_empty() {
        let dir = std::env::temp_dir().join(format!("klaw_kdeleg_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lean_dir = dir.join("lean").join("KLawC");
        std::fs::create_dir_all(&lean_dir).unwrap();
        let dpath = lean_dir.join("Delegs.lean");
        std::fs::write(&dpath, "-- stale").unwrap();
        let mods = emit(&[], &dir);
        assert!(mods.is_empty());
        assert!(!dpath.exists(), "0건 전이 시 기존 Delegs.lean 이 삭제되어야 함");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_nested_parens_and_excl_items_work() {
        use crate::law::{Item, Para, Sub};
        assert_eq!(strip_parens("가(부속(배관)포함)나"), "가나");
        let art = Article {
            code: 1000,
            title: None,
            text: String::new(),
            deleted: Value::Bool(false),
            effective: Value::Null,
            future: Value::Bool(false),
            paras: vec![Para {
                no: 1,
                text: "다음 각 호의 기준은 대통령령으로 정한다.".into(),
                deleted: Value::Bool(false),
                items: vec![Item {
                    no: 1000,
                    text: "총리령으로 정하는 사항".into(),
                    subs: vec![Sub { no: 1, text: "부령으로 정하는 세부사항".into() }],
                }],
            }],
        };
        let excl_ho = art_text(&art, Some(1), None, Some("호"));
        assert!(excl_ho.contains("대통령령으로정한다"));
        assert!(!excl_ho.contains("총리령"), "각 호 외의 부분은 호 본문을 제외해야 함 (#561)");
        let excl_mok = art_text(&art, Some(1), Some(1000), Some("목"));
        assert!(excl_mok.contains("총리령으로정하는사항"));
        assert!(!excl_mok.contains("부령"), "각 목 외의 부분은 목 본문을 제외해야 함 (#561)");
    }
}

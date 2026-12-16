//! 전체 빌드의 문제 후보를 원문 XML과 대조 (`scripts/audit_candidates.py` Rust 포팅, #366).
//!
//! 사용:
//!   klaw-tools audit-candidates --build DIR --snap DIR --out DIR [--limit N]

use klaw_xml::{parse_law_xml, Art, Law};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const FILES: &[&str] = &[
    "conflicts.jsonl",
    "definition_conflicts.jsonl",
    "quantity_conflicts.jsonl",
    "faults.jsonl",
];

fn norm_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace() {
            continue;
        }
        let m = match c {
            '\u{318d}' | '\u{30fb}' => '\u{00b7}',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{ff08}' | '\u{3014}' | '\u{3010}' => '(',
            '\u{ff09}' | '\u{3015}' | '\u{3011}' => ')',
            _ => c,
        };
        out.push(m);
    }
    out
}

fn mnorm(s: &str) -> String {
    static RX_DQ: OnceLock<Regex> = OnceLock::new();
    static RX_SQ: OnceLock<Regex> = OnceLock::new();
    let n = norm_text(s);
    let rx_dq = RX_DQ.get_or_init(|| Regex::new(r#""[^"]*""#).unwrap());
    let rx_sq = RX_SQ.get_or_init(|| Regex::new(r"'[^']*'").unwrap());
    let s1 = rx_dq.replace_all(&n, "''");
    rx_sq.replace_all(&s1, "''").into_owned()
}

fn art_label(code: i64) -> String {
    let (n, b) = (code / 1000, code % 1000);
    if b == 0 {
        format!("제{n}조")
    } else {
        format!("제{n}조의{b}")
    }
}

fn int_to_i64(n: &klaw_xml::py::Int) -> i64 {
    match n {
        klaw_xml::py::Int::Small(v) => *v,
        klaw_xml::py::Int::Big(s) => s.parse().unwrap_or(0),
    }
}

fn article_text(a: &Art) -> String {
    let mut s = a.text.clone();
    for p in &a.paras {
        s.push_str(&p.text);
        for it in &p.items {
            s.push_str(&it.text);
            for sub in &it.subs {
                s.push_str(&sub.text);
            }
        }
    }
    mnorm(&s)
}

fn law_text(law: &Law) -> String {
    let mut s = String::new();
    for a in &law.articles {
        s.push_str(&article_text(a));
    }
    s.push_str(&mnorm(&law.addendum));
    for an in &law.annexes {
        s.push_str(&mnorm(&an.text));
    }
    s
}

#[derive(Clone)]
struct CatEntry {
    law_id: String,
    serial: String,
    cat: String,
    path: PathBuf,
}

struct Catalog {
    by_id: HashMap<String, Vec<CatEntry>>,
    by_serial: HashMap<String, Vec<CatEntry>>,
    by_name: HashMap<String, Vec<CatEntry>>,
}

fn load_catalog(snap: &Path) -> Catalog {
    let mut by_id: HashMap<String, Vec<CatEntry>> = HashMap::new();
    let mut by_serial: HashMap<String, Vec<CatEntry>> = HashMap::new();
    let mut by_name: HashMap<String, Vec<CatEntry>> = HashMap::new();
    for cat in ["law", "admrul", "ordin"] {
        let p = snap.join(cat).join("catalog.jsonl");
        let Ok(txt) = fs::read_to_string(&p) else { continue };
        for ln in txt.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(ln) else { continue };
            let serial = v.get("serial").map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).unwrap_or_default();
            let law_id = v.get("law_id").map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).unwrap_or_default();
            let name = v.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let entry = CatEntry {
                law_id: law_id.clone(),
                serial: serial.clone(),
                cat: cat.to_string(),
                path: snap.join(cat).join("body").join(format!("{serial}.xml")),
            };
            by_id.entry(law_id).or_default().push(entry.clone());
            by_serial.entry(serial).or_default().push(entry.clone());
            by_name.entry(norm_text(&name)).or_default().push(entry);
        }
    }
    Catalog { by_id, by_serial, by_name }
}

fn val_str(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn resolve_entries(cat: &Catalog, rec: &Value) -> Vec<CatEntry> {
    let law_field = val_str(rec, "law");
    let law_name = val_str(rec, "law_name");
    let name = if !law_name.is_empty() {
        law_name
    } else if law_field.chars().all(|c| c.is_ascii_digit()) {
        String::new()
    } else {
        law_field.clone()
    };
    let mut law_id = val_str(rec, "law_id");
    if law_id.is_empty() && !law_field.is_empty() && law_field.chars().all(|c| c.is_ascii_digit()) {
        law_id = law_field;
    }
    let mut pool = if !name.is_empty() {
        cat.by_name.get(&norm_text(&name)).cloned().unwrap_or_default()
    } else {
        Vec::new()
    };
    if !law_id.is_empty() {
        let mut hits = cat.by_id.get(&law_id).cloned().unwrap_or_default();
        hits.extend(cat.by_serial.get(&law_id).cloned().unwrap_or_default());
        if !pool.is_empty() {
            let narrowed: Vec<CatEntry> = pool
                .iter()
                .filter(|r| hits.iter().any(|h| h.path == r.path))
                .cloned()
                .collect();
            if !narrowed.is_empty() {
                pool = narrowed;
            }
        } else {
            pool = hits;
        }
    }
    pool.retain(|r| r.path.is_file());
    if !law_id.is_empty() {
        pool.sort_by_key(|r| if r.law_id == law_id { 0 } else { 1 });
    }
    let _ = &pool.first().map(|e| &e.cat);
    pool
}

fn parse_cached<'a>(cache: &'a mut HashMap<PathBuf, Law>, path: &Path) -> Option<&'a Law> {
    if !cache.contains_key(path) {
        let law = parse_law_xml(&path.to_string_lossy(), false, None, false).ok()?;
        if cache.len() > 2048 {
            cache.clear();
        }
        cache.insert(path.to_path_buf(), law);
    }
    cache.get(path)
}

fn find_article<'a>(law: &'a Law, code: i64) -> Option<&'a Art> {
    law.articles.iter().find(|a| int_to_i64(&a.code) == code)
}

fn match_text(cand: &str, texts: &[(&'static str, String)]) -> (&'static str, f64, &'static str) {
    let c = mnorm(cand);
    if c.is_empty() {
        return ("empty", 0.0, "");
    }
    for (tag, t) in texts {
        if t.contains(&c) {
            return ("exact", 1.0, tag);
        }
    }
    if cand.contains('⟨') || cand.contains('⟩') {
        for seg in cand.split(['⟨', '⟩']).filter(|s| !s.trim().is_empty()) {
            let s = mnorm(seg);
            if !s.is_empty() {
                for (tag, t) in texts {
                    if t.contains(&s) {
                        return ("exact", 1.0, tag);
                    }
                }
            }
        }
    }
    ("missing", 0.0, "")
}

fn verify_side(cat: &Catalog, cache: &mut HashMap<PathBuf, Law>, rec: &Value) -> Value {
    let name = {
        let ln = val_str(rec, "law_name");
        if ln.is_empty() { val_str(rec, "law") } else { ln }
    };
    let laws = resolve_entries(cat, rec);
    if laws.is_empty() {
        return json!({"status": "law_not_found", "law": name, "art": val_str(rec, "art")});
    }
    let cand = {
        let t = val_str(rec, "text");
        if t.is_empty() { val_str(rec, "quote") } else { t }
    };
    let mut best = json!({"status": "missing", "ratio": 0.0, "scope": ""});
    for r in laws.iter().take(12) {
        let Some(law) = parse_cached(cache, &r.path) else { continue };
        let texts = vec![("law", law_text(law))];
        let (st, ratio, tag) = match_text(&cand, &texts);
        let cur = json!({
            "status": st,
            "ratio": (ratio * 1000.0).round() / 1000.0,
            "scope": tag,
            "matched_law": law.name,
            "matched_serial": r.serial,
        });
        if st == "exact" {
            return cur;
        }
        best = cur;
    }
    best
}

fn verify_fault(cat: &Catalog, cache: &mut HashMap<PathBuf, Law>, f: &Value) -> Value {
    let src = resolve_entries(cat, f);
    let kind = val_str(f, "kind");
    let grade = val_str(f, "grade");
    let law_name = val_str(f, "law_name");
    let art_code = f.get("art").and_then(Value::as_i64).unwrap_or(0);
    let msg = val_str(f, "msg");
    if src.is_empty() {
        return json!({"kind": kind, "grade": grade, "law": law_name, "art": art_label(art_code), "msg": msg, "status": "law_not_found"});
    }
    let src_path = src[0].path.clone();
    let quote = val_str(f, "quote");
    let q_norm = mnorm(&quote);
    let quote_ok = if let Some(law) = parse_cached(cache, &src_path) {
        !q_norm.is_empty() && law_text(law).contains(&q_norm)
    } else {
        false
    };
    let dst = val_str(f, "dst");
    let dst_art = f.get("dst_art").and_then(Value::as_i64).unwrap_or(0);
    let t_entries = if !dst.is_empty() {
        resolve_entries(cat, &json!({"law": dst, "law_name": val_str(f, "dst_name")}))
    } else if kind == "duplicateArticle" {
        src.clone()
    } else {
        Vec::new()
    };
    let claim_res: Option<bool> = if let Some(te) = t_entries.first() {
        parse_cached(cache, &te.path).and_then(|tlaw| match kind.as_str() {
            "danglingArticle" | "addendumDangling" => Some(find_article(tlaw, dst_art).is_none()),
            "deletedArticle" => Some(find_article(tlaw, dst_art).map(|a| a.deleted).unwrap_or(false)),
            "duplicateArticle" => Some(tlaw.articles.iter().filter(|a| int_to_i64(&a.code) == art_code).count() > 1),
            _ => None,
        })
    } else {
        None
    };
    let status = match claim_res {
        Some(true) => "confirmed",
        Some(false) => "claim_not_reproduced",
        None if !dst.is_empty() && t_entries.is_empty() => "target_law_missing",
        None if !quote.is_empty() => if quote_ok { "source_confirmed" } else { "source_text_missing" },
        _ => "no_quote",
    };
    json!({
        "kind": kind,
        "grade": grade,
        "law": law_name,
        "art": art_label(art_code),
        "msg": msg,
        "status": status,
        "target_law_found": !t_entries.is_empty(),
    })
}

fn walk_jsonl(root: &Path, cur: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(cur) else { return };
    let mut ents: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    ents.sort();
    for p in ents {
        if p.is_dir() {
            walk_jsonl(root, &p, out);
        } else if let Some(bn) = p.file_name().and_then(|s| s.to_str()) {
            if FILES.contains(&bn) {
                out.push(p);
            }
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut build: Option<PathBuf> = None;
    let mut snap: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut limit: usize = 0;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--build" if i + 1 < args.len() => { build = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--snap" if i + 1 < args.len() => { snap = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--out" if i + 1 < args.len() => { out_dir = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--limit" if i + 1 < args.len() => { limit = args[i + 1].parse().unwrap_or(0); i += 2; }
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools audit-candidates --build DIR --snap DIR --out DIR [--limit N]");
                return 0;
            }
            other => { eprintln!("audit-candidates: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    let (Some(build), Some(snap), Some(out_dir)) = (build, snap, out_dir) else {
        eprintln!("--build, --snap, --out 이 모두 필요합니다");
        return 2;
    };
    for (name, path) in [("--build", &build), ("--snap", &snap)] {
        if !path.is_dir() {
            eprintln!("audit-candidates: {name} 디렉터리가 없음: {}", path.display());
            return 2;
        }
    }
    let cat = load_catalog(&snap);
    if cat.by_id.is_empty() && cat.by_serial.is_empty() && cat.by_name.is_empty() {
        eprintln!(
            "audit-candidates: --snap 에 catalog.jsonl 항목이 없음: {}",
            snap.display()
        );
        return 2;
    }
    let mut files = Vec::new();
    walk_jsonl(&build, &build, &mut files);
    if files.is_empty() {
        eprintln!(
            "audit-candidates: --build 에 감사 대상 jsonl 파일이 없음: {}",
            build.display()
        );
        return 2;
    }
    if let Err(e) = fs::create_dir_all(&out_dir) {
        eprintln!("audit-candidates: {e}");
        return 1;
    }
    let mut cache: HashMap<PathBuf, Law> = HashMap::new();
    let mut stats: BTreeMap<(String, String, String, String), usize> = BTreeMap::new();
    let mut rows = Vec::new();

    'outer: for fpath in files {
        let rel = fpath.strip_prefix(&build).unwrap_or(&fpath).to_string_lossy().to_string();
        let source = if rel.starts_with("ordin") { "ordin" } else { "law" }.to_string();
        let base = fpath.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let Ok(txt) = fs::read_to_string(&fpath) else { continue };
        for ln in txt.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            if limit > 0 && rows.len() >= limit {
                break 'outer;
            }
            let Ok(d) = serde_json::from_str::<Value>(ln) else { continue };
            let v = match base {
                "faults.jsonl" => verify_fault(&cat, &mut cache, &d),
                "conflicts.jsonl" | "quantity_conflicts.jsonl" => {
                    let a = verify_side(&cat, &mut cache, d.get("a").unwrap_or(&Value::Null));
                    let b = verify_side(&cat, &mut cache, d.get("b").unwrap_or(&Value::Null));
                    let ok = [&a, &b].iter().all(|x| matches!(x.get("status").and_then(Value::as_str), Some("exact" | "partial")));
                    json!({"grade": d.get("grade"), "kind": d.get("kind"), "status": if ok { "confirmed" } else { "source_mismatch" }, "a": a, "b": b})
                }
                "definition_conflicts.jsonl" => {
                    let sides: Vec<Value> = d
                        .get("variants")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().map(|x| verify_side(&cat, &mut cache, x)).collect())
                        .unwrap_or_default();
                    let ok = !sides.is_empty()
                        && sides.iter().all(|x| matches!(x.get("status").and_then(Value::as_str), Some("exact" | "partial")));
                    json!({"grade": d.get("grade"), "kind": d.get("kind"), "term": d.get("term"), "status": if ok { "confirmed" } else { "source_mismatch" }, "sides": sides})
                }
                _ => json!({"status": "unsupported"}),
            };
            let grade = val_str(&d, "grade");
            let kind = val_str(&d, "kind");
            let status = val_str(&v, "status");
            *stats.entry((source.clone(), grade.clone(), kind.clone(), status.clone())).or_insert(0) += 1;
            rows.push(json!({"source": source, "file": rel, "grade": grade, "kind": kind, "status": status, "audit": v, "candidate": d}));
        }
    }

    let jsonl: String = rows.iter().map(|r| serde_json::to_string(r).unwrap_or_default() + "\n").collect();
    if let Err(e) = fs::write(out_dir.join("audit.jsonl"), jsonl) {
        eprintln!("audit-candidates: audit.jsonl 쓰기 실패: {e}");
        return 1;
    }
    let by_kind: BTreeMap<String, usize> = stats
        .iter()
        .map(|((s, g, k, st), n)| (format!("{s}|{g}|{k}|{st}"), *n))
        .collect();
    let summary = json!({"total": rows.len(), "by_kind": by_kind});
    if let Err(e) = fs::write(
        out_dir.join("audit_summary.json"),
        serde_json::to_string_pretty(&summary).unwrap_or_default() + "\n",
    ) {
        eprintln!("audit-candidates: audit_summary.json 쓰기 실패: {e}");
        return 1;
    }
    let mut md = vec![
        "# 문제 후보 원문 대조".to_string(),
        String::new(),
        format!("- 후보: {}건", rows.len()),
        String::new(),
        "| 코퍼스 | 등급 | 종류 | 상태 | 건수 |".into(),
        "|---|---|---|---|---:|".into(),
    ];
    for ((s, g, k, st), n) in &stats {
        md.push(format!("| {s} | {g} | {k} | {st} | {n} |"));
    }
    if let Err(e) = fs::write(out_dir.join("audit_report.md"), md.join("\n") + "\n") {
        eprintln!("audit-candidates: audit_report.md 쓰기 실패: {e}");
        return 1;
    }
    println!("[audit] {}건 -> {}/audit_report.md", rows.len(), out_dir.display());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mnorm_strips_quotes_and_spaces() {
        assert_eq!(mnorm(r#"제1조 "용어"란 테스트"#), "제1조''란테스트");
        assert_eq!(art_label(5002), "제5조의2");
    }

    #[test]
    fn run_rejects_missing_inputs_and_write_failures() {
        let root = std::env::temp_dir().join(format!("klaw_audit_missing_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let missing = vec![
            "--build".into(), root.join("build").to_string_lossy().into_owned(),
            "--snap".into(), root.join("snap").to_string_lossy().into_owned(),
            "--out".into(), root.join("out").to_string_lossy().into_owned(),
        ];
        assert_eq!(run(&missing), 2);

        let build = root.join("build");
        let snap = root.join("snap");
        let out = root.join("out");
        fs::create_dir_all(&build).unwrap();
        fs::create_dir_all(&snap).unwrap();
        // 존재하지만 비어 있는 --build / --snap 디렉터리도 침묵 성공 대신 exit 2 로 거부해야 한다.
        let empty_dirs = vec![
            "--build".into(), build.to_string_lossy().into_owned(),
            "--snap".into(), snap.to_string_lossy().into_owned(),
            "--out".into(), out.to_string_lossy().into_owned(),
        ];
        assert_eq!(run(&empty_dirs), 2);

        fs::create_dir_all(snap.join("law")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            "{\"law_id\":\"000001\",\"serial\":\"1\",\"name\":\"테스트법\"}\n",
        )
        .unwrap();
        assert_eq!(run(&empty_dirs), 2);

        fs::write(build.join("faults.jsonl"), "").unwrap();
        for name in ["audit.jsonl", "audit_summary.json", "audit_report.md"] {
            fs::create_dir_all(out.join(name)).unwrap();
        }
        let blocked = vec![
            "--build".into(), build.to_string_lossy().into_owned(),
            "--snap".into(), snap.to_string_lossy().into_owned(),
            "--out".into(), out.to_string_lossy().into_owned(),
        ];
        assert_eq!(run(&blocked), 1);
        let _ = fs::remove_dir_all(&root);
    }
}

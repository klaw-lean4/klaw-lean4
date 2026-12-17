//! 읽지 못한 문장에서 표기 규칙 갱신안을 받아 게이트로 거른다 (`scripts/propose_norm_rules.py` Rust 포팅, #273, #366).
//!
//! 사용:
//!   klaw-tools propose-norm-rules propose --build OUT/law --work DIR [--no-llm] [--limit N]
//!   klaw-tools propose-norm-rules gate --build OUT/law --work DIR [--proposals FILE] [--min-gain 2] [--accept]

use ksem_front::kterm::TermTable;
use ksem_front::{
    analyze_item, analyze_item_with_table, analyze_text, analyze_text_with_table, V,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

const JOSA: &[&str] = &["을", "를"];

#[derive(Debug, Clone)]
struct FailRec {
    text: String,
    count: usize,
    law: String,
    art: Value,
    unit: String,
}

fn collect_failures(build: &Path, work: &Path) -> Result<Vec<FailRec>, String> {
    let cache_path = work.join("failures.jsonl");
    if !cache_path.is_file() {
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut first: HashMap<String, Value> = HashMap::new();
        let sem_dir = build.join("sem");
        if let Ok(rd) = fs::read_dir(&sem_dir) {
            let mut files: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
                .collect();
            files.sort();
            for f in files {
                let Ok(txt) = fs::read_to_string(&f) else { continue };
                for ln in txt.lines() {
                    if !ln.contains(r#""ok":false"#) && !ln.contains(r#""ok": false"#) {
                        continue;
                    }
                    let Ok(r) = serde_json::from_str::<Value>(ln) else { continue };
                    if r.get("ok").and_then(Value::as_bool) != Some(false) {
                        continue;
                    }
                    let Some(t) = r.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    *counts.entry(t.to_string()).or_insert(0) += 1;
                    first.entry(t.to_string()).or_insert(r);
                }
            }
        }
        let mut sorted: Vec<(String, usize)> = counts.into_iter().collect();
        sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut out = String::new();
        for (t, k) in sorted {
            let r = first.get(&t).cloned().unwrap_or(Value::Null);
            out.push_str(
                &json!({
                    "text": t,
                    "count": k,
                    "reason": r.get("reason").cloned().unwrap_or(Value::Null),
                    "law": r.get("law").cloned().unwrap_or(Value::Null),
                    "art": r.get("art").cloned().unwrap_or(Value::Null),
                    "unit": r.get("unit").cloned().unwrap_or(Value::Null),
                })
                .to_string(),
            );
            out.push('\n');
        }
        fs::write(&cache_path, out).map_err(|e| e.to_string())?;
    }
    let txt = fs::read_to_string(&cache_path).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for ln in txt.lines() {
        if ln.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(ln) else { continue };
        out.push(FailRec {
            text: v.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
            count: v.get("count").and_then(Value::as_u64).unwrap_or(1) as usize,
            law: v.get("law").and_then(Value::as_str).unwrap_or("").to_string(),
            art: v.get("art").cloned().unwrap_or(Value::Null),
            unit: v.get("unit").and_then(Value::as_str).unwrap_or("").to_string(),
        });
    }
    Ok(out)
}

fn collect_vocab(build: &Path, work: &Path) -> Result<HashMap<String, usize>, String> {
    let cache_path = work.join("vocab.json");
    if !cache_path.is_file() {
        let mut c: HashMap<String, usize> = HashMap::new();
        let sem_dir = build.join("sem");
        if let Ok(rd) = fs::read_dir(&sem_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                    continue;
                }
                let Ok(txt) = fs::read_to_string(&p) else { continue };
                for ln in txt.lines() {
                    if !ln.contains(r#""ok":true"#) && !ln.contains(r#""ok": true"#) {
                        continue;
                    }
                    let Ok(r) = serde_json::from_str::<Value>(ln) else { continue };
                    if let Some(t) = r.get("text").and_then(Value::as_str) {
                        for w in t.split_whitespace() {
                            *c.entry(w.to_string()).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        fs::write(&cache_path, serde_json::to_string(&c).unwrap_or_default())
            .map_err(|e| e.to_string())?;
    }
    let txt = fs::read_to_string(&cache_path).map_err(|e| e.to_string())?;
    serde_json::from_str(&txt).map_err(|e| e.to_string())
}

fn noun_uses(vocab: &HashMap<String, usize>, w: &str) -> usize {
    JOSA.iter()
        .map(|j| *vocab.get(&format!("{w}{j}")).unwrap_or(&0))
        .sum()
}

pub fn why_not_rule(find: &str, to: &str) -> Option<&'static str> {
    if find.is_empty() || find == to {
        return Some("변화 없음");
    }
    let strip = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '·' | '"' | '\'' | '“' | '”' | '‘' | '’'))
            .collect()
    };
    if strip(find) != strip(to) {
        return Some("띄어쓰기·마침표·따옴표 외 글자가 바뀜");
    }
    None
}

fn is_hangul_word(w: &str) -> bool {
    w.chars().count() >= 2 && w.chars().all(|c| ('가'..='힣').contains(&c))
}

fn run_propose(build: &Path, work: &Path, min_noun: usize, limit: usize) -> i32 {
    let fails = match collect_failures(build, work) {
        Ok(f) => f,
        Err(e) => { eprintln!("[propose] {e}"); return 1; }
    };
    let vocab = match collect_vocab(build, work) {
        Ok(v) => v,
        Err(e) => { eprintln!("[propose] {e}"); return 1; }
    };
    let mut hints: BTreeMap<String, Value> = BTreeMap::new();
    for f in fails.iter().take(if limit > 0 { limit } else { usize::MAX }) {
        let len = f.text.chars().count();
        if !(8..=300).contains(&len) || f.text.contains("[수식]") {
            continue;
        }
        let ws: Vec<&str> = f.text.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).collect();
        for w in &ws {
            if is_hangul_word(w) && noun_uses(&vocab, w) >= min_noun {
                hints.entry(format!("N:{w}")).or_insert_with(|| {
                    json!({"noun": w, "by": "vocab", "src": {"law": f.law, "art": f.art, "text": f.text}})
                });
            }
            if w.chars().count() >= 4 && *vocab.get(*w).unwrap_or(&0) < 3 && is_hangul_word(w) {
                let chars: Vec<char> = w.chars().collect();
                let mut best: Option<(usize, usize)> = None;
                for cut in 2..chars.len().saturating_sub(1) {
                    let a: String = chars[..cut].iter().collect();
                    let b: String = chars[cut..].iter().collect();
                    let sc = (*vocab.get(&a).unwrap_or(&0)).min(*vocab.get(&b).unwrap_or(&0));
                    if sc >= 300 && best.map(|(_, bs)| sc > bs).unwrap_or(true) {
                        best = Some((cut, sc));
                    }
                }
                if let Some((cut, _)) = best {
                    let to = format!(
                        "{} {}",
                        chars[..cut].iter().collect::<String>(),
                        chars[cut..].iter().collect::<String>()
                    );
                    if why_not_rule(w, &to).is_none() {
                        hints.entry((*w).to_string()).or_insert_with(|| {
                            json!({"find": w, "to": to, "by": "vocab", "src": {"law": f.law, "art": f.art, "text": f.text}})
                        });
                    }
                }
            }
        }
    }
    let body: String = hints.values().map(|v| v.to_string() + "\n").collect();
    if let Err(e) = fs::write(work.join("proposals.jsonl"), body) {
        eprintln!("[propose] 쓰기 실패: {e}");
        return 1;
    }
    println!("[propose] 읽지 못한 글 {}개에서 후보 {}개 생성", fails.len(), hints.len());
    0
}

fn is_text_all_ok(out: &[V]) -> bool {
    !out.is_empty() && out.iter().all(|v| matches!(v.get("ok"), Some(V::Bool(true))))
}

fn why_not_noun(noun: &str) -> Option<&'static str> {
    let len = noun.chars().count();
    if !(2..=15).contains(&len) || !noun.chars().all(|c| ('가'..='힣').contains(&c)) {
        return Some("한글 2~15자 명사가 아님");
    }
    None
}

fn rec_parses_with_table(rec: &FailRec, table: &TermTable) -> bool {
    if rec.unit == "item" || rec.unit == "mok" {
        analyze_item_with_table(&rec.text, table).0
    } else {
        is_text_all_ok(&analyze_text_with_table(&rec.text, false, table))
    }
}

fn run_gate(build: &Path, work: &Path, proposals_path: Option<&Path>, min_gain: usize) -> i32 {
    let pfile = proposals_path
        .map(PathBuf::from)
        .unwrap_or_else(|| work.join("proposals.jsonl"));
    let Ok(txt) = fs::read_to_string(&pfile) else {
        eprintln!("[gate] 제안 파일 없음: {}", pfile.display());
        return 1;
    };
    let fails = match collect_failures(build, work) {
        Ok(f) => f,
        Err(e) => { eprintln!("[gate] {e}"); return 1; }
    };
    let empty_table = TermTable::empty();

    let mut ok_cnt = 0usize;
    let mut total = 0usize;
    let mut out_lines = Vec::new();
    for ln in txt.lines() {
        if ln.trim().is_empty() {
            continue;
        }
        let Ok(p) = serde_json::from_str::<Value>(ln) else { continue };
        total += 1;
        let find = p.get("find").and_then(Value::as_str);
        let to = p.get("to").and_then(Value::as_str);
        let noun = p.get("noun").and_then(Value::as_str);
        let mut why = match (find, to, noun) {
            (Some(f), Some(t), _) => why_not_rule(f, t).map(str::to_string),
            (None, None, Some(n)) => why_not_noun(n).map(str::to_string),
            _ => Some("규칙 형식 오류".into()),
        };
        let mut gain = 0usize;
        if why.is_none() {
            if let (Some(f), Some(t)) = (find, to) {
                for rec in &fails {
                    if !rec.text.contains(f) {
                        continue;
                    }
                    let rewritten = rec.text.replace(f, t);
                    if rewritten == rec.text {
                        continue;
                    }
                    let parsed_ok = if rec.unit == "item" || rec.unit == "mok" {
                        !analyze_item(&rec.text).0 && analyze_item(&rewritten).0
                    } else {
                        !is_text_all_ok(&analyze_text(&rec.text, false))
                            && is_text_all_ok(&analyze_text(&rewritten, false))
                    };
                    if parsed_ok {
                        gain += rec.count;
                    }
                }
                if gain < min_gain {
                    why = Some(format!("새로 읽히는 문장이 {gain}개"));
                }
            } else if let Some(n) = noun {
                let cand_table = TermTable::from_entries(vec![n.to_string()], vec![]);
                for rec in &fails {
                    if !rec.text.contains(n) {
                        continue;
                    }
                    if !rec_parses_with_table(rec, &empty_table)
                        && rec_parses_with_table(rec, &cand_table)
                    {
                        gain += rec.count;
                    }
                }
                if gain < min_gain {
                    why = Some(format!("새로 읽히는 문장이 {gain}개"));
                }
            }
        }
        let accepted = why.is_none();
        if accepted {
            ok_cnt += 1;
        }
        let rule_name = find
            .map(str::to_string)
            .or_else(|| noun.map(|n| format!("N:{n}")))
            .unwrap_or_default();
        out_lines.push(
            json!({"rule": rule_name, "to": to, "ok": accepted, "why": why, "gain": gain}).to_string(),
        );
    }
    let body = if out_lines.is_empty() {
        String::new()
    } else {
        out_lines.join("\n") + "\n"
    };
    if let Err(e) = fs::write(work.join("verdict.jsonl"), body) {
        eprintln!("[gate] verdict.jsonl 쓰기 실패: {e}");
        return 1;
    }
    println!("[gate] 안 {total}개, 받음 {ok_cnt}개");
    0
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools propose-norm-rules <propose|gate> --build DIR --work DIR [options]");
        return if args.is_empty() { 2 } else { 0 };
    }
    let cmd = args[0].as_str();
    let mut build: Option<PathBuf> = None;
    let mut work: Option<PathBuf> = None;
    let mut proposals: Option<PathBuf> = None;
    let mut min_noun = 20usize;
    let mut min_gain = 2usize;
    let mut limit = 0usize;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--build" if i + 1 < args.len() => { build = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--work" if i + 1 < args.len() => { work = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--proposals" if i + 1 < args.len() => { proposals = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--min-noun" if i + 1 < args.len() => { min_noun = args[i + 1].parse().unwrap_or(20); i += 2; }
            "--min-gain" if i + 1 < args.len() => { min_gain = args[i + 1].parse().unwrap_or(2); i += 2; }
            "--limit" if i + 1 < args.len() => { limit = args[i + 1].parse().unwrap_or(0); i += 2; }
            "--no-llm" | "--all" | "--accept" => { i += 1; }
            "--jobs" | "--model" | "--batch" | "--parallel" if i + 1 < args.len() => { i += 2; }
            other => { eprintln!("propose-norm-rules: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    let (Some(build), Some(work)) = (build, work) else {
        eprintln!("--build 및 --work 가 필요합니다");
        return 2;
    };
    if let Err(e) = fs::create_dir_all(&work) {
        eprintln!("{e}");
        return 1;
    }
    match cmd {
        "propose" => run_propose(&build, &work, min_noun, limit),
        "gate" => run_gate(&build, &work, proposals.as_deref(), min_gain),
        other => { eprintln!("알 수 없는 명령: {other}"); 2 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn why_not_rule_allows_spacing_only() {
        assert!(why_not_rule("할수 있다", "할 수 있다").is_none());
        assert!(why_not_rule("할수 있다", "할 수 없다").is_some());
        assert!(why_not_rule("같다", "같다").is_some());
    }

    #[test]
    fn gate_measures_noun_gain_and_enforces_min_gain() {
        let dir = std::env::temp_dir().join(format!("klaw-propose-gate-635-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let build = dir.join("build");
        let work = dir.join("work");
        fs::create_dir_all(build.join("sem")).unwrap();
        fs::create_dir_all(&work).unwrap();
        fs::write(
            work.join("failures.jsonl"),
            concat!(
                "{\"text\":\"적극 또는 소극의 요건\",\"count\":2,\"law\":\"000001\",\"art\":1000,\"unit\":\"item\"}\n",
                "{\"text\":\"무관한 미파싱 문장\",\"count\":5,\"law\":\"000001\",\"art\":2000,\"unit\":\"para\"}\n"
            ),
        )
        .unwrap();
        let props = work.join("proposals.jsonl");
        fs::write(
            &props,
            concat!(
                "{\"noun\":\"없는명사\"}\n",
                "{\"noun\":\"적극\"}\n"
            ),
        )
        .unwrap();

        let rc = run_gate(&build, &work, Some(&props), 2);
        assert_eq!(rc, 0);
        let lines: Vec<Value> = fs::read_to_string(work.join("verdict.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["rule"], "N:없는명사");
        assert_eq!(lines[0]["ok"], false, "gain 0 명사안은 min_gain 2 에서 거부되어야 함");
        assert_eq!(lines[0]["gain"], 0);
        assert_eq!(lines[1]["rule"], "N:적극");
        assert_eq!(lines[1]["ok"], true, "실제 2건 구제한 명사안은 채택되어야 함");
        assert_eq!(lines[1]["gain"], 2);
        let _ = fs::remove_dir_all(&dir);
    }
}

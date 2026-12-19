//! 읽지 못한 문장에서 표기 규칙 갱신안을 받아 게이트로 거른다 (`scripts/propose_norm_rules.py` Rust 포팅, #273, #366).
//!
//! 사용:
//!   klaw-tools propose-norm-rules propose --build OUT/law --work DIR [--limit N] [--force]
//!   klaw-tools propose-norm-rules gate --build OUT/law --work DIR [--proposals FILE] [--min-gain 2] [--accept [--rules FILE]]
//!
//! `propose` 는 LLM 없이 읽히는 문장의 어절 빈도표만으로 안을 낸다(`--no-llm` 모드). LLM 호출 옵션은
//! 구현이 없으므로 받아만 두지 않고 오류로 끝낸다.

use ksem_front::kterm::TermTable;
use ksem_front::{
    analyze_item, analyze_item_with_table, analyze_text, analyze_text_with_table, V,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const JOSA: &[&str] = &["을", "를"];

#[derive(Debug, Clone)]
struct FailRec {
    text: String,
    /// 같은 실패 문장의 전역 건수.
    count: usize,
    /// 대표 출처(첫 발생)의 법령·조. 전부가 이 조에서 발생한 것은 아니다 (#912).
    law: String,
    art: Value,
    unit: String,
    reason: Value,
    /// 발생한 서로 다른 reason 목록.
    reasons: Vec<Value>,
    /// 출처별 (법령, 조, 사유) 건수.
    by_source: Vec<Value>,
}

fn source_breakdown(f: &FailRec) -> Value {
    let by = if f.by_source.is_empty() {
        vec![json!({"law": f.law, "art": f.art, "reason": f.reason, "count": f.count})]
    } else {
        f.by_source.clone()
    };
    json!({
        "law": f.law,
        "art": f.art,
        "representative": true,
        "count_total": f.count,
        "reasons": f.reasons,
        "by_source": by,
        "text": f.text,
    })
}

fn sem_files(build: &Path) -> Result<Vec<PathBuf>, String> {
    let sem_dir = build.join("sem");
    let rd = fs::read_dir(&sem_dir)
        .map_err(|e| format!("빌드의 sem 폴더를 읽지 못함 ({}): {e}", sem_dir.display()))?;
    let mut files: Vec<PathBuf> = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| format!("sem 폴더 항목을 읽지 못함: {e}"))?;
        let p = ent.path();
        if p.extension().and_then(|s| s.to_str()) == Some("jsonl") && p.is_file() {
            files.push(p);
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(format!("빌드의 sem 폴더에 jsonl 이 없음: {}", sem_dir.display()));
    }
    Ok(files)
}

/// 캐시가 어느 빌드에서 나왔는지 가리키는 지문. 파일 이름·크기·수정 시각으로 만든다.
fn build_fingerprint(files: &[PathBuf]) -> String {
    let mut h = Sha256::new();
    for p in files {
        let md = fs::metadata(p).ok();
        let len = md.as_ref().map(|m| m.len()).unwrap_or(0);
        let mtime = md
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        h.update(p.to_string_lossy().as_bytes());
        h.update([0u8]);
        h.update(len.to_le_bytes());
        h.update(mtime.to_le_bytes());
    }
    format!("{:x}", h.finalize())
}

fn cache_read(path: &Path, fp: &str) -> Option<String> {
    let txt = fs::read_to_string(path).ok()?;
    let mut lines = txt.lines();
    let head: Value = serde_json::from_str(lines.next()?).ok()?;
    if head.get("build").and_then(Value::as_str) != Some(fp) {
        return None;
    }
    Some(lines.collect::<Vec<_>>().join("\n"))
}

fn write_atomic(path: &Path, body: &str) -> Result<(), String> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, body).map_err(|e| format!("{} 쓰기 실패: {e}", path.display()))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("{} 이름 바꾸기 실패: {e}", path.display())
    })
}

fn cache_write(path: &Path, fp: &str, body: &str) -> Result<(), String> {
    let head = json!({"build": fp}).to_string();
    write_atomic(path, &format!("{head}\n{body}"))
}

fn collect_failures(build: &Path, work: &Path) -> Result<Vec<FailRec>, String> {
    let files = sem_files(build)?;
    let fp = build_fingerprint(&files);
    let cache_path = work.join("failures.jsonl");
    if let Some(body) = cache_read(&cache_path, &fp) {
        return Ok(parse_failures(&body));
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut first: HashMap<String, Value> = HashMap::new();
    let mut sources: HashMap<String, BTreeMap<(String, String, String), usize>> = HashMap::new();
    let mut malformed = 0usize;
    for f in &files {
        let txt = fs::read_to_string(f)
            .map_err(|e| format!("sem 파일을 읽지 못함 ({}): {e}", f.display()))?;
        for ln in txt.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            let Ok(r) = serde_json::from_str::<Value>(ln) else {
                malformed += 1;
                continue;
            };
            if r.get("ok").and_then(Value::as_bool) != Some(false) {
                continue;
            }
            let Some(t) = r.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let key = t.to_string();
            *counts.entry(key.clone()).or_insert(0) += 1;
            let law_s = r.get("law").and_then(Value::as_str).unwrap_or("").to_string();
            let art_s = r.get("art").map(Value::to_string).unwrap_or_else(|| "null".into());
            let reason_s = r.get("reason").map(Value::to_string).unwrap_or_else(|| "null".into());
            *sources
                .entry(key.clone())
                .or_default()
                .entry((law_s, art_s, reason_s))
                .or_insert(0) += 1;
            first.entry(key).or_insert(r);
        }
    }
    if malformed > 0 {
        eprintln!("[propose] 경고: 해석하지 못한 sem 행 {malformed}개를 건너뜀");
    }
    let mut sorted: Vec<(String, usize)> = counts.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut out = String::new();
    for (t, k) in sorted {
        let r = first.get(&t).cloned().unwrap_or(Value::Null);
        let by: Vec<Value> = sources
            .get(&t)
            .map(|m| {
                m.iter()
                    .map(|((law, art_s, reason_s), n)| {
                        json!({
                            "law": law,
                            "art": serde_json::from_str::<Value>(art_s).unwrap_or(Value::Null),
                            "reason": serde_json::from_str::<Value>(reason_s).unwrap_or(Value::Null),
                            "count": n,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut reasons: Vec<Value> = Vec::new();
        for e in &by {
            let rr = e.get("reason").cloned().unwrap_or(Value::Null);
            if !reasons.contains(&rr) {
                reasons.push(rr);
            }
        }
        out.push_str(
            &json!({
                "text": t,
                "count": k,
                "reason": r.get("reason").cloned().unwrap_or(Value::Null),
                "law": r.get("law").cloned().unwrap_or(Value::Null),
                "art": r.get("art").cloned().unwrap_or(Value::Null),
                "unit": r.get("unit").cloned().unwrap_or(Value::Null),
                // law·art·reason 은 대표(첫 발생)일 뿐 전부가 그 출처인 것은 아니다 (#912).
                "representative": true,
                "reasons": reasons,
                "by_source": by,
            })
            .to_string(),
        );
        out.push('\n');
    }
    cache_write(&cache_path, &fp, &out)?;
    Ok(parse_failures(&out))
}

fn parse_failures(body: &str) -> Vec<FailRec> {
    let mut out = Vec::new();
    for ln in body.lines() {
        if ln.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(ln) else { continue };
        let reason = v.get("reason").cloned().unwrap_or(Value::Null);
        let by_source = v.get("by_source").and_then(Value::as_array).cloned().unwrap_or_default();
        let reasons = v.get("reasons").and_then(Value::as_array).cloned().unwrap_or_else(|| {
            if reason.is_null() { Vec::new() } else { vec![reason.clone()] }
        });
        out.push(FailRec {
            text: v.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
            count: v.get("count").and_then(Value::as_u64).unwrap_or(1) as usize,
            law: v.get("law").and_then(Value::as_str).unwrap_or("").to_string(),
            art: v.get("art").cloned().unwrap_or(Value::Null),
            unit: v.get("unit").and_then(Value::as_str).unwrap_or("").to_string(),
            reason,
            reasons,
            by_source,
        });
    }
    out
}

fn collect_vocab(build: &Path, work: &Path) -> Result<HashMap<String, usize>, String> {
    let files = sem_files(build)?;
    let fp = build_fingerprint(&files);
    let cache_path = work.join("vocab.json");
    if let Some(body) = cache_read(&cache_path, &fp) {
        return serde_json::from_str(&body).map_err(|e| format!("vocab 캐시 손상: {e}"));
    }
    let mut c: HashMap<String, usize> = HashMap::new();
    let mut malformed = 0usize;
    for p in &files {
        let txt = fs::read_to_string(p)
            .map_err(|e| format!("sem 파일을 읽지 못함 ({}): {e}", p.display()))?;
        // 부분 문자열 검색은 중첩 객체의 "ok":true 를 실패 행으로 넣고 `"ok" : true` 를 놓친다.
        // 행을 해석해 실제 ok 값을 본다.
        for ln in txt.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            let Ok(r) = serde_json::from_str::<Value>(ln) else {
                malformed += 1;
                continue;
            };
            if r.get("ok").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            if let Some(t) = r.get("text").and_then(Value::as_str) {
                for w in t.split_whitespace() {
                    *c.entry(w.to_string()).or_insert(0) += 1;
                }
            }
        }
    }
    if malformed > 0 {
        eprintln!("[propose] 경고: 해석하지 못한 sem 행 {malformed}개를 건너뜀");
    }
    let body = serde_json::to_string(&c).unwrap_or_else(|_| "{}".into());
    cache_write(&cache_path, &fp, &body)?;
    Ok(c)
}

fn noun_uses(vocab: &HashMap<String, usize>, w: &str) -> usize {
    JOSA.iter()
        .map(|j| *vocab.get(&format!("{w}{j}")).unwrap_or(&0))
        .sum()
}

fn strip_markup(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '·' | '"' | '\'' | '“' | '”' | '‘' | '’'))
        .collect()
}

pub fn why_not_rule(find: &str, to: &str) -> Option<&'static str> {
    if find == to {
        return Some("변화 없음");
    }
    let f = strip_markup(find);
    let t = strip_markup(to);
    // 마침표·따옴표만으로 된 find 는 빈 문자열을 찾는 규칙이 되어 문장 어디에나 걸린다.
    if f.is_empty() {
        return Some("find 가 마침표·따옴표뿐임");
    }
    if t.is_empty() {
        return Some("to 가 마침표·따옴표뿐임");
    }
    if f != t {
        return Some("띄어쓰기·마침표·따옴표 외 글자가 바뀜");
    }
    // 표기 규칙은 띄어쓰기·마침표 자리를 바로잡는 것이지 새 문장 경계를 만드는 것이 아니다.
    if find.matches('.').count() != to.matches('.').count() {
        return Some("문장 부호(마침표)를 더하거나 빼는 안");
    }
    None
}

fn is_hangul_word(w: &str) -> bool {
    w.chars().count() >= 2 && w.chars().all(|c| ('가'..='힣').contains(&c))
}

fn eligible(f: &FailRec) -> bool {
    let len = f.text.chars().count();
    (8..=300).contains(&len)
        && !f.text.contains("[수식]")
        && !f.text.chars().any(|c| ('\u{2500}'..='\u{257f}').contains(&c))
}

fn run_propose(build: &Path, work: &Path, min_noun: usize, limit: usize, force: bool) -> i32 {
    let fails = match collect_failures(build, work) {
        Ok(f) => f,
        Err(e) => { eprintln!("[propose] {e}"); return 1; }
    };
    let vocab = match collect_vocab(build, work) {
        Ok(v) => v,
        Err(e) => { eprintln!("[propose] {e}"); return 1; }
    };
    let proposals_path = work.join("proposals.jsonl");
    if !force && fs::metadata(&proposals_path).map(|m| m.len() > 0).unwrap_or(false) {
        eprintln!(
            "[propose] 기존 제안을 덮어쓰지 않습니다: {} (덮어쓰려면 --force)",
            proposals_path.display()
        );
        return 1;
    }
    // 한도는 적격성 검사를 마친 문장에만 적용한다. 짧은 문장이 한도를 소모하지 않게 한다.
    let targets: Vec<&FailRec> = fails.iter().filter(|f| eligible(f)).collect();
    let targets: Vec<&FailRec> = if limit > 0 { targets.into_iter().take(limit).collect() } else { targets };
    let mut hints: BTreeMap<String, Value> = BTreeMap::new();
    for f in targets {
        let ws: Vec<&str> = f.text.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).collect();
        for w in &ws {
            if is_hangul_word(w) && noun_uses(&vocab, w) >= min_noun {
                hints.entry(format!("N:{w}")).or_insert_with(|| {
                    json!({"noun": w, "by": "vocab", "src": source_breakdown(f)})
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
                            json!({"find": w, "to": to, "by": "vocab", "src": source_breakdown(f)})
                        });
                    }
                }
            }
        }
    }
    let body: String = hints.values().map(|v| v.to_string() + "\n").collect();
    if let Err(e) = write_atomic(&proposals_path, &body) {
        eprintln!("[propose] {e}");
        return 1;
    }
    println!("[propose] 읽지 못한 글 {}개에서 후보 {}개 생성", fails.len(), hints.len());
    0
}

fn find_rules_path() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let p = dir.join("ksem").join("norm_rules.json");
        if p.is_file() {
            return Some(p);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// 규칙 표에 이미 있는 항목. 치환 규칙은 `to` 까지 같을 때만 이미 받은 것으로 본다.
#[derive(Default)]
struct KnownRules {
    rules: HashMap<String, Option<String>>,
    nouns: HashSet<String>,
}

impl KnownRules {
    /// find 가 "N:" 으로 시작하는 치환 규칙을 명사 규칙으로 오인하지 않도록
    /// 이름 문자열이 아니라 find·noun 자체로 판정한다.
    fn contains(&self, find: Option<&str>, noun: Option<&str>) -> bool {
        if let Some(n) = noun {
            self.nouns.contains(n)
        } else if let Some(f) = find {
            self.rules.contains_key(f)
        } else {
            false
        }
    }

    /// 제안이 이미 받아들인 규칙과 같은 효과인지 본다(재실행 멱등성).
    /// 같은 이름이라도 치환 결과가 다르면 충돌이다.
    fn same_as(&self, find: Option<&str>, to: Option<&str>, noun: Option<&str>) -> bool {
        if let Some(n) = noun {
            return self.nouns.contains(n);
        }
        match (find, to) {
            (Some(f), Some(t)) => self.rules.get(f).and_then(|x| x.as_deref()) == Some(t),
            _ => false,
        }
    }
}

fn known_rules(path: &Path) -> KnownRules {
    let mut out = KnownRules::default();
    let Ok(txt) = fs::read_to_string(path) else { return out };
    let Ok(v) = serde_json::from_str::<Value>(&txt) else { return out };
    if let Some(rs) = v.get("rules").and_then(Value::as_array) {
        for r in rs {
            if let Some(f) = r.get("find").and_then(Value::as_str) {
                let to = r.get("to").and_then(Value::as_str).map(str::to_string);
                out.rules.insert(f.to_string(), to);
            }
        }
    }
    if let Some(ns) = v.get("nouns").and_then(Value::as_array) {
        for n in ns {
            if let Some(w) = n.get("noun").and_then(Value::as_str) {
                out.nouns.insert(w.to_string());
            }
        }
    }
    out
}

/// 받은 안을 규칙 표에 더한다. 기존 항목은 그대로 두고 find·noun 으로 정렬한다.
fn accept_rules(path: &Path, accepted: &[Value]) -> Result<usize, String> {
    // 두 게이트가 겹쳐 돌아 서로 다른 규칙을 받아들여도 나중 쓰기가 먼저 것을 지우지 않게 한다 (#911).
    let _lock = crate::filelock::lock_exclusive(&crate::filelock::sibling_lock_path(path))?;
    let txt = fs::read_to_string(path).map_err(|e| format!("규칙 표를 읽지 못함 ({}): {e}", path.display()))?;
    let mut v: Value = serde_json::from_str(&txt).map_err(|e| format!("규칙 표 해석 실패: {e}"))?;
    let key = |p: &Value| -> String {
        p.get("find")
            .or_else(|| p.get("noun"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let row = |p: &Value| -> Value {
        let mut o = serde_json::Map::new();
        for k in ["find", "to", "noun", "by", "src"] {
            if let Some(x) = p.get(k) {
                o.insert(k.to_string(), x.clone());
            }
        }
        Value::Object(o)
    };
    let mut added = 0usize;
    for p in accepted {
        let name = key(p);
        let slot = if p.get("noun").is_some() { "nouns" } else { "rules" };
        let arr = v
            .get_mut(slot)
            .and_then(Value::as_array_mut)
            .ok_or_else(|| format!("규칙 표에 {slot} 배열이 없음"))?;
        if arr.iter().any(|r| key(r) == name) {
            continue;
        }
        arr.push(row(p));
        arr.sort_by_key(key);
        added += 1;
    }
    if added == 0 {
        // 이미 있는 규칙만 받으면 표를 다시 쓰지 않는다(#915). 재실행이 파일을 바꾸면 안 된다.
        return Ok(0);
    }
    let dump = |arr: &[Value]| -> String {
        arr.iter()
            .enumerate()
            .map(|(i, x)| {
                format!(
                    "\n{}{}",
                    x,
                    if i + 1 < arr.len() { "," } else { "" }
                )
            })
            .collect()
    };
    let rules = dump(v.get("rules").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]));
    let nouns = dump(v.get("nouns").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]));
    write_atomic(path, &format!("{{\"rules\": [{rules}\n], \"nouns\": [{nouns}\n]}}\n"))?;
    Ok(added)
}

fn is_text_all_ok(out: &[V]) -> bool {
    !out.is_empty() && out.iter().all(|v| matches!(v.get("ok"), Some(V::Bool(true))))
}

fn rec_parses_with_table(rec: &FailRec, table: &TermTable) -> bool {
    if rec.unit == "item" || rec.unit == "mok" {
        analyze_item_with_table(&rec.text, table).0
    } else {
        is_text_all_ok(&analyze_text_with_table(&rec.text, false, table))
    }
}

fn run_gate(
    build: &Path,
    work: &Path,
    proposals_path: Option<&Path>,
    min_gain: usize,
    accept: bool,
    rules_path: Option<PathBuf>,
) -> i32 {
    let pfile = proposals_path
        .map(PathBuf::from)
        .unwrap_or_else(|| work.join("proposals.jsonl"));
    let txt = match fs::read_to_string(&pfile) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[gate] 제안 파일을 읽지 못함 ({}): {e}", pfile.display());
            return 1;
        }
    };
    let fails = match collect_failures(build, work) {
        Ok(f) => f,
        Err(e) => { eprintln!("[gate] {e}"); return 1; }
    };
    let known = rules_path.as_deref().map(known_rules).unwrap_or_default();
    let empty_table = TermTable::empty();

    let mut ok_cnt = 0usize;
    let mut total = 0usize;
    let mut malformed = 0usize;
    let mut seen: HashSet<String> = HashSet::new();
    let mut accepted: Vec<Value> = Vec::new();
    let mut out_lines = Vec::new();
    for ln in txt.lines() {
        if ln.trim().is_empty() {
            continue;
        }
        let p = match serde_json::from_str::<Value>(ln) {
            Ok(v @ Value::Object(_)) => v,
            _ => {
                malformed += 1;
                continue;
            }
        };
        total += 1;
        let find = p.get("find").and_then(Value::as_str);
        let to = p.get("to").and_then(Value::as_str);
        let noun = p.get("noun").and_then(Value::as_str);
        let rule_name = find
            .map(str::to_string)
            .or_else(|| noun.map(|n| format!("N:{n}")))
            .unwrap_or_default();
        // find="N:값" 치환 규칙과 noun="값" 명사 규칙이 중복 판정에서 충돌하지 않게
        // 표시 이름과 별도로 이름공간을 나눈 키를 쓴다.
        let seen_key = match (find, noun) {
            (Some(f), _) => format!("F:{f}"),
            (None, Some(n)) => format!("N:{n}"),
            (None, None) => String::new(),
        };
        let mut why = match (find, to, noun) {
            (Some(f), Some(t), None) => why_not_rule(f, t).map(str::to_string),
            (None, None, Some(n)) if is_hangul_word(n) => None,
            (None, None, Some(_)) => Some("명사 형식 오류".to_string()),
            (Some(_), Some(_), Some(_)) => Some("규칙 형식 오류 (find 와 noun 이 함께 있음)".to_string()),
            _ => Some("규칙 형식 오류".to_string()),
        };
        if why.is_none() && rule_name.is_empty() {
            why = Some("규칙 형식 오류".to_string());
        }
        // 같은 규칙을 두 번 세지 않는다. 뒤에 온 같은 이름의 안은 받지 않는다.
        if why.is_none() && !seen.insert(seen_key) {
            why = Some("같은 규칙이 이미 있음".to_string());
        }
        if why.is_none() && known.contains(find, noun) {
            // #915: 이미 받아들인 것과 같은 규칙이면 재실행으로 보고 받아들인다.
            // 같은 이름이라도 다른 치환이면 거부한다.
            if !known.same_as(find, to, noun) {
                why = Some("같은 규칙이 이미 있음".to_string());
            }
        }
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
                    // 원래 읽히지 않던 문장이 치환 뒤 읽힐 때만 이득으로 센다.
                    // 치환문이 여전히 파싱 실패(`ok: false`)이거나 원문이 이미 읽히면 세지 않는다.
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
                // 명사 후보도 실파싱으로 잰다. 후보 명사를 넣은 표로 새로 읽히는
                // 문장만 이득이며, `--min-gain` 에 못 미치면 받지 않는다.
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
        let ok = why.is_none();
        if ok {
            ok_cnt += 1;
            accepted.push(p.clone());
        }
        out_lines.push(
            json!({"rule": rule_name, "to": to, "ok": ok, "why": why, "gain": gain}).to_string(),
        );
    }
    if let Err(e) = write_atomic(&work.join("verdict.jsonl"), &(out_lines.join("\n") + "\n")) {
        eprintln!("[gate] {e}");
        return 1;
    }
    if malformed > 0 {
        eprintln!("[gate] 경고: 해석하지 못한 제안 행 {malformed}개를 건너뜀");
    }
    println!("[gate] 안 {total}개, 받음 {ok_cnt}개");
    if total == 0 {
        eprintln!("[gate] 받을 안이 없습니다: {}", pfile.display());
        return 1;
    }
    if malformed > 0 {
        // 손상 행이 있으면 판정표는 남기되 성공으로 끝내지 않고 `--accept` 도 진행하지 않는다.
        eprintln!("[gate] 해석하지 못한 제안 행이 있어 규칙 표를 바꾸지 않았습니다");
        return 1;
    }
    if accept {
        if accepted.is_empty() {
            eprintln!("[gate] --accept: 받은 안이 없어 규칙 표를 바꾸지 않았습니다");
            return 1;
        }
        let path = match rules_path.or_else(find_rules_path) {
            Some(p) => p,
            None => {
                eprintln!("[gate] --accept: ksem/norm_rules.json 을 찾지 못했습니다 (--rules PATH)");
                return 1;
            }
        };
        match accept_rules(&path, &accepted) {
            Ok(n) => println!("[gate] {} 에 {n}개를 더함", path.display()),
            Err(e) => { eprintln!("[gate] {e}"); return 1; }
        }
    }
    0
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools propose-norm-rules <propose|gate> --build DIR --work DIR [options]");
        return if args.is_empty() { 2 } else { 0 };
    }
    let cmd = args[0].as_str();
    if cmd != "propose" && cmd != "gate" {
        eprintln!("알 수 없는 명령: {cmd}");
        return 2;
    }
    let mut build: Option<PathBuf> = None;
    let mut work: Option<PathBuf> = None;
    let mut proposals: Option<PathBuf> = None;
    let mut rules: Option<PathBuf> = None;
    let mut min_noun = 20usize;
    let mut min_gain = 2usize;
    let mut limit = 0usize;
    let mut accept = false;
    let mut force = false;
    let mut i = 1;
    while i < args.len() {
        let need = |i: usize| args.get(i + 1).cloned();
        match args[i].as_str() {
            "--build" => match need(i) {
                Some(v) => { build = Some(PathBuf::from(v)); i += 2; }
                None => { eprintln!("--build 값이 없습니다"); return 2; }
            },
            "--work" => match need(i) {
                Some(v) => { work = Some(PathBuf::from(v)); i += 2; }
                None => { eprintln!("--work 값이 없습니다"); return 2; }
            },
            "--proposals" => match need(i) {
                Some(v) => { proposals = Some(PathBuf::from(v)); i += 2; }
                None => { eprintln!("--proposals 값이 없습니다"); return 2; }
            },
            "--rules" => match need(i) {
                Some(v) => { rules = Some(PathBuf::from(v)); i += 2; }
                None => { eprintln!("--rules 값이 없습니다"); return 2; }
            },
            "--min-noun" => match need(i).map(|v| v.parse::<usize>()) {
                Some(Ok(v)) if v > 0 => { min_noun = v; i += 2; }
                Some(Ok(_)) => { eprintln!("--min-noun 은 1 이상이어야 합니다"); return 2; }
                Some(Err(_)) => { eprintln!("--min-noun 은 정수여야 합니다"); return 2; }
                None => { eprintln!("--min-noun 값이 없습니다"); return 2; }
            },
            "--min-gain" => match need(i).map(|v| v.parse::<usize>()) {
                Some(Ok(v)) if v > 0 => { min_gain = v; i += 2; }
                Some(Ok(_)) => { eprintln!("--min-gain 은 1 이상이어야 합니다 (이득 0인 안은 받지 않습니다)"); return 2; }
                Some(Err(_)) => { eprintln!("--min-gain 은 정수여야 합니다"); return 2; }
                None => { eprintln!("--min-gain 값이 없습니다"); return 2; }
            },
            "--limit" => match need(i).map(|v| v.parse::<usize>()) {
                Some(Ok(v)) => { limit = v; i += 2; }
                Some(Err(_)) => { eprintln!("--limit 은 0 이상의 정수여야 합니다"); return 2; }
                None => { eprintln!("--limit 값이 없습니다"); return 2; }
            },
            "--no-llm" => { i += 1; }
            "--accept" if cmd == "gate" => { accept = true; i += 1; }
            "--force" if cmd == "propose" => { force = true; i += 1; }
            // 구현이 없는 옵션은 받아만 두지 않는다.
            "--all" | "--model" | "--jobs" | "--batch" | "--parallel" => {
                eprintln!("propose-norm-rules: 지원하지 않는 옵션입니다 (LLM 호출 없이 빈도표로만 제안합니다): {}", args[i]);
                return 2;
            }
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
        "propose" => run_propose(&build, &work, min_noun, limit, force),
        _ => run_gate(&build, &work, proposals.as_deref(), min_gain, accept, rules),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_915_known_rules_distinguishes_n_prefix_find_from_noun() {
        let mut known = KnownRules::default();
        known
            .rules
            .insert("N:값".to_string(), Some("N: 값".to_string()));
        known.nouns.insert("값".to_string());
        // 양성: "N:" 으로 시작하는 find 는 치환 규칙으로, noun 은 명사로 각각 찾는다.
        assert!(known.contains(Some("N:값"), None));
        assert!(known.contains(None, Some("값")));
        assert!(known.same_as(Some("N:값"), Some("N: 값"), None));
        // 음성 대조: 서로의 이름공간에서는 찾지 못하고, 다른 치환은 같은 규칙이 아니다.
        assert!(!known.contains(Some("값"), None));
        assert!(!known.contains(None, Some("N:값")));
        assert!(!known.same_as(Some("N:값"), Some("다른 값"), None));
        assert!(!known.contains(None, None));
    }

    /// #915: run_gate 에서 find="N:값" 치환 규칙과 noun="값" 명사 규칙이
    /// seen_key(F:/N:) 분리로 중복 충돌 없이 함께 판정되는지 확인한다(INV-10).
    #[test]
    fn issue_915_run_gate_separates_n_prefix_find_from_noun() {
        let root = tmp("gate915ns");
        let build = write_build(
            &root,
            &[(
                "law_1.jsonl",
                "{\"ok\":false,\"text\":\"N:값과 적극의 요건\",\"law\":\"시험법\",\"art\":1000,\"unit\":\"item\"}\n",
            )],
        );
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let rules = root.join("norm_rules.json");
        fs::write(&rules, "{\"rules\": [], \"nouns\": []}\n").unwrap();
        fs::write(
            work.join("proposals.jsonl"),
            concat!(
                "{\"find\":\"N:적극\",\"to\":\"N: 적극\",\"by\":\"rule\"}\n",
                "{\"noun\":\"적극\",\"by\":\"vocab\"}\n",
            ),
        )
        .unwrap();
        let _ = run_gate(&build, &work, None, 1, false, Some(rules));
        let rows: Vec<Value> = fs::read_to_string(work.join("verdict.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(
            rows.iter()
                .all(|r| r["why"].as_str() != Some("같은 규칙이 이미 있음")),
            "find=\"N:적극\" 와 noun=\"적극\" 이 seen_key 충돌하면 안 된다: {rows:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("klaw_prop_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_build(root: &Path, files: &[(&str, &str)]) -> PathBuf {
        let b = root.join("law");
        fs::create_dir_all(b.join("sem")).unwrap();
        for (name, body) in files {
            fs::write(b.join("sem").join(name), body).unwrap();
        }
        b
    }

    #[test]
    fn why_not_rule_allows_spacing_only() {
        assert!(why_not_rule("할수 있다", "할 수 있다").is_none());
        assert!(why_not_rule("할수 있다", "할 수 없다").is_some());
        assert!(why_not_rule("같다", "같다").is_some());
        // 마침표·따옴표만으로 된 find 는 문장 어디에나 걸리므로 받지 않는다.
        assert!(why_not_rule("\"", "").is_some());
        assert!(why_not_rule("..", "").is_some());
        assert!(why_not_rule("그런데", "그런데.").is_some());
        // 따옴표 자리를 바로잡는 안(마침표·따옴표 숫자가 같음)은 받는다.
        assert_eq!(why_not_rule("\"가나\"", "'가나'"), None);
        // 글자 없이 마침표·따옴표만 바뀌는 find 는 빈 문자열을 찾게 되므로 받지 않는다.
        assert!(why_not_rule("\"", "''").is_some());
    }

    #[test]
    fn vocab_and_failures_read_the_real_ok_field() {
        let root = tmp("okfield");
        let body = "{\"ok\" : true,\"text\":\"읽힌 문장 하나\"}\n".to_string()
            + "{\"ok\":false,\"text\":\"실패 문장 둘\",\"note\":{\"ok\":true}}\n";
        let build = write_build(&root, &[("law_1.jsonl", &body)]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let vocab = collect_vocab(&build, &work).unwrap();
        // `"ok" : true` 처럼 공백이 달라도 읽히는 문장으로 센다.
        assert!(vocab.contains_key("읽힌"));
        // 중첩 객체에 "ok":true 문자열이 있는 실패 행은 어휘에 넣지 않는다.
        assert!(!vocab.contains_key("실패"));
        let fails = collect_failures(&build, &work).unwrap();
        let texts: Vec<&str> = fails.iter().map(|f| f.text.as_str()).collect();
        assert!(texts.contains(&"실패 문장 둘"));
        assert!(!texts.contains(&"읽힌 문장 하나"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn failure_sources_are_not_collapsed_to_first_law_and_reason_912() {
        let root = tmp("sources912");
        let text = "가나다라마바사아자차 한다";
        let body = format!(
            concat!(
                "{{\"ok\":false,\"text\":\"{t}\",\"law\":\"첫법\",\"art\":1000,\"reason\":\"모르는 술어\",\"unit\":\"para\"}}\n",
                "{{\"ok\":false,\"text\":\"{t}\",\"law\":\"둘째법\",\"art\":2000,\"reason\":\"격자 없음\",\"unit\":\"item\"}}\n",
                "{{\"ok\":false,\"text\":\"{t}\",\"law\":\"둘째법\",\"art\":2000,\"reason\":\"격자 없음\",\"unit\":\"item\"}}\n"
            ),
            t = text
        );
        let build = write_build(&root, &[("law_1.jsonl", &body)]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let fails = collect_failures(&build, &work).unwrap();
        assert_eq!(fails.len(), 1);
        let f = &fails[0];
        assert_eq!(f.count, 3, "전역 건수는 유지");
        assert_eq!(f.reasons.len(), 2, "모든 사유를 남긴다: {:?}", f.reasons);
        let by = &f.by_source;
        assert_eq!(by.len(), 2, "출처별로 나눠 남긴다: {by:?}");
        assert!(by.iter().any(|s| s["law"] == "첫법" && s["count"] == 1));
        assert!(by.iter().any(|s| s["law"] == "둘째법" && s["count"] == 2));
        let raw = fs::read_to_string(work.join("failures.jsonl")).unwrap();
        assert!(raw.contains("\"representative\":true"), "대표 출처 표시: {raw}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_is_invalidated_when_build_changes() {
        let root = tmp("cache");
        let build = write_build(
            &root,
            &[("law_1.jsonl", "{\"ok\":false,\"text\":\"첫번째 실패 문장\"}\n")],
        );
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        assert_eq!(collect_failures(&build, &work).unwrap().len(), 1);
        // 빌드가 바뀌면 낡은 캐시를 쓰지 않는다.
        fs::write(
            build.join("sem").join("law_2.jsonl"),
            "{\"ok\":false,\"text\":\"두번째 실패 문장\"}\n",
        )
        .unwrap();
        let got = collect_failures(&build, &work).unwrap();
        assert_eq!(got.len(), 2, "빌드 지문이 바뀌면 캐시를 다시 만든다");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_sem_dir_is_an_error_not_an_empty_result() {
        let root = tmp("nosem");
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        assert!(collect_failures(&root, &work).is_err());
        assert!(collect_vocab(&root, &work).is_err());
        // 빈 캐시를 남기지 않는다.
        assert!(!work.join("failures.jsonl").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn limit_is_applied_after_eligibility() {
        let root = tmp("limit");
        let body = "{\"ok\":true,\"text\":\"한수를 정한다\"}\n\
             {\"ok\":false,\"text\":\"짧다\",\"law\":\"시험법\",\"art\":1000}\n\
             {\"ok\":false,\"text\":\"[수식] 아무거나\",\"law\":\"시험법\",\"art\":1000}\n\
             {\"ok\":false,\"text\":\"가나다라마바사아자차 한수 바꿈\",\"law\":\"시험법\",\"art\":1000}\n";
        let build = write_build(&root, &[("law_1.jsonl", body)]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        assert_eq!(run(&[
            "propose".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--min-noun".into(),
            "1".into(),
            "--limit".into(),
            "1".into(),
        ]), 0);
        let proposals = fs::read_to_string(work.join("proposals.jsonl")).unwrap();
        assert!(!proposals.trim().is_empty(), "적격 문장을 한도 뒤에도 본다: {proposals}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn propose_refuses_to_overwrite_existing_proposals() {
        let root = tmp("overwrite");
        let build = write_build(&root, &[("law_1.jsonl", "{\"ok\":false,\"text\":\"실패 문장\"}\n")]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("proposals.jsonl"), "{\"find\":\"가\",\"to\":\"가 나\"}\n").unwrap();
        assert_eq!(run(&[
            "propose".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
        ]), 1);
        assert!(fs::read_to_string(work.join("proposals.jsonl")).unwrap().contains("가 나"));
        assert_eq!(run(&[
            "propose".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--force".into(),
        ]), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gate_rejects_malformed_duplicate_and_zero_gain_proposals() {
        let root = tmp("gate");
        let long = "가".repeat(10);
        let body = format!("{{\"ok\":false,\"text\":\"{long} 한다\",\"law\":\"시험법\",\"art\":1000}}\n");
        let build = write_build(&root, &[("law_1.jsonl", &body)]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let proposals = work.join("proposals.jsonl");
        fs::write(
            &proposals,
            concat!(
                "not-json\n",
                "{\"find\":\"\",\"to\":\"\"}\n",
                "{\"find\":\"한다\",\"to\":\"한 다\"}\n",
                "{\"find\":\"한다\",\"to\":\"한 다\"}\n",
                "{\"find\":\"없는말\",\"to\":\"없 는말\"}\n"
            ),
        )
        .unwrap();
        // 손상 행(not-json)이 있으면 판정표는 남지만 종료 코드는 1이다.
        assert_eq!(run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
        ]), 1);
        let verdict = fs::read_to_string(work.join("verdict.jsonl")).unwrap();
        let rows: Vec<Value> = verdict.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(rows.len(), 4, "해석 불가 행만 건너뛴다: {verdict}");
        assert!(rows.iter().any(|r| r["rule"] == ""));
        assert_eq!(rows.iter().filter(|r| r["ok"] == true).count(), 0);
        assert!(rows.iter().any(|r| r["why"] == "같은 규칙이 이미 있음"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gate_reports_empty_proposals_and_rejects_zero_min_gain() {
        let root = tmp("gateempty");
        let build = write_build(&root, &[("law_1.jsonl", "{\"ok\":false,\"text\":\"실패\"}\n")]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("proposals.jsonl"), "").unwrap();
        assert_eq!(run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
        ]), 1);
        assert_eq!(run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--min-gain".into(),
            "0".into(),
        ]), 2);
        assert_eq!(run(&["gate".into(), "--build".into(), "x".into(), "--jobs".into(), "4".into()]), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gate_measures_noun_gain_and_enforces_min_gain() {
        let root = tmp("gate_noun");
        // 같은 실패 항목이 두 번 나와 count 2가 된다.
        let row = "{\"ok\":false,\"text\":\"적극 또는 소극의 요건\",\"law\":\"000001\",\"art\":1000,\"unit\":\"item\"}\n";
        let body = row.repeat(2)
            + "{\"ok\":false,\"text\":\"무관한 미파싱 문장\",\"law\":\"000001\",\"art\":2000,\"unit\":\"para\"}\n";
        let build = write_build(&root, &[("law_1.jsonl", &body)]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let props = work.join("proposals.jsonl");
        fs::write(
            &props,
            concat!(
                "{\"noun\":\"없는명사\"}\n",
                "{\"noun\":\"적극\"}\n"
            ),
        )
        .unwrap();

        let rc = run_gate(&build, &work, Some(&props), 2, false, None);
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
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn accept_adds_accepted_rules_to_table() {
        let root = tmp("accept");
        // 명사안을 넣어야 읽히는 실패 항목이라야 이득으로 세어진다.
        let build = write_build(&root, &[("law_1.jsonl", "{\"ok\":false,\"text\":\"적극 또는 소극의 요건\",\"law\":\"시험법\",\"art\":1000,\"unit\":\"item\"}\n")]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let rules = root.join("norm_rules.json");
        fs::write(&rules, "{\"rules\": [{\"find\":\"기존\",\"to\":\"기 존\"}], \"nouns\": []}\n").unwrap();
        fs::write(
            work.join("proposals.jsonl"),
            "{\"noun\":\"적극\",\"by\":\"vocab\",\"src\":{\"law\":\"시험법\"}}\n",
        )
        .unwrap();
        assert_eq!(run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            rules.to_string_lossy().into_owned(),
            "--min-gain".into(),
            "1".into(),
            "--accept".into(),
        ]), 0);
        let v: Value = serde_json::from_str(&fs::read_to_string(&rules).unwrap()).unwrap();
        let finds: Vec<&str> = v["rules"].as_array().unwrap().iter().map(|r| r["find"].as_str().unwrap()).collect();
        let nouns: Vec<&str> = v["nouns"].as_array().unwrap().iter().map(|r| r["noun"].as_str().unwrap()).collect();
        assert!(finds.contains(&"기존") && nouns.contains(&"적극"), "{finds:?} {nouns:?}");
        // #915: 이미 받은 규칙만 있는 재실행은 성공으로 끝나고 규칙 표를 바꾸지 않는다.
        assert_eq!(run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            rules.to_string_lossy().into_owned(),
            "--min-gain".into(),
            "1".into(),
            "--accept".into(),
        ]), 0);
        let v: Value = serde_json::from_str(&fs::read_to_string(&rules).unwrap()).unwrap();
        assert_eq!(v["rules"].as_array().unwrap().len(), 1);
        assert_eq!(v["nouns"].as_array().unwrap().len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    /// #915: 성공한 `gate --accept` 재실행은 종료 코드 0과 같은 판정 기록·규칙 표를 유지한다.
    /// 같은 이름의 기존 규칙과 다른 치환을 제안하면 여전히 거부한다(음성 대조, INV-10).
    #[test]
    fn issue_915_gate_accept_rerun_is_idempotent() {
        let root = tmp("gate915");
        let build = write_build(
            &root,
            &[("law_1.jsonl", "{\"ok\":false,\"text\":\"적극 또는 소극의 요건\",\"law\":\"시험법\",\"art\":1000,\"unit\":\"item\"}\n")],
        );
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let rules = root.join("norm_rules.json");
        fs::write(
            &rules,
            "{\"rules\": [{\"find\":\"기존\",\"to\":\"기 존\"}], \"nouns\": []}\n",
        )
        .unwrap();
        fs::write(
            work.join("proposals.jsonl"),
            "{\"noun\":\"적극\",\"by\":\"vocab\"}\n",
        )
        .unwrap();
        let args = vec![
            "gate".to_string(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            rules.to_string_lossy().into_owned(),
            "--min-gain".into(),
            "1".into(),
            "--accept".into(),
        ];
        assert_eq!(run(&args), 0, "첫 실행은 받은 안을 더하고 성공해야 한다");
        let rules_first = fs::read(&rules).unwrap();
        let verdict_first = fs::read(work.join("verdict.jsonl")).unwrap();
        let rules_v: Value = serde_json::from_slice(&rules_first).unwrap();
        assert_eq!(rules_v["nouns"].as_array().unwrap().len(), 1);
        assert_eq!(run(&args), 0, "이미 받은 안만 있는 재실행도 성공해야 한다");
        assert_eq!(
            fs::read(&rules).unwrap(),
            rules_first,
            "재실행이 규칙 표를 다시 쓰면 안 된다"
        );
        assert_eq!(
            fs::read(work.join("verdict.jsonl")).unwrap(),
            verdict_first,
            "재실행이 판정 기록을 뒤집으면 안 된다"
        );

        // 음성 대조: 같은 이름의 기존 규칙과 다른 치환을 제안하면 여전히 거부하고 표를 바꾸지 않는다.
        let rules_before = fs::read(&rules).unwrap();
        fs::write(
            work.join("proposals.jsonl"),
            "{\"find\":\"기존\",\"to\":\"기  존\"}\n",
        )
        .unwrap();
        assert_eq!(run(&args), 1, "기존 규칙과 다른 치환은 받으면 안 된다");
        let rows: Vec<Value> = fs::read_to_string(work.join("verdict.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows[0]["ok"], false, "{}", rows[0]);
        assert_eq!(rows[0]["why"], "같은 규칙이 이미 있음", "{}", rows[0]);
        assert_eq!(
            fs::read(&rules).unwrap(),
            rules_before,
            "거부된 제안이 표를 바꾸면 안 된다"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// #915: 치환 규칙도 이미 받은 것과 같으면 재실행이 성공하고 판정 기록을 유지한다.
    #[test]
    fn issue_915_gate_accept_rule_rerun_is_idempotent() {
        let root = tmp("gate915rule");
        // 원문은 item 파싱에 실패하고, 띄어쓰기 치환 뒤에는 읽히는 문장(이득 1).
        let body = "{\"ok\":false,\"text\":\"적극 또는 소극의 요건\",\"law\":\"시험법\",\"art\":1000,\"unit\":\"item\"}\n".to_string();
        let build = write_build(&root, &[("law_1.jsonl", &body)]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let rules = root.join("norm_rules.json");
        fs::write(&rules, "{\"rules\": [], \"nouns\": []}\n").unwrap();
        fs::write(
            work.join("proposals.jsonl"),
            "{\"find\":\"또는\",\"to\":\"또 는\"}\n",
        )
        .unwrap();
        let args = vec![
            "gate".to_string(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            rules.to_string_lossy().into_owned(),
            "--min-gain".into(),
            "1".into(),
            "--accept".into(),
        ];
        assert_eq!(run(&args), 0, "첫 실행은 치환 규칙을 더하고 성공해야 한다");
        let rules_first = fs::read(&rules).unwrap();
        let verdict_first = fs::read(work.join("verdict.jsonl")).unwrap();
        let rules_v: Value = serde_json::from_slice(&rules_first).unwrap();
        assert_eq!(rules_v["rules"].as_array().unwrap().len(), 1);
        assert_eq!(run(&args), 0, "이미 받은 치환 규칙의 재실행도 성공해야 한다");
        assert_eq!(
            fs::read(&rules).unwrap(),
            rules_first,
            "재실행이 규칙 표를 다시 쓰면 안 된다"
        );
        assert_eq!(
            fs::read(work.join("verdict.jsonl")).unwrap(),
            verdict_first,
            "재실행이 판정 기록을 뒤집으면 안 된다"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// #911: 두 게이트가 겹쳐 돌아 서로 다른 규칙을 받아들여도 나중 쓰기가 먼저 것을 지우면 안 된다.
    #[test]
    fn issue_911_concurrent_accept_rules_does_not_lose_entries() {
        let root = tmp("accept_911");
        let rules = root.join("norm_rules.json");
        fs::write(&rules, "{\"rules\": [{\"find\":\"기존\",\"to\":\"기 존\"}], \"nouns\": []}\n").unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut hs = vec![];
        for (find, to) in [("가", "가 나"), ("다", "다 라")] {
            let p = rules.clone();
            let b = barrier.clone();
            hs.push(std::thread::spawn(move || {
                b.wait();
                accept_rules(&p, &[json!({"find": find, "to": to})]).unwrap();
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        let v: Value = serde_json::from_str(&fs::read_to_string(&rules).unwrap()).unwrap();
        let finds: Vec<&str> = v["rules"].as_array().unwrap().iter().map(|r| r["find"].as_str().unwrap()).collect();
        assert!(finds.contains(&"기존") && finds.contains(&"가") && finds.contains(&"다"), "{finds:?}");
        let _ = fs::remove_dir_all(&root);
    }
}

//! 읽지 못한 문장에서 표기 규칙 갱신안을 받아 게이트로 거른다 (`scripts/propose_norm_rules.py` Rust 포팅, #273, #366).
//!
//! 사용:
//!   klaw-tools propose-norm-rules propose --build OUT/law --work DIR [--limit N] [--force]
//!   klaw-tools propose-norm-rules gate --build OUT/law --work DIR [--proposals FILE] [--min-gain 2] [--accept [--rules FILE]]
//!
//! `propose` 는 LLM 없이 읽히는 문장의 어절 빈도표만으로 안을 낸다(`--no-llm` 모드). LLM 호출 옵션은
//! 구현이 없으므로 받아만 두지 않고 오류로 끝낸다.

use ksem_front::kterm::TermTable;
use ksem_front::{analyze_item, analyze_item_with_table, analyze_text, analyze_text_with_table, V};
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
        let is_meta_file = ent
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with('_'));
        if !is_meta_file && p.extension().and_then(|s| s.to_str()) == Some("jsonl") && p.is_file() {
            files.push(p);
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(format!(
            "빌드의 sem 폴더에 jsonl 이 없음: {}",
            sem_dir.display()
        ));
    }
    Ok(files)
}

/// 캐시가 어느 빌드에서 나왔는지 가리키는 지문. 파일 내용 해시로 만든다.
/// 이름·크기·mtime만으로는 같은 크기·되돌린 mtime 편집을 놓친다 (#990 리뷰).
fn build_fingerprint(files: &[PathBuf]) -> String {
    let mut h = Sha256::new();
    for p in files {
        h.update(
            p.file_name()
                .map(|n| n.as_encoded_bytes())
                .unwrap_or_default(),
        );
        h.update([0u8]);
        match fs::read(p) {
            Ok(bytes) => {
                h.update((bytes.len() as u64).to_le_bytes());
                h.update(&bytes);
            }
            Err(e) => h.update(format!("!unreadable:{e}").as_bytes()),
        }
        h.update([0u8]);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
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
    use std::io::Write;
    // 고유 이름 + O_EXCL 로 연다. 예측 가능한 이름을 심볼릭 링크로 선점해도 따라가지 않는다 (#870).
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tmp".into());
    let tmp = path.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let res = (|| -> Result<(), String> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("{} 쓰기 실패: {e}", path.display()))?;
        f.write_all(body.as_bytes())
            .map_err(|e| format!("{} 쓰기 실패: {e}", path.display()))?;
        f.sync_all()
            .map_err(|e| format!("{} 동기화 실패: {e}", path.display()))?;
        drop(f);
        fs::rename(&tmp, path).map_err(|e| format!("{} 이름 바꾸기 실패: {e}", path.display()))
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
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
        match parse_failures(&body) {
            Ok(v) => return Ok(v),
            Err(e) => eprintln!(
                "[propose] 경고: 캐시 {} 를 해석하지 못해 다시 계산합니다: {e}",
                cache_path.display()
            ),
        }
    }
    // 같은 문장이라도 단위(item/para 등)가 다르면 읽힘 여부와 이득이 다르므로 합치지 않는다 (#870).
    let mut counts: HashMap<(String, String), usize> = HashMap::new();
    let mut first: HashMap<(String, String), Value> = HashMap::new();
    let mut sources: HashMap<(String, String), BTreeMap<(String, String, String), usize>> =
        HashMap::new();
    let mut malformed = 0usize;
    for f in &files {
        let txt = fs::read_to_string(f)
            .map_err(|e| format!("sem 파일을 읽지 못함 ({}): {e}", f.display()))?;
        let mut header_pending = true;
        for ln in txt.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            let is_header_line = std::mem::take(&mut header_pending);
            let r = match serde_json::from_str::<Value>(ln) {
                Ok(v @ Value::Object(_)) => v,
                _ => {
                    malformed += 1;
                    continue;
                }
            };
            if r.get("_meta") == Some(&Value::Bool(true)) {
                if is_header_line {
                    continue;
                }
                // 헤더는 첫 비어 있지 않은 줄로 제한한다. 그 밖의 `_meta: true` 행은
                // 헤더가 아니므로 실패 행을 침묵 누락하지 않도록 malformed 로 센다 (INV-05).
                malformed += 1;
                continue;
            }
            let ok = match r.get("ok") {
                Some(Value::Bool(b)) => *b,
                _ => {
                    malformed += 1;
                    continue;
                }
            };
            let text = match r.get("text").and_then(Value::as_str) {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => {
                    malformed += 1;
                    continue;
                }
            };
            if ok {
                continue;
            }
            let unit = match r.get("unit") {
                None => String::new(),
                Some(Value::String(s)) => s.clone(),
                _ => {
                    malformed += 1;
                    continue;
                }
            };
            let key = (text, unit);
            *counts.entry(key.clone()).or_insert(0) += 1;
            let law_s = r
                .get("law")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let art_s = r
                .get("art")
                .map(Value::to_string)
                .unwrap_or_else(|| "null".into());
            let reason_s = r
                .get("reason")
                .map(Value::to_string)
                .unwrap_or_else(|| "null".into());
            *sources
                .entry(key.clone())
                .or_default()
                .entry((law_s, art_s, reason_s))
                .or_insert(0) += 1;
            first.entry(key).or_insert(r);
        }
    }
    if malformed > 0 {
        // 손상된 sem 행이 있으면 부분 결과를 캐시에 쓰지 않고 실패한다 (#870).
        return Err(format!(
            "해석하지 못하거나 스키마가 틀린 sem 행 {malformed}개가 있습니다"
        ));
    }
    let mut sorted: Vec<((String, String), usize)> = counts.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut out = String::new();
    for (key, k) in sorted {
        let r = first.get(&key).cloned().unwrap_or(Value::Null);
        let by: Vec<Value> = sources
            .get(&key)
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
                "text": key.0,
                "unit": key.1,
                "count": k,
                "reason": r.get("reason").cloned().unwrap_or(Value::Null),
                "law": r.get("law").cloned().unwrap_or(Value::Null),
                "art": r.get("art").cloned().unwrap_or(Value::Null),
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
    parse_failures(&out)
}

fn parse_failures(body: &str) -> Result<Vec<FailRec>, String> {
    let mut out = Vec::new();
    for (i, ln) in body.lines().enumerate() {
        if ln.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(ln)
            .map_err(|e| format!("{}번째 줄이 JSON 이 아님: {e}", i + 1))?;
        if !v.is_object() {
            return Err(format!("{}번째 줄이 객체가 아님", i + 1));
        }
        let text = match v.get("text").and_then(Value::as_str) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => return Err(format!("{}번째 줄에 text 가 없음", i + 1)),
        };
        let count = match v.get("count").and_then(Value::as_u64) {
            Some(n) if n >= 1 => n as usize,
            _ => return Err(format!("{}번째 줄의 count 가 1 이상의 정수가 아님", i + 1)),
        };
        let unit = match v.get("unit") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            _ => return Err(format!("{}번째 줄의 unit 이 문자열이 아님", i + 1)),
        };
        let reason = v.get("reason").cloned().unwrap_or(Value::Null);
        let by_source = match v.get("by_source") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(a)) => a.clone(),
            _ => return Err(format!("{}번째 줄의 by_source 가 배열이 아님", i + 1)),
        };
        let reasons = match v.get("reasons") {
            Some(Value::Array(a)) => a.clone(),
            None | Some(Value::Null) => {
                if reason.is_null() {
                    Vec::new()
                } else {
                    vec![reason.clone()]
                }
            }
            _ => return Err(format!("{}번째 줄의 reasons 가 배열이 아님", i + 1)),
        };
        out.push(FailRec {
            text,
            count,
            law: v
                .get("law")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            art: v.get("art").cloned().unwrap_or(Value::Null),
            unit,
            reason,
            reasons,
            by_source,
        });
    }
    Ok(out)
}

fn collect_vocab(build: &Path, work: &Path) -> Result<HashMap<String, usize>, String> {
    let files = sem_files(build)?;
    let fp = build_fingerprint(&files);
    let cache_path = work.join("vocab.json");
    if let Some(body) = cache_read(&cache_path, &fp) {
        let vocab: HashMap<String, usize> =
            serde_json::from_str(&body).map_err(|e| format!("vocab 캐시 손상: {e}"))?;
        // 옛 실행이 남긴 정렬 안 된 키 순서 파일이 캐시 히트로 영구히 남으면
        // 캐시 유무로 vocab.json 바이트가 갈린다. 히트 시에도 정렬본으로
        // 정규화해 다시 쓴다(INV-06, #992 리뷰 비차단).
        let sorted: BTreeMap<&str, usize> = vocab.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let normalized = serde_json::to_string(&sorted).unwrap_or_else(|_| "{}".into());
        if normalized != body {
            cache_write(&cache_path, &fp, &normalized)?;
        }
        return Ok(vocab);
    }
    let mut c: HashMap<String, usize> = HashMap::new();
    let mut malformed = 0usize;
    for p in &files {
        let txt = fs::read_to_string(p)
            .map_err(|e| format!("sem 파일을 읽지 못함 ({}): {e}", p.display()))?;
        // 부분 문자열 검색은 중첩 객체의 "ok":true 를 실패 행으로 넣고 `"ok" : true` 를 놓친다.
        // 행을 해석해 실제 ok 값을 본다.
        let mut header_pending = true;
        for ln in txt.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            let is_header_line = std::mem::take(&mut header_pending);
            let r = match serde_json::from_str::<Value>(ln) {
                Ok(v @ Value::Object(_)) => v,
                _ => {
                    malformed += 1;
                    continue;
                }
            };
            if r.get("_meta") == Some(&Value::Bool(true)) {
                if is_header_line {
                    continue;
                }
                // 헤더는 첫 비어 있지 않은 줄로 제한한다. 그 밖의 `_meta: true` 행을
                // 어휘표에 침묵 수록하지 않도록 malformed 로 거부한다 (INV-05, #1167 BLK-1).
                malformed += 1;
                continue;
            }
            let ok = match r.get("ok") {
                Some(Value::Bool(b)) => *b,
                _ => {
                    malformed += 1;
                    continue;
                }
            };
            let text = match r.get("text").and_then(Value::as_str) {
                Some(t) => t,
                None => {
                    malformed += 1;
                    continue;
                }
            };
            if !ok {
                continue;
            }
            for w in text.split_whitespace() {
                *c.entry(w.to_string()).or_insert(0) += 1;
            }
        }
    }
    if malformed > 0 {
        // 손상된 sem 행이 있으면 부분 어휘표를 캐시에 쓰지 않고 실패한다 (#870).
        return Err(format!(
            "해석하지 못하거나 스키마가 틀린 sem 행 {malformed}개가 있습니다"
        ));
    }
    // HashMap 순회 순서를 그대로 직렬화하면 vocab.json 키 순서가 실행마다 바뀐다(#929).
    let sorted: BTreeMap<&str, usize> = c.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let body = serde_json::to_string(&sorted).unwrap_or_else(|_| "{}".into());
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
        .filter(|c| {
            !c.is_whitespace() && !matches!(c, '.' | '·' | '"' | '\'' | '“' | '”' | '‘' | '’')
        })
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
        && !f
            .text
            .chars()
            .any(|c| ('\u{2500}'..='\u{257f}').contains(&c))
}

fn run_propose(build: &Path, work: &Path, min_noun: usize, limit: usize, force: bool) -> i32 {
    let fails = match collect_failures(build, work) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("[propose] {e}");
            return 1;
        }
    };
    let vocab = match collect_vocab(build, work) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[propose] {e}");
            return 1;
        }
    };
    let proposals_path = work.join("proposals.jsonl");
    if !force
        && fs::metadata(&proposals_path)
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    {
        eprintln!(
            "[propose] 기존 제안을 덮어쓰지 않습니다: {} (덮어쓰려면 --force)",
            proposals_path.display()
        );
        return 1;
    }
    // 한도는 적격성 검사를 마친 문장에만 적용한다. 짧은 문장이 한도를 소모하지 않게 한다.
    let targets: Vec<&FailRec> = fails.iter().filter(|f| eligible(f)).collect();
    let targets: Vec<&FailRec> = if limit > 0 {
        targets.into_iter().take(limit).collect()
    } else {
        targets
    };
    let mut hints: BTreeMap<String, Value> = BTreeMap::new();
    for f in targets {
        let ws: Vec<&str> = f
            .text
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .collect();
        for w in &ws {
            if is_hangul_word(w) && noun_uses(&vocab, w) >= min_noun {
                hints.entry(format!("N:{w}")).or_insert_with(
                    || json!({"noun": w, "by": "vocab", "src": source_breakdown(f)}),
                );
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
    println!(
        "[propose] 읽지 못한 글 {}개에서 후보 {}개 생성",
        fails.len(),
        hints.len()
    );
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
    fn contains(&self, find: Option<&str>, noun: Option<&str>) -> bool {
        if let Some(n) = noun {
            self.nouns.contains(n)
        } else if let Some(f) = find {
            self.rules.contains_key(f)
        } else {
            false
        }
    }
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

fn known_rules(path: &Path) -> Result<KnownRules, String> {
    let mut out = KnownRules::default();
    let txt = fs::read_to_string(path)
        .map_err(|e| format!("규칙 표를 읽지 못함 ({}): {e}", path.display()))?;
    let v: Value = serde_json::from_str(&txt)
        .map_err(|e| format!("규칙 표 해석 실패 ({}): {e}", path.display()))?;
    let rules = v
        .get("rules")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("규칙 표에 rules 배열이 없음 ({})", path.display()))?;
    let nouns = v
        .get("nouns")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("규칙 표에 nouns 배열이 없음 ({})", path.display()))?;
    for r in rules {
        let f = r.get("find").and_then(Value::as_str).ok_or_else(|| {
            format!(
                "규칙 표의 규칙 항목에 find 문자열이 없음 ({})",
                path.display()
            )
        })?;
        let to = match r.get("to") {
            Some(Value::String(t)) => Some(t.clone()),
            _ => {
                return Err(format!(
                    "규칙 표의 규칙 항목에 to 문자열이 없음 ({})",
                    path.display()
                ))
            }
        };
        if out.rules.insert(f.to_string(), to).is_some() {
            return Err(format!(
                "규칙 표에 중복 find 가 있음: {f} ({})",
                path.display()
            ));
        }
    }
    for n in nouns {
        let w = n.get("noun").and_then(Value::as_str).ok_or_else(|| {
            format!(
                "규칙 표의 명사 항목에 noun 문자열이 없음 ({})",
                path.display()
            )
        })?;
        if !out.nouns.insert(w.to_string()) {
            return Err(format!(
                "규칙 표에 중복 noun 이 있음: {w} ({})",
                path.display()
            ));
        }
    }
    Ok(out)
}

/// 받은 안을 규칙 표에 더한다. 기존 항목은 그대로 두고 find·noun 으로 정렬한다.
fn accept_rules(path: &Path, accepted: &[Value]) -> Result<usize, String> {
    // 두 게이트가 겹쳐 돌아 서로 다른 규칙을 받아들여도 나중 쓰기가 먼저 것을 지우지 않게 한다 (#911).
    let _lock = crate::filelock::lock_exclusive(&crate::filelock::sibling_lock_path(path))?;
    let txt = fs::read_to_string(path)
        .map_err(|e| format!("규칙 표를 읽지 못함 ({}): {e}", path.display()))?;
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
    if !v.is_object() {
        return Err(format!("규칙 표가 JSON 객체가 아님 ({})", path.display()));
    }
    // 추가 대상이 아닌 쪽 배열도 손상돼 있으면 빈 배열로 바꾸지 않고 실패한다 (#870).
    for slot in ["rules", "nouns"] {
        if !v.get(slot).map_or(false, Value::is_array) {
            return Err(format!("규칙 표에 {slot} 배열이 없거나 배열이 아님"));
        }
    }
    let mut added = 0usize;
    for p in accepted {
        let name = key(p);
        let slot = if p.get("noun").is_some() {
            "nouns"
        } else {
            "rules"
        };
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
        // 바꾼 것이 없으면 파일을 다시 쓰지 않는다 (#870).
        return Ok(0);
    }
    // 최상위의 다른 키와 값은 그대로 보존한다.
    let mut text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    text.push('\n');
    write_atomic(path, &text)?;
    Ok(added)
}

fn is_text_all_ok(out: &[V]) -> bool {
    !out.is_empty()
        && out
            .iter()
            .all(|v| matches!(v.get("ok"), Some(V::Bool(true))))
}

fn rec_parses_with_table(rec: &FailRec, table: &TermTable) -> bool {
    if rec.unit == "item" || rec.unit == "mok" {
        analyze_item_with_table(&rec.text, table).0
    } else {
        is_text_all_ok(&analyze_text_with_table(&rec.text, false, table))
    }
}

fn validate_proposal_shape(p: &Value) -> (Result<(&str, &str, Option<&str>), String>, bool) {
    // (규칙 종류·이름 검사에 필요한 값), 형식 오류 여부
    let allowed = ["find", "to", "noun", "by", "src"];
    for k in p.as_object().map(|m| m.keys()).into_iter().flatten() {
        if !allowed.contains(&k.as_str()) {
            return (Err(format!("알 수 없는 필드: {k}")), true);
        }
    }
    if let Some(by) = p.get("by") {
        if !by.is_string() {
            return (Err("by 는 문자열이어야 함".into()), true);
        }
    }
    if let Some(src) = p.get("src") {
        if !src.is_object() {
            return (Err("src 는 객체여야 함".into()), true);
        }
    }
    let find_v = p.get("find");
    let to_v = p.get("to");
    let noun_v = p.get("noun");
    let bad_type = |k: &str| format!("규칙 형식 오류 ({k} 는 문자열이어야 함)");
    match (find_v, to_v, noun_v) {
        (Some(Value::String(f)), Some(Value::String(t)), None) => {
            (Ok((f.as_str(), t.as_str(), None)), false)
        }
        (None, None, Some(Value::String(n))) => (Ok(("", "", Some(n.as_str()))), false),
        (Some(Value::String(_)), Some(Value::String(_)), Some(_)) => (
            Err("규칙 형식 오류 (find 와 noun 이 함께 있음)".into()),
            true,
        ),
        (Some(_), _, _) if !matches!(find_v, Some(Value::String(_))) => {
            (Err(bad_type("find")), true)
        }
        (_, Some(_), _) if !matches!(to_v, Some(Value::String(_))) => (Err(bad_type("to")), true),
        (_, _, Some(_)) if !matches!(noun_v, Some(Value::String(_))) => {
            (Err("명사 형식 오류 (noun 은 문자열이어야 함)".into()), true)
        }
        (None, Some(_), None) | (Some(_), None, None) => (Err("규칙 형식 오류".into()), true),
        _ => (Err("규칙 형식 오류".into()), true),
    }
}

/// 정상(읽히는) 문장 목록. 규칙이 이 문장들을 깨뜨리지 않는지 게이트에서 본다.
fn collect_ok_sentences(build: &Path) -> Result<Vec<(String, String)>, String> {
    let files = sem_files(build)?;
    let mut seen: std::collections::BTreeSet<(String, String)> = std::collections::BTreeSet::new();
    let mut malformed = 0usize;
    for f in &files {
        let txt = fs::read_to_string(f)
            .map_err(|e| format!("sem 파일을 읽지 못함 ({}): {e}", f.display()))?;
        let mut header_pending = true;
        for ln in txt.lines() {
            if ln.trim().is_empty() {
                continue;
            }
            let is_header_line = std::mem::take(&mut header_pending);
            let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(ln) else {
                // collect_failures·collect_vocab 과 대칭으로 비JSON·비객체 손상 행도 거부한다 (INV-05, #1167 R2 validNB-1).
                malformed += 1;
                continue;
            };
            if v.get("_meta") == Some(&Value::Bool(true)) {
                // 첫 비어 있지 않은 줄의 헤더만 건너뛴다. 그 밖의 `_meta: true` 행은
                // 정상 문장이 아니므로 침묵 수용하지 않는다 (INV-05, #1167 BLK-1).
                if !is_header_line {
                    malformed += 1;
                }
                continue;
            }
            // collect_failures·collect_vocab 과 대칭으로 `ok` 는 bool, `text` 는 비어 있지 않은 문자열이어야 한다.
            // 아니면 정상 문장이 아니므로 침묵 스킵하지 않고 malformed 로 거부한다 (INV-05, #1167 R3 validNB-1).
            let ok = match v.get("ok") {
                Some(Value::Bool(b)) => *b,
                _ => {
                    malformed += 1;
                    continue;
                }
            };
            let text = match v.get("text").and_then(Value::as_str) {
                Some(t) if !t.is_empty() => t,
                _ => {
                    malformed += 1;
                    continue;
                }
            };
            if !ok {
                continue;
            }
            let unit = v
                .get("unit")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            seen.insert((text.to_string(), unit));
        }
    }
    if malformed > 0 {
        return Err(format!(
            "해석하지 못하거나 스키마가 틀린 sem 행 {malformed}개가 있습니다"
        ));
    }
    Ok(seen.into_iter().collect())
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
        Err(e) => {
            eprintln!("[gate] {e}");
            return 1;
        }
    };
    // 중복 검사는 판정 전에, `--accept` 가 실제로 쓸 규칙 표로 한다 (#870).
    let explicit_rules = rules_path.is_some();
    let rules_resolved: Option<PathBuf> = rules_path.or_else(find_rules_path);
    let known = match &rules_resolved {
        Some(p) => match known_rules(p) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("[gate] {e}");
                return 1;
            }
        },
        None => {
            if explicit_rules || accept {
                eprintln!("[gate] 규칙 표를 찾지 못했습니다 (--rules PATH)");
                return 1;
            }
            KnownRules::default()
        }
    };
    let empty_table = TermTable::empty();
    let ok_sentences = match collect_ok_sentences(build) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[gate] {e}");
            return 1;
        }
    };

    let mut ok_cnt = 0usize;
    let mut total = 0usize;
    let mut malformed = 0usize;
    let mut shape_errors = 0usize;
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
        let (shape, is_shape_err) = validate_proposal_shape(&p);
        if is_shape_err {
            shape_errors += 1;
        }
        let (find, to, noun) = match shape {
            Ok(v) => v,
            Err(_) => ("", "", None),
        };
        let rule_name = if let Some(n) = noun {
            format!("N:{n}")
        } else if !find.is_empty() {
            find.to_string()
        } else {
            String::new()
        };
        let mut why: Option<String> = match validate_proposal_shape(&p) {
            (Err(e), _) => Some(e),
            (Ok((f, t, None)), _) => why_not_rule(f, t).map(str::to_string),
            (Ok((_, _, Some(n))), _) => {
                if is_hangul_word(n) {
                    None
                } else {
                    Some("명사 형식 오류".to_string())
                }
            }
        };
        let seen_key = if let Some(n) = noun {
            format!("N:{n}")
        } else if !find.is_empty() {
            format!("F:{find}")
        } else {
            String::new()
        };
        let find_opt = if noun.is_none() && !find.is_empty() {
            Some(find)
        } else {
            None
        };
        let to_opt = if noun.is_none() && !find.is_empty() {
            Some(to)
        } else {
            None
        };
        if why.is_none() && rule_name.is_empty() {
            why = Some("규칙 형식 오류".to_string());
        }
        // 같은 규칙을 두 번 세지 않는다. 뒤에 온 같은 이름의 안은 받지 않는다.
        if why.is_none() && !seen.insert(seen_key) {
            why = Some("같은 규칙이 이미 있음".to_string());
        }
        if why.is_none() && known.contains(find_opt, noun) {
            // #915: 이미 받아들인 것과 같은 규칙이면 재실행으로 보고 받아들인다.
            // 같은 이름이라도 다른 치환이면 거부한다.
            if !known.same_as(find_opt, to_opt, noun) {
            why = Some("같은 규칙이 이미 있음".to_string());
        }
        }
        let mut gain = 0usize;
        if why.is_none() {
            if let Some(n) = noun {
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
            } else {
                for rec in &fails {
                    if !rec.text.contains(find) {
                        continue;
                    }
                    let rewritten = rec.text.replace(find, to);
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
            }
        }
        if why.is_none() {
            // 정상 문장 회귀 검사: 읽히던 문장이 규칙 적용 뒤 안 읽히면 받지 않는다 (#990 리뷰).
            let cand_table = noun.map(|n| TermTable::from_entries(vec![n.to_string()], vec![]));
            for (text, unit) in &ok_sentences {
                let needle = noun.unwrap_or(find);
                if needle.is_empty() || !text.contains(needle) {
                    continue;
                }
                let rec = FailRec {
                    text: text.clone(),
                    count: 1,
                    law: String::new(),
                    art: Value::Null,
                    unit: unit.clone(),
                    reason: Value::Null,
                    reasons: Vec::new(),
                    by_source: Vec::new(),
                };
                if !rec_parses_with_table(&rec, &empty_table) {
                    continue;
                }
                let still_ok = if let Some(table) = &cand_table {
                    rec_parses_with_table(&rec, table)
                } else {
                    let rewritten = text.replace(find, to);
                    let rec2 = FailRec {
                        text: rewritten,
                        ..rec.clone()
                    };
                    rec_parses_with_table(&rec2, &empty_table)
                };
                if !still_ok {
                    why = Some("정상 문장이 규칙 적용 뒤 읽히지 않음".to_string());
                    break;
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
    if malformed > 0 || shape_errors > 0 {
        // 손상 행·형식 오류 행이 있으면 판정표는 남기되 성공으로 끝내지 않고 `--accept` 도 진행하지 않는다.
        eprintln!(
            "[gate] 해석하지 못한 제안 행 {malformed}개, 형식 오류 행 {shape_errors}개가 있어 규칙 표를 바꾸지 않았습니다"
        );
        return 1;
    }
    if accept {
        if accepted.is_empty() {
            eprintln!("[gate] --accept: 받은 안이 없어 규칙 표를 바꾸지 않았습니다");
            return 1;
        }
        let Some(path) = rules_resolved else {
            eprintln!("[gate] --accept: 규칙 표를 찾지 못했습니다 (--rules PATH)");
            return 1;
        };
        match accept_rules(&path, &accepted) {
            Ok(n) => println!("[gate] {} 에 {n}개를 더함", path.display()),
            Err(e) => {
                eprintln!("[gate] {e}");
                return 1;
            }
        }
    }
    0
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!(
            "usage: klaw-tools propose-norm-rules <propose|gate> --build DIR --work DIR [options]"
        );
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
    let mut limit_set = false;
    let mut accept = false;
    let mut force = false;
    let mut seen_opts: HashSet<String> = HashSet::new();
    let mut i = 1;
    while i < args.len() {
        let need = |i: usize| args.get(i + 1).cloned();
        let opt = args[i].clone();
        // 명령과 무관한 옵션, 같은 옵션의 중복 지정을 침묵 수용하지 않는다 (#870).
        let gate_only = ["--proposals", "--rules", "--min-gain", "--accept"];
        let propose_only = ["--min-noun", "--limit", "--force"];
        if (cmd == "propose" && gate_only.contains(&opt.as_str()))
            || (cmd == "gate" && propose_only.contains(&opt.as_str()))
        {
            eprintln!("propose-norm-rules: {cmd} 명령에는 쓸 수 없는 옵션입니다: {opt}");
            return 2;
        }
        if opt != "--no-llm" && opt.starts_with("--") && seen_opts.contains(&opt) {
            eprintln!("propose-norm-rules: 옵션이 여러 번 지정되었습니다: {opt}");
            return 2;
        }
        if opt != "--no-llm" && opt.starts_with("--") {
            seen_opts.insert(opt.clone());
        }
        match args[i].as_str() {
            "--build" => match need(i) {
                Some(v) if !v.is_empty() && !v.starts_with('-') => {
                    build = Some(PathBuf::from(v));
                    i += 2;
                }
                _ => {
                    eprintln!("--build 값이 없습니다");
                    return 2;
                }
            },
            "--work" => match need(i) {
                Some(v) if !v.is_empty() && !v.starts_with('-') => {
                    work = Some(PathBuf::from(v));
                    i += 2;
                }
                _ => {
                    eprintln!("--work 값이 없습니다");
                    return 2;
                }
            },
            "--proposals" => match need(i) {
                Some(v) if !v.is_empty() && !v.starts_with('-') => {
                    proposals = Some(PathBuf::from(v));
                    i += 2;
                }
                _ => {
                    eprintln!("--proposals 값이 없습니다");
                    return 2;
                }
            },
            "--rules" => match need(i) {
                Some(v) if !v.is_empty() && !v.starts_with('-') => {
                    rules = Some(PathBuf::from(v));
                    i += 2;
                }
                _ => {
                    eprintln!("--rules 값이 없습니다");
                    return 2;
                }
            },
            "--min-noun" => match need(i).map(|v| v.parse::<usize>()) {
                Some(Ok(v)) if v > 0 => {
                    min_noun = v;
                    i += 2;
                }
                Some(Ok(_)) => {
                    eprintln!("--min-noun 은 1 이상이어야 합니다");
                    return 2;
                }
                Some(Err(_)) => {
                    eprintln!("--min-noun 은 정수여야 합니다");
                    return 2;
                }
                None => {
                    eprintln!("--min-noun 값이 없습니다");
                    return 2;
                }
            },
            "--min-gain" => match need(i).map(|v| v.parse::<usize>()) {
                Some(Ok(v)) if v > 0 => {
                    min_gain = v;
                    i += 2;
                }
                Some(Ok(_)) => {
                    eprintln!("--min-gain 은 1 이상이어야 합니다 (이득 0인 안은 받지 않습니다)");
                    return 2;
                }
                Some(Err(_)) => {
                    eprintln!("--min-gain 은 정수여야 합니다");
                    return 2;
                }
                None => {
                    eprintln!("--min-gain 값이 없습니다");
                    return 2;
                }
            },
            "--limit" => match need(i).map(|v| v.parse::<usize>()) {
                Some(Ok(v)) if v > 0 => {
                    limit = v;
                    limit_set = true;
                    i += 2;
                }
                Some(Ok(_)) => {
                    eprintln!("--limit 은 1 이상의 정수여야 합니다");
                    return 2;
                }
                Some(Err(_)) => {
                    eprintln!("--limit 은 정수여야 합니다");
                    return 2;
                }
                None => {
                    eprintln!("--limit 값이 없습니다");
                    return 2;
                }
            },
            "--no-llm" => {
                i += 1;
            }
            "--accept" if cmd == "gate" => {
                accept = true;
                i += 1;
            }
            "--force" if cmd == "propose" => {
                force = true;
                i += 1;
            }
            // 구현이 없는 옵션은 받아만 두지 않는다.
            "--all" | "--model" | "--jobs" | "--batch" | "--parallel" => {
                eprintln!("propose-norm-rules: 지원하지 않는 옵션입니다 (LLM 호출 없이 빈도표로만 제안합니다): {}", args[i]);
                return 2;
            }
            other => {
                eprintln!("propose-norm-rules: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    let _ = limit_set;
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
    fn vocab_cache_bytes_are_sorted_and_same_across_runs_929() {
        let root = tmp("vocab929");
        let body = "{\"ok\":true,\"text\":\"하나 둘 셋 넷 다섯 여섯 일곱 여덟\"}\n".to_string();
        let build = write_build(&root, &[("law_1.jsonl", &body)]);
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..4 {
            let work = root.join(format!("work{i}"));
            fs::create_dir_all(&work).unwrap();
            collect_vocab(&build, &work).unwrap();
            seen.insert(fs::read(work.join("vocab.json")).unwrap());
        }
        assert_eq!(seen.len(), 1, "vocab.json 이 실행마다 달라졌다");
        let text = String::from_utf8(seen.into_iter().next().unwrap()).unwrap();
        let body_line = text.lines().nth(1).expect("vocab 본문 줄");
        let v: Value = serde_json::from_str(body_line).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted, "vocab.json 키가 정렬되지 않았다: {keys:?}");
        // 옛 실행이 남긴 정렬 안 된 캐시도 히트 시 정렬본으로 정규화된다(#992).
        let work = root.join("work0");
        let cache = work.join("vocab.json");
        let text = fs::read_to_string(&cache).unwrap();
        let (head, _) = text.split_once('\n').unwrap();
        fs::write(&cache, format!("{head}\n{{\"여덟\":1,\"하나\":1}}")).unwrap();
        let vocab = collect_vocab(&build, &work).unwrap();
        assert_eq!(vocab.get("하나"), Some(&1));
        let after = fs::read_to_string(&cache).unwrap();
        let body_line = after.lines().nth(1).expect("vocab 본문 줄");
        let v: Value = serde_json::from_str(body_line).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted, "캐시 히트 후에도 키가 정렬되지 않았다: {keys:?}");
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
        // #870: 같은 문장이라도 단위(item/para)가 다르면 합치지 않는다.
        let fails = collect_failures(&build, &work).unwrap();
        assert_eq!(fails.len(), 2, "단위가 다르면 따로 센다: {fails:?}");
        let para = fails.iter().find(|f| f.unit == "para").unwrap();
        let item = fails.iter().find(|f| f.unit == "item").unwrap();
        assert_eq!(para.count, 1);
        assert_eq!(item.count, 2);
        assert_eq!(para.law, "첫법");
        assert_eq!(item.law, "둘째법");
        assert_eq!(item.by_source.len(), 1);
        let raw = fs::read_to_string(work.join("failures.jsonl")).unwrap();
        assert!(
            raw.contains("\"representative\":true"),
            "대표 출처 표시: {raw}"
        );
        assert!(
            raw.contains("\"unit\":\"para\"") && raw.contains("\"unit\":\"item\""),
            "{raw}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_is_invalidated_when_build_changes() {
        let root = tmp("cache");
        let build = write_build(
            &root,
            &[(
                "law_1.jsonl",
                "{\"ok\":false,\"text\":\"첫번째 실패 문장\"}\n",
            )],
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
        assert_eq!(
            run(&[
                "propose".into(),
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--work".into(),
                work.to_string_lossy().into_owned(),
                "--min-noun".into(),
                "1".into(),
                "--limit".into(),
                "1".into(),
            ]),
            0
        );
        let proposals = fs::read_to_string(work.join("proposals.jsonl")).unwrap();
        assert!(
            !proposals.trim().is_empty(),
            "적격 문장을 한도 뒤에도 본다: {proposals}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn propose_refuses_to_overwrite_existing_proposals() {
        let root = tmp("overwrite");
        let build = write_build(
            &root,
            &[("law_1.jsonl", "{\"ok\":false,\"text\":\"실패 문장\"}\n")],
        );
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        fs::write(
            work.join("proposals.jsonl"),
            "{\"find\":\"가\",\"to\":\"가 나\"}\n",
        )
        .unwrap();
        assert_eq!(
            run(&[
                "propose".into(),
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--work".into(),
                work.to_string_lossy().into_owned(),
            ]),
            1
        );
        assert!(fs::read_to_string(work.join("proposals.jsonl"))
            .unwrap()
            .contains("가 나"));
        assert_eq!(
            run(&[
                "propose".into(),
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--work".into(),
                work.to_string_lossy().into_owned(),
                "--force".into(),
            ]),
            0
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gate_rejects_malformed_duplicate_and_zero_gain_proposals() {
        let root = tmp("gate");
        let long = "가".repeat(10);
        let body =
            format!("{{\"ok\":false,\"text\":\"{long} 한다\",\"law\":\"시험법\",\"art\":1000}}\n");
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
        assert_eq!(
            run(&[
                "gate".into(),
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--work".into(),
                work.to_string_lossy().into_owned(),
            ]),
            1
        );
        let verdict = fs::read_to_string(work.join("verdict.jsonl")).unwrap();
        let rows: Vec<Value> = verdict
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows.len(), 4, "해석 불가 행만 건너뛴다: {verdict}");
        assert!(rows.iter().any(|r| r["rule"] == ""));
        assert_eq!(rows.iter().filter(|r| r["ok"] == true).count(), 0);
        assert!(rows.iter().any(|r| r["why"] == "같은 규칙이 이미 있음"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gate_reports_empty_proposals_and_rejects_zero_min_gain() {
        let root = tmp("gateempty");
        let build = write_build(
            &root,
            &[("law_1.jsonl", "{\"ok\":false,\"text\":\"실패\"}\n")],
        );
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("proposals.jsonl"), "").unwrap();
        assert_eq!(
            run(&[
                "gate".into(),
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--work".into(),
                work.to_string_lossy().into_owned(),
            ]),
            1
        );
        assert_eq!(
            run(&[
                "gate".into(),
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--work".into(),
                work.to_string_lossy().into_owned(),
                "--min-gain".into(),
                "0".into(),
            ]),
            2
        );
        assert_eq!(
            run(&[
                "gate".into(),
                "--build".into(),
                "x".into(),
                "--jobs".into(),
                "4".into()
            ]),
            2
        );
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
            concat!("{\"noun\":\"없는명사\"}\n", "{\"noun\":\"적극\"}\n"),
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
        assert_eq!(
            lines[0]["ok"], false,
            "gain 0 명사안은 min_gain 2 에서 거부되어야 함"
        );
        assert_eq!(lines[0]["gain"], 0);
        assert_eq!(lines[1]["rule"], "N:적극");
        assert_eq!(
            lines[1]["ok"], true,
            "실제 2건 구제한 명사안은 채택되어야 함"
        );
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
        fs::write(
            &rules,
            "{\"rules\": [{\"find\":\"기존\",\"to\":\"기 존\"}], \"nouns\": []}\n",
        )
        .unwrap();
        fs::write(
            work.join("proposals.jsonl"),
            "{\"noun\":\"적극\",\"by\":\"vocab\",\"src\":{\"law\":\"시험법\"}}\n",
        )
        .unwrap();
        assert_eq!(
            run(&[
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
            ]),
            0
        );
        let v: Value = serde_json::from_str(&fs::read_to_string(&rules).unwrap()).unwrap();
        let finds: Vec<&str> = v["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["find"].as_str().unwrap())
            .collect();
        let nouns: Vec<&str> = v["nouns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["noun"].as_str().unwrap())
            .collect();
        assert!(
            finds.contains(&"기존") && nouns.contains(&"적극"),
            "{finds:?} {nouns:?}"
        );
        // #915: 이미 받은 규칙만 있는 재실행은 성공으로 끝나고 규칙 표를 바꾸지 않는다.
        assert_eq!(
            run(&[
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
            ]),
            0
        );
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
        assert_eq!(
            run(&args),
            0,
            "이미 받은 치환 규칙의 재실행도 성공해야 한다"
        );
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
        fs::write(
            &rules,
            "{\"rules\": [{\"find\":\"기존\",\"to\":\"기 존\"}], \"nouns\": []}\n",
        )
        .unwrap();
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
        let finds: Vec<&str> = v["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["find"].as_str().unwrap())
            .collect();
        assert!(
            finds.contains(&"기존") && finds.contains(&"가") && finds.contains(&"다"),
            "{finds:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn malformed_schema_rows_and_corrupt_cache_are_errors_870() {
        let root = tmp("schema870");
        for bad in [
            "[]",
            "{\"ok\":\"false\",\"text\":\"실패 문장 하나\"}",
            "{\"ok\":false}",
        ] {
            let build = write_build(&root, &[("law_1.jsonl", bad)]);
            let work = root.join("work");
            let _ = fs::remove_dir_all(&work);
            fs::create_dir_all(&work).unwrap();
            assert!(collect_failures(&build, &work).is_err(), "행: {bad}");
            assert!(
                !work.join("failures.jsonl").exists(),
                "부분 캐시를 쓰지 않는다: {bad}"
            );
            assert!(collect_vocab(&build, &work).is_err(), "행: {bad}");
            assert!(!work.join("vocab.json").exists());
        }
        // 캐시의 count 가 숫자가 아니거나 text 가 없으면 캐시를 버리고 sem 에서 다시 계산한다.
        let root2 = tmp("cachecorrupt870");
        let build = write_build(
            &root2,
            &[(
                "law_1.jsonl",
                "{\"ok\":false,\"text\":\"실패 문장 하나\",\"unit\":\"para\"}\n",
            )],
        );
        let work = root2.join("work");
        fs::create_dir_all(&work).unwrap();
        let files = sem_files(&build).unwrap();
        let fp = build_fingerprint(&files);
        for bad in [
            "{\"text\":\"실패 문장 하나\",\"count\":\"many\"}\n",
            "{\"count\":2}\n",
            "not-json\n",
        ] {
            fs::write(
                work.join("failures.jsonl"),
                format!("{{\"build\":\"{fp}\"}}\n{bad}"),
            )
            .unwrap();
            let got = collect_failures(&build, &work).unwrap();
            assert_eq!(got.len(), 1, "손상 캐시는 다시 계산한다: {bad}");
            assert_eq!(got[0].count, 1);
        }
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&root2);
    }

    #[test]
    fn duplicate_check_uses_real_rules_and_fails_on_missing_rules_870() {
        let root = tmp("rulesdup870");
        let long = "가".repeat(10);
        let body =
            format!("{{\"ok\":false,\"text\":\"{long} 한다\",\"law\":\"시험법\",\"art\":1000}}\n");
        let build = write_build(&root, &[("law_1.jsonl", &body)]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let props = work.join("proposals.jsonl");
        fs::write(&props, "{\"find\":\"한다\",\"to\":\"한 다\"}\n").unwrap();
        // --rules 파일이 없으면 빈 집합으로 보고 통과시키지 않는다.
        let rc = run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            root.join("없는파일.json").to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 1);
        // 손상된 규칙 표도 조용히 빈 집합으로 보지 않는다.
        let broken = root.join("broken.json");
        fs::write(&broken, "{ 깨짐").unwrap();
        let rc = run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            broken.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 1);
        // 같은 이름이라도 치환 결과가 다른 기존 규칙이면 중복으로 거부된다.
        // (같은 치환의 재실행 멱등성은 #915 시험이 따로 고정한다.)
        let rules = root.join("norm_rules.json");
        fs::write(
            &rules,
            "{\"rules\": [{\"find\":\"한다\",\"to\":\"한다 \"}], \"nouns\": []}\n",
        )
        .unwrap();
        let rc = run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            rules.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 0);
        let v = fs::read_to_string(work.join("verdict.jsonl")).unwrap();
        assert!(v.contains("같은 규칙이 이미 있음"), "{v}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn accept_preserves_other_keys_and_requires_arrays_870() {
        let root = tmp("acceptkey870");
        let rules = root.join("norm_rules.json");
        fs::write(
            &rules,
            "{\"meta\": {\"v\": 1}, \"rules\": [], \"nouns\": [{\"noun\":\"기존\"}], \"extra\": 7}\n",
        )
        .unwrap();
        let n = accept_rules(&rules, &[json!({"find": "가나", "to": "가 나"})]).unwrap();
        assert_eq!(n, 1);
        let v: Value = serde_json::from_str(&fs::read_to_string(&rules).unwrap()).unwrap();
        assert_eq!(v["meta"]["v"], 1, "다른 최상위 키를 보존한다: {v}");
        assert_eq!(v["extra"], 7);
        assert_eq!(v["nouns"].as_array().unwrap().len(), 1);
        // 추가 건수가 0이면 파일을 다시 쓰지 않는다.
        let before = fs::read_to_string(&rules).unwrap();
        assert_eq!(
            accept_rules(&rules, &[json!({"find": "가나", "to": "가 나"})]).unwrap(),
            0
        );
        assert_eq!(fs::read_to_string(&rules).unwrap(), before);
        // 배열 손상은 빈 배열로 대체하지 않는다.
        fs::write(&rules, "{\"rules\": [], \"nouns\": \"broken\"}\n").unwrap();
        assert!(accept_rules(&rules, &[json!({"noun": "새명사"})]).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gate_rejects_extra_fields_and_noun_null_870() {
        let root = tmp("shapes870");
        let long = "가".repeat(10);
        let body =
            format!("{{\"ok\":false,\"text\":\"{long} 한다\",\"law\":\"시험법\",\"art\":1000}}\n");
        let build = write_build(&root, &[("law_1.jsonl", &body)]);
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let rules = root.join("norm_rules.json");
        fs::write(&rules, "{\"rules\": [], \"nouns\": []}\n").unwrap();
        for prop in [
            "{\"noun\":null,\"find\":\"한다\",\"to\":\"한 다\"}",
            "{\"find\":\"한다\",\"to\":\"한 다\",\"extra\":1}",
            "{\"find\":\"한다\",\"to\":\"한 다\",\"by\":7}",
        ] {
            fs::write(work.join("proposals.jsonl"), format!("{prop}\n")).unwrap();
            let rc = run_gate(&build, &work, None, 1, false, Some(rules.clone()));
            assert_eq!(rc, 1, "{prop}");
            let verdict = fs::read_to_string(work.join("verdict.jsonl")).unwrap();
            assert!(verdict.contains("\"ok\":false"), "{prop}: {verdict}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cli_rejects_irrelevant_and_duplicate_options_870() {
        assert_eq!(
            run(&[
                "propose".into(),
                "--build".into(),
                "b".into(),
                "--work".into(),
                "w".into(),
                "--limit".into(),
                "0".into()
            ]),
            2
        );
        assert_eq!(
            run(&[
                "gate".into(),
                "--build".into(),
                "b".into(),
                "--work".into(),
                "w".into(),
                "--limit".into(),
                "1".into()
            ]),
            2
        );
        assert_eq!(
            run(&[
                "propose".into(),
                "--build".into(),
                "b".into(),
                "--work".into(),
                "w".into(),
                "--accept".into()
            ]),
            2
        );
        assert_eq!(
            run(&[
                "gate".into(),
                "--build".into(),
                "b".into(),
                "--work".into(),
                "w".into(),
                "--force".into()
            ]),
            2
        );
        assert_eq!(
            run(&[
                "propose".into(),
                "--build".into(),
                "b".into(),
                "--build".into(),
                "c".into(),
                "--work".into(),
                "w".into()
            ]),
            2
        );
    }

    #[test]
    fn write_atomic_does_not_follow_predictable_temp_symlink_870() {
        let root = tmp("tmpwedge870");
        let target = root.join("out.jsonl");
        let victim = root.join("victim.txt");
        fs::write(&victim, "보존").unwrap();
        // 옛 구현이 쓰던 예측 가능한 임시 이름을 심볼릭 링크로 선점한다.
        let old_name = target.with_extension(format!("tmp{}", std::process::id()));
        #[cfg(unix)]
        std::os::unix::fs::symlink(&victim, &old_name).unwrap();
        write_atomic(&target, "새 내용\n").unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "보존");
        assert_eq!(fs::read_to_string(&target).unwrap(), "새 내용\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sem_files_and_collect_failures_ignore_manifest_and_meta_header_1018() {
        let root = tmp("manifest_ignore_1018");
        let build = root.join("build");
        let work = root.join("work");
        fs::create_dir_all(build.join("sem")).unwrap();
        fs::create_dir_all(&work).unwrap();
        fs::write(
            build.join("sem/_manifest.jsonl"),
            "{\"law_id\":\"0001\",\"sem_sha256\":\"aa\",\"rows\":1,\"byte_len\":42}\n{\"_merkle_root\":\"bb\",\"count\":1,\"total_rows\":1,\"total_bytes\":42}\n",
        )
        .unwrap();
        fs::write(
            build.join("sem/0001.jsonl"),
            "{\"_meta\":true,\"version\":\"v1\",\"rows\":1}\n{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"실패 문장입니다.\",\"ok\":false,\"reason\":\"noPred\"}\n",
        )
        .unwrap();

        let files = sem_files(&build).unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].ends_with("0001.jsonl"));
        let fails = collect_failures(&build, &work).unwrap();
        assert_eq!(fails.len(), 1);
        assert_eq!(fails[0].text, "실패 문장입니다.");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv05_collect_failures_counts_meta_true_after_first_line_as_malformed() {
        let root = tmp("meta_mid_1158");
        let build = root.join("build");
        let work = root.join("work");
        fs::create_dir_all(build.join("sem")).unwrap();
        fs::create_dir_all(&work).unwrap();
        fs::write(
            build.join("sem/0001.jsonl"),
            concat!(
                "{\"_meta\":true,\"version\":\"v1\"}\n",
                "{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"괜찮은 문장.\",\"ok\":true}\n",
                "{\"_meta\":true,\"law\":\"0001\",\"art\":1001,\"unit\":\"text\",\"text\":\"숨기면 안 되는 실패 문장.\",\"ok\":false,\"reason\":\"noPred\"}\n"
            ),
        )
        .unwrap();
        let err = collect_failures(&build, &work).unwrap_err();
        assert!(
            err.contains("1개"),
            "첫 줄 밖 `_meta: true` 행은 malformed 1건으로 세야 한다: {err}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_collect_failures_allows_meta_header_as_first_nonempty_line() {
        let root = tmp("meta_first_nonempty_1158");
        let build = root.join("build");
        let work = root.join("work");
        fs::create_dir_all(build.join("sem")).unwrap();
        fs::create_dir_all(&work).unwrap();
        fs::write(
            build.join("sem/0001.jsonl"),
            concat!(
                "\n",
                "{\"_meta\":true,\"version\":\"v1\"}\n",
                "{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"실패 문장입니다.\",\"ok\":false,\"reason\":\"noPred\"}\n"
            ),
        )
        .unwrap();
        let fails = collect_failures(&build, &work).unwrap();
        assert_eq!(fails.len(), 1);
        assert_eq!(fails[0].text, "실패 문장입니다.");
        let _ = fs::remove_dir_all(&root);
    }

    /// 첫 비어 있지 않은 줄의 `_meta: true` 헤더는 propose CLI 전체 경로에서 허용된다 (INV-10, #1167 BLK-1).
    #[test]
    fn inv10_run_propose_accepts_meta_header_as_first_nonempty_line() {
        let root = tmp("propose_meta_ok_1167");
        let build = write_build(
            &root,
            &[(
                "0001.jsonl",
                concat!(
                    "\n",
                    "{\"_meta\":true,\"version\":\"v1\",\"rows\":2}\n",
                    "{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}\n",
                    "{\"law\":\"0001\",\"art\":1001,\"unit\":\"text\",\"text\":\"실패 문장입니다.\",\"ok\":false,\"reason\":\"noPred\"}\n"
                ),
            )],
        );
        let work = root.join("work");
        let code = run(&[
            "propose".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
        ]);
        assert_eq!(
            code, 0,
            "첫 줄 `_meta: true` 헤더를 malformed 로 세면 propose CLI 가 실패한다"
        );
        let vocab_txt = fs::read_to_string(work.join("vocab.json")).unwrap();
        let vocab: HashMap<String, usize> = serde_json::from_str(
            vocab_txt
                .lines()
                .nth(1)
                .expect("vocab.json 은 build 지문 줄 뒤에 어휘표 줄이 온다"),
        )
        .unwrap();
        assert_eq!(vocab.get("좋은"), Some(&1), "{vocab:?}");
        let _ = fs::remove_dir_all(&root);
    }

    /// 비첫줄 `_meta: true` 행은 vocab 에 침묵 수록되지 않고 propose 가 종료 코드 1 로 닫는다 (INV-05, #1167 BLK-1).
    /// failures 캐시가 적중해 collect_vocab 단독 경로를 타는 경우에도 동일해야 한다.
    #[test]
    fn inv05_run_propose_rejects_meta_true_after_first_line_even_with_cached_failures() {
        let root = tmp("propose_meta_mid_1167");
        let build = write_build(
            &root,
            &[(
                "0001.jsonl",
                concat!(
                    "{\"_meta\":true,\"version\":\"v1\"}\n",
                    "{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}\n",
                    "{\"_meta\":true,\"ok\":true,\"text\":\"오염메타어절을\"}\n"
                ),
            )],
        );
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let files = sem_files(&build).unwrap();
        cache_write(&work.join("failures.jsonl"), &build_fingerprint(&files), "").unwrap();
        let code = run(&[
            "propose".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
        ]);
        assert_eq!(
            code, 1,
            "비첫줄 `_meta: true` 행이 있으면 propose 는 실패해야 한다"
        );
        assert!(
            !work.join("vocab.json").exists(),
            "오염된 어휘표를 캐시에 쓰면 안 된다"
        );

        // 양성 대조: 비첫줄 `_meta: true` 행만 빼면 같은 입력이 성공하고 오염 어절은 없다.
        fs::write(
            build.join("sem/0001.jsonl"),
            concat!(
                "{\"_meta\":true,\"version\":\"v1\"}\n",
                "{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}\n"
            ),
        )
        .unwrap();
        let files = sem_files(&build).unwrap();
        cache_write(&work.join("failures.jsonl"), &build_fingerprint(&files), "").unwrap();
        let code2 = run(&[
            "propose".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
        ]);
        assert_eq!(code2, 0, "비첫줄 메타 행이 없는 같은 입력은 성공해야 한다");
        let vocab_txt = fs::read_to_string(work.join("vocab.json")).unwrap();
        assert!(vocab_txt.contains("좋은"), "{vocab_txt}");
        assert!(!vocab_txt.contains("오염메타어절을"), "{vocab_txt}");
        let _ = fs::remove_dir_all(&root);
    }

    /// gate 경로의 collect_ok_sentences 도 비첫줄 `_meta: true` 행을 침묵 수용하지 않는다 (INV-05, #1167 BLK-1).
    #[test]
    fn inv05_run_gate_rejects_meta_true_after_first_line_even_with_cached_failures() {
        let root = tmp("gate_meta_mid_1167");
        let build = write_build(
            &root,
            &[(
                "0001.jsonl",
                concat!(
                    "{\"_meta\":true,\"version\":\"v1\"}\n",
                    "{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}\n",
                    "{\"_meta\":true,\"ok\":true,\"text\":\"오염메타어절을\"}\n"
                ),
            )],
        );
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let rules = root.join("norm_rules.json");
        fs::write(&rules, "{\"rules\": [], \"nouns\": []}\n").unwrap();
        fs::write(
            work.join("proposals.jsonl"),
            "{\"find\":\"좋은\",\"to\":\"좋 은\",\"by\":\"rule\"}\n",
        )
        .unwrap();
        let files = sem_files(&build).unwrap();
        cache_write(&work.join("failures.jsonl"), &build_fingerprint(&files), "").unwrap();
        let code = run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            rules.to_string_lossy().into_owned(),
        ]);
        assert_eq!(
            code, 1,
            "비첫줄 `_meta: true` 행이 정상 문장으로 게이트에 들어가면 안 된다"
        );

        // 양성 대조: 비첫줄 `_meta: true` 행만 빼면 같은 제안이 정상 판정된다.
        fs::write(
            build.join("sem/0001.jsonl"),
            concat!(
                "{\"_meta\":true,\"version\":\"v1\"}\n",
                "{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}\n"
            ),
        )
        .unwrap();
        let files = sem_files(&build).unwrap();
        cache_write(&work.join("failures.jsonl"), &build_fingerprint(&files), "").unwrap();
        let code2 = run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            rules.to_string_lossy().into_owned(),
        ]);
        assert_eq!(
            code2, 0,
            "비첫줄 메타 행이 없는 같은 입력은 gate 가 성공해야 한다"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// gate 경로의 collect_ok_sentences 도 외부 주입/선행 failures 캐시 적중 시 비JSON·비객체 손상 행을 침묵 수용하지 않는다 (INV-05, #1167 R2 validNB-1).
    #[test]
    fn inv05_run_gate_rejects_non_object_or_corrupt_sem_line_even_with_cached_failures() {
        let root = tmp("gate_corrupt_cached_1167");
        for (tag, bad_line) in [
            ("non_json", "CORRUPT_NON_JSON_LINE\n"),
            ("non_object", "[\"not\",\"an\",\"object\"]\n"),
        ] {
            let sub = root.join(tag);
            let build = write_build(
                &sub,
                &[(
                    "0001.jsonl",
                    &format!(
                        "{{\"_meta\":true,\"version\":\"v1\"}}\n{{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}}\n{bad_line}"
                    ),
                )],
            );
            let work = sub.join("work");
            fs::create_dir_all(&work).unwrap();
            let rules = sub.join("norm_rules.json");
            fs::write(&rules, "{\"rules\": [], \"nouns\": []}\n").unwrap();
            fs::write(
                work.join("proposals.jsonl"),
                "{\"find\":\"좋은\",\"to\":\"좋 은\",\"by\":\"rule\"}\n",
            )
            .unwrap();
            let files = sem_files(&build).unwrap();
            cache_write(&work.join("failures.jsonl"), &build_fingerprint(&files), "").unwrap();
            let code = run(&[
                "gate".into(),
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--work".into(),
                work.to_string_lossy().into_owned(),
                "--rules".into(),
                rules.to_string_lossy().into_owned(),
            ]);
            assert_eq!(
                code, 1,
                "{tag}: failures 캐시가 적중해도 비객체·비JSON 손상 sem 행은 gate 가 종료 1 로 거부해야 한다"
            );
        }

        // 양성 대조: 손상 행이 없으면 같은 캐시 적중 조건에서 gate 가 정상 통과한다.
        let ok_sub = root.join("clean");
        let build = write_build(
            &ok_sub,
            &[(
                "0001.jsonl",
                "{\"_meta\":true,\"version\":\"v1\"}\n{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}\n",
            )],
        );
        let work = ok_sub.join("work");
        fs::create_dir_all(&work).unwrap();
        let rules = ok_sub.join("norm_rules.json");
        fs::write(&rules, "{\"rules\": [], \"nouns\": []}\n").unwrap();
        fs::write(
            work.join("proposals.jsonl"),
            "{\"find\":\"좋은\",\"to\":\"좋 은\",\"by\":\"rule\"}\n",
        )
        .unwrap();
        let files = sem_files(&build).unwrap();
        cache_write(&work.join("failures.jsonl"), &build_fingerprint(&files), "").unwrap();
        let code_ok = run(&[
            "gate".into(),
            "--build".into(),
            build.to_string_lossy().into_owned(),
            "--work".into(),
            work.to_string_lossy().into_owned(),
            "--rules".into(),
            rules.to_string_lossy().into_owned(),
        ]);
        assert_eq!(code_ok, 0, "손상 행이 없는 양성 대조는 gate 가 성공해야 한다");
        let _ = fs::remove_dir_all(&root);
    }

    /// `ok` 비-bool·누락, `ok:true`+`text` 누락·비문자열·빈문자열 행 목록 (R3 validNB-1).
    const OK_TEXT_SCHEMA_DAMAGE_CASES: [(&str, &str); 7] = [
        (
            "ok_missing",
            r#"{"law":"0001","art":1001,"unit":"text","text":"손상 문장입니다."}"#,
        ),
        (
            "ok_string",
            r#"{"law":"0001","art":1002,"unit":"text","text":"손상 문장입니다.","ok":"true"}"#,
        ),
        (
            "ok_number",
            r#"{"law":"0001","art":1003,"unit":"text","text":"손상 문장입니다.","ok":1}"#,
        ),
        (
            "text_missing",
            r#"{"law":"0001","art":1004,"unit":"text","ok":true}"#,
        ),
        (
            "text_number",
            r#"{"law":"0001","art":1005,"unit":"text","ok":true,"text":123}"#,
        ),
        (
            "text_null",
            r#"{"law":"0001","art":1006,"unit":"text","ok":true,"text":null}"#,
        ),
        (
            "text_empty",
            r#"{"law":"0001","art":1007,"unit":"text","ok":true,"text":""}"#,
        ),
    ];

    /// collect_ok_sentences 의 `ok`/`text` 스키마 검증이 collect_failures 와 대칭이다 (INV-05/INV-10, #1167 R3 validNB-1).
    #[test]
    fn inv05_collect_ok_sentences_rejects_ok_text_schema_damage_like_collect_failures() {
        for (tag, bad) in OK_TEXT_SCHEMA_DAMAGE_CASES {
            let root = tmp(&format!("ok_schema_{tag}"));
            let build = write_build(
                &root,
                &[(
                    "0001.jsonl",
                    &format!(
                        "{{\"_meta\":true,\"version\":\"v1\"}}\n{{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}}\n{bad}\n"
                    ),
                )],
            );
            let work = root.join("work");
            fs::create_dir_all(&work).unwrap();
            let e_ok = collect_ok_sentences(&build).unwrap_err();
            let e_fail = collect_failures(&build, &work).unwrap_err();
            assert!(
                e_ok.contains("1개"),
                "{tag}: ok/text 스키마 손상 행 1건을 malformed 로 세야 한다: {e_ok}"
            );
            assert!(
                e_fail.contains("1개"),
                "{tag}: collect_failures 도 같은 행을 malformed 로 세어야 대칭이다: {e_fail}"
            );
            let _ = fs::remove_dir_all(&root);
        }
        // 양성 대조: 정상 `ok:true` 행과 실패 행이 섞이면 정상 문장만 목록에 들어간다.
        let root = tmp("ok_schema_clean");
        let build = write_build(
            &root,
            &[(
                "0001.jsonl",
                concat!(
                    "{\"_meta\":true,\"version\":\"v1\"}\n",
                    "{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}\n",
                    "{\"law\":\"0001\",\"art\":1001,\"unit\":\"text\",\"text\":\"실패 문장입니다.\",\"ok\":false,\"reason\":\"noPred\"}\n"
                ),
            )],
        );
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        assert_eq!(
            collect_ok_sentences(&build).unwrap(),
            vec![("좋은 문장입니다.".to_string(), "text".to_string())]
        );
        assert_eq!(collect_failures(&build, &work).unwrap().len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    /// failures.jsonl 캐시가 적중해 collect_ok_sentences 가 유일한 sem 검증인 종단 경로에서도
    /// `ok`/`text` 스키마 손상 행을 gate 가 종료 1 로 거부한다 (INV-10 대조, INV-05, #1167 R3 validNB-1).
    #[test]
    fn inv10_run_gate_rejects_ok_text_schema_damage_even_with_cached_failures() {
        let root = tmp("gate_ok_schema_cached_1167");
        let run_gate_case = |sub: &Path, bad: Option<&str>| -> i32 {
            let sem = match bad {
                Some(bad) => format!(
                    "{{\"_meta\":true,\"version\":\"v1\"}}\n{{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}}\n{bad}\n"
                ),
                None => "{\"_meta\":true,\"version\":\"v1\"}\n{\"law\":\"0001\",\"art\":1000,\"unit\":\"text\",\"text\":\"좋은 문장입니다.\",\"ok\":true}\n".to_string(),
            };
            let build = write_build(sub, &[("0001.jsonl", &sem)]);
            let work = sub.join("work");
            fs::create_dir_all(&work).unwrap();
            let rules = sub.join("norm_rules.json");
            fs::write(&rules, "{\"rules\": [], \"nouns\": []}\n").unwrap();
            fs::write(
                work.join("proposals.jsonl"),
                "{\"find\":\"좋은\",\"to\":\"좋 은\",\"by\":\"rule\"}\n",
            )
            .unwrap();
            let files = sem_files(&build).unwrap();
            cache_write(&work.join("failures.jsonl"), &build_fingerprint(&files), "").unwrap();
            run(&[
                "gate".into(),
                "--build".into(),
                build.to_string_lossy().into_owned(),
                "--work".into(),
                work.to_string_lossy().into_owned(),
                "--rules".into(),
                rules.to_string_lossy().into_owned(),
            ])
        };
        for (tag, bad) in OK_TEXT_SCHEMA_DAMAGE_CASES {
            let code = run_gate_case(&root.join(tag), Some(bad));
            assert_eq!(
                code, 1,
                "{tag}: failures 캐시가 적중해도 ok/text 스키마 손상 sem 행은 gate 가 종료 1 로 거부해야 한다"
            );
        }
        // 양성 대조: 손상 행이 없으면 같은 캐시 적중 조건에서 gate 가 정상 통과한다.
        let code_ok = run_gate_case(&root.join("clean"), None);
        assert_eq!(
            code_ok, 0,
            "손상 행이 없는 양성 대조는 같은 캐시 적중 조건에서 gate 가 성공해야 한다"
        );
        let _ = fs::remove_dir_all(&root);
    }
}

//! 빌드 산출물(`OUT/sem/*.jsonl`)에서 파싱 실패 문장 및 우선 조회 어휘를 스트리밍 추출한다 (#368).
//!
//! 3만 개 이상의 샤드/법령 JSONL 파일을 한꺼번에 메모리에 올리지 않고 줄 단위로 스트리밍한다.
use crate::gate::validate_noun;
use crate::model::FailureRecord;
use ksem_front::grammar::compute_tags;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;

fn is_pure_han(s: &str) -> bool {
    let mut n = 0usize;
    for c in s.chars() {
        if !('가'..='힣').contains(&c) {
            return false;
        }
        n += 1;
    }
    (2..=12).contains(&n)
}

fn is_stopword(w: &str) -> bool {
    matches!(
        w,
        "경우"
            | "경우에"
            | "경우에는"
            | "때에는"
            | "또는"
            | "및"
            | "그리고"
            | "혹은"
            | "내지"
            | "다만"
            | "따라"
            | "따른"
            | "의한"
            | "관한"
            | "대한"
            | "위한"
            | "한다"
            | "된다"
            | "있다"
            | "없다"
            | "아니한다"
            | "아니하다"
            | "하여야"
            | "할수"
            | "있는"
            | "없는"
            | "하는"
            | "되는"
            | "다음"
            | "각호"
            | "본문"
            | "단서"
            | "삭제"
    )
}

/// `OUT/sem/*.jsonl`을 병렬(최대 4스레드) 스트리밍으로 읽어 실패 문장 목록을 빈도 내림차순·사전순으로 반환한다.
pub fn extract_failures(build_dir: &Path) -> Result<Vec<FailureRecord>, String> {
    let sem_dir = build_dir.join("sem");
    if !sem_dir.is_dir() {
        return Err(format!("sem 디렉터리가 없습니다: {}", sem_dir.display()));
    }
    let mut files = Vec::new();
    for ent in fs::read_dir(&sem_dir).map_err(|e| format!("sem 디렉터리 읽기 실패: {e}"))? {
        let ent = ent.map_err(|e| format!("sem 항목 읽기 실패: {e}"))?;
        let p = ent.path();
        if p.extension().is_some_and(|x| x == "jsonl") && p.is_file() {
            files.push(p);
        }
    }
    files.sort();
    let total = files.len();
    let workers = 4usize.min(total.max(1));
    let chunk_size = (total + workers - 1) / workers;
    let done = std::sync::atomic::AtomicUsize::new(0);

    let partials: Vec<HashMap<String, FailureRecord>> = std::thread::scope(|s| {
        let mut handles = Vec::new();
        for chunk in files.chunks(chunk_size) {
            let done_ref = &done;
            handles.push(s.spawn(move || {
                let mut agg: HashMap<String, FailureRecord> = HashMap::new();
                for path in chunk {
                    let Ok(buf) = fs::read_to_string(path) else {
                        continue;
                    };
                    if buf.contains("\"ok\":false") || buf.contains("\"ok\": false") {
                        for line in buf.lines() {
                            if !line.contains("\"ok\":false") && !line.contains("\"ok\": false") {
                                continue;
                            }
                            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                                continue;
                            };
                            if v.get("ok").and_then(|x| x.as_bool()) != Some(false) {
                                continue;
                            }
                            let Some(text) = v.get("text").and_then(|x| x.as_str()) else {
                                continue;
                            };
                            let text = text.trim();
                            if text.is_empty() {
                                continue;
                            }
                            if let Some(rec) = agg.get_mut(text) {
                                rec.count += 1;
                            } else {
                                agg.insert(
                                    text.to_string(),
                                    FailureRecord {
                                        text: text.to_string(),
                                        count: 1,
                                        reason: v
                                            .get("reason")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("")
                                            .to_string(),
                                        at: v
                                            .get("at")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("")
                                            .to_string(),
                                        tail: v
                                            .get("tail")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("")
                                            .to_string(),
                                        law: v
                                            .get("law")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("")
                                            .to_string(),
                                        art: v.get("art").and_then(|x| x.as_i64()).unwrap_or(0),
                                        unit: v
                                            .get("unit")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("")
                                            .to_string(),
                                    },
                                );
                            }
                        }
                    }
                    let n = done_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    if n % 5000 == 0 || n == total {
                        eprintln!("[klaw-kb] sem 스캔: {n}/{total}");
                    }
                }
                agg
            }));
        }
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut agg: HashMap<String, FailureRecord> = HashMap::new();
    for part in partials {
        for (text, rec) in part {
            if let Some(cur) = agg.get_mut(&text) {
                cur.count += rec.count;
            } else {
                agg.insert(text, rec);
            }
        }
    }

    let mut out: Vec<FailureRecord> = agg.into_values().collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.text.cmp(&b.text)));
    Ok(out)
}

fn latest_sem_mtime(build_dir: &Path) -> Option<std::time::SystemTime> {
    let mut latest: Option<std::time::SystemTime> = None;
    let mut bump = |p: &Path| {
        if let Ok(m) = fs::metadata(p).and_then(|md| md.modified()) {
            if latest.map_or(true, |cur| m > cur) {
                latest = Some(m);
            }
        }
    };
    let sem_dir = build_dir.join("sem");
    if let Ok(rd) = fs::read_dir(&sem_dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                bump(&p);
            }
        }
    }
    if let Ok(rd) = fs::read_dir(build_dir) {
        for ent in rd.flatten() {
            let sub = ent.path().join("sem");
            if let Ok(srd) = fs::read_dir(&sub) {
                for sent in srd.flatten() {
                    let p = sent.path();
                    if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                        bump(&p);
                    }
                }
            }
        }
    }
    latest
}

/// 캐시된 `failures.jsonl`이 `build_dir` 의 `sem/*.jsonl` 보다 최신이면 재사용하고,
/// 그렇지 않으면 `OUT/sem/*.jsonl`에서 재추출해 저장한다 (#541).
pub fn load_or_extract_failures(
    build_dir: &Path,
    cache_file: &Path,
) -> Result<Vec<FailureRecord>, String> {
    let cache_fresh = if cache_file.is_file() {
        let cache_mtime = fs::metadata(cache_file).and_then(|md| md.modified()).ok();
        let src_mtime = latest_sem_mtime(build_dir);
        match (cache_mtime, src_mtime) {
            (Some(cm), Some(sm)) => cm >= sm,
            (Some(_), None) => true,
            _ => false,
        }
    } else {
        false
    };
    if cache_fresh {
        let mut out = Vec::new();
        let mut bad_lines = 0usize;
        let f = File::open(cache_file).map_err(|e| format!("failures 캐시 열기 실패: {e}"))?;
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<FailureRecord>(&line) {
                Ok(rec) => out.push(rec),
                Err(_) => bad_lines += 1,
            }
        }
        if bad_lines > 0 {
            eprintln!("[klaw-kb] 경고: failures 캐시 손상 줄 {bad_lines}건 감지 → 재추출");
        } else if !out.is_empty() {
            eprintln!("[klaw-kb] failures 캐시 재사용: {}종", out.len());
            return Ok(out);
        }
    }
    let out = extract_failures(build_dir)?;
    if let Some(parent) = cache_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = cache_file.with_extension("jsonl.tmp");
    let mut data = String::new();
    for rec in &out {
        if let Ok(line) = serde_json::to_string(rec) {
            data.push_str(&line);
            data.push('\n');
        }
    }
    fs::write(&tmp, data).map_err(|e| format!("failures 캐시 쓰기 실패: {e}"))?;
    fs::rename(&tmp, cache_file).map_err(|e| format!("failures 캐시 교체 실패: {e}"))?;
    Ok(out)
}

/// 실패 레코드에서 API 조회 우선 어휘(한글 2~12자)를 가중 빈도순으로 추출한다.
///
/// 품사 태거(`compute_tags`)가 명사(`N`)로 보지 않지만 명사 후보 조건(`validate_noun`)을
/// 통과하는 어절에 ×10 가중치를 주어, 제한된 호출 수로 가장 높은 파싱 복구율을 얻는다.
pub fn extract_query_terms(failures: &[FailureRecord], max_queries: usize) -> Vec<String> {
    let mut scores: BTreeMap<String, u64> = BTreeMap::new();
    for rec in failures {
        if !rec.reason.is_empty() && !matches!(rec.reason.as_str(), "grammar" | "itemGrammar" | "unknownPredicate") {
            continue;
        }
        // 파서가 멈춘 `at` 토큰에 높은 가중치를 부여한다.
        let at = rec.at.trim().trim_matches(|c: char| !('가'..='힣').contains(&c));
        if is_pure_han(at) && !is_stopword(at) {
            let has_noun = compute_tags(at).iter().any(|(tag, _)| *tag == "N");
            let boost = if !has_noun && validate_noun(at, false).is_none() {
                10
            } else {
                3
            };
            *scores.entry(at.to_string()).or_insert(0) += rec.count * boost;
        }
        // 문장 내부 한글 어절도 집계(비명사 오태깅 후보는 ×10 가중치).
        for raw in rec.text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';' | ':' | '(' | ')' | '「' | '」' | '"' | '\'')) {
            let w = raw.trim();
            if is_pure_han(w) && !is_stopword(w) {
                let has_noun = compute_tags(w).iter().any(|(tag, _)| *tag == "N");
                let weight = if !has_noun && validate_noun(w, false).is_none() {
                    10
                } else {
                    1
                };
                *scores.entry(w.to_string()).or_insert(0) += rec.count * weight;
            }
        }
    }
    let mut ranked: Vec<(String, u64)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if max_queries > 0 && ranked.len() > max_queries {
        ranked.truncate(max_queries);
    }
    ranked.into_iter().map(|(w, _)| w).collect()
}

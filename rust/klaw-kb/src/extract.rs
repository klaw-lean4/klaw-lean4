//! 빌드 산출물(`OUT/sem/*.jsonl`)에서 파싱 실패 문장 및 우선 조회 어휘를 스트리밍 추출한다 (#368).
//!
//! 3만 개 이상의 샤드/법령 JSONL 파일을 한꺼번에 메모리에 올리지 않고 줄 단위로 스트리밍한다.
use crate::gate::validate_noun;
use crate::model::FailureRecord;
use ksem_front::grammar::compute_tags;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

type FailKey = (String, String, i64, String);

fn collect_sem_jsonl_files(build_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !build_dir.is_dir() {
        return Err(format!("빌드 디렉터리가 없습니다: {}", build_dir.display()));
    }
    let mut files = Vec::new();
    let mut saw_sem_dir = false;
    let mut push_from_sem = |sem_dir: &Path| -> Result<(), String> {
        if !sem_dir.is_dir() {
            return Ok(());
        }
        saw_sem_dir = true;
        for ent in fs::read_dir(sem_dir)
            .map_err(|e| format!("sem 디렉터리 읽기 실패 ({}): {e}", sem_dir.display()))?
        {
            let ent = ent.map_err(|e| format!("sem 항목 읽기 실패 ({}): {e}", sem_dir.display()))?;
            let p = ent.path();
            if p.extension().is_some_and(|x| x == "jsonl") {
                if !p.is_file() {
                    return Err(format!("유효하지 않은 sem JSONL 파일 항목: {}", p.display()));
                }
                files.push(p);
            }
        }
        Ok(())
    };
    push_from_sem(&build_dir.join("sem"))?;
    for ent in fs::read_dir(build_dir).map_err(|e| format!("빌드 디렉터리 읽기 실패: {e}"))? {
        let ent = ent.map_err(|e| format!("빌드 하위 항목 읽기 실패: {e}"))?;
        let sub = ent.path();
        if !sub.is_dir() {
            continue;
        }
        push_from_sem(&sub.join("sem"))?;
        let srd = fs::read_dir(&sub)
            .map_err(|e| format!("하위 코퍼스 디렉터리 읽기 실패 ({}): {e}", sub.display()))?;
        for sent in srd {
            let sent = sent.map_err(|e| format!("하위 샤드 항목 읽기 실패 ({}): {e}", sub.display()))?;
            let sp = sent.path();
            if sp.is_dir() {
                if let Some(sn) = sp.file_name().and_then(|s| s.to_str()) {
                    let b = sn.as_bytes();
                    if b.len() >= 2 && b[0] == b'p' && b[1..].iter().all(u8::is_ascii_digit) {
                        push_from_sem(&sp.join("sem"))?;
                    }
                }
            }
        }
    }
    if !saw_sem_dir {
        return Err(format!("sem 디렉터리가 없습니다: {}", build_dir.join("sem").display()));
    }
    files.sort();
    if files.is_empty() {
        return Err(format!("sem JSONL 파일이 없습니다: {}", build_dir.display()));
    }
    Ok(files)
}

fn compute_build_fingerprint(build_dir: &Path, files: &[PathBuf]) -> Result<String, String> {
    let canon = fs::canonicalize(build_dir).unwrap_or_else(|_| build_dir.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canon.to_string_lossy().as_bytes());
    hasher.update([0u8]);
    let mut buf = [0u8; 64 * 1024];
    for f in files {
        let rel = f.strip_prefix(build_dir).unwrap_or(f);
        hasher.update(rel.to_string_lossy().as_bytes());
        hasher.update([0u8]);
        let mut file = File::open(f)
            .map_err(|e| format!("sem 지문 계산 중 파일 열기 실패 ({}): {e}", f.display()))?;
        let len = file
            .metadata()
            .map_err(|e| format!("sem 지문 계산 중 메타데이터 실패 ({}): {e}", f.display()))?
            .len();
        hasher.update(len.to_le_bytes());
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| format!("sem 지문 계산 중 읽기 실패 ({}): {e}", f.display()))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        hasher.update([0xff]);
    }
    let digest = hasher.finalize();
    let mut hex16 = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut hex16, "{b:02x}");
    }
    Ok(format!("{hex16}:{}", files.len()))
}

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

/// `OUT/sem/*.jsonl` 및 하위 `*/sem/*.jsonl`을 병렬(최대 4스레드) 스트리밍으로 읽어
/// `(text, law, art, unit)` 기준 실패 문장 목록을 빈도 내림차순·사전순으로 반환한다 (#612, #613).
pub fn extract_failures(build_dir: &Path) -> Result<Vec<FailureRecord>, String> {
    let files = collect_sem_jsonl_files(build_dir)?;
    extract_failures_from_files(&files)
}

fn extract_failures_from_files(files: &[PathBuf]) -> Result<Vec<FailureRecord>, String> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let total = files.len();
    let workers = 4usize.min(total);
    let chunk_size = total.div_ceil(workers).max(1);
    let done = std::sync::atomic::AtomicUsize::new(0);

    let partials: Vec<Result<HashMap<FailKey, FailureRecord>, String>> = std::thread::scope(|s| {
        let mut handles = Vec::new();
        for chunk in files.chunks(chunk_size) {
            let done_ref = &done;
            handles.push(s.spawn(move || -> Result<HashMap<FailKey, FailureRecord>, String> {
                let mut agg: HashMap<FailKey, FailureRecord> = HashMap::new();
                for path in chunk {
                    let f = File::open(path)
                        .map_err(|e| format!("sem 파일 열기 실패 ({}): {e}", path.display()))?;
                    let mut rd = BufReader::with_capacity(64 * 1024, f);
                    let mut raw = Vec::new();
                    let mut bad_utf8 = 0usize;
                    let mut bad_json = 0usize;
                    loop {
                        raw.clear();
                        match rd.read_until(b'\n', &mut raw) {
                            Ok(0) => break,
                            Ok(_) => {}
                            Err(e) => {
                                return Err(format!("sem 파일 읽기 실패 ({}): {e}", path.display()));
                            }
                        }
                        let Ok(line) = std::str::from_utf8(&raw) else {
                            bad_utf8 += 1;
                            continue;
                        };
                        if !line.contains("\"ok\"") || !line.contains("false") {
                            continue;
                        }
                        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                            bad_json += 1;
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
                        let law = v.get("law").and_then(|x| x.as_str()).unwrap_or("").to_string();
                        let art = v.get("art").and_then(|x| x.as_i64()).unwrap_or(0);
                        let unit = v.get("unit").and_then(|x| x.as_str()).unwrap_or("").to_string();
                        let key = (text.to_string(), law.clone(), art, unit.clone());
                        if let Some(rec) = agg.get_mut(&key) {
                            rec.count += 1;
                        } else {
                            agg.insert(
                                key,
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
                                    law,
                                    art,
                                    unit,
                                },
                            );
                        }
                    }
                    if bad_utf8 > 0 || bad_json > 0 {
                        eprintln!(
                            "[klaw-kb] 경고: {} 손상 줄 건너뜀 (UTF-8 {}건, JSON {}건)",
                            path.display(),
                            bad_utf8,
                            bad_json
                        );
                    }
                    let n = done_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    if n % 5000 == 0 || n == total {
                        eprintln!("[klaw-kb] sem 스캔: {n}/{total}");
                    }
                }
                Ok(agg)
            }));
        }
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut agg: HashMap<FailKey, FailureRecord> = HashMap::new();
    for part_res in partials {
        let part = part_res?;
        for (key, rec) in part {
            if let Some(cur) = agg.get_mut(&key) {
                cur.count += rec.count;
            } else {
                agg.insert(key, rec);
            }
        }
    }

    let mut out: Vec<FailureRecord> = agg.into_values().collect();
    out.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.text.cmp(&b.text))
            .then_with(|| a.law.cmp(&b.law))
            .then_with(|| a.art.cmp(&b.art))
            .then_with(|| a.unit.cmp(&b.unit))
    });
    Ok(out)
}

/// 캐시된 `failures.jsonl`이 동일 빌드 식별자(`build_id`)와 일치하고 손상이 없으면 재사용하고,
/// 그렇지 않으면 `sem/*.jsonl`(하위 코퍼스 포함)에서 재추출해 저장한다 (#541, #612, #613).
pub fn load_or_extract_failures(
    build_dir: &Path,
    cache_file: &Path,
) -> Result<Vec<FailureRecord>, String> {
    let files = collect_sem_jsonl_files(build_dir)?;
    let build_id = compute_build_fingerprint(build_dir, &files)?;
    let expected_header = format!("# build_id={build_id}");

    if cache_file.is_file() {
        let mut out = Vec::new();
        let mut bad_lines = 0usize;
        let mut header_matched = false;
        let mut first_nonempty = true;
        let f = File::open(cache_file).map_err(|e| format!("failures 캐시 열기 실패: {e}"))?;
        let mut rd = BufReader::new(f);
        let mut raw = Vec::new();
        loop {
            raw.clear();
            match rd.read_until(b'\n', &mut raw) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => {
                    bad_lines += 1;
                    break;
                }
            }
            let Ok(line) = std::str::from_utf8(&raw) else {
                bad_lines += 1;
                continue;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if first_nonempty {
                first_nonempty = false;
                if trimmed.starts_with('#') {
                    header_matched = trimmed == expected_header;
                    if !header_matched {
                        break;
                    }
                    continue;
                }
                break;
            }
            match serde_json::from_str::<FailureRecord>(trimmed) {
                Ok(rec) => out.push(rec),
                Err(_) => bad_lines += 1,
            }
        }
        if header_matched {
            if bad_lines > 0 {
                eprintln!("[klaw-kb] 경고: failures 캐시 손상 줄 {bad_lines}건 감지 → 재추출");
            } else if !out.is_empty() {
                eprintln!("[klaw-kb] failures 캐시 재사용: {}종", out.len());
                return Ok(out);
            }
        }
    }
    let out = extract_failures_from_files(&files)?;
    if let Some(parent) = cache_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = cache_file.with_extension("jsonl.tmp");
    let mut data = format!("{expected_header}\n");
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

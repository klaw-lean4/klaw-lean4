//! 빌드 산출물(`OUT/sem/*.jsonl`)에서 파싱 실패 문장 및 우선 조회 어휘를 스트리밍 추출한다 (#368).
//!
//! 3만 개 이상의 샤드/법령 JSONL 파일을 한꺼번에 메모리에 올리지 않고 줄 단위로 스트리밍한다.
//! 읽을 수 없는 디렉터리·비 JSON 줄·모양이 어긋난 레코드는 전체 실패로 만들지 않고 사유별로
//! 세어 경고로 남긴다 (#756).
use crate::gate::validate_noun;
use crate::model::FailureRecord;
use ksem_front::grammar::compute_tags;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

type FailKey = (String, String, i64, String, String, String, String);

/// 캐시에 남길 수 있는 최대 건수. 넘는 값은 손상으로 보고 재추출한다.
const MAX_CACHE_COUNT: u64 = 1_000_000_000;
/// 빌드 디렉터리에서 훑을 최대 깊이(`OUT/<sub>/<pNN>/sem`).
const MAX_SCAN_DEPTH: usize = 4;

fn has_jsonl_ext(p: &Path) -> bool {
    p.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| x.eq_ignore_ascii_case("jsonl"))
}

/// `OUT/sem/*.jsonl` 및 하위(깊이 4까지) `*/sem/*.jsonl`을 모은다.
///
/// - 읽을 수 없는 무관한 디렉터리는 경고만 남기고 건너뛴다.
/// - `a/b/sem`, `a/p1/p2/sem`, 확장자 `.JSONL` 도 찾는다.
/// - 심볼릭 링크로 같은 파일에 닿는 경로는 정규화해 한 번만 센다.
fn collect_sem_jsonl_files(build_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !build_dir.is_dir() {
        return Err(format!("빌드 디렉터리가 없습니다: {}", build_dir.display()));
    }
    let mut files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut visited_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut saw_sem_dir = false;
    let mut stack: Vec<(PathBuf, usize, bool)> = vec![(build_dir.to_path_buf(), 0, false)];
    while let Some((dir, depth, in_sem)) = stack.pop() {
        let dir_canon = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !visited_dirs.insert(dir_canon) {
            continue;
        }
        let here_is_sem = dir
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s == "sem");
        if here_is_sem {
            saw_sem_dir = true;
        }
        let in_sem = in_sem || here_is_sem;
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if depth == 0 => {
                return Err(format!("빌드 디렉터리 읽기 실패 ({}): {e}", dir.display()))
            }
            Err(e) => {
                eprintln!(
                    "[klaw-kb] 경고: 디렉터리 읽기 실패로 건너뜀 ({}): {e}",
                    dir.display()
                );
                continue;
            }
        };
        for ent in rd {
            let ent = match ent {
                Ok(ent) => ent,
                Err(e) => {
                    eprintln!(
                        "[klaw-kb] 경고: 디렉터리 항목 읽기 실패로 건너뜀 ({}): {e}",
                        dir.display()
                    );
                    continue;
                }
            };
            let p = ent.path();
            let Ok(meta) = fs::metadata(&p) else {
                continue;
            };
            if meta.is_dir() {
                if depth < MAX_SCAN_DEPTH {
                    stack.push((p, depth + 1, in_sem));
                }
            } else if meta.is_file() && in_sem && has_jsonl_ext(&p) {
                let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                files.insert(canon);
            }
        }
    }
    if !saw_sem_dir {
        return Err(format!(
            "sem 디렉터리가 없습니다: {}",
            build_dir.join("sem").display()
        ));
    }
    if files.is_empty() {
        return Err(format!(
            "sem JSONL 파일이 없습니다: {}",
            build_dir.display()
        ));
    }
    Ok(files.into_iter().collect())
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

/// 스칼라 값을 문자열로 옮긴다. 객체·배열은 `key` 타입 오류다.
fn scalar_text(v: &serde_json::Value, key: &str) -> Result<String, String> {
    match v {
        serde_json::Value::String(s) => Ok(s.trim().to_string()),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        serde_json::Value::Bool(b) => Ok(b.to_string()),
        serde_json::Value::Null => Ok(String::new()),
        _ => Err(format!("{key} 타입 오류")),
    }
}

/// `art` 를 정수로 해석한다. `"12"`, `12.0` 은 12이고 `null` 은 0이다.
fn int_field(v: &serde_json::Value, key: &str) -> Result<i64, String> {
    match v {
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Ok(i);
            }
            let f = n
                .as_f64()
                .ok_or_else(|| format!("{key} 숫자 값 오류: {n}"))?;
            if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64 {
                Ok(f as i64)
            } else {
                Err(format!("{key} 정수 아님: {n}"))
            }
        }
        serde_json::Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("{key} 문자열 정수 오류: {s}")),
        serde_json::Value::Null => Ok(0),
        _ => Err(format!("{key} 타입 오류")),
    }
}

fn opt_scalar(v: &serde_json::Map<String, serde_json::Value>, key: &str) -> Result<String, String> {
    match v.get(key) {
        Some(x) => scalar_text(x, key),
        None => Ok(String::new()),
    }
}

fn sort_failures(out: &mut [FailureRecord]) {
    out.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.text.cmp(&b.text))
            .then_with(|| a.law.cmp(&b.law))
            .then_with(|| a.art.cmp(&b.art))
            .then_with(|| a.unit.cmp(&b.unit))
            .then_with(|| a.reason.cmp(&b.reason))
            .then_with(|| a.at.cmp(&b.at))
            .then_with(|| a.tail.cmp(&b.tail))
    });
}

/// 실패 레코드 하나를 집계에 넣는다. `reason`·`at`·`tail` 이 다르면 다른 출처로 센다.
fn push_record(agg: &mut HashMap<FailKey, FailureRecord>, rec: FailureRecord) {
    let key: FailKey = (
        rec.text.clone(),
        rec.law.clone(),
        rec.art,
        rec.unit.clone(),
        rec.reason.clone(),
        rec.at.clone(),
        rec.tail.clone(),
    );
    if let Some(cur) = agg.get_mut(&key) {
        cur.count = cur.count.saturating_add(rec.count);
    } else {
        agg.insert(key, rec);
    }
}

/// `OUT/sem/*.jsonl` 및 하위 `*/sem/*.jsonl`을 병렬(최대 4스레드) 스트리밍으로 읽어
/// `(text, law, art, unit, reason, at, tail)` 기준 실패 문장 목록을 빈도 내림차순·사전순으로 반환한다 (#612, #613, #756).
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

    let partials: Vec<Result<(HashMap<FailKey, FailureRecord>, BTreeMap<String, u64>), String>> =
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for chunk in files.chunks(chunk_size) {
                let done_ref = &done;
                handles.push(s.spawn(
                    move || -> Result<(HashMap<FailKey, FailureRecord>, BTreeMap<String, u64>), String> {
                        let mut agg: HashMap<FailKey, FailureRecord> = HashMap::new();
                        let mut skipped: BTreeMap<String, u64> = BTreeMap::new();
                        let skip = |why: &str, skipped: &mut BTreeMap<String, u64>| {
                            *skipped.entry(why.to_string()).or_insert(0) += 1;
                        };
                        for path in chunk {
                            let f = File::open(path).map_err(|e| {
                                format!("sem 파일 열기 실패 ({}): {e}", path.display())
                            })?;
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
                                        return Err(format!(
                                            "sem 파일 읽기 실패 ({}): {e}",
                                            path.display()
                                        ));
                                    }
                                }
                                let Ok(line) = std::str::from_utf8(&raw) else {
                                    bad_utf8 += 1;
                                    continue;
                                };
                                // `"ok"` 문자열 자체를 요구하지 않는다. `\u006fk` 처럼 같은 뜻의
                                // 다른 표기도 `false` 를 포함하므로 값으로 판정한다 (#756).
                                if !line.contains("false") {
                                    continue;
                                }
                                let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                                    bad_json += 1;
                                    continue;
                                };
                                if v.get("ok").and_then(|x| x.as_bool()) != Some(false) {
                                    skip("ok 아님", &mut skipped);
                                    continue;
                                }
                                let text = match v.get("text") {
                                    Some(serde_json::Value::String(s)) => s.trim().to_string(),
                                    Some(_) => {
                                        skip("text 문자열 아님", &mut skipped);
                                        continue;
                                    }
                                    None => {
                                        skip("text 없음", &mut skipped);
                                        continue;
                                    }
                                };
                                if text.is_empty() {
                                    skip("text 비어 있음", &mut skipped);
                                    continue;
                                }
                                let Some(obj) = v.as_object() else {
                                    skip("JSON 객체 아님", &mut skipped);
                                    continue;
                                };
                                let law = match opt_scalar(obj, "law") {
                                    Ok(s) => s,
                                    Err(why) => {
                                        skip(&why, &mut skipped);
                                        continue;
                                    }
                                };
                                let art = match v.get("art") {
                                    Some(x) => match int_field(x, "art") {
                                        Ok(n) => n,
                                        Err(why) => {
                                            skip(&why, &mut skipped);
                                            continue;
                                        }
                                    },
                                    None => 0,
                                };
                                let unit = match opt_scalar(obj, "unit") {
                                    Ok(s) => s,
                                    Err(why) => {
                                        skip(&why, &mut skipped);
                                        continue;
                                    }
                                };
                                let reason = match opt_scalar(obj, "reason") {
                                    Ok(s) => s,
                                    Err(why) => {
                                        skip(&why, &mut skipped);
                                        continue;
                                    }
                                };
                                let at = match opt_scalar(obj, "at") {
                                    Ok(s) => s,
                                    Err(why) => {
                                        skip(&why, &mut skipped);
                                        continue;
                                    }
                                };
                                let tail = match opt_scalar(obj, "tail") {
                                    Ok(s) => s,
                                    Err(why) => {
                                        skip(&why, &mut skipped);
                                        continue;
                                    }
                                };
                                let rec = FailureRecord {
                                    text,
                                    count: 1,
                                    reason,
                                    at,
                                    tail,
                                    law,
                                    art,
                                    unit,
                                };
                                push_record(&mut agg, rec);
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
                        Ok((agg, skipped))
                    },
                ));
            }
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });

    let mut agg: HashMap<FailKey, FailureRecord> = HashMap::new();
    let mut skipped_total: BTreeMap<String, u64> = BTreeMap::new();
    for part_res in partials {
        let (part, skipped) = part_res?;
        for (why, n) in skipped {
            *skipped_total.entry(why).or_insert(0) += n;
        }
        for rec in part.into_values() {
            push_record(&mut agg, rec);
        }
    }
    if !skipped_total.is_empty() {
        eprintln!("[klaw-kb] 경고: sem 실패 줄 제외 사유별 건수 {skipped_total:?}");
    }

    let mut out: Vec<FailureRecord> = agg.into_values().collect();
    sort_failures(&mut out);
    Ok(out)
}

/// 캐시된 `failures.jsonl`이 동일 빌드 식별자(`build_id`)와 일치하고 레코드 모양이 온전하면
/// 재사용하고, 그렇지 않으면 `sem/*.jsonl`(하위 코퍼스 포함)에서 재추출해 저장한다 (#541, #612, #613, #756).
pub fn load_or_extract_failures(
    build_dir: &Path,
    cache_file: &Path,
) -> Result<Vec<FailureRecord>, String> {
    let files = collect_sem_jsonl_files(build_dir)?;
    let build_id = compute_build_fingerprint(build_dir, &files)?;
    let expected_header = format!("# build_id={build_id}");

    if cache_file.is_file() {
        let mut raw_records = Vec::new();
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
                Ok(rec) => raw_records.push(rec),
                Err(_) => bad_lines += 1,
            }
        }
        if header_matched && bad_lines == 0 {
            // 헤더가 맞아도 레코드 모양(빈 text, 0·거대 count)과 중복은 다시 검증한다 (#756).
            let mut invalid = 0usize;
            let mut merged: HashMap<FailKey, FailureRecord> = HashMap::new();
            for rec in raw_records {
                if rec.text.trim().is_empty() || rec.count == 0 || rec.count > MAX_CACHE_COUNT {
                    invalid += 1;
                    continue;
                }
                push_record(&mut merged, rec);
            }
            if invalid == 0 {
                let mut out: Vec<FailureRecord> = merged.into_values().collect();
                sort_failures(&mut out);
                if !out.is_empty() {
                    eprintln!(
                        "[klaw-kb] failures 캐시 재사용: {}종 (중복 병합 후)",
                        out.len()
                    );
                    return Ok(out);
                }
            } else {
                eprintln!(
                    "[klaw-kb] 경고: failures 캐시 레코드 {invalid}건이 모양에 맞지 않아 재추출"
                );
            }
        } else if header_matched && bad_lines > 0 {
            eprintln!("[klaw-kb] 경고: failures 캐시 손상 줄 {bad_lines}건 감지 → 재추출");
        }
    }
    let out = extract_failures_from_files(&files)?;
    if let Some(parent) = cache_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = cache_file.with_extension(format!("jsonl.{}.tmp", std::process::id()));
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

/// 문장 내부 어절을 나누는 구분자. 가운뎃점·슬래시·붙임표·꺾쇠·물음표·느낌표 등도 나눈다 (#756).
const WORD_DELIMS: &[char] = &[
    ',', '.', ';', ':', '(', ')', '「', '」', '『', '』', '"', '\'', '·', 'ㆍ', '/', '-', '_', '[',
    ']', '{', '}', '<', '>', '?', '!', '~', '…', '`', '“', '”', '‘', '’', '·', '∙', '•',
];

/// 실패 레코드에서 API 조회 우선 어휘(한글 2~12자)를 가중 빈도순으로 추출한다.
///
/// 품사 태거(`compute_tags`)가 명사(`N`)로 보지 않지만 명사 후보 조건(`validate_noun`)을
/// 통과하는 어절에 ×10 가중치를 주어, 제한된 호출 수로 가장 높은 파싱 복구율을 얻는다.
/// 문법 사유가 아닌 실패도 문장 어휘를 버리지 않고 낮은 가중치로 넣는다.
pub fn extract_query_terms(failures: &[FailureRecord], max_queries: usize) -> Vec<String> {
    let mut scores: BTreeMap<String, u64> = BTreeMap::new();
    let add = |scores: &mut BTreeMap<String, u64>, w: &str, count: u64, boost: u64| {
        let e = scores.entry(w.to_string()).or_insert(0);
        *e = e.saturating_add(count.saturating_mul(boost));
    };
    for rec in failures {
        // 표기 규칙으로 고칠 수 있는 문법 실패에만 ×10 가중치를 준다.
        let grammar_reason = rec.reason.is_empty()
            || matches!(
                rec.reason.as_str(),
                "grammar" | "itemGrammar" | "unknownPredicate"
            );
        // 파서가 멈춘 `at` 토큰에 높은 가중치를 부여한다.
        let at = rec
            .at
            .trim()
            .trim_matches(|c: char| !('가'..='힣').contains(&c));
        if is_pure_han(at) && !is_stopword(at) {
            let has_noun = compute_tags(at).iter().any(|(tag, _)| *tag == "N");
            let boost = if !grammar_reason {
                3
            } else if !has_noun && validate_noun(at, false).is_none() {
                10
            } else {
                3
            };
            add(&mut scores, at, rec.count, boost);
        }
        // 문장 내부 한글 어절도 집계(비명사 오태깅 후보는 ×10 가중치).
        for raw in rec
            .text
            .split(|c: char| c.is_whitespace() || WORD_DELIMS.contains(&c))
        {
            let w = raw.trim();
            if is_pure_han(w) && !is_stopword(w) {
                let has_noun = compute_tags(w).iter().any(|(tag, _)| *tag == "N");
                let weight = if !grammar_reason {
                    1
                } else if !has_noun && validate_noun(w, false).is_none() {
                    10
                } else {
                    1
                };
                add(&mut scores, w, rec.count, weight);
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

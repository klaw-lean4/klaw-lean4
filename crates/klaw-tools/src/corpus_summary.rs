//! 전체 코퍼스 빌드 출력 요약 (`scripts/corpus_summary.py` 포팅, #366).
//!
//! 사용법:
//! - `klaw-tools corpus-summary OUT`
//! - `klaw-tools corpus-summary OUT --export DIR`
//!
//! 가림(#737): 문자열뿐 아니라 **객체 키**도 가린다. 윈도우 경로(`C:\…`, `C:/…`), 중괄호·백틱·괄호
//! 뒤에 붙은 경로, 콜론 뒤에 붙은 경로, 공백이 든 경로를 마지막 이름만 남긴다. `http(s)` URL 은
//! 쿼리·프래그먼트 값과 사용자 정보를 `***` 로 가려 토큰이 새지 않게 한다.
//!
//! 판정(#737): 조각 완료는 **이름**으로 본다(`ordin_shards` 와 실제 조각 폴더). 숫자 필드가 정수가
//! 아니면 0 으로 삼키지 않고 문제로 보고하며, `run` 은 문제가 하나라도 있으면 종료 코드 1 을 낸다.
//! 상위 `ordin/summary.json` 과 조각 요약이 다르면 어느 쪽도 조용히 이기지 않고 문제로 알린다.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const DOCS: &[&str] = klaw_xml::kdocs::KINDS;
const CANON_PARTS: [&str; 3] = ["law", "admrul", "ordin"];

fn all_parts() -> Vec<&'static str> {
    let mut parts: Vec<&'static str> = CANON_PARTS.to_vec();
    parts.extend_from_slice(DOCS);
    parts
}

// ---------------------------------------------------------------- scrub

fn is_path_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => {
            c.is_whitespace()
                || matches!(
                    c,
                    '=' | '(' | '[' | '{' | '"' | '\'' | ',' | ';' | ':' | '`' | '<' | '|'
                )
        }
    }
}

fn is_path_stop(c: char) -> bool {
    matches!(
        c,
        ',' | ';' | ':' | '"' | '\'' | ')' | ']' | '}' | '>' | '`' | '<' | '|'
    )
}

fn is_url_stop(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | ')' | ']' | '>' | '}' | '`' | '<' | '|')
}

/// 경로 토큰의 끝을 찾는다. 경로 안의 공백은 다음 조각이 경로 모양일 때만 경로의 일부로 본다.
fn scan_path_end(chars: &[char], start: usize) -> usize {
    let mut i = start;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let mut k = j;
            while k < chars.len() && !chars[k].is_whitespace() && !is_path_stop(chars[k]) {
                k += 1;
            }
            let seg: String = chars[j..k].iter().collect();
            let looks_pathish = seg.contains('/')
                || seg.contains('\\')
                || (seg.contains('.') && !seg.starts_with('.') && seg.len() <= 128);
            if j < chars.len() && looks_pathish {
                i = k;
                continue;
            }
            break;
        }
        if is_path_stop(c) {
            break;
        }
        i += 1;
    }
    i
}

fn basename_of(token: &str) -> Option<String> {
    let trimmed = token.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed);
    if base.is_empty() {
        None
    } else {
        Some(base.to_string())
    }
}

/// `http(s)://` URL 의 쿼리·프래그먼트 값과 사용자 정보를 가린다.
fn mask_url(url: &str) -> String {
    let (base, frag) = match url.find('#') {
        Some(p) => (&url[..p], Some(&url[p + 1..])),
        None => (url, None),
    };
    let (head, query) = match base.find('?') {
        Some(p) => (&base[..p], Some(&base[p + 1..])),
        None => (base, None),
    };
    let head = match head.find("//") {
        Some(p) => {
            let auth_start = p + 2;
            let auth_end = head[auth_start..]
                .find('/')
                .map(|x| auth_start + x)
                .unwrap_or(head.len());
            let auth = &head[auth_start..auth_end];
            if let Some(at) = auth.rfind('@') {
                format!("{}***@{}", &head[..auth_start], &auth[at + 1..])
            } else {
                head.to_string()
            }
        }
        None => head.to_string(),
    };
    let mut out = head;
    if let Some(q) = query {
        out.push('?');
        let masked: Vec<String> = q
            .split('&')
            .map(|kv| match kv.split_once('=') {
                Some((k, _)) => format!("{k}=***"),
                None => "***".to_string(),
            })
            .collect();
        out.push_str(&masked.join("&"));
    }
    if frag.is_some() {
        out.push_str("#***");
    }
    out
}

fn scrub_str(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let mut prev: Option<char> = None;
    while i < chars.len() {
        let ch = chars[i];
        // URL: 스킴 문자는 이미 출력됐고 여기서 ':' 를 만난다.
        if ch == ':' && i + 2 < chars.len() && chars[i + 1] == '/' && chars[i + 2] == '/' {
            let mut j = i;
            while j > 0 && chars[j - 1].is_ascii_alphabetic() {
                j -= 1;
            }
            let scheme: String = chars[j..i].iter().collect();
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
                let mut end = i + 3;
                while end < chars.len() && !is_url_stop(chars[end]) {
                    end += 1;
                }
                let url: String = chars[j..end].iter().collect();
                // 스킴은 이미 출력됐으므로 중복하지 않게 덜어낸다.
                let keep = out.len().saturating_sub(scheme.len());
                out.truncate(keep);
                out.push_str(&mask_url(&url));
                prev = out.chars().last();
                i = end;
                continue;
            }
            out.push_str("://");
            prev = Some('=');
            i += 3;
            continue;
        }
        // 윈도우 드라이브 경로: C:\… , C:/…
        let drive = i + 2 < chars.len()
            && chars[i].is_ascii_alphabetic()
            && chars[i + 1] == ':'
            && (chars[i + 2] == '\\' || chars[i + 2] == '/')
            && is_path_boundary(prev);
        if drive {
            let end = scan_path_end(&chars, i + 3);
            let token: String = chars[i..end].iter().collect();
            match basename_of(&token) {
                Some(base) => out.push_str(&base),
                None => out.push_str(&token),
            }
            prev = Some('/');
            i = end;
            continue;
        }
        if (ch == '/' || ch == '\\') && is_path_boundary(prev) {
            let end = scan_path_end(&chars, i);
            let token: String = chars[i..end].iter().collect();
            match basename_of(&token) {
                Some(base) => out.push_str(&base),
                None => out.push_str(&token),
            }
            prev = Some('/');
            i = end;
            continue;
        }
        out.push(ch);
        prev = Some(ch);
        i += 1;
    }
    out
}

/// 문자열 속 절대 경로를 마지막 이름만 남긴다(공개 기록에 서버 경로가 남지 않게).
pub fn scrub(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                let scrubbed_key = scrub_str(k);
                let mut key = scrubbed_key.clone();
                let mut n = 2usize;
                while out.contains_key(&key) {
                    key = format!("{scrubbed_key}#{n}");
                    n += 1;
                }
                out.insert(key, scrub(val));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(scrub).collect()),
        Value::String(s) => Value::String(scrub_str(s)),
        _ => v.clone(),
    }
}

// ---------------------------------------------------------------- report

fn load_json(p: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))
}

/// 요약 JSON 은 객체여야 하고 비어 있으면 안 된다. 아니면 문제로 모은다.
fn load_summary(p: &Path, problems: &mut Vec<String>) -> Result<Value, String> {
    let v = load_json(p)?;
    match &v {
        Value::Object(m) if m.is_empty() => {
            problems.push(format!("{}: 빈 요약({{}})", p.display()));
        }
        Value::Object(_) => {}
        other => problems.push(format!("{}: 요약 JSON 이 객체가 아님 ({})", p.display(), short(other))),
    }
    Ok(v)
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 40 {
        format!("{}…", s.chars().take(40).collect::<String>())
    } else {
        s
    }
}

/// 정수 필드를 읽는다. 값이 정수가 아니면 0 으로 삼키지 않고 문제로 남긴다.
fn int_field(v: &Value, key: &str, ctx: &str, problems: &mut Vec<String>) -> Option<i64> {
    match v.get(key) {
        Some(n) if n.is_i64() => n.as_i64(),
        Some(other) => {
            problems.push(format!("{ctx}.{key} 값이 정수가 아님: {}", short(other)));
            None
        }
        None => {
            problems.push(format!("{ctx}.{key} 누락"));
            None
        }
    }
}

struct PartScan {
    merged: Option<PathBuf>,
    shards: Vec<(String, PathBuf)>,
    dir_error: Option<String>,
}

fn scan_part(out: &Path, part: &str) -> PartScan {
    let dir = out.join(part);
    let merged = {
        let p = dir.join("summary.json");
        if p.is_file() {
            Some(p)
        } else {
            None
        }
    };
    let mut shards = Vec::new();
    let mut dir_error = None;
    match fs::read_dir(&dir) {
        Ok(rd) => {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_shard = name.len() >= 2
                    && name.starts_with('p')
                    && name[1..].chars().all(|c| c.is_ascii_digit());
                if !is_shard {
                    continue;
                }
                let p = entry.path().join("summary.json");
                if p.is_file() {
                    shards.push((name, p));
                }
            }
        }
        Err(e) => {
            if dir.exists() {
                dir_error = Some(e.to_string());
            }
        }
    }
    shards.sort();
    PartScan { merged, shards, dir_error }
}

#[derive(Debug)]
pub struct Report {
    pub text: String,
    pub problems: Vec<String>,
}

fn report_detailed(out: &Path) -> Result<Report, String> {
    if !out.is_dir() {
        return Err(format!("빌드 출력 디렉터리가 없음: {}", out.display()));
    }
    let mut lines = Vec::new();
    let mut problems: Vec<String> = Vec::new();
    let mut expected_shards: Option<Vec<String>> = None;
    let mut found_any = false;

    let st_path = out.join("build_status.json");
    if st_path.is_file() {
        let s = load_json(&st_path)?;
        match s.get("result") {
            Some(v) if v.is_string() => {
                let res = scrub(v);
                let res_str = res.as_str().map(String::from).unwrap_or_else(|| res.to_string());
                lines.push(format!("- 결과: {res_str}"));
            }
            Some(other) => {
                problems.push(format!("build_status.result 값이 문자열이 아님: {}", short(other)));
                lines.push("- 결과: 형식 오류".to_string());
            }
            None => {
                problems.push("build_status.result 누락".to_string());
                lines.push("- 결과: 기록 없음".to_string());
            }
        }
        if let Some(steps) = s.get("steps").and_then(|v| v.as_array()) {
            for (idx, x) in steps.iter().enumerate() {
                let name = x
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?")
                    .to_string();
                let ctx = format!("build_status.steps[{idx}]");
                let secs = match x.get("seconds") {
                    Some(v) if v.is_f64() || v.is_i64() || v.is_u64() => v.as_f64().unwrap_or(0.0),
                    Some(other) => {
                        problems.push(format!("{ctx}.seconds 값이 수가 아님: {}", short(other)));
                        f64::NAN
                    }
                    None => {
                        problems.push(format!("{ctx}.seconds 누락"));
                        f64::NAN
                    }
                };
                let rc = int_field(x, "rc", &ctx, &mut problems);
                let secs_txt = if secs.is_finite() {
                    format!("{:.0}분", secs / 60.0)
                } else {
                    "?분".to_string()
                };
                let rc_note = match rc {
                    Some(0) => String::new(),
                    Some(rc) => format!(", 종료 코드 {rc}"),
                    None => ", 종료 코드 ?".to_string(),
                };
                lines.push(format!("  - {name}: {secs_txt}{rc_note}"));
            }
        } else if s.get("steps").is_some() {
            problems.push("build_status.steps 가 배열이 아님".to_string());
        }
        match s.get("ordin_shards") {
            None => {}
            Some(Value::Array(a)) => {
                let mut names = Vec::new();
                for (idx, x) in a.iter().enumerate() {
                    match x.as_str() {
                        Some(n) if !n.is_empty() => names.push(n.to_string()),
                        _ => problems.push(format!(
                            "build_status.ordin_shards[{idx}] 가 비어 있지 않은 문자열이 아님: {}",
                            short(x)
                        )),
                    }
                }
                expected_shards = Some(names);
            }
            Some(other) => problems.push(format!(
                "build_status.ordin_shards 가 배열이 아님: {}",
                short(other)
            )),
        }
        found_any = true;
    }

    for part in all_parts() {
        let scan = scan_part(out, part);
        let optional = DOCS.contains(&part) || part == "admrul";
        if let Some(e) = &scan.dir_error {
            problems.push(format!("{part}: 디렉터리를 읽을 수 없음 ({e})"));
            if !optional {
                lines.push(format!("- {part}: 읽을 수 없음"));
            }
            continue;
        }
        if scan.merged.is_none() && scan.shards.is_empty() {
            if optional {
                continue;
            }
            problems.push(format!("{part}: 결과 요약이 없음"));
            lines.push(format!("- {part}: 결과 없음"));
            continue;
        }
        found_any = true;

        // 상위 병합 요약과 조각 요약이 함께 있으면 둘을 대조한다. 조각 결과를 쓴다.
        // 대조에서 읽은 조각 요약을 아래 행 집계에서 다시 읽지 않는다 — 같은 문제를 두 번 세지 않게 (#912).
        let mut loaded_shards: Option<Vec<Value>> = None;
        if let (Some(merged_path), false) = (&scan.merged, scan.shards.is_empty()) {
            let merged = load_summary(merged_path, &mut problems)?;
            let mut merged_laws = 0i64;
            let mut merged_refs = 0i64;
            let mut ok = true;
            for key in ["laws", "refs"] {
                match merged.get(key).and_then(|v| v.as_i64()) {
                    Some(v) if key == "laws" => merged_laws = v,
                    Some(v) => merged_refs = v,
                    None => {
                        ok = false;
                        problems.push(format!("{part}/summary.json.{key} 가 정수가 아님", ));
                    }
                }
            }
            let mut shard_vals: Vec<Value> = Vec::with_capacity(scan.shards.len());
            if ok {
                let mut shard_laws_max = 0i64;
                let mut shard_laws_sum = 0i64;
                let mut shard_refs = 0i64;
                for (_, f) in &scan.shards {
                    let r = load_summary(f, &mut problems)?;
                    let laws = r.get("laws").and_then(|v| v.as_i64()).unwrap_or(0);
                    shard_laws_sum += laws;
                    shard_laws_max = shard_laws_max.max(laws);
                    shard_refs += r.get("refs").and_then(|v| v.as_i64()).unwrap_or(0);
                    shard_vals.push(r);
                }
                // ordin 의 병합 법령 수는 샤드 합계일 수도, 문맥 포함 최대값일 수도 있다.
                // 둘 다 아니면 낡은 병합 요약으로 본다.
                let laws_ok = if part == "ordin" {
                    merged_laws == shard_laws_sum || merged_laws == shard_laws_max
                } else {
                    merged_laws == shard_laws_sum
                };
                if merged_refs != shard_refs || !laws_ok {
                    problems.push(format!(
                        "{part}: 병합 요약({merged_laws}법령/{merged_refs}인용)과 조각 요약(합계 {shard_laws_sum}, 최대 {shard_laws_max}법령/{shard_refs}인용)이 다름"
                    ));
                }
            } else {
                for (_, f) in &scan.shards {
                    shard_vals.push(load_summary(f, &mut problems)?);
                }
            }
            loaded_shards = Some(shard_vals);
        }

        let files: Vec<PathBuf> = if !scan.shards.is_empty() {
            scan.shards.iter().map(|(_, f)| f.clone()).collect()
        } else {
            vec![scan.merged.clone().expect("merged or shards")]
        };
        let mut rows = Vec::with_capacity(files.len());
        if let Some(v) = loaded_shards {
            rows = v;
        } else {
            for f in &files {
                rows.push(load_summary(f, &mut problems)?);
            }
        }

        let mut faults: BTreeMap<String, i64> = BTreeMap::new();
        let mut refs_sum = 0i64;
        let mut refs_bad = false;
        let mut laws_vals: Vec<i64> = Vec::new();
        for (idx, r) in rows.iter().enumerate() {
            let ctx = format!("{part}[{idx}]");
            match r.get("refs") {
                Some(v) if v.is_i64() => refs_sum += v.as_i64().unwrap_or(0),
                Some(other) => {
                    refs_bad = true;
                    problems.push(format!("{ctx}.refs 값이 정수가 아님: {}", short(other)));
                }
                None => {
                    refs_bad = true;
                    problems.push(format!("{ctx}.refs 누락"));
                }
            }
            match r.get("laws") {
                Some(v) if v.is_i64() => laws_vals.push(v.as_i64().unwrap_or(0)),
                Some(other) => problems.push(format!("{ctx}.laws 값이 정수가 아님: {}", short(other))),
                None => problems.push(format!("{ctx}.laws 누락")),
            }
            if let Some(fm) = r.get("faults").and_then(|v| v.as_object()) {
                for (k, v) in fm {
                    match v.as_i64() {
                        Some(n) => *faults.entry(k.clone()).or_insert(0) += n,
                        None => problems.push(format!(
                            "{ctx}.faults.{k} 값이 정수가 아님: {}",
                            short(v)
                        )),
                    }
                }
            }
        }

        let laws_txt = if laws_vals.len() == rows.len() {
            let laws_n: i64 = if part == "ordin" && expected_shards.as_ref().is_some_and(|e| !e.is_empty()) {
                laws_vals.iter().copied().max().unwrap_or(0)
            } else {
                laws_vals.iter().sum()
            };
            laws_n.to_string()
        } else {
            "?".to_string()
        };
        let refs_txt = if refs_bad { "?".to_string() } else { refs_sum.to_string() };

        let note = if part == "ordin" {
            if let Some(exp) = &expected_shards {
                let exp_set: BTreeSet<&String> = exp.iter().collect();
                let got: Vec<String> = shard_names(&scan, &rows);
                let got_set: BTreeSet<&String> = got.iter().collect();
                let missing: Vec<&String> = exp_set.difference(&got_set).cloned().collect();
                let extra: Vec<&String> = got_set.difference(&exp_set).cloned().collect();
                let partial = !missing.is_empty() || !extra.is_empty() || got.len() < exp.len();
                if partial {
                    problems.push(format!(
                        "ordin: 조각 {}개 가운데 {}개만 있음{}",
                        exp.len(),
                        exp_set.intersection(&got_set).count(),
                        if missing.is_empty() {
                            String::new()
                        } else {
                            format!(" (누락 {})", missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))
                        }
                    ));
                }
                let mut s = format!(
                    " (조각 {}/{}개{}",
                    got.len().min(exp.len()),
                    exp.len(),
                    if partial { ", 일부만" } else { "" }
                );
                if !missing.is_empty() {
                    s.push_str(&format!(
                        ", 누락 {}",
                        missing.iter().take(5).map(|x| x.as_str()).collect::<Vec<_>>().join(", ")
                    ));
                }
                if !extra.is_empty() {
                    s.push_str(&format!(
                        ", 목록에 없는 조각 {}",
                        extra.iter().take(5).map(|x| x.as_str()).collect::<Vec<_>>().join(", ")
                    ));
                }
                s.push_str(", 법령 수는 문맥 포함)");
                s
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let f_str = faults
            .iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("- {part}{note}: 법령 {laws_txt}, 인용 {refs_txt}, 진단 {f_str}"));
    }

    if !found_any {
        return Err(format!("요약할 빌드 결과가 없음: {}", out.display()));
    }
    Ok(Report { text: lines.join("\n"), problems })
}

/// 실제로 존재하는 조각 이름. 조각 폴더가 있으면 그 이름을, 병합 요약만 있으면 `shards` 배열(중복 제거)을 쓴다.
fn shard_names(scan: &PartScan, rows: &[Value]) -> Vec<String> {
    if !scan.shards.is_empty() {
        return scan.shards.iter().map(|(n, _)| n.clone()).collect();
    }
    let mut set: BTreeSet<String> = BTreeSet::new();
    for r in rows {
        if let Some(a) = r.get("shards").and_then(|v| v.as_array()) {
            for x in a {
                if let Some(s) = x.as_str() {
                    if !s.is_empty() {
                        set.insert(s.to_string());
                    }
                }
            }
        }
    }
    set.into_iter().collect()
}

/// 문제가 있으면 본문 끝에 문제 목록을 붙인다(시험·기존 호출부 호환).
#[cfg(test)]
pub fn report(out: &Path) -> Result<String, String> {
    let r = report_detailed(out)?;
    if r.problems.is_empty() {
        Ok(r.text)
    } else {
        Ok(format!("{}\n문제 {}건: {}", r.text, r.problems.len(), r.problems.join("; ")))
    }
}

// ---------------------------------------------------------------- export

fn write_atomic(target: &Path, text: &str) -> Result<(), String> {
    let mut tmp = target.to_path_buf();
    let name = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "summary".into());
    tmp.set_file_name(format!(".{name}.tmp{}", std::process::id()));
    fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("{}: {e}", target.display())
    })
}

/// 내보내기 대상에 남아 있는 요약 파일 경로(낡은 파일 정리용). 알려진 모양만 본다.
fn existing_summary_rels(dest: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let st = dest.join("build_status.json");
    if st.is_file() {
        out.push(PathBuf::from("build_status.json"));
    }
    for part in all_parts() {
        let merged = PathBuf::from(part).join("summary.json");
        if dest.join(&merged).is_file() {
            out.push(merged);
        }
        let Ok(rd) = fs::read_dir(dest.join(part)) else { continue };
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_shard = name.len() >= 2
                && name.starts_with('p')
                && name[1..].chars().all(|c| c.is_ascii_digit());
            if is_shard && entry.path().join("summary.json").is_file() {
                out.push(PathBuf::from(part).join(&name).join("summary.json"));
            }
        }
    }
    out
}

pub fn export(out: &Path, dest: &Path) -> Result<(), String> {
    if !out.is_dir() {
        return Err(format!("빌드 출력 디렉터리가 없음: {}", out.display()));
    }
    let mut files: Vec<PathBuf> = Vec::new();
    let st = out.join("build_status.json");
    if st.is_file() {
        files.push(st);
    }
    for part in all_parts() {
        let scan = scan_part(out, part);
        if let Some(m) = scan.merged {
            files.push(m);
        }
        for (_, f) in scan.shards {
            files.push(f);
        }
    }
    if files.is_empty() {
        return Err(format!("내보낼 빌드 요약이 없음: {}", out.display()));
    }

    // 준비 단계: 전부 읽고 가려 직렬화한다. 하나라도 실패하면 목적지를 건드리지 않는다.
    let mut prepared: Vec<(PathBuf, String)> = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(out)
            .map_err(|e| e.to_string())?
            .to_path_buf();
        let v = scrub(&load_json(&f)?);
        let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        prepared.push((rel, text));
    }

    if dest
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(format!("내보내기 대상이 심볼릭 링크임: {}", dest.display()));
    }
    if dest.exists() && !dest.is_dir() {
        return Err(format!("내보내기 대상이 디렉터리가 아님: {}", dest.display()));
    }
    for (rel, _) in &prepared {
        let target = dest.join(rel);
        if let Ok(m) = fs::symlink_metadata(&target) {
            if m.file_type().is_symlink() {
                return Err(format!(
                    "심볼릭 링크를 따라 덮어쓸 수 없음: {}",
                    target.display()
                ));
            }
            if !m.is_file() {
                return Err(format!("덮어쓸 수 없는 대상: {}", target.display()));
            }
        }
    }

    for (rel, text) in &prepared {
        let target = dest.join(rel);
        if let Some(p) = target.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        write_atomic(&target, text)?;
    }

    // 더 이상 없는 낡은 요약 파일은 남기지 않는다.
    let keep: BTreeSet<PathBuf> = prepared.iter().map(|(r, _)| r.clone()).collect();
    for rel in existing_summary_rels(dest) {
        if !keep.contains(&rel) {
            fs::remove_file(dest.join(&rel))
                .map_err(|e| format!("낡은 요약 삭제 실패 {}: {e}", rel.display()))?;
        }
    }
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    let mut out_dir: Option<String> = None;
    let mut export_dir: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--export" => {
                if export_dir.is_some() {
                    eprintln!("corpus-summary: --export 가 여러 번 지정되었습니다");
                    return 2;
                }
                let Some(v) = args.get(i + 1) else {
                    eprintln!("--export 옵션 뒤에 디렉터리 경로가 필요합니다.");
                    return 2;
                };
                if v.starts_with('-') {
                    eprintln!("--export 옵션 뒤에 디렉터리 경로가 필요합니다: {v}");
                    return 2;
                }
                export_dir = Some(v.clone());
                i += 2;
            }
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools corpus-summary OUT [--export DIR]");
                return 0;
            }
            s if !s.starts_with('-') && out_dir.is_none() => {
                out_dir = Some(s.to_string());
                i += 1;
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    let Some(out) = out_dir else {
        eprintln!("usage: klaw-tools corpus-summary OUT [--export DIR]");
        return 2;
    };
    let out_p = Path::new(&out);
    if let Some(dest) = export_dir {
        match export(out_p, Path::new(&dest)) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("corpus-summary export 실패: {e}");
                1
            }
        }
    } else {
        match report_detailed(out_p) {
            Ok(r) => {
                println!("{}", r.text);
                if r.problems.is_empty() {
                    0
                } else {
                    for p in &r.problems {
                        eprintln!("corpus-summary: {p}");
                    }
                    eprintln!("corpus-summary: 확인이 필요한 항목 {}건", r.problems.len());
                    1
                }
            }
            Err(e) => {
                eprintln!("corpus-summary 실패: {e}");
                1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 이슈 737: 객체 키, 윈도우 경로, 중괄호·백틱 뒤 경로, 앞 글자에 붙은 경로, 공백이 든 경로, URL 쿼리 토큰까지 가린다.
    #[test]
    fn scrub_covers_keys_windows_paths_spaces_and_query_tokens() {
        let v = scrub(&json!({
            "/var/tmp/run/out/summary.json": {"C:\\Users\\me\\secret\\file.xml": 1},
            "note": "본보기 `C:/Users/me/x.xml` 와 {/opt/klaw/build} 그리고 error:/var/tmp/hidden/y.xml",
            "space_path": "열기 /var/tmp/my dir/secret/file.xml 실패",
            "api": "https://api.example.com/v1/laws?OC=SECRETKEY&type=law#token=SECRET",
            "userinfo": "https://user:pw@example.com/x",
            "plain": "상대 경로 ordin/p00/summary.json 그대로"
        }));
        let s = v.to_string();
        assert!(!s.contains("/var/tmp"), "{s}");
        assert!(!s.contains("Users"), "{s}");
        assert!(!s.contains("SECRETKEY"), "{s}");
        assert!(!s.contains("pw@"), "{s}");
        assert_eq!(v["summary.json"]["file.xml"], 1, "{s}");
        assert_eq!(v["space_path"], "열기 file.xml 실패", "{s}");
        assert_eq!(v["plain"], "상대 경로 ordin/p00/summary.json 그대로", "{s}");
    }

    /// 이슈 737: 기대 조각과 실제 조각 이름이 다르면 개수만으로 2/2 라 하지 않는다.
    #[test]
    fn report_flags_missing_shard_by_name() {
        let dir = std::env::temp_dir().join(format!("klaw_cs_shards_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::create_dir_all(dir.join("ordin/p02")).unwrap();
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","ordin_shards":["p00","p01"],"steps":[]}"#,
        )
        .unwrap();
        fs::write(dir.join("ordin/p00/summary.json"), r#"{"laws":20,"refs":1,"faults":{}}"#).unwrap();
        fs::write(dir.join("ordin/p02/summary.json"), r#"{"laws":20,"refs":1,"faults":{}}"#).unwrap();
        let txt = report(&dir).unwrap();
        assert!(txt.contains("일부만"), "{txt}");
        assert!(txt.contains("p01"), "기대 조각 누락을 알리지 않는다: {txt}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 숫자가 아닌 값·알 수 없는 조각 목록을 성공으로 보고하지 않는다.
    #[test]
    fn run_rejects_malformed_numbers_and_unknown_shard_list() {
        let dir = std::env::temp_dir().join(format!("klaw_cs_badnum_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("law")).unwrap();
        fs::create_dir_all(dir.join("ordin")).unwrap();
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","ordin_shards":{"a":1},"steps":[{"name":"law","seconds":"120","rc":"0"},{"name":"ordin","seconds":5,"rc":1}]}"#,
        )
        .unwrap();
        fs::write(
            dir.join("law/summary.json"),
            r#"{"laws":"10","refs":null,"faults":{"A":"1"}}"#,
        )
        .unwrap();
        fs::write(dir.join("ordin/summary.json"), r#"{"laws":1,"refs":1,"faults":{}}"#).unwrap();
        assert_eq!(run(&[dir.to_string_lossy().into_owned()]), 1, "형식 오류를 성공으로 보고했다");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 빈 요약·법령/조례 결과 없음으로 종료 코드 0 을 내지 않는다.
    #[test]
    fn run_rejects_empty_summary_and_missing_law_results() {
        let dir = std::env::temp_dir().join(format!("klaw_cs_empty_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("law")).unwrap();
        fs::write(dir.join("law/summary.json"), "{}").unwrap();
        assert_eq!(run(&[dir.to_string_lossy().into_owned()]), 1, "빈 요약을 성공으로 보고했다");

        let only_status = std::env::temp_dir().join(format!("klaw_cs_onlystatus_{}", std::process::id()));
        let _ = fs::remove_dir_all(&only_status);
        fs::create_dir_all(&only_status).unwrap();
        fs::write(
            only_status.join("build_status.json"),
            r#"{"result":"ok","steps":[]}"#,
        )
        .unwrap();
        assert_eq!(run(&[only_status.to_string_lossy().into_owned()]), 1);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&only_status);
    }

    /// 이슈 737: 상위 병합 요약이 새 조각 결과를 가리지 않는다.
    #[test]
    fn stale_merged_summary_does_not_hide_fresh_shards() {
        let dir = std::env::temp_dir().join(format!("klaw_cs_stale_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::create_dir_all(dir.join("ordin/p01")).unwrap();
        fs::write(dir.join("ordin/summary.json"), r#"{"laws":5,"refs":1,"faults":{}}"#).unwrap();
        fs::write(dir.join("ordin/p00/summary.json"), r#"{"laws":20,"refs":1,"faults":{}}"#).unwrap();
        fs::write(dir.join("ordin/p01/summary.json"), r#"{"laws":20,"refs":1,"faults":{}}"#).unwrap();
        let code = run(&[dir.to_string_lossy().into_owned()]);
        let txt = report(&dir).unwrap();
        assert_eq!(code, 1, "{txt}");
        assert!(txt.contains("병합"), "{txt}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: `--export` 는 중간 실패로 목적지를 반쯤 갱신하지 않고, 심볼릭 링크를 따라 쓰지 않는다.
    #[test]
    fn export_is_all_or_nothing_and_refuses_symlink_targets() {
        let root = std::env::temp_dir().join(format!("klaw_cs_export_atomic_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let out = root.join("out");
        let dest = root.join("dest");
        fs::create_dir_all(out.join("law")).unwrap();
        fs::create_dir_all(out.join("ordin")).unwrap();
        fs::write(out.join("law/summary.json"), r#"{"laws":1,"refs":1,"faults":{}}"#).unwrap();
        fs::write(out.join("ordin/summary.json"), "{ 깨진").unwrap();
        assert!(export(&out, &dest).is_err());
        assert!(!dest.join("law/summary.json").exists(), "중간까지 썼다");

        fs::write(out.join("ordin/summary.json"), r#"{"laws":2,"refs":2,"faults":{}}"#).unwrap();
        fs::create_dir_all(dest.join("ordin")).unwrap();
        fs::write(root.join("secret.json"), "original").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("secret.json"), dest.join("ordin/summary.json")).unwrap();
        #[cfg(unix)]
        {
            assert!(export(&out, &dest).is_err(), "심볼릭 링크 대상을 덮어썼다");
            assert_eq!(fs::read_to_string(root.join("secret.json")).unwrap(), "original");
        }

        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: `--export` 뒤의 다른 옵션을 디렉터리 이름으로 삼키지 않는다.
    #[test]
    fn run_rejects_option_after_export() {
        let dir = std::env::temp_dir().join(format!("klaw_cs_exportopt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("build_status.json"), r#"{"result":"ok","steps":[]}"#).unwrap();
        assert_eq!(
            run(&[dir.to_string_lossy().into_owned(), "--export".into(), "--foo".into()]),
            2
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 912: 병합·조각 요약 대조에서 읽은 조각 요약을 행 집계에서 다시 읽어 문제를 두 번 세지 않는다.
    #[test]
    fn merged_and_shard_problems_are_counted_once_912() {
        let dir = std::env::temp_dir().join(format!("klaw_cs_dup912_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("law")).unwrap();
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::write(dir.join("ordin/summary.json"), r#"{"laws":0,"refs":0}"#).unwrap();
        fs::write(dir.join("ordin/p00/summary.json"), "{}").unwrap();
        let rep = report_detailed(&dir).unwrap();
        let empty_hits = rep.problems.iter().filter(|p| p.contains("빈 요약({})")).count();
        assert_eq!(empty_hits, 1, "같은 문제를 두 번 세면 안 된다: {:?}", rep.problems);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrub_strips_absolute_paths_and_report_aggregates_shards() {
        let scrubbed = scrub(&json!({
            "path": "/tmp/foo/bar/snap.xml",
            "inline": "failed at /var/tmp/run/out/law, rc=1",
            "flag": "--out=/opt/klaw/build/",
            "fault": "A/danglingArticle",
            "ratio": "1/4",
            "shard": "조각 2/2개",
            "rel": "ordin/p00/summary.json",
            "url": "https://www.law.go.kr/DRF/lawSearch.do",
            "port_url": "http://example.com:8080/api/v1",
            "file_url": "file:///var/tmp/secret/snap.xml",
            "path_env": "PATH=/usr/local/bin:/opt/klaw/bin;",
            "div": "10 / 20",
            "ok": "plain"
        }));
        assert_eq!(scrubbed["path"], "snap.xml");
        assert_eq!(scrubbed["inline"], "failed at law, rc=1");
        assert_eq!(scrubbed["flag"], "--out=build");
        assert_eq!(scrubbed["fault"], "A/danglingArticle");
        assert_eq!(scrubbed["ratio"], "1/4");
        assert_eq!(scrubbed["shard"], "조각 2/2개");
        assert_eq!(scrubbed["rel"], "ordin/p00/summary.json");
        assert_eq!(scrubbed["url"], "https://www.law.go.kr/DRF/lawSearch.do");
        assert_eq!(scrubbed["port_url"], "http://example.com:8080/api/v1");
        assert_eq!(scrubbed["file_url"], "file://snap.xml");
        assert_eq!(scrubbed["path_env"], "PATH=bin:bin;");
        assert_eq!(scrubbed["div"], "10 / 20");
        assert_eq!(scrubbed["ok"], "plain");

        let dir = std::env::temp_dir().join(format!("klaw_cs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("law")).unwrap();
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::create_dir_all(dir.join("ordin/p01")).unwrap();
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","ordin_shards":["p00","p01"],"steps":[{"name":"law","seconds":120,"rc":0}]}"#,
        ).unwrap();
        fs::write(dir.join("law/summary.json"), r#"{"laws":10,"refs":5,"faults":{"A":1}}"#).unwrap();
        fs::write(dir.join("ordin/p00/summary.json"), r#"{"laws":20,"refs":3,"faults":{"B":2}}"#).unwrap();
        fs::write(dir.join("ordin/p01/summary.json"), r#"{"laws":20,"refs":4,"faults":{"B":1,"C":3}}"#).unwrap();

        let txt = report(&dir).unwrap();
        assert!(txt.contains("- 결과: ok"));
        assert!(txt.contains("- law: 법령 10, 인용 5, 진단 A 1"));
        assert!(txt.contains("- ordin (조각 2/2개, 법령 수는 문맥 포함): 법령 20, 인용 7, 진단 B 3, C 3"));

        // 병합된 ordin/summary.json 이 있어도 완료 조각 수를 오판하지 않는다.
        fs::write(
            dir.join("ordin/summary.json"),
            r#"{"laws":20,"refs":7,"faults":{"B":3,"C":3},"shards":["p00","p01"]}"#,
        ).unwrap();
        let merged_txt = report(&dir).unwrap();
        assert!(merged_txt.contains("- ordin (조각 2/2개, 법령 수는 문맥 포함): 법령 20, 인용 7, 진단 B 3, C 3"));
        assert!(!merged_txt.contains("일부만"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_and_export_include_three_digit_shards() {
        let dir = std::env::temp_dir().join(format!("klaw_cs_p100_{}", std::process::id()));
        let exp = std::env::temp_dir().join(format!("klaw_cs_p100_exp_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&exp);
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::create_dir_all(dir.join("ordin/p100")).unwrap();
        fs::write(
            dir.join("ordin/p00/summary.json"),
            r#"{"laws":10,"refs":2,"faults":{"A":1}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("ordin/p100/summary.json"),
            r#"{"laws":7,"refs":5,"faults":{"A":2,"B":1}}"#,
        )
        .unwrap();

        let txt = report(&dir).unwrap();
        assert!(txt.contains("- ordin: 법령 17, 인용 7, 진단 A 3, B 1"), "{txt}");

        export(&dir, &exp).unwrap();
        assert!(exp.join("ordin/p00/summary.json").is_file());
        assert!(exp.join("ordin/p100/summary.json").is_file());

        // build_status.json 에 ordin_shards 가 기록된 문맥 포함 샤드 출력에서도 p100 을 누락하지 않는다.
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","ordin_shards":["p00","p100"],"steps":[]}"#,
        )
        .unwrap();
        fs::write(
            dir.join("ordin/p00/summary.json"),
            r#"{"laws":20,"refs":2,"faults":{"A":1}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("ordin/p100/summary.json"),
            r#"{"laws":20,"refs":5,"faults":{"A":2,"B":1}}"#,
        )
        .unwrap();
        let txt_with_status = report(&dir).unwrap();
        assert!(
            txt_with_status.contains("- ordin (조각 2/2개, 법령 수는 문맥 포함): 법령 20, 인용 7, 진단 A 3, B 1"),
            "{txt_with_status}"
        );

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&exp);
    }

    #[test]
    fn export_rejects_missing_or_empty_build_output() {
        let root = std::env::temp_dir().join(format!("klaw_cs_export_missing_{}", std::process::id()));
        let dest = root.join("dest");
        let _ = fs::remove_dir_all(&root);
        assert!(export(&root.join("missing"), &dest).is_err());
        assert!(report(&root.join("missing")).is_err());
        assert_eq!(run(&[root.join("missing").to_string_lossy().into_owned()]), 1);
        assert!(!dest.exists());
        fs::create_dir_all(root.join("empty")).unwrap();
        assert!(export(&root.join("empty"), &dest).is_err());
        assert!(report(&root.join("empty")).is_err());
        assert!(!dest.exists());

        // admrul 요약이 report 및 --export 양쪽에 포함돼야 한다 (#665).
        let with_adm = root.join("with_admrul");
        fs::create_dir_all(with_adm.join("admrul")).unwrap();
        fs::write(
            with_adm.join("admrul/summary.json"),
            r#"{"laws":12,"refs":34,"faults":{"M":5}}"#,
        )
        .unwrap();
        let rep = report(&with_adm).unwrap();
        assert!(rep.contains("- admrul: 법령 12, 인용 34, 진단 M 5"), "{rep}");
        export(&with_adm, &dest).unwrap();
        assert!(dest.join("admrul/summary.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "monorepo-only test; feature moved to split repo"]
    fn fetch_all_sh_forwards_targets_env_and_positional_args() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let tmp = std::env::temp_dir().join(format!("klaw_fetch_wrap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let fetch_dir = tmp.join("scripts/fetch");
        let bin_dir = tmp.join("rust/target/release");
        fs::create_dir_all(&fetch_dir).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();

        for name in ["fetch_all.sh", "fetch_all_rs.sh"] {
            let src = fs::read_to_string(repo_root.join("scripts/fetch").join(name)).unwrap();
            fs::write(fetch_dir.join(name), src.replace("\r\n", "\n")).unwrap();
        }
        let stub = bin_dir.join("klaw-fetch");
        fs::write(
            &stub,
            "#!/usr/bin/env bash\nprintf 'ARG:%s\\n' \"$@\"\nprintf 'ENV:KLAW_OC=%s LAW_OC=%s\\n' \"${KLAW_OC-<unset>}\" \"${LAW_OC-<unset>}\"\n",
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();

        let clean_fetch_env = |cmd: &mut Command| {
            for k in [
                "KLAW_FETCH_TARGETS",
                "KLAW_OC",
                "LAW_OC",
                "CARGO",
                "CARGO_TARGET_DIR",
                "CARGO_BUILD_TARGET_DIR",
                "CARGO_BUILD_TARGET",
                "RUSTFLAGS",
                "CARGO_ENCODED_RUSTFLAGS",
                "CARGO_BUILD_RUSTFLAGS",
                "RUSTC",
                "RUSTC_WRAPPER",
                "RUSTC_WORKSPACE_WRAPPER",
            ] {
                cmd.env_remove(k);
            }
            for (k, _) in std::env::vars() {
                if k.starts_with("CARGO_PROFILE_RELEASE_")
                    || (k.starts_with("CARGO_TARGET_")
                        && (k.ends_with("_RUSTFLAGS") || k.ends_with("_LINKER")))
                {
                    cmd.env_remove(k);
                }
            }
            cmd.env("CARGO_HOME", tmp.join("cargo-home-empty"));
        };

        let mut cmd_targets = Command::new("bash");
        clean_fetch_env(&mut cmd_targets);
        let out = cmd_targets
            .arg(fetch_dir.join("fetch_all.sh"))
            .args(["snap/2026-12-15", "3.5", "2"])
            .env("KLAW_OC", "test_secret_key")
            .env("KLAW_FETCH_TARGETS", "law  admrul, ordin ")
            .output()
            .unwrap();
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("ARG:--snapshot\nARG:snap/2026-12-15\n"), "{stdout}");
        assert!(stdout.contains("ARG:--rps\nARG:3.5\nARG:--workers\nARG:2\n"), "{stdout}");
        assert!(stdout.contains("ARG:--targets\nARG:law,admrul,ordin\n"), "{stdout}");
        assert!(stdout.contains("ARG:--include-nts\n"), "default should enable --include-nts: {stdout}");
        assert!(!stdout.contains("ARG:test_secret_key"), "OC leaked in argv: {stdout}");

        let mut cmd_default = Command::new("bash");
        clean_fetch_env(&mut cmd_default);
        let out_default = cmd_default
            .arg(fetch_dir.join("fetch_all.sh"))
            .args(["--oc", "test_secret_key", "snap/2026-12-15"])
            .output()
            .unwrap();
        assert!(out_default.status.success());
        let stdout_def = String::from_utf8_lossy(&out_default.stdout);
        assert!(stdout_def.contains("ARG:--tier\nARG:all\n"), "{stdout_def}");
        assert!(stdout_def.contains("ARG:--include-nts\n"), "{stdout_def}");
        assert!(!stdout_def.contains("ARG:test_secret_key"), "OC leaked in argv: {stdout_def}");

        let mut cmd_no_nts = Command::new("bash");
        clean_fetch_env(&mut cmd_no_nts);
        let out_no_nts = cmd_no_nts
            .arg(fetch_dir.join("fetch_all.sh"))
            .args(["--oc", "test_secret_key", "--no-nts", "snap/2026-12-15"])
            .output()
            .unwrap();
        assert!(out_no_nts.status.success());
        let stdout_no_nts = String::from_utf8_lossy(&out_no_nts.stdout);
        assert!(!stdout_no_nts.contains("ARG:--include-nts\n"), "{stdout_no_nts}");

        // #773: 잘못된 인자는 수집 시작 전에 사용법 오류(2)로 거부하고 스텁을 실행하지 않는다.
        let run = |script: &Path, args: &[&str], envs: &[(&str, Option<&str>)]| {
            let mut cmd = Command::new("bash");
            clean_fetch_env(&mut cmd);
            cmd.arg(script).args(args);
            for (key, value) in envs {
                match value {
                    Some(v) => {
                        cmd.env(key, v);
                    }
                    None => {
                        cmd.env_remove(key);
                    }
                }
            }
            let out = cmd.output().unwrap();
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        };
        let fetch_all = fetch_dir.join("fetch_all.sh");
        let bad_cases: &[&[&str]] = &[
            &["--oc", "k", "--bogus", "snap"],
            &["--oc", "k", "snap", "4", "4", "EXTRA"],
            &["--oc", "k", "snap", "--tier", "core", "8"],
            &["--oc", "--tier", "core", "snap"],
            &["--oc-file=", "snap"],
            &["--oc", "k", "--reuse-from=", "snap"],
            &["--oc", "k", "--targets=", "snap"],
            &["--oc", "k", "--tier=", "snap"],
            &["--oc", "k", "--base-url=", "snap"],
            &["--oc", "k", ""],
            &["--oc", "k", "snap", "", ""],
            &["--oc", "k1", "--oc", "k2", "snap"],
            &["--oc", "k", "--tier", "core", "--tier", "bulk", "snap"],
            &["--oc", "k", "--no-nts", "--nts-rps", "9", "snap"],
            &["--oc", "k", "--include-nts", "--no-nts", "snap"],
            &["--oc", "-h", "snap"],
            &["--oc", "k", "snap", "--help"],
            &["--oc", "k", "--tier", "core", "--targets", "law", "snap"],
            &["--oc", "k", "--targets", "law,,admrul", "snap"],
        ];
        for args in bad_cases {
            let (code, stdout, stderr) = run(&fetch_all, args, &[]);
            assert_eq!(code, Some(2), "args={args:?} stdout={stdout} stderr={stderr}");
            assert!(!stdout.contains("ARG:"), "args={args:?} stdout={stdout}");
        }
        // 공백뿐인 환경변수 대상 목록은 전체 수집으로 넓히지 않는다.
        let (code, stdout, _) = run(
            &fetch_all,
            &["--oc", "k", "snap"],
            &[("KLAW_FETCH_TARGETS", Some("   "))],
        );
        assert_eq!(code, Some(2), "{stdout}");
        assert!(!stdout.contains("ARG:"), "{stdout}");
        // 값 자리의 --targets 문자열이 환경변수 대상을 억제하지 않는다(값 자리 플래그는 거부).
        let (code, stdout, _) = run(
            &fetch_all,
            &["--oc", "--targets", "snap"],
            &[("KLAW_FETCH_TARGETS", Some("law"))],
        );
        assert_eq!(code, Some(2), "{stdout}");

        // 시작 로그는 실제 전달 범위(targets)와 일치한다.
        let (code, stdout, stderr) = run(
            &fetch_all,
            &["--oc", "k", "--targets", "law", "snap"],
            &[],
        );
        assert_eq!(code, Some(0), "{stdout} {stderr}");
        assert!(stdout.contains("targets=law"), "{stdout}");
        assert!(!stdout.contains("tier="), "{stdout}");

        // 개행이 든 targets 값으로 가짜 시작 로그 줄을 만들 수 없다(%q 이스케이프).
        let (code, stdout, stderr) = run(
            &fetch_all,
            &["--oc", "k", "--targets", "law\n=== 가짜 시작 ===", "snap"],
            &[],
        );
        assert_eq!(code, Some(0), "{stdout} {stderr}");
        let start_lines: Vec<&str> = stdout
            .lines()
            .filter(|line| line.contains("klaw-fetch 시작"))
            .collect();
        assert_eq!(start_lines.len(), 1, "{stdout}");
        assert!(start_lines[0].contains("\\n"), "{}", start_lines[0]);
        // 스텁이 인자를 그대로 찍는 부분(ARG: 뒤)은 빼고 시작 로그만 본다.
        let log_part = stdout.split("ARG:").next().unwrap_or("");
        assert!(
            !log_part.lines().any(|line| line.starts_with("=== 가짜")),
            "{stdout}"
        );

        // 인증키 출처는 하나로 확정한다: --oc-file이면 환경변수 키가 자식에 보이지 않는다.
        let key_file = tmp.join("key.txt");
        fs::write(&key_file, "file_key\n").unwrap();
        let key_arg = key_file.to_string_lossy().into_owned();
        let (code, stdout, stderr) = run(
            &fetch_all,
            &["--oc-file", &key_arg, "snap"],
            &[("KLAW_OC", Some("env_key")), ("LAW_OC", Some("law_key"))],
        );
        assert_eq!(code, Some(0), "{stdout} {stderr}");
        assert!(stdout.contains("ENV:KLAW_OC=<unset> LAW_OC=<unset>"), "{stdout}");
        let (code, stdout, _) = run(
            &fetch_all,
            &["--oc", "k", "--oc-file", &key_arg, "snap"],
            &[],
        );
        assert_eq!(code, Some(2), "{stdout}");
        // 환경변수가 둘이면 KLAW_OC 하나로 확정한다.
        let (code, stdout, stderr) = run(
            &fetch_all,
            &["snap"],
            &[("KLAW_OC", Some("env_key")), ("LAW_OC", Some("law_key"))],
        );
        assert_eq!(code, Some(0), "{stdout} {stderr}");
        assert!(stdout.contains("ENV:KLAW_OC=env_key LAW_OC=<unset>"), "{stdout}");

        // CARGO_TARGET_DIR 산출물을 실행한다.
        let custom_bin = tmp.join("custom/release/klaw-fetch");
        fs::create_dir_all(custom_bin.parent().unwrap()).unwrap();
        fs::write(&custom_bin, "#!/usr/bin/env bash\necho CUSTOM-TARGET-STUB\n").unwrap();
        fs::set_permissions(&custom_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let custom_dir = tmp.join("custom").to_string_lossy().into_owned();
        let (code, stdout, stderr) = run(
            &fetch_all,
            &["--oc", "k", "snap"],
            &[("CARGO_TARGET_DIR", Some(&custom_dir))],
        );
        assert_eq!(code, Some(0), "{stdout} {stderr}");
        assert!(stdout.contains("CUSTOM-TARGET-STUB"), "{stdout}");

        // 심볼릭 링크로 실행해도 실제 스크립트 위치의 바이너리를 찾는다.
        let link_dir = tmp.join("elsewhere");
        fs::create_dir_all(&link_dir).unwrap();
        let link = link_dir.join("fetch_link.sh");
        std::os::unix::fs::symlink(&fetch_all, &link).unwrap();
        let (code, stdout, stderr) = run(&link, &["--oc", "k", "snap"], &[]);
        assert_eq!(code, Some(0), "{stdout} {stderr}");
        assert!(stdout.contains("ARG:--snapshot\nARG:snap\n"), "{stdout}");

        // 바이너리 자리가 디렉터리면 시작 로그 전에 실패한다.
        let stub_bak = bin_dir.join("klaw-fetch.bak");
        fs::rename(&stub, &stub_bak).unwrap();
        fs::create_dir(&stub).unwrap();
        let (code, stdout, _) = run(&fetch_all, &["--oc", "k", "snap"], &[]);
        assert_ne!(code, Some(0), "{stdout}");
        assert!(!stdout.contains("klaw-fetch 시작"), "{stdout}");
        fs::remove_dir(&stub).unwrap();
        fs::rename(&stub_bak, &stub).unwrap();

        // find 가 실패하면(읽기 오류 등) 낡은 바이너리를 침묵 실행하지 않고 오류로 끝난다.
        let early_src = tmp.join("rust/klaw-fetch/src");
        fs::create_dir_all(&early_src).unwrap();
        fs::write(early_src.join("main.rs"), "// old\n").unwrap();
        let failbin = tmp.join("failbin");
        fs::create_dir_all(&failbin).unwrap();
        let fake_find = failbin.join("find");
        fs::write(
            &fake_find,
            "#!/usr/bin/env bash\necho 'find: permission denied' >&2\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&fake_find, fs::Permissions::from_mode(0o755)).unwrap();
        let fail_path = format!(
            "{}:{}",
            failbin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let (code, stdout, stderr) = run(
            &fetch_all,
            &["--oc", "k", "snap"],
            &[("PATH", Some(&fail_path))],
        );
        assert_ne!(code, Some(0), "{stdout} {stderr}");
        assert!(!stdout.contains("ARG:"), "{stdout}");
        assert!(stderr.contains("신선도를 확인할 수 없습니다"), "{stderr}");

        // .cargo 설정의 build.target-dir 만 있고 CARGO_TARGET_DIR 가 없으면 거부한다.
        let cargo_cfg_dir = tmp.join(".cargo");
        fs::create_dir_all(&cargo_cfg_dir).unwrap();
        fs::write(
            cargo_cfg_dir.join("config.toml"),
            "[build]\ntarget-dir = \"elsewhere\"\n",
        )
        .unwrap();
        let (code, stdout, stderr) = run(&fetch_all, &["--oc", "k", "snap"], &[]);
        assert_ne!(code, Some(0), "{stdout} {stderr}");
        assert!(!stdout.contains("ARG:"), "{stdout}");
        assert!(stderr.contains("CARGO_TARGET_DIR"), "{stderr}");
        fs::remove_dir_all(&cargo_cfg_dir).unwrap();

        // 상위 디렉터리의 .cargo/config(확장자 없음)에만 target-dir 가 있어도 거부한다.
        let parent_cfg = tmp.join("parent/.cargo");
        fs::create_dir_all(&parent_cfg).unwrap();
        fs::create_dir_all(tmp.join("parent/child")).unwrap();
        fs::write(parent_cfg.join("config"), "[build]\ntarget-dir = \"elsewhere\"\n").unwrap();
        let mut cmd_parent = Command::new("bash");
        clean_fetch_env(&mut cmd_parent);
        let out = cmd_parent
            .arg(&fetch_all)
            .args(["--oc", "k", "snap"])
            .current_dir(tmp.join("parent/child"))
            .output()
            .unwrap();
        assert!(!out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("CARGO_TARGET_DIR"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        // $CARGO_HOME/config 에만 target-dir 가 있어도 거부한다.
        let cargo_home = tmp.join("cargo-home");
        fs::create_dir_all(&cargo_home).unwrap();
        fs::write(
            cargo_home.join("config"),
            "build.target-dir = \"elsewhere\"\n",
        )
        .unwrap();
        let cargo_home_arg = cargo_home.to_string_lossy().into_owned();
        let (code, stdout, stderr) = run(
            &fetch_all,
            &["--oc", "k", "snap"],
            &[("CARGO_HOME", Some(&cargo_home_arg))],
        );
        assert_ne!(code, Some(0), "{stdout} {stderr}");
        assert!(!stdout.contains("ARG:"), "{stdout}");
        assert!(stderr.contains("CARGO_TARGET_DIR"), "{stderr}");

        // 설정 파일을 읽을 수 없으면(디렉터리) 침묵 통과하지 않고 명시 오류로 끝난다.
        fs::create_dir_all(&cargo_cfg_dir).unwrap();
        fs::create_dir(cargo_cfg_dir.join("config.toml")).unwrap();
        let (code, stdout, stderr) = run(&fetch_all, &["--oc", "k", "snap"], &[]);
        assert_ne!(code, Some(0), "{stdout} {stderr}");
        assert!(!stdout.contains("ARG:"), "{stdout}");
        assert!(stderr.contains("읽을 수 없습니다"), "{stderr}");
        fs::remove_dir_all(&cargo_cfg_dir).unwrap();

        // 소스가 바이너리보다 새로우면 낡은 바이너리를 실행하지 않고 다시 빌드한다.
        let touch = Command::new("touch")
            .args(["-t", "202001010000"])
            .arg(&stub)
            .status()
            .unwrap();
        assert!(touch.success());
        let src_dir = tmp.join("rust/klaw-fetch/src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(tmp.join("rust/Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(src_dir.join("main.rs"), "// newer\n").unwrap();
        let fakebin = tmp.join("fakebin");
        fs::create_dir_all(&fakebin).unwrap();
        let fake_cargo = fakebin.join("cargo");
        fs::write(
            &fake_cargo,
            format!(
                "#!/usr/bin/env bash\nprintf '#!/usr/bin/env bash\\necho REBUILT-STUB\\n' > '{}'\nchmod +x '{}'\n",
                stub.display(),
                stub.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();
        let path_env = format!(
            "{}:{}",
            fakebin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let (code, stdout, stderr) = run(
            &fetch_all,
            &["--oc", "k", "snap"],
            &[("PATH", Some(&path_env))],
        );
        assert_eq!(code, Some(0), "{stdout} {stderr}");
        assert!(stdout.contains("REBUILT-STUB"), "{stdout}");

        // RUSTFLAGS 가 설정돼 있으면 파일 시각과 무관하게 빌드 단계를 거친다.
        fs::write(&stub, "#!/usr/bin/env bash\necho STALE-STUB\n").unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        let (code, stdout, stderr) = run(
            &fetch_all,
            &["--oc", "k", "snap"],
            &[
                ("PATH", Some(&path_env)),
                ("RUSTFLAGS", Some("-C opt-level=2")),
            ],
        );
        assert_eq!(code, Some(0), "{stdout} {stderr}");
        assert!(stdout.contains("REBUILT-STUB"), "{stdout}");
        assert!(!stdout.contains("STALE-STUB"), "{stdout}");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "monorepo-only test; feature moved to split repo"]
    fn fetch_wrappers_shell_suite_passes() {
        use std::process::Command;

        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let out = Command::new("bash")
            .arg(repo_root.join("tests/test_fetch_wrappers.sh"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

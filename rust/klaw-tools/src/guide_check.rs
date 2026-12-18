//! 해설 문서(docs/guide) 형식·색인·신선도 검사 (`scripts/guide_check.py` Rust 포팅, #366).
//!
//! - `klaw-tools guide-check [--root DIR] [--write] [--check-pdf] [--strict] [--affected [BASE]]`
//! - 형식: 필수 칸의 비어 있지 않은 값, 실제 날짜(`updated`), 커밋 해시 모양(`basis_commit`),
//!   중복 키·장 id·order, 코드 블록 밖 `# 제목` 하나(머리말 `title` 과 같아야 함),
//!   저장소 루트 기준으로 정규화된 상대 경로인 `sources`(중복 금지)를 거부한다. (#712)
//! - 차례: 표지 쌍이 정확히 하나이고 `start` 가 `end` 보다 앞서야 하며, 제목은 표 셀에 맞게
//!   이스케이프하고 치환은 리터럴로 한다. (#712)
//! - 신선도: 같은 커밋의 장 수정으로 소스 변경을 면제하지 않고, 병합 커밋을 빼지 않으며,
//!   `git` 조회 실패를 "판정 불가" 경고로 드러낸다. (#712)
//! - `--affected` 는 커밋·스테이징·작업 트리·추적하지 않는 파일을 모두 본다. (#712)

use regex::{NoExpand, Regex};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const LANGS: [&str; 2] = ["ko", "en"];
const REQUIRED: [&str; 9] = [
    "id",
    "order",
    "lang",
    "title",
    "summary",
    "updated",
    "basis_commit",
    "sources",
    "keywords",
];
const TOC_START: &str = "<!-- guide-toc:start -->";
const TOC_END: &str = "<!-- guide-toc:end -->";

#[derive(Debug, Clone)]
pub struct Chapter {
    pub id: String,
    pub order: u32,
    pub title: String,
    pub summary: String,
    pub updated: String,
    pub basis_commit: String,
    pub sources: Vec<String>,
    pub keywords: Vec<String>,
    pub file: String,
    pub body: String,
}

#[derive(Debug, Clone)]
enum FmVal {
    Scalar(String),
    Int(u32),
    List(Vec<String>),
}

pub fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).current_dir(root).output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

fn parse_scalar(raw: &str) -> FmVal {
    let v = raw.trim();
    if v.len() >= 2 {
        let b = v.as_bytes();
        if (b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'') {
            return FmVal::Scalar(v[1..v.len() - 1].to_string());
        }
    }
    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(n) = v.parse::<u32>() {
            return FmVal::Int(n);
        }
    }
    FmVal::Scalar(v.to_string())
}

#[cfg(test)]
fn scalar_str(val: &FmVal) -> Option<String> {
    match val {
        FmVal::Scalar(s) => Some(s.clone()),
        FmVal::Int(n) => Some(n.to_string()),
        FmVal::List(_) => None,
    }
}
/// 자식의 표준 입력에 `payload`를 전부 쓰면서 동시에 표준 출력을 읽는다.
/// 한쪽을 다 쓴 뒤 다른 쪽을 읽으면 파이프 버퍼(64KiB)를 넘는 순간 서로를 기다려 막힌다 (#911).
fn feed_stdin_while_waiting(
    mut child: std::process::Child,
    payload: Vec<u8>,
) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    let writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        })
    });
    let waited = child.wait_with_output();
    if let Some(w) = writer {
        let _ = w.join();
    }
    waited
}

fn parse_front_matter(text: &str) -> Result<Option<(HashMap<String, FmVal>, String)>, String> {
    if !text.starts_with("---") {
        return Ok(None);
    }
    let lines: Vec<&str> = text.lines().collect();
    let Some(end) = (1..lines.len()).find(|&i| lines[i].trim() == "---") else {
        return Ok(None);
    };
    let item_re = Regex::new(r"^\s+-\s+(.*)$").unwrap();
    let kv_re = Regex::new(r"^([A-Za-z_][A-Za-z0-9_]*):\s*(.*)$").unwrap();
    let mut meta: HashMap<String, FmVal> = HashMap::new();
    let mut cur_key: Option<String> = None;

    for &ln in &lines[1..end] {
        let trimmed = ln.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(c) = item_re.captures(ln) {
            let item = match parse_scalar(&c[1]) {
                FmVal::Scalar(s) => s,
                FmVal::Int(n) => n.to_string(),
                FmVal::List(_) => String::new(),
            };
            let Some(k) = cur_key.clone() else {
                return Err(format!("머리말에서 키 없이 시작하는 목록 항목: {ln:?}"));
            };
            match meta.entry(k.clone()) {
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    if let FmVal::List(v) = e.get_mut() {
                        v.push(item);
                    } else {
                        return Err(format!("머리말 칸 '{k}' 는 값이 있는 칸인데 목록 항목이 뒤따름"));
                    }
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(FmVal::List(vec![item]));
                }
            }
            continue;
        }
        let Some(c) = kv_re.captures(ln) else {
            return Err(format!("머리말을 읽을 수 없는 줄: {ln:?}"));
        };
        let key = c[1].to_string();
        let val = &c[2];
        if meta.contains_key(&key) {
            return Err(format!("머리말에 같은 칸 '{key}' 이 두 번 나옴"));
        }
        if val.is_empty() {
            meta.insert(key.clone(), FmVal::List(Vec::new()));
        } else {
            meta.insert(key.clone(), parse_scalar(val));
        }
        cur_key = Some(key);
    }
    let body = lines[end + 1..].join("\n").trim_start_matches('\n').to_string();
    Ok(Some((meta, body)))
}

fn valid_date(s: &str) -> bool {
    Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap().is_match(s)
        && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn valid_basis_commit(s: &str) -> bool {
    (7..=40).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 코드 펜스(``` / ~~~) 밖의 줄만 돌려준다. 펜스 안의 `# 주석` 은 제목이 아니다.
fn outside_fence_lines(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for ln in body.lines() {
        let t = ln.trim_start();
        let marker = if t.starts_with("```") {
            Some('`')
        } else if t.starts_with("~~~") {
            Some('~')
        } else {
            None
        };
        match fence {
            None => match marker {
                Some(c) => {
                    let n = t.chars().take_while(|&ch| ch == c).count();
                    if n >= 3 {
                        fence = Some((c, n));
                    } else {
                        out.push(ln);
                    }
                }
                None => out.push(ln),
            },
            Some((c, want)) => {
                if let Some(m) = marker {
                    let run = t.chars().take_while(|&ch| ch == c).count();
                    if m == c && run >= want && t[run..].trim().is_empty() {
                        fence = None;
                    }
                }
            }
        }
    }
    out
}

/// (본문 첫 내용 줄이 `# 제목` 인가, 코드 펜스 밖 `# 제목` 목록)
fn body_h1s(body: &str) -> (bool, Vec<String>) {
    let mut first_seen = false;
    let mut starts = false;
    let mut h1s = Vec::new();
    for ln in outside_fence_lines(body) {
        if ln.trim().is_empty() {
            continue;
        }
        if !first_seen {
            first_seen = true;
            starts = ln.starts_with("# ");
        }
        if let Some(t) = ln.strip_prefix("# ") {
            h1s.push(t.trim_end().to_string());
        }
    }
    (starts, h1s)
}

/// 필수 스칼라 칸을 읽는다. 없으면 None(필수 칸 없음은 따로 보고), 목록이나 빈 값이면 오류를 남긴다.
fn required_scalar(
    rel: &str,
    meta: &HashMap<String, FmVal>,
    key: &str,
    errors: &mut Vec<String>,
) -> Option<String> {
    match meta.get(key) {
        Some(FmVal::Scalar(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(FmVal::Int(n)) => Some(n.to_string()),
        Some(FmVal::Scalar(_)) | Some(FmVal::List(_)) => {
            errors.push(format!("{rel}: '{key}' 는 비어 있지 않은 값이어야 함"));
            None
        }
        None => None,
    }
}

pub fn load_chapters(root: &Path) -> (BTreeMap<String, Vec<Chapter>>, Vec<String>) {
    let guide = root.join("docs/guide");
    let file_re = Regex::new(r"^(\d{2})-([a-z0-9-]+)\.md$").unwrap();

    let mut chapters: BTreeMap<String, Vec<Chapter>> = BTreeMap::new();
    let mut errors = Vec::new();

    for lang in LANGS {
        let d = guide.join(lang);
        let mut list = Vec::new();
        if !d.is_dir() {
            errors.push(format!("{lang}/ 디렉터리가 없음"));
            chapters.insert(lang.into(), list);
            continue;
        }
        let mut names: Vec<String> = Vec::new();
        match fs::read_dir(&d) {
            Ok(rd) => {
                for ent in rd {
                    match ent {
                        Ok(e) => match e.file_name().into_string() {
                            Ok(n) => {
                                if n.ends_with(".md") {
                                    names.push(n);
                                }
                            }
                            Err(bad) => {
                                errors.push(format!("{lang}/: UTF-8 이 아닌 파일 이름: {bad:?}"))
                            }
                        },
                        Err(e) => errors.push(format!("{lang}/: 디렉터리 항목 읽기 실패: {e}")),
                    }
                }
            }
            Err(e) => errors.push(format!("{lang}/: 디렉터리 읽기 실패: {e}")),
        }
        names.sort();

        for fnm in names {
            let rel = format!("docs/guide/{lang}/{fnm}");
            let Some(caps) = file_re.captures(&fnm) else {
                errors.push(format!("{rel}: 파일 이름은 'NN-이름.md' 꼴이어야 함"));
                continue;
            };
            let text = match fs::read_to_string(d.join(&fnm)) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(format!("{rel}: 읽기 실패: {e}"));
                    continue;
                }
            };
            let (meta, body) = match parse_front_matter(&text) {
                Ok(Some(v)) => v,
                Ok(None) => {
                    errors.push(format!("{rel}: 머리말(--- … ---)이 없음"));
                    continue;
                }
                Err(e) => {
                    errors.push(format!("{rel}: {e}"));
                    continue;
                }
            };
            let missing: Vec<&str> = REQUIRED
                .iter()
                .copied()
                .filter(|k| !meta.contains_key(*k))
                .collect();
            if !missing.is_empty() {
                errors.push(format!("{rel}: 머리말 필수 칸 없음 {missing:?}"));
                continue;
            }
            let unknown: Vec<&str> = meta
                .keys()
                .map(String::as_str)
                .filter(|k| !REQUIRED.contains(k))
                .collect();
            if !unknown.is_empty() {
                errors.push(format!("{rel}: 머리말에 알 수 없는 칸 {unknown:?}"));
            }
            let mut sources = Vec::new();
            let mut keywords = Vec::new();
            for (k, dst) in [("sources", &mut sources), ("keywords", &mut keywords)] {
                match meta.get(k) {
                    Some(FmVal::List(v)) if !v.is_empty() => *dst = v.clone(),
                    _ => errors.push(format!("{rel}: '{k}' 는 비어 있지 않은 목록이어야 함")),
                }
            }
            let id = required_scalar(&rel, &meta, "id", &mut errors).unwrap_or_default();
            let order = match required_scalar(&rel, &meta, "order", &mut errors) {
                Some(s) => match s.parse::<u32>() {
                    Ok(n) => n,
                    Err(_) => {
                        errors.push(format!("{rel}: order 는 0 이상의 정수여야 함 (받은 값: {s:?})"));
                        u32::MAX
                    }
                },
                None => u32::MAX,
            };
            let fm_lang = required_scalar(&rel, &meta, "lang", &mut errors).unwrap_or_default();
            let title = required_scalar(&rel, &meta, "title", &mut errors).unwrap_or_default();
            let summary = required_scalar(&rel, &meta, "summary", &mut errors).unwrap_or_default();
            let updated = required_scalar(&rel, &meta, "updated", &mut errors).unwrap_or_default();
            let basis_commit =
                required_scalar(&rel, &meta, "basis_commit", &mut errors).unwrap_or_default();

            if !fm_lang.is_empty() && fm_lang != lang {
                errors.push(format!("{rel}: lang 이 '{lang}' 가 아님"));
            }
            if !updated.is_empty() && !valid_date(&updated) {
                errors.push(format!(
                    "{rel}: updated 는 실제 날짜(YYYY-MM-DD)여야 함 (받은 값: {updated:?})"
                ));
            }
            if !basis_commit.is_empty() && !valid_basis_commit(&basis_commit) {
                errors.push(format!(
                    "{rel}: basis_commit 은 커밋 해시(7~40자리 16진수)여야 함 (받은 값: {basis_commit:?})"
                ));
            }
            let file_order: u32 = caps[1].parse().unwrap_or(u32::MAX);
            if order != u32::MAX && order != file_order {
                errors.push(format!(
                    "{rel}: order({order})가 파일 번호({})와 다름",
                    &caps[1]
                ));
            }
            if !id.is_empty() && id != caps[2] {
                errors.push(format!("{rel}: id({id})가 파일 이름({})와 다름", &caps[2]));
            }
            let (starts_h1, h1s) = body_h1s(&body);
            if !starts_h1 {
                errors.push(format!("{rel}: 본문은 코드 블록 밖 '# 제목' 으로 시작해야 함"));
            } else if h1s.len() != 1 {
                errors.push(format!(
                    "{rel}: 코드 블록 밖 '# 제목' 이 {}개 (하나여야 함)",
                    h1s.len()
                ));
            } else if !title.is_empty() && h1s[0] != title {
                errors.push(format!(
                    "{rel}: 본문 제목 {:?} 가 머리말 title {:?} 과 다름",
                    h1s[0], title
                ));
            }
            list.push(Chapter {
                id,
                order,
                title,
                summary,
                updated,
                basis_commit,
                sources,
                keywords,
                file: rel,
                body,
            });
        }
        // 같은 언어 안에서 id 와 order 는 유일해야 한다.
        let mut seen_id: HashMap<String, String> = HashMap::new();
        let mut seen_order: HashMap<u32, String> = HashMap::new();
        for c in &list {
            if let Some(prev) = seen_id.insert(c.id.clone(), c.file.clone()) {
                errors.push(format!("{}: 장 id '{}' 가 {} 와 중복됨", c.file, c.id, prev));
            }
            if let Some(prev) = seen_order.insert(c.order, c.file.clone()) {
                errors.push(format!(
                    "{}: 장 order {} 가 {} 와 중복됨",
                    c.file, c.order, prev
                ));
            }
        }
        if list.is_empty() {
            errors.push(format!("{lang}/ 에 장이 없음"));
        }
        chapters.insert(lang.into(), list);
    }
    (chapters, errors)
}

fn check_pairs(chapters: &BTreeMap<String, Vec<Chapter>>) -> Vec<String> {
    let mut by: BTreeMap<&str, HashMap<&str, &Chapter>> = BTreeMap::new();
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for lang in LANGS {
        let mut m = HashMap::new();
        if let Some(list) = chapters.get(lang) {
            for c in list {
                m.insert(c.id.as_str(), c);
                ids.insert(c.id.as_str());
            }
        }
        by.insert(lang, m);
    }
    let mut errors = Vec::new();
    for id in ids {
        let have: Vec<&str> = LANGS
            .iter()
            .copied()
            .filter(|l| by[l].contains_key(id))
            .collect();
        if have.len() != LANGS.len() {
            errors.push(format!(
                "장 '{id}': {} 에만 있음 (ko·en 짝이 필요)",
                have.join(", ")
            ));
            continue;
        }
        let ko = by["ko"][id];
        let en = by["en"][id];
        if ko.order != en.order {
            errors.push(format!("장 '{id}': ko·en order 가 다름"));
        }
        let mut ks = ko.sources.clone();
        let mut es = en.sources.clone();
        ks.sort();
        es.sort();
        if ks != es {
            errors.push(format!("장 '{id}': ko·en sources 가 다름"));
        }
    }
    errors
}

/// 저장소 루트 기준의 정규화된 상대 경로인지 확인한다.
/// 빈 문자열·`.`·`./x`·`x//y`·`../x`·절대 경로·후미 `/` 는 거부한다. (#712)
fn normalize_repo_path(s: &str) -> Option<String> {
    if s.is_empty() || s.starts_with('/') || s.contains('\\') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for c in Path::new(s).components() {
        match c {
            std::path::Component::Normal(x) => match x.to_str() {
                Some(v) => parts.push(v),
                None => return None,
            },
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    if joined != s {
        return None;
    }
    Some(joined)
}

/// `sources` 항목 하나가 바뀐 파일 목록을 가리키는지 본다(디렉터리는 하위 파일까지).
fn source_matches(src: &str, touched: &BTreeSet<String>) -> bool {
    touched.iter().any(|f| source_matches_file(src, f))
}

fn source_matches_file(src: &str, file: &str) -> bool {
    let s = src.trim_end_matches('/');
    if s.is_empty() {
        return false;
    }
    file == s || file.starts_with(&format!("{s}/"))
}

fn check_sources(root: &Path, chapters: &BTreeMap<String, Vec<Chapter>>) -> Vec<String> {
    let mut errors = Vec::new();
    for lang in LANGS {
        if let Some(list) = chapters.get(lang) {
            for c in list {
                let mut seen: BTreeSet<&str> = BTreeSet::new();
                for s in &c.sources {
                    if normalize_repo_path(s).is_none() {
                        errors.push(format!(
                            "{}: sources 경로는 저장소 루트 기준 정규화된 상대 경로여야 함: {s:?}",
                            c.file
                        ));
                        continue;
                    }
                    if !seen.insert(s.as_str()) {
                        errors.push(format!("{}: sources 경로가 중복됨: {s}", c.file));
                        continue;
                    }
                    if !root.join(s).exists() {
                        errors.push(format!("{}: sources 경로가 없음: {s}", c.file));
                    }
                }
            }
        }
    }
    errors
}

fn build_index(chapters: &BTreeMap<String, Vec<Chapter>>) -> Value {
    let mut by: BTreeMap<&str, HashMap<&str, &Chapter>> = BTreeMap::new();
    for lang in LANGS {
        let mut m = HashMap::new();
        if let Some(list) = chapters.get(lang) {
            for c in list {
                m.insert(c.id.as_str(), c);
            }
        }
        by.insert(lang, m);
    }
    let mut ko_sorted: Vec<&Chapter> = chapters
        .get("ko")
        .map(|v| v.iter().collect())
        .unwrap_or_default();
    ko_sorted.sort_by_key(|c| c.order);

    let mut out = Vec::new();
    let mut rev: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for c in ko_sorted {
        let Some(&ko) = by["ko"].get(c.id.as_str()) else {
            continue;
        };
        let Some(&en) = by["en"].get(c.id.as_str()) else {
            continue;
        };
        let mut srcs = c.sources.clone();
        srcs.sort();
        out.push(json!({
            "id": c.id,
            "order": c.order,
            "title": {"ko": ko.title, "en": en.title},
            "summary": {"ko": ko.summary, "en": en.summary},
            "files": {"ko": ko.file, "en": en.file},
            "updated": {"ko": ko.updated, "en": en.updated},
            "basis_commit": {"ko": ko.basis_commit, "en": en.basis_commit},
            "sources": srcs,
            "keywords": {"ko": ko.keywords, "en": en.keywords},
        }));
        for s in &c.sources {
            rev.entry(s.clone()).or_default().push(c.id.clone());
        }
    }
    let mut s2c = Map::new();
    for (k, mut v) in rev {
        v.sort();
        s2c.insert(k, json!(v));
    }

    sort_json_keys(json!({
        "schema": 1,
        "about": "docs/guide 장(章) 색인. klaw-tools guide-check --write 가 각 장의 머리말에서 만든다. 손으로 고치지 말 것.",
        "how_to_use": [
            "소스 파일을 바꿨으면 source_to_chapters 에서 그 파일을 찾아 해당 장을 다시 읽고 고친다.",
            "장을 고쳤으면 머리말의 updated·basis_commit 을 고치고 CHANGELOG.md 에 한 줄 남긴다.",
            "그다음 rust/target/release/klaw-tools guide-check --write 를 돌린다. PDF 는 CI(guide-pdf)가 산출물로 만든다.",
        ],
        "pdf_artifact": "GitHub Actions (guide-pdf)",
        "pdf_build_cmd": "rust/target/release/klaw-tools guide-build",
        "chapters": out,
        "source_to_chapters": Value::Object(s2c),
    }))
}

fn sort_json_keys(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut entries: Vec<(String, Value)> =
                m.into_iter().map(|(k, val)| (k, sort_json_keys(val))).collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut out = Map::new();
            for (k, val) in entries {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(sort_json_keys).collect()),
        other => other,
    }
}

/// 차례 표 셀에 들어가는 제목을 이스케이프한다. `|` 는 열을 나누고 `[`·`]` 는 링크를 깨뜨린다. (#712)
fn escape_cell(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn build_toc(index: &Value) -> String {
    let mut rows = vec![
        "| # | 장 (한국어) | Chapter (English) | 갱신 / Updated |".to_string(),
        "|---|---|---|---|".to_string(),
    ];
    if let Some(chs) = index["chapters"].as_array() {
        for c in chs {
            let order = c["order"].as_u64().unwrap_or(0);
            let ko = c["files"]["ko"].as_str().unwrap_or("");
            let en = c["files"]["en"].as_str().unwrap_or("");
            let ko_rel = ko.strip_prefix("docs/guide/").unwrap_or(ko);
            let en_rel = en.strip_prefix("docs/guide/").unwrap_or(en);
            let title_ko = escape_cell(c["title"]["ko"].as_str().unwrap_or(""));
            let title_en = escape_cell(c["title"]["en"].as_str().unwrap_or(""));
            let upd = c["updated"]["ko"].as_str().unwrap_or("");
            rows.push(format!(
                "| {order:02} | [{title_ko}]({ko_rel}) | [{title_en}]({en_rel}) | {upd} |"
            ));
        }
    }
    rows.join("\n")
}

fn replace_toc(readme_text: &str, toc: &str) -> String {
    let pat = format!(
        "(?s){}.*?{}",
        regex::escape(TOC_START),
        regex::escape(TOC_END)
    );
    let re = Regex::new(&pat).unwrap();
    let replacement = format!("{TOC_START}\n{toc}\n{TOC_END}");
    // 제목의 `$1`·`$$`·`$0` 이 치환 문자열로 해석되지 않도로 리터럴로 넣는다. (#712)
    re.replace(readme_text, NoExpand(replacement.as_str()))
        .into_owned()
}

fn hash_entry(h: &mut Sha256, name: &str, content: &[u8]) {
    // 이름과 내용을 길이와 함께 넣어 경계를 옮겨도 같은 해시가 나오지 않게 한다. (#712)
    h.update(b"N");
    h.update((name.len() as u64).to_be_bytes());
    h.update(name.as_bytes());
    h.update(b"C");
    h.update((content.len() as u64).to_be_bytes());
    h.update(content);
}

fn guide_files(dir: &Path, what: &str) -> Result<Vec<String>, String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("{what} 읽기 실패: {e}"))?;
    let mut names = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| format!("{what} 읽기 실패: {e}"))?;
        let name = ent
            .file_name()
            .into_string()
            .map_err(|bad| format!("{what}: UTF-8 이 아닌 파일 이름: {bad:?}"))?;
        if name.ends_with(".md") {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// PDF 원문 해시. 장 파일·`CHANGELOG.md`·조판 입력(`tools/`)을 모두 넣는다. (#712)
pub fn source_hash(root: &Path, lang: &str) -> Result<String, String> {
    let guide = root.join("docs/guide");
    let lang_dir = guide.join(lang);
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    for name in guide_files(&lang_dir, &format!("docs/guide/{lang}/"))? {
        entries.push((
            format!("docs/guide/{lang}/{name}"),
            lang_dir.join(&name),
        ));
    }
    entries.push(("docs/guide/CHANGELOG.md".into(), guide.join("CHANGELOG.md")));
    let tools = guide.join("tools");
    if !tools.is_dir() {
        return Err("docs/guide/tools/ 디렉터리가 없음 (PDF 조판 입력)".into());
    }
    let mut tool_names: Vec<String> = Vec::new();
    match fs::read_dir(&tools) {
        Ok(rd) => {
            for ent in rd {
                let ent = ent.map_err(|e| format!("docs/guide/tools/ 읽기 실패: {e}"))?;
                let name = ent
                    .file_name()
                    .into_string()
                    .map_err(|bad| format!("docs/guide/tools/: UTF-8 이 아닌 파일 이름: {bad:?}"))?;
                tool_names.push(name);
            }
        }
        Err(e) => return Err(format!("docs/guide/tools/ 읽기 실패: {e}")),
    }
    tool_names.sort();
    for name in tool_names {
        entries.push((format!("docs/guide/tools/{name}"), tools.join(&name)));
    }

    let mut h = Sha256::new();
    for (name, path) in entries {
        let raw = fs::read(&path).map_err(|e| format!("{name} 읽기 실패: {e}"))?;
        hash_entry(&mut h, &name, &strip_cr(&raw));
    }
    let digest = h.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in digest.as_slice() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    Ok(out)
}

fn strip_cr(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

#[derive(Clone, Debug)]
enum StaleReason {
    MissingCommit,
    NotAncestor,
    Commits(Vec<String>),
    Unknown(String),
}

fn staleness(root: &Path, chapters: &BTreeMap<String, Vec<Chapter>>) -> Vec<(String, String, StaleReason)> {
    // 1) 유일한 basis_commit별로 존재/조상 여부 및 커밋 목록(최신순)을 한 번씩만 조회한다.
    let mut basis_status: HashMap<String, Result<Vec<String>, StaleReason>> = HashMap::new();
    let mut all_commits_order: Vec<String> = Vec::new();
    let mut all_commits_set: BTreeSet<String> = BTreeSet::new();

    for lang in LANGS {
        let Some(list) = chapters.get(lang) else {
            continue;
        };
        for c in list {
            let basis = &c.basis_commit;
            if basis_status.contains_key(basis) {
                continue;
            }
            let obj = format!("{basis}^{{commit}}");
            if git(root, &["cat-file", "-e", &obj]).is_none() {
                basis_status.insert(basis.clone(), Err(StaleReason::MissingCommit));
                continue;
            }
            if git(root, &["merge-base", "--is-ancestor", basis, "HEAD"]).is_none() {
                basis_status.insert(basis.clone(), Err(StaleReason::NotAncestor));
                continue;
            }
            // 병합 커밋에서만 생긴 변경도 목록에 넣는다(`--no-merges` 를 쓰지 않는다). (#712)
            let range = format!("{basis}..HEAD");
            match git(root, &["rev-list", &range]) {
                Some(rev_out) => {
                    let hashes: Vec<String> = rev_out
                        .lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect();
                    for h in &hashes {
                        if all_commits_set.insert(h.clone()) {
                            all_commits_order.push(h.clone());
                        }
                    }
                    basis_status.insert(basis.clone(), Ok(hashes));
                }
                None => {
                    basis_status.insert(
                        basis.clone(),
                        Err(StaleReason::Unknown(
                            "커밋 목록(git rev-list) 조회에 실패해 신선도를 판정하지 못함".into(),
                        )),
                    );
                }
            }
        }
    }

    // 2) 합집합 커밋 전체의 제목과 변경 파일 목록을 단 1회 git diff-tree --stdin 으로 읽는다.
    let mut commit_info: HashMap<String, (String, BTreeSet<String>)> = HashMap::new();
    let mut info_error: Option<String> = None;
    if !all_commits_order.is_empty() {
        use std::process::Stdio;
        // `-z` 로 파일 이름의 따옴표·공백 문제를 없애고, `-m` 으로 병합 커밋 변경도 받는다. (#712)
        let spawned = Command::new("git")
            .args([
                "-c",
                "diff.renames=false",
                "-c",
                "core.quotePath=false",
                "diff-tree",
                "--stdin",
                "--root",
                "--name-only",
                "-r",
                "--no-renames",
                "-m",
                "--format=%x01%H%x09%h %s",
                "-z",
            ])
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => {
                let payload = format!("{}\n", all_commits_order.join("\n"));
                match feed_stdin_while_waiting(child, payload.into_bytes()) {
                    Ok(out) if out.status.success() => {
                        let mut cur_hash: Option<String> = None;
                        let mut after_header = false;
                        for field in out.stdout.split(|&b| b == 0) {
                            if field.is_empty() {
                                continue;
                            }
                            let text = String::from_utf8_lossy(field);
                            let text: &str = if after_header {
                                text.strip_prefix('\n').unwrap_or(text.as_ref())
                            } else {
                                text.as_ref()
                            };
                            after_header = false;
                            if let Some(rest) = text.strip_prefix('\u{1}') {
                                let (h, label) = rest.split_once('\t').unwrap_or((rest, ""));
                                let e = commit_info
                                    .entry(h.to_string())
                                    .or_insert_with(|| (label.to_string(), BTreeSet::new()));
                                if e.0.is_empty() {
                                    e.0 = label.to_string();
                                }
                                cur_hash = Some(h.to_string());
                                after_header = true;
                            } else if let Some(ref h) = cur_hash {
                                if let Some((_, files)) = commit_info.get_mut(h) {
                                    files.insert(text.to_string());
                                }
                            }
                        }
                    }
                    Ok(out) => {
                        info_error = Some(format!(
                            "git diff-tree 가 종료 상태 {:?} 로 끝나 변경 파일 목록을 읽지 못함",
                            out.status.code()
                        ))
                    }
                    Err(e) => info_error = Some(format!("git diff-tree 실행 실패: {e}")),
                }
            }
            Err(e) => info_error = Some(format!("git diff-tree 실행 실패: {e}")),
        }
    }

    // 3) 메모리에서 각 장의 sources 와 대조한다.
    let mut out = Vec::new();
    for lang in LANGS {
        let Some(list) = chapters.get(lang) else {
            continue;
        };
        for c in list {
            let basis = &c.basis_commit;
            match basis_status.get(basis) {
                Some(Err(r)) => {
                    out.push((c.file.clone(), basis.clone(), r.clone()));
                }
                Some(Ok(hashes)) => {
                    if hashes.is_empty() {
                        continue;
                    }
                    if let Some(e) = &info_error {
                        out.push((
                            c.file.clone(),
                            basis.clone(),
                            StaleReason::Unknown(format!("{e} — 신선도를 판정하지 못함")),
                        ));
                        continue;
                    }
                    let mut commits = Vec::new();
                    let mut missing: Option<String> = None;
                    for h in hashes {
                        let Some((label, touched)) = commit_info.get(h) else {
                            missing = Some(h.clone());
                            continue;
                        };
                        // 같은 커밋이 장 파일도 고쳤다는 이유로 소스 변경을 면제하지 않는다. (#712)
                        if c.sources.iter().any(|s| source_matches(s, touched)) {
                            commits.push(label.clone());
                        }
                    }
                    if !commits.is_empty() {
                        out.push((c.file.clone(), basis.clone(), StaleReason::Commits(commits)));
                    } else if let Some(h) = missing {
                        out.push((
                            c.file.clone(),
                            basis.clone(),
                            StaleReason::Unknown(format!(
                                "커밋 {h} 의 변경 파일을 조회하지 못해 신선도를 판정하지 못함"
                            )),
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// `git` 을 NUL 구분 출력으로 실행한다(`-z`). 따옴표·공백이 든 파일 이름을 그대로 받는다.
fn git_z(root: &Path, args: &[&str]) -> Option<Vec<String>> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        out.stdout
            .split(|&b| b == 0)
            .filter(|f| !f.is_empty())
            .map(|f| String::from_utf8_lossy(f).into_owned())
            .collect(),
    )
}

/// `--affected` 가 보는 변경 파일 집합: 기준 커밋 이후 커밋된 것 + 스테이징 + 작업 트리 + 추적하지 않는 새 파일. (#712)
fn changed_files(root: &Path, base: &str) -> Option<BTreeSet<String>> {
    let range = format!("{base}...HEAD");
    let mut set: BTreeSet<String> = BTreeSet::new();
    if let Some(v) = git_z(root, &["diff", "--name-only", "-z", &range]) {
        set.extend(v);
    } else if let Some(v) = git_z(root, &["diff", "--name-only", "-z", base]) {
        set.extend(v);
    } else {
        return None;
    }
    for args in [
        ["diff", "--name-only", "-z", "--cached"].as_slice(),
        ["diff", "--name-only", "-z"].as_slice(),
        ["ls-files", "-z", "--others", "--exclude-standard"].as_slice(),
    ] {
        if let Some(v) = git_z(root, args) {
            set.extend(v);
        }
    }
    Some(set)
}

fn affected(root: &Path, chapters: &BTreeMap<String, Vec<Chapter>>, base: &str) -> i32 {
    let Some(files) = changed_files(root, base) else {
        eprintln!("기준 '{base}' 와 비교할 수 없습니다.");
        return 2;
    };
    // ko·en 어느 쪽에만 있는 장도 찾는다. 같은 id 는 한 번만 적는다.
    let mut hits: BTreeMap<String, (u32, BTreeSet<String>)> = BTreeMap::new();
    for lang in LANGS {
        let Some(list) = chapters.get(lang) else {
            continue;
        };
        for c in list {
            for s in &c.sources {
                for f in &files {
                    if !source_matches_file(s, f) {
                        continue;
                    }
                    let entry = hits
                        .entry(c.id.clone())
                        .or_insert_with(|| (c.order, BTreeSet::new()));
                    entry.0 = entry.0.min(c.order);
                    entry.1.insert(f.clone());
                }
            }
        }
    }
    if hits.is_empty() {
        println!("바뀐 소스가 설명된 장이 없습니다.");
        return 0;
    }
    println!("다시 읽고 고칠 장 (ko·en 둘 다):");
    let mut matched: Vec<(u32, String, Vec<String>)> = hits
        .into_iter()
        .map(|(id, (order, list))| (order, id, list.into_iter().collect()))
        .collect();
    matched.sort();
    for (order, id, list) in matched {
        println!("  {:02}-{}: {}", order, id, list.join(", "));
    }
    0
}

const USAGE: &str =
    "usage: klaw-tools guide-check [--root DIR] [--write] [--check-pdf] [--strict] [--affected [BASE]]";

struct Opts {
    root: PathBuf,
    write: bool,
    check_pdf: bool,
    strict: bool,
    affected: Option<String>,
}

/// 인자를 해석한다. `--root` 값이 빠졌거나 함께 쓸 수 없는 조합이면 사용법 오류로 돌려준다. (#712)
fn parse_args(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        root: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        write: false,
        check_pdf: false,
        strict: false,
        affected: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                match args.get(i) {
                    Some(v) if !v.starts_with('-') => o.root = PathBuf::from(v),
                    Some(v) => {
                        return Err(format!("--root 뒤에 디렉터리가 필요합니다 (받은 값: {v})"))
                    }
                    None => return Err("--root 뒤에 디렉터리가 필요합니다".into()),
                }
            }
            "--write" => o.write = true,
            "--check-pdf" => o.check_pdf = true,
            "--strict" => o.strict = true,
            "--affected" => {
                let mut base = "origin/develop".to_string();
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') {
                        i += 1;
                        base = next.clone();
                    }
                }
                o.affected = Some(base);
            }
            other => return Err(format!("알 수 없는 인자: {other}")),
        }
        i += 1;
    }
    if o.affected.is_some() {
        if o.write {
            return Err("--affected 와 --write 는 함께 쓸 수 없습니다".into());
        }
        if o.check_pdf {
            return Err("--affected 와 --check-pdf 는 함께 쓸 수 없습니다".into());
        }
        if o.strict {
            return Err("--affected 와 --strict 는 함께 쓸 수 없습니다".into());
        }
    }
    Ok(o)
}

/// 차례 표지는 정확히 한 쌍이고 `start` 가 `end` 보다 앞서야 한다. (#712)
fn check_toc_markers(readme: &str) -> Vec<String> {
    let mut errors = Vec::new();
    let starts = readme.matches(TOC_START).count();
    let ends = readme.matches(TOC_END).count();
    if starts != 1 || ends != 1 {
        errors.push(format!(
            "docs/guide/README.md 의 목차 표지는 정확히 한 쌍이여야 함 (guide-toc:start {starts}개, guide-toc:end {ends}개)"
        ));
        return errors;
    }
    let si = readme.find(TOC_START).unwrap_or(0);
    let ei = readme.find(TOC_END).unwrap_or(0);
    if si > ei {
        errors.push(
            "docs/guide/README.md 의 guide-toc:end 가 guide-toc:start 보다 앞에 있음".to_string(),
        );
    }
    errors
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("{USAGE}");
        return 0;
    }
    let opts = match parse_args(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    let root = opts.root;
    let (write, check_pdf, strict) = (opts.write, opts.check_pdf, opts.strict);

    let (chapters, mut errors) = load_chapters(&root);
    if let Some(base) = opts.affected {
        for e in &errors {
            println!("FAIL: {e}");
        }
        let code = affected(&root, &chapters, &base);
        return if errors.is_empty() { code } else { 1 };
    }

    errors.extend(check_pairs(&chapters));
    errors.extend(check_sources(&root, &chapters));

    let guide = root.join("docs/guide");
    let index = build_index(&chapters);
    let index_text = format!("{}\n", serde_json::to_string_pretty(&index).unwrap());
    let index_path = guide.join("index.json");
    let readme_path = guide.join("README.md");
    let readme = match fs::read_to_string(&readme_path) {
        Ok(t) => Some(t),
        Err(e) => {
            errors.push(format!("docs/guide/README.md 읽기 실패: {e}"));
            None
        }
    };
    let new_readme = match &readme {
        Some(t) => {
            let toc_errors = check_toc_markers(t);
            let toc_ok = toc_errors.is_empty();
            errors.extend(toc_errors);
            if toc_ok {
                replace_toc(t, &build_toc(&index))
            } else {
                t.clone()
            }
        }
        None => String::new(),
    };

    if write && errors.is_empty() {
        if let Err(e) = fs::write(&index_path, &index_text) {
            eprintln!("index.json 쓰기 실패: {e}");
            return 1;
        }
        if let Err(e) = fs::write(&readme_path, &new_readme) {
            eprintln!("README.md 쓰기 실패: {e}");
            return 1;
        }
        println!("index.json 과 README 목차를 다시 만들었습니다.");
    } else {
        match fs::read_to_string(&index_path) {
            Ok(cur) => {
                if cur.replace("\r\n", "\n") != index_text {
                    errors.push(
                        "docs/guide/index.json 이 머리말과 다름 (klaw-tools guide-check --write)"
                            .into(),
                    );
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => errors.push(
                "docs/guide/index.json 이 없음 (klaw-tools guide-check --write)".into(),
            ),
            Err(e) => errors.push(format!("docs/guide/index.json 읽기 실패: {e}")),
        }
        if let Some(cur) = &readme {
            if cur.replace("\r\n", "\n") != new_readme.replace("\r\n", "\n") {
                errors.push(
                    "docs/guide/README.md 목차가 머리말과 다름 (klaw-tools guide-check --write)"
                        .into(),
                );
            }
        }
    }

    let mut warnings = Vec::new();
    for (file, basis, reason) in staleness(&root, &chapters) {
        match reason {
            StaleReason::MissingCommit => warnings.push(format!(
                "{file}: 기준 커밋 {basis} 을 이 클론에서 찾을 수 없어 신선도를 판정하지 못함"
            )),
            StaleReason::NotAncestor => warnings.push(format!(
                "{file}: 기준 커밋 {basis} 이 현재 브랜치(HEAD)의 조상이 아님 (develop 커밋으로 적어야 함)"
            )),
            StaleReason::Commits(cs) => warnings.push(format!(
                "{file}: 기준 커밋 {basis} 뒤에 설명 대상 소스가 바뀜 ({}건, 최근: {})",
                cs.len(),
                cs[0]
            )),
            StaleReason::Unknown(msg) => warnings.push(format!("{file}: {msg}")),
        }
    }

    let pdf_issues = check_pdf_manifest(&root, &guide, check_pdf);
    if check_pdf {
        errors.extend(pdf_issues);
    } else {
        warnings.extend(pdf_issues);
    }

    for e in &errors {
        println!("FAIL: {e}");
    }
    for w in &warnings {
        println!("WARN: {w}");
    }
    let n: usize = chapters.values().map(Vec::len).sum();
    if !errors.is_empty() || (strict && !warnings.is_empty()) {
        println!(
            "guide check FAILED ({n}개 장, 오류 {}, 경고 {})",
            errors.len(),
            warnings.len()
        );
        1
    } else {
        println!("guide check ok ({n}개 장, 경고 {})", warnings.len());
        0
    }
}

fn is_safe_pdf_filename(name: &str) -> bool {
    let mut comps = Path::new(name).components();
    matches!(comps.next(), Some(std::path::Component::Normal(_))) && comps.next().is_none()
}

fn check_pdf_manifest(root: &Path, guide: &Path, check_pdf: bool) -> Vec<String> {
    let mut pdf_issues = Vec::new();
    let pdf_dir = guide.join("pdf");
    let man_path = pdf_dir.join("manifest.json");
    if !man_path.exists() {
        if check_pdf {
            pdf_issues.push("docs/guide/pdf/manifest.json 이 없음 (klaw-tools guide-build)".into());
        }
        return pdf_issues;
    }
    let raw = match fs::read_to_string(&man_path) {
        Ok(s) => s,
        Err(e) => {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json 을 읽지 못함: {e} (klaw-tools guide-build)"
            ));
            return pdf_issues;
        }
    };
    let man: Value = match serde_json::from_str::<Value>(&raw) {
        Ok(v) if v.is_object() => v,
        Ok(_) => {
            pdf_issues.push(
                "docs/guide/pdf/manifest.json 최상위가 JSON 객체가 아님 (klaw-tools guide-build)"
                    .into(),
            );
            return pdf_issues;
        }
        Err(e) => {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json JSON 구문이 올바르지 않음: {e} (klaw-tools guide-build)"
            ));
            return pdf_issues;
        }
    };

    let mut seen_pdfs: HashMap<String, &str> = HashMap::new();
    for lang in LANGS {
        let Some(ent) = man.get(lang).filter(|v| v.is_object()) else {
            pdf_issues.push(format!(
                "pdf/klaw-guide-{lang}.pdf 가 아직 만들어지지 않음 (klaw-tools guide-build)"
            ));
            continue;
        };
        match source_hash(root, lang) {
            Ok(h) if ent["source_sha256"].as_str() == Some(h.as_str()) => {}
            Ok(_) => pdf_issues.push(format!(
                "pdf/klaw-guide-{lang}.pdf 가 지금 원문보다 오래됨 (klaw-tools guide-build)"
            )),
            Err(e) => pdf_issues.push(format!(
                "pdf/klaw-guide-{lang}.pdf 의 원문 해시를 계산하지 못함: {e} (klaw-tools guide-build)"
            )),
        }
        let default_name = format!("klaw-guide-{lang}.pdf");
        let pdf_name = match ent.get("pdf") {
            Some(v) => match v.as_str() {
                Some(s) if !s.is_empty() => s,
                _ => {
                    pdf_issues.push(format!(
                        "docs/guide/pdf/manifest.json 의 pdf 파일명이 올바르지 않음 ({lang})"
                    ));
                    continue;
                }
            },
            None => &default_name,
        };
        if !is_safe_pdf_filename(pdf_name) {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json 의 pdf 파일명이 올바르지 않음 ({lang}: {pdf_name})"
            ));
            continue;
        }
        if let Some(prev_lang) = seen_pdfs.insert(pdf_name.to_string(), lang) {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json 의 pdf 파일명이 중복됨 ({prev_lang}, {lang}: {pdf_name})"
            ));
            continue;
        }
        if let Err(e) = crate::guide_build::verify_pdf_output(&pdf_dir.join(pdf_name)) {
            pdf_issues.push(format!("pdf/{pdf_name} 검증 실패: {e}"));
        }
    }
    pdf_issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_parsing() {
        let md = "---\nid: intro\norder: 01\nlang: ko\ntitle: \"소개\"\nsummary: 요약\nupdated: 2026-12-14\nbasis_commit: abcdef123456\nsources:\n  - rust/klaw-build/src/main.rs\nkeywords:\n  - 소개\n---\n\n# 소개\n\n본문\n";
        let (meta, body) = parse_front_matter(md).unwrap().unwrap();
        assert_eq!(scalar_str(&meta["id"]).as_deref(), Some("intro"));
        assert!(body.starts_with("# 소개"));
    }

    fn setup_fake_guide_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "klaw-guide-check-test-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let guide = root.join("docs/guide");
        fs::create_dir_all(guide.join("ko")).unwrap();
        fs::create_dir_all(guide.join("en")).unwrap();
        fs::create_dir_all(guide.join("pdf")).unwrap();
        fs::create_dir_all(guide.join("tools")).unwrap();
        fs::write(guide.join("tools/header.tex"), "% header\n").unwrap();
        fs::write(guide.join("tools/codeblock.lua"), "-- filter\n").unwrap();
        fs::write(guide.join("CHANGELOG.md"), "# 변경 기록\n").unwrap();
        fs::write(root.join("README.md"), "# 테스트 저장소\n").unwrap();
        fs::write(guide.join("ko/01-intro.md"), "# 소개\n").unwrap();
        fs::write(guide.join("en/01-intro.md"), "# Intro\n").unwrap();
        root
    }

    #[test]
    fn check_pdf_manifest_validates_json_and_pdf_files() {
        let root = setup_fake_guide_root("valid-and-corrupt");
        let guide = root.join("docs/guide");
        let pdf_dir = guide.join("pdf");

        // 정상 manifest + 정상 PDF 헤더
        let h_ko = source_hash(&root, "ko").unwrap();
        let h_en = source_hash(&root, "en").unwrap();
        fs::write(pdf_dir.join("klaw-guide-ko.pdf"), b"%PDF-1.7\nbody\n").unwrap();
        fs::write(pdf_dir.join("klaw-guide-en.pdf"), b"%PDF-1.7\nbody\n").unwrap();
        let valid_man = serde_json::json!({
            "ko": { "pdf": "klaw-guide-ko.pdf", "source_sha256": h_ko },
            "en": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_en }
        });
        fs::write(pdf_dir.join("manifest.json"), valid_man.to_string()).unwrap();
        assert!(check_pdf_manifest(&root, &guide, true).is_empty());

        // 해시는 같아도 실제 PDF가 HTML 등으로 덮였으면 검증 실패
        fs::write(pdf_dir.join("klaw-guide-ko.pdf"), b"<!DOCTYPE html>").unwrap();
        let html_issues = check_pdf_manifest(&root, &guide, true);
        assert!(html_issues.iter().any(|m| m.contains("검증 실패")), "{html_issues:?}");

        // PDF 파일 누락
        fs::remove_file(pdf_dir.join("klaw-guide-ko.pdf")).unwrap();
        let missing_issues = check_pdf_manifest(&root, &guide, true);
        assert!(missing_issues.iter().any(|m| m.contains("생성되지 않음")), "{missing_issues:?}");

        // 경로 이탈 파일명 거부
        let traversal_man = serde_json::json!({
            "ko": { "pdf": "../klaw-guide-ko.pdf", "source_sha256": h_ko },
            "en": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_en }
        });
        fs::write(pdf_dir.join("manifest.json"), traversal_man.to_string()).unwrap();
        let trav_issues = check_pdf_manifest(&root, &guide, true);
        assert!(trav_issues.iter().any(|m| m.contains("파일명이 올바르지 않음")), "{trav_issues:?}");

        // #630: ko/en 이 같은 PDF 파일명을 가리키면 거부
        let dup_man = serde_json::json!({
            "ko": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_ko },
            "en": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_en }
        });
        fs::write(pdf_dir.join("manifest.json"), dup_man.to_string()).unwrap();
        let dup_issues = check_pdf_manifest(&root, &guide, true);
        assert!(dup_issues.iter().any(|m| m.contains("중복됨")), "{dup_issues:?}");

        // 손상된 manifest.json 을 조용히 통과시키지 않고 오류로 보고
        fs::write(pdf_dir.join("manifest.json"), "{broken json").unwrap();
        let bad_json = check_pdf_manifest(&root, &guide, true);
        assert!(bad_json.iter().any(|m| m.contains("JSON 구문이 올바르지 않음")), "{bad_json:?}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn affected_returns_failure_when_chapter_load_fails() {
        let root = setup_fake_guide_root("affected-load-fail");
        // setup_fake_guide_root의 장은 머리말이 없어 load_chapters가 FAIL을 낸다.
        for args in [
            ["init", "-q"].as_slice(),
            ["config", "user.email", "test@example.invalid"].as_slice(),
            ["config", "user.name", "Test"].as_slice(),
            ["add", "."].as_slice(),
            ["commit", "-qm", "init"].as_slice(),
        ] {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let code = run(&[
            "--root".into(),
            root.to_string_lossy().into_owned(),
            "--affected".into(),
            "HEAD".into(),
        ]);
        assert_eq!(code, 1);
        let _ = fs::remove_dir_all(&root);
    }

    // ── #712 회귀 시험 ────────────────────────────────────────────────

    fn chapter_text(
        id: &str,
        order: u32,
        lang: &str,
        title: &str,
        updated: &str,
        basis: &str,
        sources: &[&str],
    ) -> String {
        let mut s = format!(
            "---\nid: {id}\norder: {order}\nlang: {lang}\ntitle: {title}\nsummary: 한 줄 요약\nupdated: {updated}\nbasis_commit: {basis}\nsources:\n"
        );
        for src in sources {
            s.push_str(&format!("  - {src}\n"));
        }
        s.push_str(&format!("keywords:\n  - 키워드\n---\n\n# {title}\n\n본문\n"));
        s
    }

    fn valid_root(tag: &str) -> PathBuf {
        let root = setup_fake_guide_root(tag);
        let guide = root.join("docs/guide");
        fs::write(
            guide.join("ko/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                "abcdef123456",
                &["README.md"],
            ),
        )
        .unwrap();
        fs::write(
            guide.join("en/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "en",
                "Introduction",
                "2026-12-10",
                "abcdef123456",
                &["README.md"],
            ),
        )
        .unwrap();
        root
    }

    fn args(root: &Path, extra: &[&str]) -> Vec<String> {
        let mut v = vec!["--root".to_string(), root.to_string_lossy().into_owned()];
        v.extend(extra.iter().map(|s| s.to_string()));
        v
    }

    fn git_run(root: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} 실패");
    }

    fn init_repo(root: &Path) {
        git_run(root, &["init", "-q"]);
        git_run(root, &["config", "user.email", "test@example.invalid"]);
        git_run(root, &["config", "user.name", "Test"]);
    }

    fn commit_all(root: &Path, msg: &str) -> String {
        git_run(root, &["add", "-A"]);
        git_run(root, &["commit", "-qm", msg]);
        git(root, &["rev-parse", "HEAD"]).unwrap()
    }

    #[test]
    fn front_matter_rejects_empty_scalars_bad_date_and_revspec_basis() {
        let root = valid_root("712-fm");
        let p = root.join("docs/guide/ko/01-intro.md");
        let base = chapter_text(
            "intro",
            1,
            "ko",
            "소개",
            "2026-12-10",
            "abcdef123456",
            &["README.md"],
        );

        fs::write(&p, base.replace("title: 소개", "title:")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("'title'")),
            "빈 title 이 통과함: {errors:?}"
        );

        fs::write(&p, base.replace("title: 소개", "title:\n  - 소개")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("'title'")),
            "목록 title 이 통과함: {errors:?}"
        );

        fs::write(&p, base.replace("summary: 한 줄 요약", "summary:")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("'summary'")),
            "빈 summary 가 통과함: {errors:?}"
        );

        fs::write(&p, base.replace("updated: 2026-12-10", "updated: 2026-02-30")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("updated")),
            "없는 날짜가 통과함: {errors:?}"
        );

        fs::write(
            &p,
            base.replace("basis_commit: abcdef123456", "basis_commit: HEAD"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("basis_commit")),
            "basis_commit: HEAD 가 통과함: {errors:?}"
        );

        // 정상 입력은 통과해야 한다.
        fs::write(&p, &base).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(errors.is_empty(), "정상 장이 실패함: {errors:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn front_matter_rejects_duplicate_keys_list_under_scalar_and_unknown_keys() {
        let root = valid_root("712-fm-dup");
        let p = root.join("docs/guide/ko/01-intro.md");
        let base = chapter_text(
            "intro",
            1,
            "ko",
            "소개",
            "2026-12-10",
            "abcdef123456",
            &["README.md"],
        );

        fs::write(&p, base.replace("summary: 한 줄 요약", "summary: 한 줄 요약\nsummary: 또 요약"))
            .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("두 번")),
            "중복 키가 통과함: {errors:?}"
        );

        fs::write(&p, base.replace("summary: 한 줄 요약", "summary: 한 줄 요약\n  - 목록"))
            .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("목록 항목")),
            "스칼라 뒤 목록 항목이 통과함: {errors:?}"
        );

        fs::write(&p, base.replace("keywords:", "extra: 1\nkeywords:")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("알 수 없는 칸")),
            "알 수 없는 키가 통과함: {errors:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn body_must_start_with_single_h1_outside_code_fence_matching_title() {
        let root = valid_root("712-h1");
        let p = root.join("docs/guide/ko/01-intro.md");
        let front = "---\nid: intro\norder: 1\nlang: ko\ntitle: 소개\nsummary: 요약\nupdated: 2026-12-10\nbasis_commit: abcdef123456\nsources:\n  - README.md\nkeywords:\n  - 소개\n---\n\n";

        // 펜스 안 `# 주석` 만 있고 본문은 `## 소제목` 으로 시작
        fs::write(
            &p,
            format!("{front}## 소제목\n\n```bash\n# 주석\n```\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("시작해야")),
            "펜스 안 주석으로 통과함: {errors:?}"
        );

        // H1 이 둘
        fs::write(&p, format!("{front}# 소개\n\n## 중간\n\n# 둘째\n")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("하나여야")),
            "H1 두 개가 통과함: {errors:?}"
        );

        // 머리말 title 과 다른 H1
        fs::write(&p, format!("{front}# 다른 제목\n\n본문\n")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("과 다름")),
            "title 과 다른 H1 이 통과함: {errors:?}"
        );

        // 펜스 안 `# 주석` 은 H1 이 아니다(실제 장 17 처럼).
        fs::write(
            &p,
            format!("{front}# 소개\n\n```bash\n# 주석\n$ ls\n```\n\n본문\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(!errors.iter().any(|e| e.contains("제목")), "{errors:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn chapter_ids_and_orders_must_be_unique_and_dirs_non_empty() {
        let root = valid_root("712-dup");
        let g = root.join("docs/guide");
        fs::write(
            g.join("ko/02-intro.md"),
            chapter_text(
                "intro",
                2,
                "ko",
                "소개 둘",
                "2026-12-10",
                "abcdef123456",
                &["README.md"],
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("id 'intro'") && e.contains("중복")),
            "중복 id 가 통과함: {errors:?}"
        );

        fs::remove_file(g.join("ko/02-intro.md")).unwrap();
        fs::write(
            g.join("ko/03-extra.md"),
            chapter_text(
                "extra",
                1,
                "ko",
                "여분",
                "2026-12-10",
                "abcdef123456",
                &["README.md"],
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("order 1 가") && e.contains("중복")),
            "중복 order 가 통과함: {errors:?}"
        );

        // 장이 하나도 없는 언어 디렉터리
        fs::remove_file(g.join("ko/01-intro.md")).unwrap();
        fs::remove_file(g.join("ko/03-extra.md")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("ko/ 에 장이 없음")),
            "빈 해설서가 통과함: {errors:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sources_must_be_normalized_repo_relative_paths() {
        let root = valid_root("712-src");
        let p = root.join("docs/guide/ko/01-intro.md");
        for bad in ["./README.md", "README.md/", "../outside.txt", "/etc/hosts"] {
            fs::write(
                &p,
                chapter_text(
                    "intro",
                    1,
                    "ko",
                    "소개",
                    "2026-12-10",
                    "abcdef123456",
                    &[bad],
                ),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            let src_errors: Vec<String> = check_sources(&root, &_c);
            assert!(
                src_errors
                    .iter()
                    .any(|e| e.contains("정규화된 상대 경로")),
                "{bad:?} 가 통과함: {src_errors:?} / {errors:?}"
            );
        }

        fs::write(
            &p,
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                "abcdef123456",
                &["README.md", "README.md"],
            ),
        )
        .unwrap();
        let (c, _e) = load_chapters(&root);
        let src_errors = check_sources(&root, &c);
        assert!(
            src_errors.iter().any(|e| e.contains("중복됨")),
            "중복 sources 가 통과함: {src_errors:?}"
        );

        // 정상 상대 경로
        fs::write(
            &p,
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                "abcdef123456",
                &["README.md", "docs/guide/tools"],
            ),
        )
        .unwrap();
        let (c, _e) = load_chapters(&root);
        assert!(check_sources(&root, &c).is_empty(), "{:?}", check_sources(&root, &c));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn toc_escapes_cells_and_substitutes_literally() {
        let index = serde_json::json!({
            "chapters": [{
                "order": 1,
                "files": {"ko": "docs/guide/ko/01-intro.md", "en": "docs/guide/en/01-intro.md"},
                "title": {"ko": "a|b [x](y) $1 $$ $0", "en": "T"},
                "updated": {"ko": "2026-12-10"}
            }]
        });
        let toc = build_toc(&index);
        assert!(
            toc.contains("a\\|b \\[x\\](y) $1 $$ $0"),
            "표 셀 이스케이프가 없음: {toc}"
        );
        let readme = "앞\n<!-- guide-toc:start -->\n옛 차례\n<!-- guide-toc:end -->\n뒤\n";
        let out = replace_toc(readme, &toc);
        assert!(out.contains("$1 $$ $0"), "치환 문자열로 해석됨: {out}");
        assert!(!out.contains("옛 차례"), "{out}");
        // `$$` 가 `$` 로 줄지 않는다.
        assert!(out.contains("$1"), "{out}");
    }

    #[test]
    fn toc_markers_must_be_one_pair_in_order() {
        let root = valid_root("712-toc-mark");
        let readme = root.join("docs/guide/README.md");
        fs::write(
            &readme,
            "# 안내\n\n<!-- guide-toc:start -->\n<!-- guide-toc:end -->\n",
        )
        .unwrap();
        assert_eq!(run(&args(&root, &["--write"])), 0);

        // 표지 순서가 뒤집힘
        fs::write(
            &readme,
            "# 안내\n\n<!-- guide-toc:end -->\n<!-- guide-toc:start -->\n",
        )
        .unwrap();
        assert_eq!(run(&args(&root, &[])), 1, "뒤집힌 표지가 통과함");

        // 표지 쌍이 둘
        fs::write(
            &readme,
            "# 안내\n\n<!-- guide-toc:start -->\n<!-- guide-toc:end -->\n\n<!-- guide-toc:start -->\n| 1 | 낡음 |\n<!-- guide-toc:end -->\n",
        )
        .unwrap();
        assert_eq!(run(&args(&root, &[])), 1, "표지 쌍 두 개가 통과함");

        // 생성 결과와 다른 차례가 표지 사이에 남아 있으면 실패
        fs::write(
            &readme,
            "# 안내\n\n<!-- guide-toc:start -->\n| 1 | 낡음 |\n<!-- guide-toc:end -->\n",
        )
        .unwrap();
        assert_eq!(run(&args(&root, &[])), 1, "낡은 차례가 통과함");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_hash_separates_boundaries_and_includes_typeset_inputs() {
        let root = setup_fake_guide_root("712-hash");
        let g = root.join("docs/guide");

        // (가) 마지막 장 끝과 CHANGELOG 시작 사이로 글자를 옮긴다.
        fs::write(g.join("ko/01-intro.md"), "# 소개\n\n본문X\n").unwrap();
        fs::write(g.join("CHANGELOG.md"), "기록\n").unwrap();
        let h1 = source_hash(&root, "ko").unwrap();
        fs::write(g.join("ko/01-intro.md"), "# 소개\n\n본문\n").unwrap();
        fs::write(g.join("CHANGELOG.md"), "X기록\n").unwrap();
        let h2 = source_hash(&root, "ko").unwrap();
        assert_ne!(h1, h2, "경계를 옮겼는데 해시가 같음");

        // (나) 빈 장 파일을 지우고 그 이름을 앞 장 내용 끝에 붙인다.
        fs::write(g.join("ko/02-extra.md"), "").unwrap();
        let h3 = source_hash(&root, "ko").unwrap();
        fs::remove_file(g.join("ko/02-extra.md")).unwrap();
        fs::write(g.join("ko/01-intro.md"), "# 소개\n\n본문02-extra.md\n").unwrap();
        let h4 = source_hash(&root, "ko").unwrap();
        assert_ne!(h3, h4, "파일 이름과 내용의 경계가 사라짐");

        // (다) 조판 입력만 바뀌어도 해시가 바뀐다.
        let h5 = source_hash(&root, "ko").unwrap();
        fs::write(g.join("tools/header.tex"), "% 바뀐 머리말\n").unwrap();
        let h6 = source_hash(&root, "ko").unwrap();
        assert_ne!(h5, h6, "header.tex 가 해시에 들어가지 않음");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staleness_reports_source_change_in_commit_that_also_edits_chapter() {
        let root = valid_root("712-stale-same");
        let g = root.join("docs/guide");
        init_repo(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/app.rs"), "fn main() {}\n").unwrap();
        let basis = commit_all(&root, "기준");

        let ko = chapter_text(
            "intro",
            1,
            "ko",
            "소개",
            "2026-12-10",
            &basis,
            &["src/app.rs"],
        );
        let en = chapter_text(
            "intro",
            1,
            "en",
            "Introduction",
            "2026-12-10",
            &basis,
            &["src/app.rs"],
        );
        fs::write(g.join("ko/01-intro.md"), &ko).unwrap();
        fs::write(g.join("en/01-intro.md"), &en).unwrap();
        commit_all(&root, "장 추가");

        // 같은 커밋에서 소스와 장 파일을 함께 고친다.
        fs::write(root.join("src/app.rs"), "fn main() { run(); }\n").unwrap();
        fs::write(g.join("ko/01-intro.md"), ko.replace("본문", "본문(오탈자)")).unwrap();
        commit_all(&root, "소스와 장을 같은 커밋에서 수정");

        let (chapters, errors) = load_chapters(&root);
        assert!(errors.is_empty(), "{errors:?}");
        let warnings = staleness(&root, &chapters);
        assert!(
            warnings.iter().any(|(f, _, r)| f.contains("ko/01-intro.md")
                && matches!(r, StaleReason::Commits(_))),
            "같은 커밋의 소스 변경이 사라짐: {warnings:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staleness_counts_merge_commit_changes() {
        let root = valid_root("712-stale-merge");
        let g = root.join("docs/guide");
        init_repo(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/app.rs"), "base\n").unwrap();
        let basis = commit_all(&root, "기준");

        fs::write(
            g.join("ko/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                &basis,
                &["src/app.rs"],
            ),
        )
        .unwrap();
        fs::write(
            g.join("en/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "en",
                "Introduction",
                "2026-12-10",
                &basis,
                &["src/app.rs"],
            ),
        )
        .unwrap();
        commit_all(&root, "장 추가");
        let main_branch = git(&root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap();

        // 두 갈래에서 같은 파일을 다르게 고쳐 병합 커밋에서만 바뀐 내용이 생기게 한다.
        git_run(&root, &["checkout", "-q", "-b", "feat"]);
        fs::write(root.join("src/app.rs"), "feat\n").unwrap();
        commit_all(&root, "갈래 feat");
        git_run(&root, &["checkout", "-q", &main_branch]);
        fs::write(root.join("src/app.rs"), "main\n").unwrap();
        commit_all(&root, "갈래 main");
        let status = std::process::Command::new("git")
            .args(["merge", "--no-ff", "feat"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(!status.success(), "충돌이 나야 하는 병합");
        fs::write(root.join("src/app.rs"), "main + feat\n").unwrap();
        commit_all(&root, "충돌 해소 병합");

        let (chapters, errors) = load_chapters(&root);
        assert!(errors.is_empty(), "{errors:?}");
        let counts: Vec<usize> = staleness(&root, &chapters)
            .into_iter()
            .filter(|(f, _, _)| f.contains("ko/01-intro.md"))
            .map(|(_, _, r)| match r {
                StaleReason::Commits(cs) => cs.len(),
                _ => 0,
            })
            .collect();
        // 갈래 두 커밋 + 병합 커밋 = 3
        assert!(
            counts.iter().any(|&n| n == 3),
            "병합 커밋의 소스 변경이 빠짐: {counts:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn affected_sees_uncommitted_staged_and_untracked_changes() {
        let root = valid_root("712-affected-wt");
        let g = root.join("docs/guide");
        init_repo(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/app.rs"), "fn main() {}\n").unwrap();
        fs::write(
            g.join("ko/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                "abcdef123456",
                &["src/app.rs", "docs/guide/tools"],
            ),
        )
        .unwrap();
        commit_all(&root, "기준");

        // 커밋하지 않은 수정
        fs::write(root.join("src/app.rs"), "fn main() { x(); }\n").unwrap();
        let files = changed_files(&root, "HEAD").unwrap();
        assert!(files.contains("src/app.rs"), "{files:?}");

        // 스테이징만 된 수정
        git_run(&root, &["add", "src/app.rs"]);
        git_run(&root, &["checkout", "--", "src/app.rs"]);
        let files = changed_files(&root, "HEAD").unwrap();
        assert!(files.contains("src/app.rs"), "스테이징 변경이 빠짐: {files:?}");

        // 추적하지 않는 새 파일
        fs::write(root.join("src/new.rs"), "// 새 파일\n").unwrap();
        let files = changed_files(&root, "HEAD").unwrap();
        assert!(files.contains("src/new.rs"), "추적 없는 파일이 빠짐: {files:?}");

        // `docs/guide/tools` 를 sources 로 적은 장도 걸린다.
        fs::write(g.join("tools/header.tex"), "% 바뀜\n").unwrap();
        assert_eq!(run(&args(&root, &["--affected", "HEAD"])), 0);
        assert!(source_matches_file(
            "docs/guide/tools",
            "docs/guide/tools/header.tex"
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bad_argument_combinations_are_usage_errors() {
        let root = valid_root("712-args");
        assert_eq!(run(&["--root".into()]), 2, "--root 값 없음");
        assert_eq!(
            run(&["--root".into(), "--write".into()]),
            2,
            "--root 값 자리에 --write"
        );
        assert_eq!(
            run(&args(&root, &["--write", "--affected"])),
            2,
            "--write 와 --affected"
        );
        assert_eq!(run(&args(&root, &["--bogus"])), 2, "알 수 없는 인자");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn feed_stdin_while_waiting_does_not_deadlock_on_large_pipes() {
        // `cat` 은 입력을 받는 대로 같은 양을 표준 출력에 되돌린다. 200KiB 는 양쪽 파이프
        // 버퍼(보통 64KiB)를 넘으므로 쓰기→읽기 순서로 하면 교착한다 (#911).
        let payload = vec![b'x'; 200 * 1024];
        let child = std::process::Command::new("sh")
            .args(["-c", "cat"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let out = feed_stdin_while_waiting(child, payload.clone()).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), payload.len());
    }
}

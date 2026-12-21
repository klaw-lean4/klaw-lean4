//! 공급망·매니페스트 고정 검사 (#921, #806, #787, #1108).
//!
//! - `klaw-tools supply-chain-check [--root DIR]`
//!
//! `INV-08`(공급망 고정)의 저장소 자체 점검 항목을 코드로 고정한다.
//! 1. 워크스페이스 루트 `Cargo.lock` 이 있고, 멤버 디렉터리의 죽은 `Cargo.lock` 이 없다.
//! 2. 같은 의존성을 쓰는 모든 크레이트가 같은 피처를 선언한다
//!    (워크스페이스 전체 빌드와 `-p <크레이트>` 빌드의 피처 통합 결과를 같게 한다).
//! 3. 레지스트리 의존성은 와일드카드(`*`)나 빈 버전 요구를 쓰지 않으며,
//!    git 의존성은 `tag` 또는 `rev` 로 고정하고 `branch` 를 쓰지 않으며,
//!    고정한 커밋이 `Cargo.lock` 과 `repos.lock.json` 에서 같다.
//! 4. `rust-toolchain.toml` 채널과 각 크레이트 `rust-version` 이 있다.
//! 5. 각 크레이트가 `publish = false`·`autobins = false` 로 게시와 타깃 자동 발견을 막는다.
//! 6. `[profile.release]` 가 `overflow-checks`·`debug-assertions` 를 켜 검사와 배포의 산술 의미를 같게 한다.
//! 7. `deny.toml` 이 존재하고 `yanked = "deny"`·`unmaintained = "all"`·`unsound = "all"`·
//!    `wildcards = "deny"`·`allow-wildcard-paths = true`·
//!    `unknown-registry/git = "deny"`·`required-git-spec = "tag"`·`unused-* = "deny"` 와
//!    `ignore` 항목별 유효 `expiry`(미경과)·직접 의존 `allow`·`reason`, 그리고
//!    `allow-registry`/`allow-git` ↔ `Cargo.lock` 1:1 출처 정합을 만족한다 (#1108).

use chrono::NaiveDate;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const ROOT_RELEASE_CHECKS: &[&str] = &["overflow-checks", "debug-assertions"];

#[derive(Debug, Clone, PartialEq)]
enum TomlVal {
    Str(String),
    Bool(bool),
    Int(i64),
    Float(f64),
    Array(Vec<TomlVal>),
    Table(BTreeMap<String, TomlVal>),
}

#[derive(Debug, Default)]
struct TomlDoc {
    /// `[section]` → 키 → 값. 키에 점이 있으면(예: `serde_json.workspace = true`) 그대로 둔다.
    sections: BTreeMap<String, BTreeMap<String, TomlVal>>,
    /// `[[array]]` 표제가 몇 번 나왔는지(예: `[[bin]]`).
    array_counts: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DepSpec {
    workspace: bool,
    default_features: bool,
    features: BTreeSet<String>,
    version: Option<String>,
    path: Option<String>,
    git: Option<String>,
    tag: Option<String>,
    rev: Option<String>,
    branch: Option<String>,
}

impl Default for DepSpec {
    fn default() -> Self {
        DepSpec {
            workspace: false,
            default_features: true,
            features: BTreeSet::new(),
            version: None,
            path: None,
            git: None,
            tag: None,
            rev: None,
            branch: None,
        }
    }
}

#[derive(Debug, Clone)]
struct LockPkg {
    name: String,
    source: Option<String>,
}

fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '#' {
            return &line[..i];
        }
    }
    line
}

fn balanced(s: &str) -> bool {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else {
            match ch {
                '"' | '\'' => quote = Some(ch),
                '[' | '{' => depth += 1,
                ']' | '}' => {
                    depth -= 1;
                    if depth < 0 {
                        return false;
                    }
                }
                _ => {}
            }
        }
    }
    depth == 0 && quote.is_none()
}

/// 따옴표 밖의 첫 `=` 를 기준으로 키와 값을 나눈다.
fn split_key_val(s: &str) -> Option<(&str, &str)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '=' {
            return Some((&s[..i], &s[i + 1..]));
        }
    }
    None
}

/// 따옴표·중첩 괄호를 지키며 최상위 구분자로 자른다.
fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            cur.push(ch);
        } else if ch == '[' || ch == '{' {
            depth += 1;
            cur.push(ch);
        } else if ch == ']' || ch == '}' {
            depth -= 1;
            cur.push(ch);
        } else if ch == sep && depth == 0 {
            parts.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    if !cur.trim().is_empty() || !parts.is_empty() {
        parts.push(cur.trim().to_string());
    }
    parts
}

fn parse_string(s: &str) -> Result<String, String> {
    let t = s.trim();
    // 작은따옴표 리터럴 문자열은 이스케이프가 없다.
    if let Some(inner) = t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        if inner.contains('\'') {
            return Err(format!("문자열이 따옴표로 닫히지 않음: {t}"));
        }
        return Ok(inner.to_string());
    }
    let Some(inner) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) else {
        return Err(format!("문자열이 따옴표로 닫히지 않음: {t}"));
    };
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => return Err("문자열 이스케이프가 끝나지 않음".to_string()),
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn parse_value(s: &str) -> Result<TomlVal, String> {
    let t = s.trim();
    // 큰따옴표 문자열과 작은따옴표 리터럴을 모두 parse_string 으로 보낸다.
    if t.starts_with('"') || t.starts_with('\'') {
        return Ok(TomlVal::Str(parse_string(t)?));
    }
    if t == "true" {
        return Ok(TomlVal::Bool(true));
    }
    if t == "false" {
        return Ok(TomlVal::Bool(false));
    }
    if let Some(inner) = t.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        let mut items = Vec::new();
        for part in split_top_level(inner, ',') {
            if part.is_empty() {
                continue;
            }
            items.push(parse_value(&part)?);
        }
        return Ok(TomlVal::Array(items));
    }
    if let Some(inner) = t.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
        let mut table = BTreeMap::new();
        for part in split_top_level(inner, ',') {
            if part.is_empty() {
                continue;
            }
            let Some((k, v)) = split_key_val(&part) else {
                return Err(format!("표 항목이 key = value 가 아님: {part}"));
            };
            let key = k.trim().to_string();
            if table.insert(key.clone(), parse_value(v)?).is_some() {
                return Err(format!("인라인 표에 중복된 키: {key}"));
            }
        }
        return Ok(TomlVal::Table(table));
    }
    if let Ok(i) = t.parse::<i64>() {
        return Ok(TomlVal::Int(i));
    }
    if t.chars().any(|c| c.is_ascii_digit())
        && (t.contains('.') || t.contains('e') || t.contains('E'))
    {
        if let Ok(f) = t.parse::<f64>() {
            if f.is_finite() {
                return Ok(TomlVal::Float(f));
            }
        }
    }
    Err(format!("해석할 수 없는 TOML 값: {t}"))
}

/// Cargo.toml·rust-toolchain.toml·deny.toml 에서 쓰는 TOML 부분집합(표제·점 키·인라인 표·배열·문자열·실수).
fn parse_manifest(text: &str) -> Result<TomlDoc, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut doc = TomlDoc::default();
    let mut current = String::new();
    let mut i = 0usize;
    while i < lines.len() {
        let line = strip_comment(lines[i]).trim().to_string();
        i += 1;
        if line.is_empty() {
            continue;
        }
        if line.starts_with("[[") {
            if !line.ends_with("]]") {
                return Err(format!("배열 표제가 닫히지 않음: {line}"));
            }
            let name = line[2..line.len() - 2].trim().to_string();
            *doc.array_counts.entry(name).or_insert(0) += 1;
            current.clear();
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') {
                return Err(format!("표제가 닫히지 않음: {line}"));
            }
            current = line[1..line.len() - 1].trim().to_string();
            doc.sections.entry(current.clone()).or_default();
            continue;
        }
        let Some((key, val)) = split_key_val(&line) else {
            return Err(format!("key = value 가 아님: {line}"));
        };
        let mut val_text = val.trim().to_string();
        while !balanced(&val_text) {
            if i >= lines.len() {
                return Err(format!("값이 닫히지 않음: {}", key.trim()));
            }
            val_text.push(' ');
            val_text.push_str(strip_comment(lines[i]).trim());
            i += 1;
        }
        let parsed = parse_value(&val_text)?;
        let key_trimmed = key.trim().to_string();
        if doc
            .sections
            .entry(current.clone())
            .or_default()
            .insert(key_trimmed.clone(), parsed)
            .is_some()
        {
            return Err(format!("[{current}] 에 중복된 키: {key_trimmed}"));
        }
    }
    Ok(doc)
}

fn parse_lock(text: &str) -> Vec<LockPkg> {
    let mut out: Vec<LockPkg> = Vec::new();
    let mut in_package = false;
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if line == "[[package]]" {
            out.push(LockPkg {
                name: String::new(),
                source: None,
            });
            in_package = true;
            continue;
        } else if line.starts_with('[') {
            // [metadata] 등 다른 섹션의 name/source 가 마지막 패키지를 덮지 않게 한다.
            in_package = false;
            continue;
        }
        if !in_package {
            continue;
        }
        let Some(pkg) = out.last_mut() else {
            continue;
        };
        let Some((key, val)) = split_key_val(line) else {
            continue;
        };
        if let Ok(s) = parse_string(val.trim()) {
            match key.trim() {
                "name" => pkg.name = s,
                "source" => pkg.source = Some(s),
                _ => {}
            }
        }
    }
    out
}

fn val_str(v: &TomlVal) -> Option<&str> {
    match v {
        TomlVal::Str(s) => Some(s),
        _ => None,
    }
}

fn str_field<'a>(doc: &'a TomlDoc, section: &str, key: &str) -> Option<&'a str> {
    doc.sections
        .get(section)
        .and_then(|s| s.get(key))
        .and_then(val_str)
}

fn bool_field(doc: &TomlDoc, section: &str, key: &str) -> Option<bool> {
    match doc.sections.get(section).and_then(|s| s.get(key)) {
        Some(TomlVal::Bool(b)) => Some(*b),
        _ => None,
    }
}

fn int_field(doc: &TomlDoc, section: &str, key: &str) -> Option<i64> {
    match doc.sections.get(section).and_then(|s| s.get(key)) {
        Some(TomlVal::Int(n)) => Some(*n),
        _ => None,
    }
}

fn num_field(doc: &TomlDoc, section: &str, key: &str) -> Option<f64> {
    match doc.sections.get(section).and_then(|s| s.get(key)) {
        Some(TomlVal::Float(f)) => Some(*f),
        Some(TomlVal::Int(n)) => Some(*n as f64),
        _ => None,
    }
}

fn dep_spec_from_table(table: &BTreeMap<String, TomlVal>) -> Result<DepSpec, String> {
    let mut spec = DepSpec::default();
    for (key, val) in table {
        match key.as_str() {
            "workspace" => match val {
                TomlVal::Bool(b) => spec.workspace = *b,
                _ => return Err("workspace 값이 불리언이 아님".to_string()),
            },
            "default-features" => match val {
                TomlVal::Bool(b) => spec.default_features = *b,
                _ => return Err("default-features 값이 불리언이 아님".to_string()),
            },
            "features" => match val {
                TomlVal::Array(items) => {
                    for item in items {
                        match item {
                            TomlVal::Str(s) => {
                                spec.features.insert(s.clone());
                            }
                            _ => return Err("features 배열에 문자열이 아닌 값".to_string()),
                        }
                    }
                }
                _ => return Err("features 값이 배열이 아님".to_string()),
            },
            "version" => {
                spec.version = Some(
                    val_str(val)
                        .ok_or("version 값이 문자열이 아님")?
                        .to_string(),
                )
            }
            "path" => spec.path = Some(val_str(val).ok_or("path 값이 문자열이 아님")?.to_string()),
            "git" => spec.git = Some(val_str(val).ok_or("git 값이 문자열이 아님")?.to_string()),
            "tag" => spec.tag = Some(val_str(val).ok_or("tag 값이 문자열이 아님")?.to_string()),
            "rev" => spec.rev = Some(val_str(val).ok_or("rev 값이 문자열이 아님")?.to_string()),
            "branch" => {
                spec.branch = Some(val_str(val).ok_or("branch 값이 문자열이 아님")?.to_string())
            }
            _ => {}
        }
    }
    Ok(spec)
}

/// 한 매니페스트의 `[<section>]` 의존성 표를 읽는다.
/// `serde_json.workspace = true` 같은 점 표기와 `[dependencies.serde_json]` 표제도 받는다.
fn collect_deps(doc: &TomlDoc, section: &str) -> Result<BTreeMap<String, DepSpec>, String> {
    let mut raw: BTreeMap<String, BTreeMap<String, TomlVal>> = BTreeMap::new();
    for (sec, entries) in &doc.sections {
        if sec == section {
            for (key, val) in entries {
                if let Some((name, field)) = key.split_once('.') {
                    raw.entry(name.trim().to_string())
                        .or_default()
                        .insert(field.trim().to_string(), val.clone());
                    continue;
                }
                match val {
                    TomlVal::Str(ver) => {
                        raw.entry(key.clone())
                            .or_default()
                            .insert("version".to_string(), TomlVal::Str(ver.clone()));
                    }
                    TomlVal::Table(t) => {
                        raw.entry(key.clone()).or_default().extend(t.clone());
                    }
                    _ => return Err(format!("{section}.{key} 값이 문자열·표가 아님")),
                }
            }
        } else if let Some(rest) = sec.strip_prefix(&format!("{section}.")) {
            let dep_name = rest.trim();
            if !dep_name.is_empty() && !dep_name.contains('.') {
                raw.entry(dep_name.to_string())
                    .or_default()
                    .extend(entries.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
    }
    let mut out = BTreeMap::new();
    for (name, table) in raw {
        out.insert(name, dep_spec_from_table(&table)?);
    }
    Ok(out)
}

/// 멤버 매니페스트 하나에 존재하는 모든 의존성 섹션 루트(`dependencies`, `dev-dependencies`,
/// `build-dependencies`, `target.<cfg>.{,dev-,build-}dependencies`)를 수집한다.
fn member_dep_sections(doc: &TomlDoc) -> Vec<String> {
    let mut roots: BTreeSet<String> = BTreeSet::new();
    for base in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if doc
            .sections
            .keys()
            .any(|s| s == base || s.starts_with(&format!("{base}.")))
        {
            roots.insert(base.to_string());
        }
    }
    for sec in doc.sections.keys() {
        if !sec.starts_with("target.") {
            continue;
        }
        for kind in [".dependencies", ".dev-dependencies", ".build-dependencies"] {
            if let Some(pos) = sec.rfind(kind) {
                let end = pos + kind.len();
                let tail = &sec[end..];
                if tail.is_empty() || (tail.starts_with('.') && !tail[1..].contains('.')) {
                    roots.insert(sec[..end].to_string());
                }
            }
        }
    }
    roots.into_iter().collect()
}

fn is_wildcard_version_req(ver: &str) -> bool {
    let trimmed = ver.trim();
    if trimmed.is_empty() || trimmed.contains('*') {
        return true;
    }
    for comp in trimmed.split(',') {
        let comp = comp.trim();
        if comp.is_empty() {
            return true;
        }
        let core = comp.split(['-', '+']).next().unwrap_or("").trim();
        let core = core.trim_start_matches(['^', '~', '=', '<', '>']).trim();
        if core.is_empty()
            || core
                .split('.')
                .any(|seg| seg.trim().eq_ignore_ascii_case("x") || seg.trim() == "*")
        {
            return true;
        }
    }
    false
}

fn check_dep_version_pin(where_label: &str, dep: &str, spec: &DepSpec, errs: &mut Vec<String>) {
    if let Some(ver) = &spec.version {
        if is_wildcard_version_req(ver) {
            errs.push(format!(
                "{where_label}: 의존성 {dep} 이 와일드카드 또는 빈 버전 요구({ver:?})를 선언함 (명시 버전 범위를 쓴다)"
            ));
        }
    } else if !spec.workspace && spec.git.is_none() && spec.path.is_none() {
        errs.push(format!(
            "{where_label}: 의존성 {dep} 에 version·git·path·workspace 중 하나도 없어 암묵적 와일드카드('*')가 됨"
        ));
    }
}

fn normalize_url(url: &str) -> String {
    let mut u = url.trim().trim_end_matches('/').to_string();
    if let Some(stripped) = u.strip_suffix(".git") {
        u = stripped.to_string();
    }
    u
}

/// `git+<url>?tag=v0.1.0#<rev>` 꼴 source 를 (정규화 url, tag, rev) 로 푼다.
fn parse_git_source(source: &str) -> Option<(String, Option<String>, Option<String>)> {
    let rest = source.strip_prefix("git+")?;
    let (before_frag, frag) = match rest.split_once('#') {
        Some((b, f)) => (b, Some(f.to_string())),
        None => (rest, None),
    };
    let (url, query) = match before_frag.split_once('?') {
        Some((u, q)) => (u, Some(q)),
        None => (before_frag, None),
    };
    let mut tag = None;
    let mut query_rev = None;
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k {
                    "tag" if !v.is_empty() => tag = Some(v.to_string()),
                    "rev" if !v.is_empty() => query_rev = Some(v.to_string()),
                    _ => {}
                }
            }
        }
    }
    let commit_rev = frag.filter(|s| !s.is_empty()).or(query_rev);
    Some((normalize_url(url), tag, commit_rev))
}

/// `Cargo.lock` 의 `git+...` source 문자열이 `deny.toml` `required-git-spec` (`tag` 또는 `rev`)을 만족하는지 판정한다.
fn lock_git_source_has_tag_or_rev_spec(
    source: &str,
    required_spec: Option<&str>,
) -> Result<String, String> {
    let Some(rest) = source.strip_prefix("git+") else {
        return Err("git+ 접두사 없음".to_string());
    };
    let before_frag = rest.split('#').next().unwrap_or(rest);
    let (url, query) = match before_frag.split_once('?') {
        Some((u, q)) => (u, Some(q)),
        None => (before_frag, None),
    };
    let norm = normalize_url(url);
    let Some(q) = query else {
        return Err(format!(
            "Cargo.lock git 출처 {norm} 에 ?tag= 또는 ?rev= 고정이 없음(기본 브랜치 추적)"
        ));
    };
    let mut has_tag = false;
    let mut has_rev = false;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "branch" => {
                    return Err(format!(
                        "Cargo.lock git 출처 {norm} 가 가변 ?branch={v} 를 사용함"
                    ));
                }
                "tag" if !v.trim().is_empty() => {
                    has_tag = true;
                }
                "rev" if !v.trim().is_empty() => {
                    has_rev = true;
                }
                _ => {}
            }
        }
    }
    if required_spec == Some("rev") && !has_rev {
        return Err(format!(
            "Cargo.lock git 출처 {norm} 에 required-git-spec = \"rev\" 가 요구하는 ?rev= 값이 없음"
        ));
    }
    if !has_tag && !has_rev {
        return Err(format!(
            "Cargo.lock git 출처 {norm} 에 유효한 ?tag= 또는 ?rev= 값이 없음"
        ));
    }
    Ok(norm)
}

fn parse_strict_iso_date(s: &str) -> Option<NaiveDate> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(idx, ch)| idx == 4 || idx == 7 || ch.is_ascii_digit())
    {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// `deny.toml` 의 공급망·자문·라이선스·출처 거부 수준과 `Cargo.lock` 정합성을 검증한다 (#1108).
fn check_deny_toml(
    root: &Path,
    lock_exists: bool,
    lock_pkgs: &[LockPkg],
    today: Option<NaiveDate>,
    errs: &mut Vec<String>,
) {
    let deny_path = root.join("deny.toml");
    let text = match fs::read_to_string(&deny_path) {
        Ok(t) => t,
        Err(_) => {
            errs.push("deny.toml 없음".to_string());
            return;
        }
    };
    let doc = match parse_manifest(&text) {
        Ok(d) => d,
        Err(e) => {
            errs.push(format!("deny.toml 파싱 실패: {e}"));
            return;
        }
    };

    if let Some(top_sec) = doc.sections.get("") {
        for k in top_sec.keys() {
            if ["advisories.", "bans.", "licenses.", "sources."]
                .iter()
                .any(|p| k.starts_with(p))
            {
                errs.push(format!(
                    "deny.toml 최상위 점 표기({k})로 정책 섹션을 우회할 수 없음([섹션] 안에 선언)"
                ));
            } else {
                errs.push(format!(
                    "deny.toml 최상위에 허용되지 않은 미지 키 `{k}` 가 있음 (정책 약화·오타 fail-closed 차단, #1108)"
                ));
            }
        }
    }

    for arr_sec in doc.array_counts.keys() {
        errs.push(format!(
            "deny.toml 에 허용되지 않은 배열 표제 `[[{arr_sec}]]` 가 있음 (인라인 ignore 표만 허용, #1108)"
        ));
    }

    const ALLOWED_ADVISORIES_KEYS: &[&str] = &[
        "db-path",
        "db-urls",
        "version",
        "yanked",
        "unmaintained",
        "unsound",
        "unused-ignored-advisory",
        "ignore",
        "disable-yank-checking",
        "ignore-expiry",
    ];
    const ALLOWED_LICENSES_KEYS: &[&str] = &[
        "unused-allowed-license",
        "allow",
        "confidence-threshold",
    ];
    const ALLOWED_BANS_KEYS: &[&str] = &[
        "multiple-versions",
        "wildcards",
        "allow-wildcard-paths",
        "highlight",
    ];
    const ALLOWED_SOURCES_KEYS: &[&str] = &[
        "unknown-registry",
        "unknown-git",
        "required-git-spec",
        "unused-allowed-source",
        "allow-registry",
        "allow-git",
        "allow-org",
    ];
    for (sec, kvs) in &doc.sections {
        if sec.is_empty() {
            continue;
        }
        let allowed_keys: Option<&[&str]> = match sec.as_str() {
            "advisories" => Some(ALLOWED_ADVISORIES_KEYS),
            "licenses" => Some(ALLOWED_LICENSES_KEYS),
            "bans" => Some(ALLOWED_BANS_KEYS),
            "sources" => Some(ALLOWED_SOURCES_KEYS),
            "sources.allow-org" => None,
            _ => {
                errs.push(format!(
                    "deny.toml 에 허용되지 않은 섹션 `[{sec}]` 가 있음 (정책 약화·우회 fail-closed 차단, #1108)"
                ));
                continue;
            }
        };
        if let Some(allowed) = allowed_keys {
            for k in kvs.keys() {
                if sec == "sources" && k.starts_with("allow-org.") {
                    continue;
                }
                if !allowed.contains(&k.as_str()) {
                    errs.push(format!(
                        "deny.toml [{sec}] 에 허용되지 않은 미지 키 `{k}` 가 있음 (정책 약화·오타 fail-closed 차단, #1108)"
                    ));
                }
            }
        }
    }

    // 1. [advisories]
    if int_field(&doc, "advisories", "version") != Some(2) {
        errs.push("deny.toml [advisories] 에 version = 2 가 없음".to_string());
    }
    if let Some(adv_sec) = doc.sections.get("advisories") {
        if let Some(v) = adv_sec.get("db-path") {
            if val_str(v).map(str::trim).unwrap_or("").is_empty() {
                errs.push("deny.toml [advisories] db-path 는 비어 있지 않은 문자열이어야 함".to_string());
            }
        }
        if let Some(v) = adv_sec.get("db-urls") {
            let valid_rustsec_only = match v {
                TomlVal::Array(urls) if !urls.is_empty() => urls.iter().all(|u| {
                    val_str(u)
                        .map(normalize_url)
                        .is_some_and(|nu| nu == "https://github.com/rustsec/advisory-db")
                }),
                _ => false,
            };
            if !valid_rustsec_only {
                errs.push(
                    "deny.toml [advisories] db-urls 는 공식 rustsec/advisory-db 만 허용됨 (임의 DB 교체 차단, #1108)"
                        .to_string(),
                );
            }
        }
    }
    if str_field(&doc, "advisories", "yanked") != Some("deny") {
        errs.push(
            "deny.toml [advisories] 에 yanked = \"deny\" 가 없음 (기본 warn 침묵 통과 방지, #1108)"
                .to_string(),
        );
    }
    if str_field(&doc, "advisories", "unmaintained") != Some("all") {
        errs.push(
            "deny.toml [advisories] 에 unmaintained = \"all\" 이 없음 (기본 workspace 전이 의존성 침묵 통과 방지, #1108)"
                .to_string(),
        );
    }
    if str_field(&doc, "advisories", "unsound") != Some("all") {
        errs.push(
            "deny.toml [advisories] 에 unsound = \"all\" 이 없음 (기본 workspace 전이 의존성 침묵 통과 방지, #1108)"
                .to_string(),
        );
    }
    if str_field(&doc, "advisories", "unused-ignored-advisory") != Some("deny") {
        errs.push(
            "deny.toml [advisories] 에 unused-ignored-advisory = \"deny\" 가 없음".to_string(),
        );
    }
    if let Some(adv_sec) = doc.sections.get("advisories") {
        if let Some(v) = adv_sec.get("disable-yank-checking") {
            if v != &TomlVal::Bool(false) {
                errs.push(
                    "deny.toml [advisories] 에 disable-yank-checking 활성화는 금지됨".to_string(),
                );
            }
        }
        if let Some(v) = adv_sec.get("ignore-expiry") {
            if v != &TomlVal::Bool(false) {
                errs.push("deny.toml [advisories] ignore-expiry 우회 설정 금지".to_string());
            }
        }
    }

    let lock_pkg_names: BTreeSet<&str> = lock_pkgs
        .iter()
        .filter(|p| !p.name.is_empty())
        .map(|p| p.name.as_str())
        .collect();

    if let Some(ignore_val) = doc.sections.get("advisories").and_then(|s| s.get("ignore")) {
        match ignore_val {
            TomlVal::Array(items) => {
                let mut seen_ids: BTreeSet<String> = BTreeSet::new();
                for (idx, item) in items.iter().enumerate() {
                    let TomlVal::Table(tbl) = item else {
                        errs.push(format!(
                            "deny.toml [advisories] ignore[{idx}] 는 id·expiry·allow·reason 인라인 표여야 함"
                        ));
                        continue;
                    };
                    for ik in tbl.keys() {
                        if !["id", "expiry", "allow", "reason"].contains(&ik.as_str()) {
                            errs.push(format!(
                                "deny.toml [advisories] ignore[{idx}] 에 허용되지 않은 미지 키 `{ik}` 가 있음 (#1108)"
                            ));
                        }
                    }
                    let id = tbl.get("id").and_then(val_str).unwrap_or("").trim();
                    if id.is_empty() || (!id.starts_with("RUSTSEC-") && !id.starts_with("GHSA-")) {
                        errs.push(format!(
                            "deny.toml [advisories] ignore[{idx}] 의 id({id:?})가 유효한 RUSTSEC-/GHSA- 식별자가 아님"
                        ));
                    } else if !seen_ids.insert(id.to_string()) {
                        errs.push(format!("deny.toml [advisories] ignore 에 중복된 id: {id}"));
                    }
                    let label = if id.is_empty() {
                        format!("ignore[{idx}]")
                    } else {
                        id.to_string()
                    };

                    let expiry_raw = tbl.get("expiry").and_then(val_str).unwrap_or("").trim();
                    match parse_strict_iso_date(expiry_raw) {
                        Some(exp_date) => {
                            if let Some(today_date) = today {
                                if exp_date < today_date {
                                    errs.push(format!(
                                        "deny.toml [advisories] {label} 의 만료일({expiry_raw})이 기준일({today_date})을 경과함"
                                    ));
                                }
                            }
                        }
                        None => errs.push(format!(
                            "deny.toml [advisories] {label} 에 유효한 YYYY-MM-DD expiry 가 없음({expiry_raw:?})"
                        )),
                    }

                    let reason = tbl.get("reason").and_then(val_str).unwrap_or("").trim();
                    if reason.is_empty() {
                        errs.push(format!(
                            "deny.toml [advisories] {label} 에 비어 있지 않은 reason 이 없음"
                        ));
                    }

                    match tbl.get("allow") {
                        Some(TomlVal::Array(allow_list)) if !allow_list.is_empty() => {
                            for a in allow_list {
                                let Some(spec) = val_str(a).map(str::trim) else {
                                    errs.push(format!(
                                        "deny.toml [advisories] {label} 의 allow 항목이 문자열이 아님"
                                    ));
                                    continue;
                                };
                                if spec.is_empty() || spec.contains('*') {
                                    errs.push(format!(
                                        "deny.toml [advisories] {label} 의 allow 항목({spec:?})이 비어 있거나 와일드카드를 포함함"
                                    ));
                                    continue;
                                }
                                let crate_name = spec
                                    .split(['@', ':', ' '])
                                    .next()
                                    .unwrap_or("")
                                    .trim();
                                if lock_exists && !lock_pkg_names.contains(crate_name) {
                                    errs.push(format!(
                                        "deny.toml [advisories] {label} 의 allow 크레이트({crate_name})가 Cargo.lock 에 없음"
                                    ));
                                }
                            }
                        }
                        _ => errs.push(format!(
                            "deny.toml [advisories] {label} 에 직접 의존 크레이트를 고정하는 비어 있지 않은 allow 배열이 없음"
                        )),
                    }
                }
            }
            _ => errs.push("deny.toml [advisories] ignore 값이 배열이 아님".to_string()),
        }
    }

    // 2. [licenses]
    if str_field(&doc, "licenses", "unused-allowed-license") != Some("deny") {
        errs.push("deny.toml [licenses] 에 unused-allowed-license = \"deny\" 가 없음".to_string());
    }
    match doc.sections.get("licenses").and_then(|s| s.get("allow")) {
        Some(TomlVal::Array(items))
            if !items.is_empty()
                && items
                    .iter()
                    .all(|v| val_str(v).is_some_and(|s| !s.trim().is_empty())) => {}
        _ => errs
            .push("deny.toml [licenses] 에 비어 있지 않은 allow 라이선스 목록이 없음".to_string()),
    }
    if let Some(th) = num_field(&doc, "licenses", "confidence-threshold") {
        if !(0.8..=1.0).contains(&th) {
            errs.push(format!(
                "deny.toml [licenses] confidence-threshold({th})는 0.8..=1.0 범위여야 함"
            ));
        }
    }

    // 3. [bans]
    if str_field(&doc, "bans", "wildcards") != Some("deny") {
        errs.push(
            "deny.toml [bans] 에 wildcards = \"deny\" 가 없음 (기본 allow 침묵 통과 방지, #1108)"
                .to_string(),
        );
    }
    if bool_field(&doc, "bans", "allow-wildcard-paths") != Some(true) {
        errs.push("deny.toml [bans] 에 allow-wildcard-paths = true 가 없음".to_string());
    }
    if !matches!(
        str_field(&doc, "bans", "multiple-versions"),
        Some("deny" | "warn")
    ) {
        errs.push(
            "deny.toml [bans] multiple-versions 는 \"deny\" 또는 \"warn\" 이어야 함".to_string(),
        );
    }
    if let Some(v) = doc.sections.get("bans").and_then(|s| s.get("highlight")) {
        if !matches!(val_str(v), Some("all" | "lowest-version" | "simplest-path")) {
            errs.push(
                "deny.toml [bans] highlight 는 \"all\", \"lowest-version\", \"simplest-path\" 중 하나여야 함"
                    .to_string(),
            );
        }
    }

    // 4. [sources]
    if str_field(&doc, "sources", "unknown-registry") != Some("deny") {
        errs.push("deny.toml [sources] 에 unknown-registry = \"deny\" 가 없음".to_string());
    }
    if str_field(&doc, "sources", "unknown-git") != Some("deny") {
        errs.push("deny.toml [sources] 에 unknown-git = \"deny\" 가 없음".to_string());
    }
    let req_git_spec = str_field(&doc, "sources", "required-git-spec");
    if !matches!(req_git_spec, Some("tag" | "rev")) {
        errs.push(
            "deny.toml [sources] 에 required-git-spec = \"tag\"(또는 \"rev\") 가 없음".to_string(),
        );
    }
    if str_field(&doc, "sources", "unused-allowed-source") != Some("deny") {
        errs.push("deny.toml [sources] 에 unused-allowed-source = \"deny\" 가 없음".to_string());
    }
    if let Some(org_sec) = doc.sections.get("sources.allow-org") {
        for (prov, v) in org_sec {
            if !matches!(v, TomlVal::Array(a) if a.is_empty()) {
                errs.push(format!(
                    "deny.toml [sources.allow-org] {prov} 조직 단위 광역 허용은 금지됨(allow-git 명시 열거만 사용)"
                ));
            }
        }
    }
    if let Some(src_sec) = doc.sections.get("sources") {
        for (k, v) in src_sec {
            if k == "allow-org" || k.starts_with("allow-org.") {
                let empty_ok = match v {
                    TomlVal::Array(a) => a.is_empty(),
                    TomlVal::Table(t) => t
                        .values()
                        .all(|iv| matches!(iv, TomlVal::Array(a) if a.is_empty())),
                    _ => false,
                };
                if !empty_ok {
                    errs.push(
                        "deny.toml [sources] allow-org 조직 단위 광역 허용은 금지됨(allow-git 명시 열거만 사용)"
                            .to_string(),
                    );
                }
            }
        }
    }

    let mut allow_registries: BTreeSet<String> = BTreeSet::new();
    match doc
        .sections
        .get("sources")
        .and_then(|s| s.get("allow-registry"))
    {
        Some(TomlVal::Array(items)) => {
            for item in items {
                match val_str(item).map(normalize_url) {
                    Some(u) if !u.is_empty() => {
                        if !allow_registries.insert(u.clone()) {
                            errs.push(format!("deny.toml [sources] allow-registry 중복 항목: {u}"));
                        }
                    }
                    _ => errs.push(
                        "deny.toml [sources] allow-registry 에 비문자열 또는 빈 URL 이 있음"
                            .to_string(),
                    ),
                }
            }
            if !lock_exists && items.is_empty() {
                errs.push(
                    "Cargo.lock 이 없을 때 deny.toml [sources] 에 비어 있지 않은 allow-registry 가 없음"
                        .to_string(),
                );
            }
        }
        _ => errs.push("deny.toml [sources] 에 allow-registry 배열이 없음".to_string()),
    }

    let mut allow_gits: BTreeSet<String> = BTreeSet::new();
    match doc.sections.get("sources").and_then(|s| s.get("allow-git")) {
        Some(TomlVal::Array(items)) => {
            for item in items {
                match val_str(item).map(normalize_url) {
                    Some(u) if !u.is_empty() => {
                        if !allow_gits.insert(u.clone()) {
                            errs.push(format!("deny.toml [sources] allow-git 중복 항목: {u}"));
                        }
                    }
                    _ => errs.push(
                        "deny.toml [sources] allow-git 에 비문자열 또는 빈 URL 이 있음".to_string(),
                    ),
                }
            }
        }
        _ => errs.push("deny.toml [sources] 에 allow-git 배열이 없음".to_string()),
    }

    if lock_exists {
        let mut lock_registries: BTreeSet<String> = BTreeSet::new();
        let mut lock_gits: BTreeSet<String> = BTreeSet::new();
        for pkg in lock_pkgs {
            let Some(src) = pkg.source.as_deref() else {
                continue;
            };
            if let Some(reg) = src.strip_prefix("registry+") {
                lock_registries.insert(normalize_url(reg));
            } else if src.starts_with("git+") {
                match lock_git_source_has_tag_or_rev_spec(src, req_git_spec) {
                    Ok(norm_u) => {
                        lock_gits.insert(norm_u);
                    }
                    Err(e) => errs.push(e),
                }
            } else {
                errs.push(format!(
                    "Cargo.lock 패키지 {} 에 허용되지 않은 출처 스킴: {src}",
                    pkg.name
                ));
            }
        }
        for reg in &lock_registries {
            if !allow_registries.contains(reg) {
                errs.push(format!(
                    "Cargo.lock 레지스트리 출처 {reg} 가 deny.toml [sources] allow-registry 에 없음"
                ));
            }
        }
        for ar in &allow_registries {
            if !lock_registries.contains(ar) {
                errs.push(format!(
                    "deny.toml [sources] allow-registry 에 Cargo.lock 미사용 출처 {ar} 가 남아 있음"
                ));
            }
        }
        for gu in &lock_gits {
            if !allow_gits.contains(gu) {
                errs.push(format!(
                    "Cargo.lock git 출처 {gu} 가 deny.toml [sources] allow-git 에 없음"
                ));
            }
        }
        for ag in &allow_gits {
            if !lock_gits.contains(ag) {
                errs.push(format!(
                    "deny.toml [sources] allow-git 에 Cargo.lock 미사용 출처 {ag} 가 남아 있음"
                ));
            }
        }
    }
}

fn rel_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let s = rel.to_string_lossy().replace('\\', "/");
    if s.is_empty() {
        ".".to_string()
    } else {
        s
    }
}

/// 저장소 루트 하나를 검사해 위반 사유 목록을 돌려준다(빈 목록이면 통과, 시스템 시계 미의존 `INV-06`).
#[allow(dead_code)]
pub fn check_root(root: &Path) -> Vec<String> {
    check_root_with_today(root, None)
}

/// 기준일 `today`(`Some(date)` 이면 `deny.toml` `ignore.expiry < date` 만료 경과도 함께 거부)로 저장소 루트를 검사한다.
pub fn check_root_with_today(root: &Path, today: Option<NaiveDate>) -> Vec<String> {
    let mut errs: Vec<String> = Vec::new();

    // 1. 루트 매니페스트와 워크스페이스 의존성.
    let root_doc = match fs::read_to_string(root.join("Cargo.toml")) {
        Ok(text) => match parse_manifest(&text) {
            Ok(doc) => Some(doc),
            Err(e) => {
                errs.push(format!("루트 Cargo.toml 파싱 실패: {e}"));
                None
            }
        },
        Err(e) => {
            errs.push(format!("루트 Cargo.toml 을 읽지 못함: {e}"));
            None
        }
    };
    let mut ws_deps: BTreeMap<String, DepSpec> = BTreeMap::new();
    if let Some(doc) = &root_doc {
        if !doc.sections.contains_key("workspace") {
            errs.push("루트 Cargo.toml 에 [workspace] 가 없음".to_string());
        }
        match collect_deps(doc, "workspace.dependencies") {
            Ok(deps) => ws_deps = deps,
            Err(e) => errs.push(format!("[workspace.dependencies] 파싱 실패: {e}")),
        }
        for key in ROOT_RELEASE_CHECKS {
            if bool_field(doc, "profile.release", key) != Some(true) {
                errs.push(format!(
                    "[profile.release] 에 {key} = true 가 없음 (검사와 배포의 산술·단언 의미가 갈린다)"
                ));
            }
        }
    }

    // 2. 루트 Cargo.lock 과 멤버의 죽은 Cargo.lock.
    let (lock_exists, lock_pkgs) = match fs::read_to_string(root.join("Cargo.lock")) {
        Ok(text) => (true, parse_lock(&text)),
        Err(_) => {
            errs.push("워크스페이스 루트 Cargo.lock 이 없음".to_string());
            (false, Vec::new())
        }
    };

    // 3. rust-toolchain.toml 채널 고정.
    match fs::read_to_string(root.join("rust-toolchain.toml")) {
        Ok(text) => match parse_manifest(&text) {
            Ok(doc) => {
                let channel = str_field(&doc, "toolchain", "channel").unwrap_or("").trim();
                if channel.is_empty() {
                    errs.push("rust-toolchain.toml 에 channel 이 없음".to_string());
                }
            }
            Err(e) => errs.push(format!("rust-toolchain.toml 파싱 실패: {e}")),
        },
        Err(_) => errs.push("rust-toolchain.toml 없음".to_string()),
    }

    // 4. repos.lock.json (고정 저장소 판·커밋).
    let repos_lock: Option<Value> = match fs::read_to_string(root.join("repos.lock.json")) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) => Some(v),
            Err(e) => {
                errs.push(format!("repos.lock.json 파싱 실패: {e}"));
                None
            }
        },
        Err(_) => {
            errs.push("repos.lock.json 없음".to_string());
            None
        }
    };

    // 5. 워크스페이스 멤버.
    let crates_dir = root.join("crates");
    let mut member_dirs: Vec<PathBuf> = Vec::new();
    match fs::read_dir(&crates_dir) {
        Ok(rd) => {
            for entry in rd {
                match entry {
                    Ok(e) => {
                        let p = e.path();
                        // is_dir() 는 stat 실패(끊긴 심볼릭 링크·권한 오류)를 false 로 삼켜
                        // 조용히 건너뛰므로 metadata 오류를 errs 에 기록한다 (INV-03).
                        match fs::metadata(&p) {
                            Ok(meta) if meta.is_dir() => member_dirs.push(p),
                            Ok(_) => {}
                            Err(err) => {
                                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("?");
                                errs.push(format!(
                                    "crates/ 항목 메타데이터 읽기 실패 ({name}): {err}"
                                ));
                            }
                        }
                    }
                    Err(e) => errs.push(format!("crates/ 디렉터리 항목 읽기 실패: {e}")),
                }
            }
            member_dirs.sort();
        }
        Err(_) => errs.push("crates/ 디렉터리가 없음".to_string()),
    }
    if member_dirs.is_empty() && crates_dir.is_dir() {
        errs.push("crates/* 워크스페이스 멤버가 없음".to_string());
    }

    // 의존성 이름 → (멤버, 유효 피처 선언) 목록.
    let mut member_deps: BTreeMap<String, Vec<(String, DepSpec)>> = BTreeMap::new();
    // git 의존성 url → (선언한 곳, tag, rev).
    type GitRef = (String, String, String, Option<String>, Option<String>);
    let mut git_refs: Vec<GitRef> = Vec::new();

    for dir in &member_dirs {
        let rel = rel_path(root, dir);
        let lock = dir.join("Cargo.lock");
        if fs::symlink_metadata(&lock).is_ok() {
            errs.push(format!(
                "워크스페이스 멤버의 죽은 Cargo.lock 이 남아 있음: {rel}/Cargo.lock"
            ));
        }
        let manifest_path = dir.join("Cargo.toml");
        let text = match fs::read_to_string(&manifest_path) {
            Ok(t) => t,
            Err(_) => {
                errs.push(format!("{rel}/Cargo.toml 이 없음"));
                continue;
            }
        };
        let doc = match parse_manifest(&text) {
            Ok(d) => d,
            Err(e) => {
                errs.push(format!("{rel}/Cargo.toml 파싱 실패: {e}"));
                continue;
            }
        };
        let name = str_field(&doc, "package", "name")
            .map(String::from)
            .unwrap_or_else(|| rel.clone());
        if bool_field(&doc, "package", "publish") != Some(false) {
            errs.push(format!("{rel}: 패키지 {name} 에 publish = false 가 없음"));
        }
        if str_field(&doc, "package", "rust-version")
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            errs.push(format!("{rel}: 패키지 {name} 에 rust-version 이 없음"));
        }
        for field in ["description", "license"] {
            if str_field(&doc, "package", field)
                .unwrap_or("")
                .trim()
                .is_empty()
            {
                errs.push(format!("{rel}: 패키지 {name} 에 {field} 가 없음"));
            }
        }
        if bool_field(&doc, "package", "autobins") != Some(false) {
            errs.push(format!(
                "{rel}: 패키지 {name} 에 autobins = false 가 없음 (타깃 자동 발견으로 바이너리가 늘 수 있음)"
            ));
        }

        for dep_sec in member_dep_sections(&doc) {
            let deps = match collect_deps(&doc, &dep_sec) {
                Ok(d) => d,
                Err(e) => {
                    errs.push(format!("{rel}: [{dep_sec}] 파싱 실패: {e}"));
                    continue;
                }
            };
            let sec_where = format!("{rel} [{dep_sec}]");
            for (dep, spec) in deps {
                check_dep_version_pin(&sec_where, &dep, &spec, &mut errs);
                let effective = if spec.workspace {
                    match ws_deps.get(&dep) {
                        Some(base) => {
                            let mut merged = base.clone();
                            merged.features.extend(spec.features.iter().cloned());
                            merged
                        }
                        None => {
                            errs.push(format!(
                                "{rel}: {dep} 이 workspace = true 인데 [workspace.dependencies] 에 없음"
                            ));
                            spec.clone()
                        }
                    }
                } else {
                    spec.clone()
                };
                if let Some(git) = &effective.git {
                    if let Some(branch) = &effective.branch {
                        errs.push(format!(
                            "{rel}: git 의존성 {dep} 이 가변 branch = \"{branch}\" 로 고정됨 (tag 또는 rev 를 쓴다)"
                        ));
                    }
                    if effective.tag.is_none() && effective.rev.is_none() {
                        errs.push(format!("{rel}: git 의존성 {dep} 에 tag 또는 rev 가 없음"));
                    }
                    if effective.tag.is_some() && effective.rev.is_some() {
                        errs.push(format!(
                            "{rel}: git 의존성 {dep} 에 tag 와 rev 가 함께 있음 (하나만 고정한다)"
                        ));
                    }
                    git_refs.push((
                        name.clone(),
                        rel.clone(),
                        normalize_url(git),
                        effective.tag.clone(),
                        effective.rev.clone(),
                    ));
                }
                member_deps
                    .entry(dep)
                    .or_default()
                    .push((format!("{rel} ({name})"), effective));
            }
        }
    }

    // 6. 같은 의존성의 피처 선언이 크레이트마다 같은지.
    for (dep, decls) in &member_deps {
        let sig = |spec: &DepSpec| -> String {
            let features: Vec<&str> = spec.features.iter().map(String::as_str).collect();
            format!(
                "default-features={} features=[{}]",
                spec.default_features,
                features.join(", ")
            )
        };
        let first = sig(&decls[0].1);
        if decls.iter().any(|(_, s)| sig(s) != first) {
            let parts: Vec<String> = decls
                .iter()
                .map(|(who, s)| format!("{who}: {}", sig(s)))
                .collect();
            errs.push(format!(
                "의존성 {dep} 의 피처 선언이 크레이트마다 다름: {}",
                parts.join(" / ")
            ));
        }
    }

    // 7. git 고정 태그·커밋이 Cargo.lock·repos.lock.json 과 같은지.
    let mut seen_ref: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
    for (_, rel, url, tag, rev) in &git_refs {
        let entry = seen_ref
            .entry(url.clone())
            .or_insert_with(|| (tag.clone(), rev.clone()));
        if &entry.0 != tag || &entry.1 != rev {
            errs.push(format!(
                "{rel}: git 의존성 {url} 의 고정({tag:?}/{rev:?})이 다른 선언({:?}/{:?})과 다름",
                entry.0, entry.1
            ));
        }
    }
    for (url, (tag, rev)) in &seen_ref {
        let matched: Vec<&LockPkg> = lock_pkgs
            .iter()
            .filter(|p| {
                p.source
                    .as_deref()
                    .and_then(parse_git_source)
                    .map(|(u, _, _)| &u == url)
                    .unwrap_or(false)
            })
            .collect();
        if matched.is_empty() {
            errs.push(format!(
                "Cargo.lock 에 git 의존성 {url} 항목이 없음 (워크스페이스 루트 lock 으로 다시 잠근다)"
            ));
            continue;
        }
        let mut lock_tag: Option<String> = None;
        let mut lock_revs: BTreeSet<String> = BTreeSet::new();
        for p in &matched {
            if let Some((_, t, r)) = p.source.as_deref().and_then(parse_git_source) {
                if t.is_some() {
                    lock_tag = t;
                }
                if let Some(r) = r {
                    lock_revs.insert(r);
                }
            }
        }
        if let Some(tag) = tag {
            if lock_tag.as_deref() != Some(tag.as_str()) {
                errs.push(format!(
                    "Cargo.lock 의 {url} 태그({lock_tag:?})가 선언한 태그({tag})와 다름"
                ));
            }
        }
        if lock_revs.len() != 1 {
            errs.push(format!(
                "Cargo.lock 의 {url} 커밋이 하나로 고정되지 않음: {:?}",
                lock_revs
            ));
            continue;
        }
        let locked_rev = lock_revs.into_iter().next().unwrap_or_default();
        if let Some(rev) = rev {
            if !locked_rev.starts_with(rev) {
                errs.push(format!(
                    "Cargo.lock 의 {url} 커밋({locked_rev})이 선언한 rev({rev})와 다름"
                ));
            }
        }
        if let Some(repos) = &repos_lock {
            if let Some(obj) = repos.get("repos").and_then(Value::as_object) {
                for (name, info) in obj {
                    let repo_url = info.get("url").and_then(Value::as_str).unwrap_or("");
                    if normalize_url(repo_url) != *url {
                        continue;
                    }
                    let repo_tag = info.get("tag").and_then(Value::as_str);
                    let repo_rev = info.get("rev").and_then(Value::as_str).unwrap_or("");
                    if let Some(tag) = tag {
                        if repo_tag != Some(tag.as_str()) {
                            errs.push(format!(
                                "repos.lock.json {name}: 태그({repo_tag:?})가 Cargo.toml 의 태그({tag})와 다름"
                            ));
                        }
                    }
                    if repo_rev != locked_rev {
                        errs.push(format!(
                            "repos.lock.json {name}: 커밋({repo_rev})이 Cargo.lock 커밋({locked_rev})과 다름"
                        ));
                    }
                }
            }
        }
    }

    // 8. [workspace.dependencies] 의 버전 와일드카드 및 git 선언 규칙을 본다.
    for (dep, spec) in &ws_deps {
        check_dep_version_pin("[workspace.dependencies]", dep, spec, &mut errs);
        if let Some(git) = &spec.git {
            if spec.tag.is_none() && spec.rev.is_none() {
                errs.push(format!(
                    "[workspace.dependencies] {dep} ({git}) 에 tag 또는 rev 가 없음"
                ));
            }
            if spec.branch.is_some() {
                errs.push(format!(
                    "[workspace.dependencies] {dep} 이 branch 로 고정됨 (tag 또는 rev 를 쓴다)"
                ));
            }
        }
    }

    // 9. deny.toml 거부 수준·만료일·출처 정합 검사 (#1108).
    check_deny_toml(root, lock_exists, &lock_pkgs, today, &mut errs);

    errs
}

fn usage() {
    eprintln!("usage: klaw-tools supply-chain-check [--root DIR]");
}

pub fn run(args: &[String]) -> i32 {
    let mut root = PathBuf::from(".");
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("supply-chain-check: --root 에 값이 없음");
                    usage();
                    return 2;
                };
                root = PathBuf::from(v);
            }
            "-h" | "--help" => {
                usage();
                return 0;
            }
            other => {
                eprintln!("supply-chain-check: 알 수 없는 인자: {other}");
                usage();
                return 2;
            }
        }
        i += 1;
    }
    let today = match std::env::var("KLAW_SUPPLY_CHAIN_TODAY") {
        Ok(raw) => match parse_strict_iso_date(raw.trim()) {
            Some(d) => d,
            None => {
                eprintln!(
                    "FAIL: KLAW_SUPPLY_CHAIN_TODAY 환경변수가 유효한 YYYY-MM-DD 날짜가 아님: {raw:?}"
                );
                return 1;
            }
        },
        Err(_) => chrono::Utc::now().date_naive(),
    };
    let errs = check_root_with_today(&root, Some(today));
    if errs.is_empty() {
        println!("SUPPLY CHAIN OK");
        0
    } else {
        for e in &errs {
            eprintln!("FAIL: {e}");
        }
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIT_URL: &str = "https://github.com/klaw-lean4/klaw-ingest";
    const GIT_SHA: &str = "d97f26cc2f6849d2defad3a63bb6b5824ff64af8";

    struct Tree {
        root: PathBuf,
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn write(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, body).unwrap();
    }

    fn root_manifest() -> String {
        format!(
            "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"2\"\n\n\
             [workspace.dependencies]\n\
             klaw-xml = {{ git = \"{GIT_URL}\", tag = \"v0.1.0\" }}\n\
             serde_json = {{ version = \"1\", features = [\"preserve_order\", \"arbitrary_precision\", \"raw_value\"] }}\n\
             regex = {{ version = \"1\", default-features = false, features = [\"std\", \"perf\", \"unicode-perl\", \"unicode-case\"] }}\n\n\
             [profile.release]\noverflow-checks = true\ndebug-assertions = true\n"
        )
    }

    fn member_manifest(name: &str, deps: &str) -> String {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
             rust-version = \"1.100\"\npublish = false\ndescription = \"test crate\"\n\
             license = \"Apache-2.0\"\nautobins = false\n\n\
             [[bin]]\nname = \"{name}\"\npath = \"src/main.rs\"\n\n\
             [dependencies]\n{deps}"
        )
    }

    fn lockfile() -> String {
        format!(
            "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n\n\
             [[package]]\nname = \"klaw-xml\"\nversion = \"0.1.0\"\n\
             source = \"git+{GIT_URL}?tag=v0.1.0#{GIT_SHA}\"\n\n\
             [[package]]\nname = \"serde_json\"\nversion = \"1.0.157\"\n\
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
        )
    }

    fn repos_lock() -> String {
        format!(
            "{{\n  \"schema\": 1,\n  \"repos\": {{\n    \"klaw-ingest\": {{\n      \"url\": \"{GIT_URL}.git\",\n      \"tag\": \"v0.1.0\",\n      \"rev\": \"{GIT_SHA}\",\n      \"bins\": [\"klaw-xml\"]\n    }}\n  }}\n}}\n"
        )
    }

    fn deny_toml() -> String {
        format!(
            "[advisories]\n\
             db-path = \"~/.cargo/advisory-db\"\n\
             db-urls = [\"https://github.com/rustsec/advisory-db.git\"]\n\
             version = 2\n\
             yanked = \"deny\"\n\
             unmaintained = \"all\"\n\
             unsound = \"all\"\n\
             unused-ignored-advisory = \"deny\"\n\
             ignore = [\n\
               {{ id = \"RUSTSEC-2026-0194\", expiry = \"2027-03-21\", allow = [\"klaw-xml\"], reason = \"fixture test advisory\" }},\n\
             ]\n\n\
             [licenses]\n\
             unused-allowed-license = \"deny\"\n\
             allow = [\"MIT\", \"Apache-2.0\"]\n\
             confidence-threshold = 0.8\n\n\
             [bans]\n\
             multiple-versions = \"warn\"\n\
             wildcards = \"deny\"\n\
             allow-wildcard-paths = true\n\
             highlight = \"all\"\n\n\
             [sources]\n\
             unknown-registry = \"deny\"\n\
             unknown-git = \"deny\"\n\
             required-git-spec = \"tag\"\n\
             unused-allowed-source = \"deny\"\n\
             allow-registry = [\"https://github.com/rust-lang/crates.io-index\"]\n\
             allow-git = [\"{GIT_URL}\"]\n"
        )
    }

    const TOOLCHAIN: &str =
        "[toolchain]\nchannel = \"1.100.1\"\ncomponents = [\"rustfmt\", \"clippy\"]\n";

    fn valid_tree(tag: &str) -> Tree {
        let root =
            std::env::temp_dir().join(format!("klaw_supply_921_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        write(&root, "Cargo.toml", &root_manifest());
        write(&root, "Cargo.lock", &lockfile());
        write(&root, "repos.lock.json", &repos_lock());
        write(&root, "rust-toolchain.toml", TOOLCHAIN);
        write(&root, "deny.toml", &deny_toml());
        let deps =
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n";
        write(&root, "crates/a/Cargo.toml", &member_manifest("a", deps));
        write(&root, "crates/b/Cargo.toml", &member_manifest("b", deps));
        Tree { root }
    }

    fn has_err(errs: &[String], needles: &[&str]) -> bool {
        errs.iter().any(|e| needles.iter().all(|n| e.contains(n)))
    }

    #[test]
    fn issue_921_valid_fixture_has_no_errors() {
        let tree = valid_tree("valid");
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_dead_member_lock_is_reported() {
        let tree = valid_tree("deadlock");
        write(&tree.root, "crates/a/Cargo.lock", "version = 4\n");
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["죽은 Cargo.lock", "crates/a/Cargo.lock"]),
            "멤버 Cargo.lock 을 잡아야 한다: {errs:?}"
        );
        // 음성 대조: 멤버 lock 이 없으면 같은 검사에 걸리지 않는다.
        fs::remove_file(tree.root.join("crates/a/Cargo.lock")).unwrap();
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_root_lock_is_required() {
        let tree = valid_tree("rootlock");
        fs::remove_file(tree.root.join("Cargo.lock")).unwrap();
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["루트 Cargo.lock"]), "{errs:?}");
        // 음성 대조: 루트 lock 이 있으면 통과한다.
        write(&tree.root, "Cargo.lock", &lockfile());
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_serde_json_feature_divergence_is_reported() {
        let tree = valid_tree("serde_json");
        // klaw-tools 처럼 serde_json 을 피처 없이 따로 선언하면 전체 빌드와 -p 빌드의 Map 의미가 갈린다.
        write(
            &tree.root,
            "crates/b/Cargo.toml",
            &member_manifest(
                "b",
                "klaw-xml.workspace = true\nserde_json = \"1\"\nregex.workspace = true\n",
            ),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["serde_json", "피처 선언이", "crates/b (b)"]),
            "{errs:?}"
        );
        // 음성 대조: 선언을 workspace 로 맞추면 통과한다.
        write(
            &tree.root,
            "crates/b/Cargo.toml",
            &member_manifest(
                "b",
                "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n",
            ),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_regex_feature_divergence_is_reported() {
        let tree = valid_tree("regex");
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest(
                "a",
                "klaw-xml.workspace = true\nserde_json.workspace = true\n\
                 regex = { version = \"1\", default-features = false, features = [\"std\", \"perf\", \"unicode-perl\"] }\n",
            ),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["regex", "피처 선언이"]), "{errs:?}");
    }

    #[test]
    fn issue_921_git_branch_pin_is_reported() {
        let tree = valid_tree("branch");
        write(
            &tree.root,
            "Cargo.toml",
            &root_manifest().replace(
                "klaw-xml = { git = \"https://github.com/klaw-lean4/klaw-ingest\", tag = \"v0.1.0\" }",
                "klaw-xml = { git = \"https://github.com/klaw-lean4/klaw-ingest\", branch = \"main\" }",
            ),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["branch", "klaw-xml"]), "{errs:?}");
        assert!(has_err(&errs, &["tag 또는 rev"]), "{errs:?}");
    }

    #[test]
    fn issue_921_lock_and_repos_lock_commit_mismatch_is_reported() {
        let tree = valid_tree("revmismatch");
        write(
            &tree.root,
            "repos.lock.json",
            &repos_lock().replace(GIT_SHA, &"a".repeat(40)),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["repos.lock.json", "klaw-ingest", "다름"]),
            "{errs:?}"
        );
        // 음성 대조: 같은 커밋이면 통과한다.
        write(&tree.root, "repos.lock.json", &repos_lock());
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_lock_tag_mismatch_is_reported() {
        let tree = valid_tree("tagmismatch");
        write(
            &tree.root,
            "Cargo.lock",
            &lockfile().replace("?tag=v0.1.0#", "?tag=v0.2.0#"),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["Cargo.lock", "태그"]), "{errs:?}");
    }

    #[test]
    fn issue_921_publish_false_is_required() {
        let tree = valid_tree("publish");
        let body = member_manifest(
            "a",
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n",
        )
        .replace("publish = false\n", "");
        write(&tree.root, "crates/a/Cargo.toml", &body);
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["crates/a", "publish = false"]), "{errs:?}");
        // 음성 대조: publish = false 가 있으면 걸리지 않는다.
        let clean = member_manifest(
            "a",
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n",
        );
        write(&tree.root, "crates/a/Cargo.toml", &clean);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_rust_version_is_required() {
        let tree = valid_tree("rustver");
        let body = member_manifest(
            "a",
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n",
        )
        .replace("rust-version = \"1.100\"\n", "");
        write(&tree.root, "crates/a/Cargo.toml", &body);
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["crates/a", "rust-version"]), "{errs:?}");
    }

    #[test]
    fn issue_921_autobins_false_is_required() {
        let tree = valid_tree("autobins");
        let body = member_manifest(
            "a",
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n",
        )
        .replace("autobins = false\n", "");
        write(&tree.root, "crates/a/Cargo.toml", &body);
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/a", "autobins = false"]),
            "{errs:?}"
        );
    }

    #[test]
    fn issue_921_release_profile_hardening_is_required() {
        let tree = valid_tree("profile");
        write(
            &tree.root,
            "Cargo.toml",
            &root_manifest().replace("debug-assertions = true\n", ""),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["profile.release", "debug-assertions"]),
            "{errs:?}"
        );
        // false 로 끄는 것도 결함으로 본다.
        write(
            &tree.root,
            "Cargo.toml",
            &root_manifest().replace("overflow-checks = true", "overflow-checks = false"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["profile.release", "overflow-checks"]),
            "{errs:?}"
        );
        // 음성 대조: 둘 다 true 면 통과한다.
        write(&tree.root, "Cargo.toml", &root_manifest());
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_rust_toolchain_is_required() {
        let tree = valid_tree("toolchain");
        fs::remove_file(tree.root.join("rust-toolchain.toml")).unwrap();
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["rust-toolchain.toml"]), "{errs:?}");
        // 음성 대조: 채널이 있으면 통과한다.
        write(&tree.root, "rust-toolchain.toml", TOOLCHAIN);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_literal_string_hash_is_not_a_comment() {
        // 양성: 작은따옴표 리터럴 안의 #·=·괄호는 주석·구분자가 아니다.
        assert_eq!(strip_comment("name = 'a#b' # 주석"), "name = 'a#b' ");
        assert_eq!(parse_string("'a#b=c[d]'").unwrap(), "a#b=c[d]");
        assert!(balanced("['a]b', \"c\"]"));
        let (k, v) = split_key_val("'a=b' = 'c#d'").unwrap();
        assert_eq!((k.trim(), v.trim()), ("'a=b'", "'c#d'"));
        // 음성 대조: 따옴표 밖 # 는 여전히 주석이고, 닫히지 않은 리터럴은 오류다.
        assert_eq!(strip_comment("name = 'a' # 주석"), "name = 'a' ");
        assert!(parse_string("'a'b'").is_err());
        assert!(!balanced("['a]"));
    }

    #[test]
    fn issue_921_lock_other_sections_do_not_overwrite_package() {
        // 양성: [metadata] 의 name/source 가 마지막 패키지를 덮지 않는다.
        let pkgs = parse_lock(
            "[[package]]\nname = \"real\"\nsource = \"git+https://example.invalid/repo#abc\"\n\n[metadata]\nname = \"fake\"\nsource = \"git+https://example.invalid/other#def\"\n",
        );
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].name, "real");
        assert_eq!(
            pkgs[0].source.as_deref(),
            Some("git+https://example.invalid/repo#abc")
        );
        // 음성 대조: [[package]] 안의 값은 그대로 읽힌다.
        let pkgs = parse_lock("[[package]]\nname = \"a\"\n[[package]]\nname = \"b\"\n");
        assert_eq!(
            pkgs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
    }

    #[test]
    fn issue_921_literal_strings_parse_through_manifest_path() {
        // 양성: 실제 매니페스트 경로(parse_manifest → parse_value)에서 작은따옴표 리터럴을 읽는다.
        let doc = parse_manifest(
            "[package]\nname = 'klaw-tools'\nlicense = 'Apache-2.0'\n\
             keywords = ['rust', 'lean']\n\
             [dependencies]\nfoo = { version = '1', default-features = true }\n",
        )
        .expect("literal strings must parse through parse_manifest");
        assert_eq!(
            doc.sections["package"]["name"],
            TomlVal::Str("klaw-tools".to_string())
        );
        assert_eq!(
            doc.sections["package"]["keywords"],
            TomlVal::Array(vec![
                TomlVal::Str("rust".to_string()),
                TomlVal::Str("lean".to_string())
            ])
        );
        assert_eq!(
            doc.sections["dependencies"]["foo"],
            TomlVal::Table(BTreeMap::from([
                ("version".to_string(), TomlVal::Str("1".to_string())),
                ("default-features".to_string(), TomlVal::Bool(true)),
            ]))
        );
        // 음성 대조: 닫히지 않았거나 안에 따옴표가 남은 리터럴은 오류다.
        assert!(parse_value("'unterminated").is_err());
        assert!(parse_value("'a'b'").is_err());
        assert!(parse_manifest("[package]\nname = 'unterminated\n").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn issue_921_broken_crates_entry_is_reported() {
        // stat 실패한 crates/ 항목을 조용히 건너뛰지 않고 errs 에 기록한다 (INV-03).
        let tree = valid_tree("brokensymlink");
        std::os::unix::fs::symlink(
            tree.root.join("does-not-exist"),
            tree.root.join("crates/dangling"),
        )
        .unwrap();
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/ 항목", "dangling"]),
            "끊긴 심볼릭 링크 항목을 조용히 건너뛰면 안 된다: {errs:?}"
        );
        // 음성 대조: 정상 항목만 있으면 같은 검사에 걸리지 않는다.
        fs::remove_file(tree.root.join("crates/dangling")).unwrap();
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_repository_tree_passes() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let today = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let errs = check_root_with_today(&repo, Some(today));
        assert!(
            errs.is_empty(),
            "저장소 매니페스트 및 deny.toml 이 #921/#1108 검사를 통과해야 한다: {errs:?}"
        );
    }

    #[test]
    fn inv10_issue1108_wildcard_dependency_versions_rejected_across_sections() {
        // 1. 루트 [workspace.dependencies] 문자열 와일드카드 ("*", "1.*", "1.x") 거부
        let tree = valid_tree("wc_root");
        write(
            &tree.root,
            "Cargo.toml",
            &root_manifest().replace("[profile.release]", "flate2 = \"*\"\n\n[profile.release]"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["[workspace.dependencies]", "flate2", "와일드카드"]),
            "workspace.dependencies 문자열 '*' 를 잡아야 한다: {errs:?}"
        );

        write(
            &tree.root,
            "Cargo.toml",
            &root_manifest().replace("version = \"1\"", "version = \"*\""),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["[workspace.dependencies]", "와일드카드"]),
            "workspace.dependencies 인라인 표 '*' 를 잡아야 한다: {errs:?}"
        );

        write(
            &tree.root,
            "Cargo.toml",
            &root_manifest().replace("version = \"1\"", "version = \"1.*\""),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["[workspace.dependencies]", "1.*"]),
            "부분 와일드카드 '1.*' 도 잡아야 한다: {errs:?}"
        );

        write(
            &tree.root,
            "Cargo.toml",
            &root_manifest().replace("version = \"1\"", "version = \"1.x\""),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["[workspace.dependencies]", "1.x"]),
            "semver '1.x' 와일드카드도 잡아야 한다: {errs:?}"
        );
        write(&tree.root, "Cargo.toml", &root_manifest());
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 2. 멤버 [dependencies], [build-dependencies], [target.'cfg(unix)'.dev-dependencies] 와일드카드 및 무버전 암묵 '*' 거부
        let base_member = member_manifest(
            "a",
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n",
        );
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &format!("{base_member}\nflate2 = \"*\"\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/a [dependencies]", "flate2", "와일드카드"]),
            "{errs:?}"
        );

        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &format!("{base_member}\n[build-dependencies]\ncc = {{ default-features = false }}\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(
                &errs,
                &["crates/a [build-dependencies]", "cc", "암묵적 와일드카드"]
            ),
            "{errs:?}"
        );

        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &format!("{base_member}\n[target.'cfg(unix)'.dev-dependencies]\nlibc = \"*\"\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(
                &errs,
                &[
                    "crates/a [target.'cfg(unix)'.dev-dependencies]",
                    "libc",
                    "와일드카드"
                ]
            ),
            "{errs:?}"
        );

        // 양성 대조: 경로 의존성(`path = ...`, 버전 문자열 생략)과 명시 버전 범위는 정상 통과한다.
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &format!("{base_member}\nb = {{ path = \"../b\" }}\n"),
        );
        write(
            &tree.root,
            "crates/b/Cargo.toml",
            &format!(
                "{}\nb = {{ path = \".\" }}\n",
                member_manifest(
                    "b",
                    "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n"
                )
            ),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1108_deny_toml_policy_expiry_and_lock_parity_enforced() {
        let tree = valid_tree("deny1108");
        let base_deny = deny_toml();
        let on_time = NaiveDate::from_ymd_opt(2027, 3, 21).unwrap();
        let expired = NaiveDate::from_ymd_opt(2027, 3, 22).unwrap();

        // 양성 대조: 만료 당일(2027-03-21)까지는 정상 통과한다.
        assert_eq!(
            check_root_with_today(&tree.root, Some(on_time)),
            Vec::<String>::new()
        );

        // 1. 만료 익일(2027-03-22) 경과 시 즉시 거부
        let errs = check_root_with_today(&tree.root, Some(expired));
        assert!(
            has_err(&errs, &["RUSTSEC-2026-0194", "2027-03-21", "경과"]),
            "만료 경과 advisory 를 잡아야 한다: {errs:?}"
        );

        // 2. deny.toml 누락 시 거부
        fs::remove_file(tree.root.join("deny.toml")).unwrap();
        assert!(has_err(&check_root(&tree.root), &["deny.toml 없음"]));

        // 3. yanked 기본 warn 침묵 통과(누락 또는 warn) 및 disable-yank-checking 우회 거부
        for (mutated, needle) in [
            (
                base_deny.replace("yanked = \"deny\"\n", ""),
                "yanked = \"deny\"",
            ),
            (
                base_deny.replace("yanked = \"deny\"", "yanked = \"warn\""),
                "yanked = \"deny\"",
            ),
            (
                base_deny.replace(
                    "yanked = \"deny\"",
                    "yanked = \"deny\"\ndisable-yank-checking = true",
                ),
                "disable-yank-checking",
            ),
            (
                base_deny.replace("unmaintained = \"all\"\n", ""),
                "unmaintained = \"all\"",
            ),
            (
                base_deny.replace("unmaintained = \"all\"", "unmaintained = \"workspace\""),
                "unmaintained = \"all\"",
            ),
            (
                base_deny.replace("unmaintained = \"all\"", "unmaintained = \"none\""),
                "unmaintained = \"all\"",
            ),
            (
                base_deny.replace("unsound = \"all\"\n", ""),
                "unsound = \"all\"",
            ),
            (
                base_deny.replace("unsound = \"all\"", "unsound = \"workspace\""),
                "unsound = \"all\"",
            ),
            (
                base_deny.replace("unsound = \"all\"", "unsound = \"none\""),
                "unsound = \"all\"",
            ),
            (
                base_deny.replace("wildcards = \"deny\"\n", ""),
                "wildcards = \"deny\"",
            ),
            (
                base_deny.replace("allow-wildcard-paths = true\n", ""),
                "allow-wildcard-paths = true",
            ),
            (
                base_deny.replace("unknown-git = \"deny\"", "unknown-git = \"warn\""),
                "unknown-git = \"deny\"",
            ),
            (
                base_deny.replace("required-git-spec = \"tag\"", "required-git-spec = \"any\""),
                "required-git-spec",
            ),
            (
                base_deny.replace(
                    "unused-ignored-advisory = \"deny\"",
                    "unused-ignored-advisory = \"warn\"",
                ),
                "unused-ignored-advisory = \"deny\"",
            ),
            (
                base_deny.replace("expiry = \"2027-03-21\", ", ""),
                "YYYY-MM-DD expiry",
            ),
            (
                base_deny.replace("2027-03-21", "2027-02-29"),
                "YYYY-MM-DD expiry",
            ),
            (
                base_deny.replace("allow = [\"klaw-xml\"], ", ""),
                "allow 배열",
            ),
            (
                base_deny.replace("allow = [\"klaw-xml\"]", "allow = [\"ghost-crate\"]"),
                "Cargo.lock 에 없음",
            ),
            (
                format!("{base_deny}\n[sources.allow-org]\ngithub = [\"klaw-lean4\"]\n"),
                "allow-org",
            ),
            (
                base_deny.replace(
                    &format!("allow-git = [\"{GIT_URL}\"]"),
                    &format!(
                        "allow-git = [\"{GIT_URL}\", \"https://github.com/klaw-lean4/klaw-store\"]"
                    ),
                ),
                "미사용 출처",
            ),
            (
                base_deny.replace(&format!("allow-git = [\"{GIT_URL}\"]"), "allow-git = []"),
                "allow-git 에 없음",
            ),
        ] {
            write(&tree.root, "deny.toml", &mutated);
            let errs = check_root(&tree.root);
            assert!(
                errs.iter().any(|e| e.contains(needle)),
                "기대 오류 `{needle}` 누락: {errs:?}"
            );
        }

        // 4. 중복 TOML 키 우회(`yanked = "deny"` 뒤 `yanked = "warn"`) 거부
        write(
            &tree.root,
            "deny.toml",
            &base_deny.replace("yanked = \"deny\"", "yanked = \"deny\"\nyanked = \"warn\""),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["중복된 키", "yanked"]), "{errs:?}");

        // 5. Cargo.lock 가변 ?branch= git 출처 거부
        write(&tree.root, "deny.toml", &base_deny);
        write(
            &tree.root,
            "Cargo.lock",
            &lockfile().replace("?tag=v0.1.0#", "?branch=main#"),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["?branch=main"]), "{errs:?}");
        write(&tree.root, "Cargo.lock", &lockfile());

        // 복원 후 양성 대조 재확인
        write(&tree.root, "deny.toml", &base_deny);
        assert_eq!(
            check_root_with_today(&tree.root, Some(on_time)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn inv10_issue1108_nb1_nb2_deny_toml_unknown_keys_and_allow_registry_symmetry() {
        let tree = valid_tree("deny1108_nb1_nb2");
        let base_deny = deny_toml();
        let on_time = NaiveDate::from_ymd_opt(2027, 3, 21).unwrap();

        // 양성 1(nb-1): 허용된 섹션·키로만 구성된 정상 deny.toml 은 통과한다.
        assert_eq!(
            check_root_with_today(&tree.root, Some(on_time)),
            Vec::<String>::new()
        );

        // 음성 1(nb-1): 정책을 약화시킬 수 있는 미지 키·미지 섹션·배열 표제·비공식 db-urls·ignore 미지 필드를 모두 fail-closed 거부한다.
        for (mutated, needles) in [
            (
                base_deny.replace(
                    "yanked = \"deny\"",
                    "yanked = \"deny\"\nseverity-threshold = \"Critical\"",
                ),
                vec!["[advisories]", "severity-threshold", "허용되지 않은 미지 키"],
            ),
            (
                base_deny.replace(
                    "db-urls = [\"https://github.com/rustsec/advisory-db.git\"]",
                    "db-urls = [\"https://example.invalid/empty-advisory-db.git\"]",
                ),
                vec!["db-urls", "rustsec/advisory-db"],
            ),
            (
                base_deny.replace(
                    "wildcards = \"deny\"",
                    "wildcards = \"deny\"\nskip = [{ name = \"quick-xml\" }]",
                ),
                vec!["[bans]", "skip", "허용되지 않은 미지 키"],
            ),
            (
                base_deny.replace(
                    "wildcards = \"deny\"",
                    "wildcards = \"deny\"\nskip-tree = [{ name = \"quick-xml\" }]",
                ),
                vec!["[bans]", "skip-tree", "허용되지 않은 미지 키"],
            ),
            (
                base_deny.replace(
                    "confidence-threshold = 0.8",
                    "confidence-threshold = 0.8\nexceptions = [{ allow = [\"GPL-3.0\"], name = \"foo\" }]",
                ),
                vec!["[licenses]", "exceptions", "허용되지 않은 미지 키"],
            ),
            (
                format!("{base_deny}\n[graph]\nexclude = [\"quick-xml\"]\n"),
                vec!["[graph]", "허용되지 않은 섹션"],
            ),
            (
                format!("top-unknown = true\n{base_deny}"),
                vec!["top-unknown", "최상위에 허용되지 않은 미지 키"],
            ),
            (
                format!("{base_deny}\n[[bans.deny]]\nname = \"openssl\"\n"),
                vec!["[[bans.deny]]", "허용되지 않은 배열 표제"],
            ),
            (
                base_deny.replace(
                    "reason = \"fixture test advisory\" }",
                    "reason = \"fixture test advisory\", extra = \"bypass\" }",
                ),
                vec!["ignore[0]", "extra", "허용되지 않은 미지 키"],
            ),
        ] {
            write(&tree.root, "deny.toml", &mutated);
            let errs = check_root_with_today(&tree.root, Some(on_time));
            assert!(
                has_err(&errs, &needles),
                "기대 오류 {needles:?} 누락: {errs:?}"
            );
        }

        // 음성 2(nb-2): Cargo.lock 에 registry+ 출처가 0건(git/path 전용)일 때도 미사용 allow-registry 가 남아 있으면 거부한다(1:1 대칭).
        let git_only_root = format!(
            "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"2\"\n\n\
             [workspace.dependencies]\n\
             klaw-xml = {{ git = \"{GIT_URL}\", tag = \"v0.1.0\" }}\n\n\
             [profile.release]\noverflow-checks = true\ndebug-assertions = true\n"
        );
        let git_only_lock = format!(
            "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n\n\
             [[package]]\nname = \"b\"\nversion = \"0.1.0\"\n\n\
             [[package]]\nname = \"klaw-xml\"\nversion = \"0.1.0\"\n\
             source = \"git+{GIT_URL}?tag=v0.1.0#{GIT_SHA}\"\n"
        );
        write(&tree.root, "Cargo.toml", &git_only_root);
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", "klaw-xml.workspace = true\n"),
        );
        write(
            &tree.root,
            "crates/b/Cargo.toml",
            &member_manifest("b", "klaw-xml.workspace = true\n"),
        );
        write(&tree.root, "Cargo.lock", &git_only_lock);
        write(&tree.root, "deny.toml", &base_deny);
        let errs = check_root_with_today(&tree.root, Some(on_time));
        assert!(
            has_err(
                &errs,
                &[
                    "allow-registry",
                    "미사용 출처",
                    "https://github.com/rust-lang/crates.io-index"
                ]
            ),
            "Cargo.lock 레지스트리 0건일 때 미사용 allow-registry 를 잡아야 한다: {errs:?}"
        );

        // 양성 2(nb-2): 레지스트리 출처가 0건인 워크스페이스에서 allow-registry = [] 로 1:1 정합을 맞추면 통과한다.
        let git_only_deny = base_deny.replace(
            "allow-registry = [\"https://github.com/rust-lang/crates.io-index\"]",
            "allow-registry = []",
        );
        write(&tree.root, "deny.toml", &git_only_deny);
        assert_eq!(
            check_root_with_today(&tree.root, Some(on_time)),
            Vec::<String>::new()
        );

        // 음성 3(nb-2): 반대로 Cargo.lock 에 crates.io 레지스트리 패키지가 있는데 allow-registry = [] 면 거부한다.
        write(&tree.root, "Cargo.toml", &root_manifest());
        let std_deps =
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n";
        write(&tree.root, "crates/a/Cargo.toml", &member_manifest("a", std_deps));
        write(&tree.root, "crates/b/Cargo.toml", &member_manifest("b", std_deps));
        write(&tree.root, "Cargo.lock", &lockfile());
        let errs = check_root_with_today(&tree.root, Some(on_time));
        assert!(
            has_err(&errs, &["Cargo.lock 레지스트리 출처", "allow-registry 에 없음"]),
            "Cargo.lock 레지스트리 사용 중 allow-registry = [] 를 잡아야 한다: {errs:?}"
        );
    }
}

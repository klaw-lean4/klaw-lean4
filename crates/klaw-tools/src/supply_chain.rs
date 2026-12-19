//! 공급망·매니페스트 고정 검사 (#921, #806, #787).
//!
//! - `klaw-tools supply-chain-check [--root DIR]`
//!
//! `INV-08`(공급망 고정)의 저장소 자체 점검 항목을 코드로 고정한다.
//! 1. 워크스페이스 루트 `Cargo.lock` 이 있고, 멤버 디렉터리의 죽은 `Cargo.lock` 이 없다.
//! 2. 같은 의존성을 쓰는 모든 크레이트가 같은 피처를 선언한다
//!    (워크스페이스 전체 빌드와 `-p <크레이트>` 빌드의 피처 통합 결과를 같게 한다).
//! 3. git 의존성은 `tag` 또는 `rev` 로 고정하고 `branch` 를 쓰지 않으며,
//!    고정한 커밋이 `Cargo.lock` 과 `repos.lock.json` 에서 같다.
//! 4. `rust-toolchain.toml` 채널과 각 크레이트 `rust-version` 이 있다.
//! 5. 각 크레이트가 `publish = false`·`autobins = false` 로 게시와 타깃 자동 발견을 막는다.
//! 6. `[profile.release]` 가 `overflow-checks`·`debug-assertions` 를 켜 검사와 배포의 산술 의미를 같게 한다.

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
            table.insert(k.trim().to_string(), parse_value(v)?);
        }
        return Ok(TomlVal::Table(table));
    }
    if let Ok(i) = t.parse::<i64>() {
        return Ok(TomlVal::Int(i));
    }
    Err(format!("해석할 수 없는 TOML 값: {t}"))
}

/// Cargo.toml·rust-toolchain.toml 에서 쓰는 TOML 부분집합(표제·점 키·인라인 표·배열·문자열).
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
        doc.sections
            .entry(current.clone())
            .or_default()
            .insert(key.trim().to_string(), parsed);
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
                    TomlVal::Str(_) => {
                        raw.entry(key.clone()).or_default();
                    }
                    TomlVal::Table(t) => {
                        raw.entry(key.clone()).or_default().extend(t.clone());
                    }
                    _ => return Err(format!("{section}.{key} 값이 문자열·표가 아님")),
                }
            }
        } else if let Some(rest) = sec.strip_prefix(&format!("{section}.")) {
            raw.entry(rest.trim().to_string())
                .or_default()
                .extend(entries.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }
    let mut out = BTreeMap::new();
    for (name, table) in raw {
        out.insert(name, dep_spec_from_table(&table)?);
    }
    Ok(out)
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
    let mut rev = frag;
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k {
                    "tag" => tag = Some(v.to_string()),
                    "rev" => rev = Some(v.to_string()),
                    _ => {}
                }
            }
        }
    }
    Some((normalize_url(url), tag, rev.filter(|s| !s.is_empty())))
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

/// 저장소 루트 하나를 검사해 위반 사유 목록을 돌려준다(빈 목록이면 통과).
pub fn check_root(root: &Path) -> Vec<String> {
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
    let lock_pkgs = match fs::read_to_string(root.join("Cargo.lock")) {
        Ok(text) => parse_lock(&text),
        Err(_) => {
            errs.push("워크스페이스 루트 Cargo.lock 이 없음".to_string());
            Vec::new()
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
    let mut git_refs: Vec<(String, String, String, Option<String>, Option<String>)> = Vec::new();

    for dir in &member_dirs {
        let rel = rel_path(root, dir);
        let lock = dir.join("Cargo.lock");
        if lock.exists() {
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
        let deps = match collect_deps(&doc, "dependencies") {
            Ok(d) => d,
            Err(e) => {
                errs.push(format!("{rel}: [dependencies] 파싱 실패: {e}"));
                continue;
            }
        };
        for (dep, spec) in deps {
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

    // 8. [workspace.dependencies] 에만 있는 git 의존성도 선언 규칙을 본다.
    for (dep, spec) in &ws_deps {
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
    let errs = check_root(&root);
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
             source = \"git+{GIT_URL}?tag=v0.1.0#{GIT_SHA}\"\n"
        )
    }

    fn repos_lock() -> String {
        format!(
            "{{\n  \"schema\": 1,\n  \"repos\": {{\n    \"klaw-ingest\": {{\n      \"url\": \"{GIT_URL}.git\",\n      \"tag\": \"v0.1.0\",\n      \"rev\": \"{GIT_SHA}\",\n      \"bins\": [\"klaw-xml\"]\n    }}\n  }}\n}}\n"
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
        let errs = check_root(&repo);
        assert!(
            errs.is_empty(),
            "저장소 매니페스트가 #921 검사를 통과해야 한다: {errs:?}"
        );
    }
}

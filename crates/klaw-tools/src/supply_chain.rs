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
//! 8. 루트·멤버 `Cargo.toml` 의 `[patch.*]`·`[replace]` 소스 오버라이드 표/키(따옴표·유니코드 이스케이프
//!    세그먼트, 점 표기, 인라인 표 포함)와 의존성 `registry`·`registry-index`·비멤버 `path` 를 차단한다 (#1001).
//! 9. `.cargo/config(.toml)` 은 저장소 전역에서 `[net]` 섹션 allowlist(`offline`, `git-fetch-with-cli`,
//!    `retry`, `git-low-speed-limit`)만 허용하고 `[source.*]` 소스 대체·`[build]` `rustflags`/`rustc-wrapper`·
//!    심볼릭 링크·대소문자 변형·하위/레거시 `rust-toolchain(.toml)` 오버라이드를 차단한다 (#1001).
//! 10. `.github/dependabot.yml` 은 주석 제거 블록 파서와 키 allowlist(중복 키·`auto-merge`·빈 `patterns` 금지,
//!     `cargo`·`github-actions`·`docker` 각 1항목 `directory: "/"`·`target-branch: "develop"`·`weekly`·그룹 고정)를 강제한다 (#1001).
//! 11. `.github/workflows/*.{yml,yaml}`(및 로컬 액션/재사용 워크플로·루트 `Dockerfile`)의 모든 `uses:` 40자 소문자 SHA 고정과
//!     `container`·`services.<svc>.image`·`docker://`·`Dockerfile FROM` 의 `@sha256:<64-lowercase-hex>` 다이제스트 고정을 강제한다 (#1001).
//! 12. 워크플로 `runs-on` 은 버전 고정 라벨(`ubuntu-24.04` 등)이나 `self-hosted` 목록만 허용하고
//!     `*-latest`·표현식 라벨을 거부한다. 유지보수 중단된 `chrono`(RUSTSEC-2026-0543) 재유입과
//!     취약한 `quick-xml < 0.41.0`(RUSTSEC-2026-0194/0195) 회귀 및 `quick-xml >= 0.41.0` 에서의
//!     사문화된 `deny.toml` `ignore` 잔재를 차단하고, `THIRD_PARTY_NOTICES.md` 정책이 있으면
//!     `license-notices` 생성 명령과 Dockerfile 배포물 생성 단계를 강제한다 (#921).
//! 13. `lean/`·`pilot/` Lake 프로젝트(`lean-toolchain`·`lake-manifest.json`·`lakefile.toml`)의
//!     심볼릭 링크·중복 키·그늘 설정(`lakefile.lean`)·여분 `lean-toolchain` 금지,
//!     `leanprover/lean4:vX.Y.Z` 정확 릴리스 태그 고정, `fixedToolchain: true` 및
//!     `packages` 40자 소문자 커밋 SHA 고정, `[leanOptions]` 경고·린터·암묵 바인딩 고정값,
//!     그리고 필수 `crates/klaw-emit` 생성 상수(`TOOLCHAIN`·`LAKE_MANIFEST`·`LAKEFILE`)와의
//!     3중 정합을 강제한다 (#921).

use time::Date;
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
    default_features_explicit: Option<bool>,
    features: BTreeSet<String>,
    package: Option<String>,
    version: Option<String>,
    path: Option<String>,
    git: Option<String>,
    tag: Option<String>,
    rev: Option<String>,
    branch: Option<String>,
    registry: Option<String>,
    registry_index: Option<String>,
}

impl Default for DepSpec {
    fn default() -> Self {
        DepSpec {
            workspace: false,
            default_features: true,
            default_features_explicit: None,
            features: BTreeSet::new(),
            package: None,
            version: None,
            path: None,
            git: None,
            tag: None,
            rev: None,
            branch: None,
            registry: None,
            registry_index: None,
        }
    }
}

#[derive(Debug, Clone)]
struct LockPkg {
    name: String,
    version: Option<String>,
    source: Option<String>,
}

/// 단일 행 TOML 주석 제거 시험 보조(`parse_manifest`·`parse_lock_checked` 본경로는 `split_toml_statements` 사용, #1269).
#[cfg(test)]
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

fn decode_toml_escape(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Result<char, String> {
    let Some(esc) = chars.next() else {
        return Err("문자열 이스케이프가 끝나지 않음".to_string());
    };
    match esc {
        'b' => Ok('\u{8}'),
        't' => Ok('\t'),
        'n' => Ok('\n'),
        'f' => Ok('\u{c}'),
        'r' => Ok('\r'),
        'e' => Ok('\u{1b}'),
        '"' => Ok('"'),
        '\\' => Ok('\\'),
        kind @ ('x' | 'u' | 'U') => {
            let digits = match kind {
                'x' => 2,
                'u' => 4,
                _ => 8,
            };
            let hex: String = chars.by_ref().take(digits).collect();
            if hex.len() != digits || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!(
                    "유효하지 않은 TOML 유니코드 이스케이프: \\{kind}{hex}"
                ));
            }
            let code = u32::from_str_radix(&hex, 16)
                .map_err(|_| format!("유효하지 않은 TOML 유니코드 이스케이프: \\{kind}{hex}"))?;
            char::from_u32(code)
                .ok_or_else(|| format!("유효하지 않은 TOML 유니코드 스칼라: \\{kind}{hex}"))
        }
        other => Err(format!("지원하지 않는 TOML 문자열 이스케이프: \\{other}")),
    }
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
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            out.push(decode_toml_escape(&mut chars)?);
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

/// TOML 다중행 문자열(`"""..."""` / `'''...'''`)을 해석한다.
fn parse_multiline_string(s: &str) -> Result<String, String> {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("\"\"\"") {
        let Some(inner) = rest.strip_suffix("\"\"\"") else {
            return Err(format!("다중행 문자열이 닫히지 않음: {t}"));
        };
        // 여는 구분자 바로 뒤의 개행은 TOML 이 잘라낸다.
        let inner = inner
            .strip_prefix("\r\n")
            .or_else(|| inner.strip_prefix('\n'))
            .unwrap_or(inner);
        let mut out = String::new();
        let mut chars = inner.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.peek() {
                    Some('\n') | Some('\r') => {
                        // 라인 끝 백슬래시: 개행과 이어지는 공백·개행을 모두 제거한다.
                        while let Some(&c) = chars.peek() {
                            if c == ' ' || c == '\t' || c == '\n' || c == '\r' {
                                chars.next();
                            } else {
                                break;
                            }
                        }
                    }
                    _ => out.push(decode_toml_escape(&mut chars)?),
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }
    if let Some(rest) = t.strip_prefix("'''") {
        let Some(inner) = rest.strip_suffix("'''") else {
            return Err(format!("다중행 리터럴 문자열이 닫히지 않음: {t}"));
        };
        let inner = inner
            .strip_prefix("\r\n")
            .or_else(|| inner.strip_prefix('\n'))
            .unwrap_or(inner);
        return Ok(inner.to_string());
    }
    Err(format!("다중행 문자열이 아님: {t}"))
}

/// TOML 문서를 논리 문장(표제 또는 `key = value`) 단위로 나눈다.
///
/// `"""`/`'''` 다중행 문자열과 이스케이프·단일행 문자열을 추적해 문자열 안의 `#`·개행·
/// 표제 모양 텍스트를 주석·구문으로 오인하지 않는다. 문자열 밖의 `#` 주석은 제거하고,
/// 배열·인라인 표(`[...]`/`{...}`)가 계속되는 동안의 개행은 공백으로 접는다.
fn split_toml_statements(text: &str) -> Result<Vec<String>, String> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Normal,
        Basic,
        Literal,
        BasicMulti,
        LiteralMulti,
    }
    let chars: Vec<char> = text.chars().collect();
    let mut statements: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut depth: i32 = 0;
    let mut mode = Mode::Normal;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        match mode {
            Mode::Normal => match ch {
                '#' => {
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                }
                '"' => {
                    if i + 2 < chars.len() && chars[i + 1] == '"' && chars[i + 2] == '"' {
                        cur.push_str("\"\"\"");
                        mode = Mode::BasicMulti;
                        i += 3;
                    } else {
                        cur.push('"');
                        mode = Mode::Basic;
                        i += 1;
                    }
                }
                '\'' => {
                    if i + 2 < chars.len() && chars[i + 1] == '\'' && chars[i + 2] == '\'' {
                        cur.push_str("'''");
                        mode = Mode::LiteralMulti;
                        i += 3;
                    } else {
                        cur.push('\'');
                        mode = Mode::Literal;
                        i += 1;
                    }
                }
                '[' | '{' => {
                    depth += 1;
                    cur.push(ch);
                    i += 1;
                }
                ']' | '}' => {
                    depth -= 1;
                    if depth < 0 {
                        return Err(format!("TOML 괄호 짝이 맞지 않음: `{}`", cur.trim()));
                    }
                    cur.push(ch);
                    i += 1;
                }
                '\n' => {
                    if depth == 0 {
                        let stmt = cur.trim();
                        if !stmt.is_empty() {
                            statements.push(stmt.to_string());
                        }
                        cur.clear();
                    } else {
                        cur.push(' ');
                    }
                    i += 1;
                }
                '\r' => {
                    i += 1;
                }
                _ => {
                    cur.push(ch);
                    i += 1;
                }
            },
            Mode::Basic => {
                cur.push(ch);
                i += 1;
                if ch == '\\' {
                    if i >= chars.len() {
                        return Err(format!(
                            "TOML 문자열 이스케이프가 끝나지 않음: `{}`",
                            cur.trim()
                        ));
                    }
                    if chars[i] == '\n' || chars[i] == '\r' {
                        return Err(format!(
                            "단일행 TOML 문자열이 닫히지 않음: `{}`",
                            cur.trim()
                        ));
                    }
                    cur.push(chars[i]);
                    i += 1;
                } else if ch == '"' {
                    mode = Mode::Normal;
                } else if ch == '\n' {
                    return Err(format!(
                        "단일행 TOML 문자열이 닫히지 않음: `{}`",
                        cur.trim()
                    ));
                }
            }
            Mode::Literal => {
                cur.push(ch);
                i += 1;
                if ch == '\'' {
                    mode = Mode::Normal;
                } else if ch == '\n' {
                    return Err(format!(
                        "단일행 TOML 리터럴 문자열이 닫히지 않음: `{}`",
                        cur.trim()
                    ));
                }
            }
            Mode::BasicMulti => {
                if ch == '\\' {
                    cur.push(ch);
                    i += 1;
                    if i >= chars.len() {
                        return Err(format!(
                            "TOML 다중행 문자열 이스케이프가 끝나지 않음: `{}`",
                            cur.trim()
                        ));
                    }
                    cur.push(chars[i]);
                    i += 1;
                    continue;
                }
                if ch == '"' {
                    let mut n = 0usize;
                    while i + n < chars.len() && chars[i + n] == '"' {
                        n += 1;
                    }
                    if n >= 3 {
                        if n > 5 {
                            return Err(format!(
                                "TOML 다중행 문자열 닫는 따옴표가 과다함: `{}`",
                                cur.trim()
                            ));
                        }
                        for _ in 0..n {
                            cur.push('"');
                        }
                        i += n;
                        mode = Mode::Normal;
                    } else {
                        for _ in 0..n {
                            cur.push('"');
                        }
                        i += n;
                    }
                    continue;
                }
                cur.push(ch);
                i += 1;
            }
            Mode::LiteralMulti => {
                if ch == '\'' {
                    let mut n = 0usize;
                    while i + n < chars.len() && chars[i + n] == '\'' {
                        n += 1;
                    }
                    if n >= 3 {
                        if n > 5 {
                            return Err(format!(
                                "TOML 다중행 리터럴 문자열 닫는 따옴표가 과다함: `{}`",
                                cur.trim()
                            ));
                        }
                        for _ in 0..n {
                            cur.push('\'');
                        }
                        i += n;
                        mode = Mode::Normal;
                    } else {
                        for _ in 0..n {
                            cur.push('\'');
                        }
                        i += n;
                    }
                    continue;
                }
                cur.push(ch);
                i += 1;
            }
        }
    }
    match mode {
        Mode::Normal => {}
        Mode::Basic | Mode::Literal => {
            return Err(format!(
                "단일행 TOML 문자열이 닫히지 않음: `{}`",
                cur.trim()
            ));
        }
        Mode::BasicMulti => {
            return Err(format!(
                "TOML 다중행 문자열이 닫히지 않음: `{}`",
                cur.trim()
            ));
        }
        Mode::LiteralMulti => {
            return Err(format!(
                "TOML 다중행 리터럴 문자열이 닫히지 않음: `{}`",
                cur.trim()
            ));
        }
    }
    if depth != 0 {
        return Err(format!("TOML 값이 닫히지 않음: `{}`", cur.trim()));
    }
    let stmt = cur.trim();
    if !stmt.is_empty() {
        statements.push(stmt.to_string());
    }
    Ok(statements)
}

/// TOML 배열·인라인 표 안을 최상위 구분자로 자른다(다중행 문자열 포함).
fn split_toml_top_level(s: &str, sep: char) -> Vec<String> {
    #[derive(Clone, Copy, PartialEq)]
    enum Q {
        None,
        Basic,
        Literal,
        BasicMulti,
        LiteralMulti,
    }
    let chars: Vec<char> = s.chars().collect();
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut q = Q::None;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        match q {
            Q::None => {
                if ch == '"' {
                    if i + 2 < chars.len() && chars[i + 1] == '"' && chars[i + 2] == '"' {
                        cur.push_str("\"\"\"");
                        q = Q::BasicMulti;
                        i += 3;
                    } else {
                        cur.push(ch);
                        q = Q::Basic;
                        i += 1;
                    }
                } else if ch == '\'' {
                    if i + 2 < chars.len() && chars[i + 1] == '\'' && chars[i + 2] == '\'' {
                        cur.push_str("'''");
                        q = Q::LiteralMulti;
                        i += 3;
                    } else {
                        cur.push(ch);
                        q = Q::Literal;
                        i += 1;
                    }
                } else if ch == '[' || ch == '{' {
                    depth += 1;
                    cur.push(ch);
                    i += 1;
                } else if ch == ']' || ch == '}' {
                    depth -= 1;
                    cur.push(ch);
                    i += 1;
                } else if ch == sep && depth == 0 {
                    parts.push(cur.trim().to_string());
                    cur.clear();
                    i += 1;
                } else {
                    cur.push(ch);
                    i += 1;
                }
            }
            Q::Basic => {
                cur.push(ch);
                i += 1;
                if ch == '\\' && i < chars.len() {
                    cur.push(chars[i]);
                    i += 1;
                } else if ch == '"' {
                    q = Q::None;
                }
            }
            Q::Literal => {
                cur.push(ch);
                i += 1;
                if ch == '\'' {
                    q = Q::None;
                }
            }
            Q::BasicMulti => {
                if ch == '\\' {
                    cur.push(ch);
                    i += 1;
                    if i < chars.len() {
                        cur.push(chars[i]);
                        i += 1;
                    }
                } else if ch == '"' {
                    let mut n = 0usize;
                    while i + n < chars.len() && chars[i + n] == '"' {
                        n += 1;
                    }
                    for _ in 0..n {
                        cur.push('"');
                    }
                    i += n;
                    if n >= 3 {
                        q = Q::None;
                    }
                } else {
                    cur.push(ch);
                    i += 1;
                }
            }
            Q::LiteralMulti => {
                if ch == '\'' {
                    let mut n = 0usize;
                    while i + n < chars.len() && chars[i + n] == '\'' {
                        n += 1;
                    }
                    for _ in 0..n {
                        cur.push('\'');
                    }
                    i += n;
                    if n >= 3 {
                        q = Q::None;
                    }
                } else {
                    cur.push(ch);
                    i += 1;
                }
            }
        }
    }
    if !cur.trim().is_empty() || !parts.is_empty() {
        parts.push(cur.trim().to_string());
    }
    parts
}

fn split_toml_dotted_raw(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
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
        } else if ch == '.' {
            parts.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    parts.push(cur.trim().to_string());
    parts
}

fn normalize_toml_segment(seg: &str) -> Result<String, String> {
    let t = seg.trim();
    if t.is_empty() {
        return Err("빈 TOML 키 세그먼트".to_string());
    }
    let quoted = (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
        || (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2);
    if quoted {
        let unquoted = parse_string(t)?;
        if unquoted.is_empty() {
            return Err("빈 따옴표 TOML 키 세그먼트".to_string());
        }
        let is_bare_ok = unquoted
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if is_bare_ok {
            return Ok(unquoted);
        }
        if t.starts_with('\'') && !unquoted.contains('\'') {
            return Ok(format!("'{unquoted}'"));
        }
        return Ok(format!(
            "\"{}\"",
            unquoted.replace('\\', "\\\\").replace('"', "\\\"")
        ));
    }
    if t.contains('"') || t.contains('\'') {
        return Err(format!("유효하지 않은 TOML 키 세그먼트: {t}"));
    }
    Ok(t.to_string())
}

fn normalize_toml_key(raw: &str) -> Result<String, String> {
    let parts: Result<Vec<_>, _> = split_toml_dotted_raw(raw)
        .iter()
        .map(|seg| normalize_toml_segment(seg))
        .collect();
    Ok(parts?.join("."))
}

fn split_toml_key_segments(canonical: &str) -> Vec<String> {
    if canonical.is_empty() {
        Vec::new()
    } else {
        split_toml_dotted_raw(canonical)
    }
}

fn parse_value(s: &str) -> Result<TomlVal, String> {
    let t = s.trim();
    // 다중행 문자열(`"""`/`'''`)은 다중행 해석기로 보낸다.
    if t.starts_with("\"\"\"") || t.starts_with("'''") {
        return Ok(TomlVal::Str(parse_multiline_string(t)?));
    }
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
        for part in split_toml_top_level(inner, ',') {
            if part.is_empty() {
                continue;
            }
            items.push(parse_value(&part)?);
        }
        return Ok(TomlVal::Array(items));
    }
    if let Some(inner) = t.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
        let mut table = BTreeMap::new();
        for part in split_toml_top_level(inner, ',') {
            if part.is_empty() {
                continue;
            }
            let Some((k, v)) = split_key_val(&part) else {
                return Err(format!("표 항목이 key = value 가 아님: {part}"));
            };
            let key = normalize_toml_key(k.trim())?;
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
    let statements = split_toml_statements(text)?;
    let mut doc = TomlDoc::default();
    let mut current = String::new();
    for stmt in statements {
        let line = stmt.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("[[") {
            if !line.ends_with("]]") {
                return Err(format!("배열 표제가 닫히지 않음: {line}"));
            }
            let name = normalize_toml_key(line[2..line.len() - 2].trim())?;
            *doc.array_counts.entry(name).or_insert(0) += 1;
            current.clear();
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') {
                return Err(format!("표제가 닫히지 않음: {line}"));
            }
            current = normalize_toml_key(line[1..line.len() - 1].trim())?;
            doc.sections.entry(current.clone()).or_default();
            continue;
        }
        let Some((key, val)) = split_key_val(line) else {
            return Err(format!("key = value 가 아님: {line}"));
        };
        let parsed = parse_value(val.trim())?;
        let key_trimmed = normalize_toml_key(key.trim())?;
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

fn parse_lock_key_segments(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("빈 Cargo.lock TOML 키".to_string());
    }
    let parts = split_toml_dotted_raw(trimmed);
    if parts.is_empty() {
        return Err("빈 Cargo.lock TOML 키".to_string());
    }
    let mut out = Vec::with_capacity(parts.len());
    for seg in parts {
        let t = seg.trim();
        if t.is_empty() {
            return Err("빈 Cargo.lock TOML 키 세그먼트".to_string());
        }
        if t.starts_with("\"\"\"") || t.starts_with("'''") {
            return Err(format!("Cargo.lock TOML 키에 다중행 문자열 금지: {t}"));
        }
        if (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
            || (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2)
        {
            let unquoted = parse_string(t)?;
            if unquoted.is_empty() {
                return Err("빈 따옴표 Cargo.lock TOML 키 세그먼트".to_string());
            }
            out.append(&mut vec![unquoted]);
        } else {
            if !t
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(format!("유효하지 않은 Cargo.lock 맨키 세그먼트: {t}"));
            }
            out.push(t.to_string());
        }
    }
    Ok(out)
}

fn parse_lock_checked(text: &str) -> Result<Vec<LockPkg>, String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LockSec {
        Top,
        Package,
        OtherTable,
    }
    let statements = split_toml_statements(text)?;
    let mut out: Vec<LockPkg> = Vec::new();
    let mut sec = LockSec::Top;
    let mut top_keys: BTreeSet<String> = BTreeSet::new();
    let mut cur_pkg_keys: BTreeSet<String> = BTreeSet::new();
    let mut other_keys: BTreeSet<String> = BTreeSet::new();
    let mut seen_tables: BTreeSet<String> = BTreeSet::new();

    let ensure_prev_pkg_named = |sec: LockSec, out: &[LockPkg]| -> Result<(), String> {
        if sec == LockSec::Package {
            if let Some(last) = out.last() {
                if last.name.trim().is_empty() {
                    return Err(
                        "Cargo.lock [[package]] 항목에 비어 있지 않은 name 이 없음 (#921)"
                            .to_string(),
                    );
                }
            }
        }
        Ok(())
    };

    for stmt in statements {
        let line = stmt.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("[[") {
            ensure_prev_pkg_named(sec, &out)?;
            if !line.ends_with("]]") || line.len() < 4 {
                return Err(format!("Cargo.lock 배열 표제가 닫히지 않음: {line} (#921)"));
            }
            let segs = parse_lock_key_segments(line[2..line.len() - 2].trim())?;
            match segs.as_slice() {
                [p] if p == "package" => {
                    if top_keys.contains("package") || seen_tables.contains("package") {
                        return Err("Cargo.lock package 표제 충돌 (#921)".to_string());
                    }
                    out.push(LockPkg {
                        name: String::new(),
                        version: None,
                        source: None,
                    });
                    cur_pkg_keys.clear();
                    sec = LockSec::Package;
                }
                [p, u] if p == "patch" && u == "unused" => {
                    other_keys.clear();
                    sec = LockSec::OtherTable;
                }
                _ => {
                    return Err(format!(
                        "Cargo.lock 에 인식할 수 없는 배열 표제 `{line}` (#921)"
                    ));
                }
            }
            continue;
        }
        if line.starts_with('[') {
            ensure_prev_pkg_named(sec, &out)?;
            if !line.ends_with(']') || line.len() < 2 {
                return Err(format!("Cargo.lock 표제가 닫히지 않음: {line} (#921)"));
            }
            let segs = parse_lock_key_segments(line[1..line.len() - 1].trim())?;
            let canon = segs.join(".");
            match segs.as_slice() {
                [m] if m == "metadata" || m == "patch" => {
                    if !seen_tables.insert(canon.clone()) {
                        return Err(format!("Cargo.lock 에 중복된 표제 `[{canon}]` (#921)"));
                    }
                    other_keys.clear();
                    sec = LockSec::OtherTable;
                }
                _ => {
                    return Err(format!("Cargo.lock 에 인식할 수 없는 표제 `{line}` (#921)"));
                }
            }
            continue;
        }
        let Some((k_raw, v_raw)) = split_key_val(line) else {
            return Err(format!("Cargo.lock 문장이 key = value 가 아님: {line} (#921)"));
        };
        let k_segs = parse_lock_key_segments(k_raw.trim())?;
        let val = parse_value(v_raw.trim())?;
        match sec {
            LockSec::Top => {
                if k_segs.as_slice() != ["version"] {
                    return Err(format!(
                        "Cargo.lock 최상위에 허용되지 않은 키 `{}` (#921)",
                        k_segs.join(".")
                    ));
                }
                if !matches!(val, TomlVal::Int(_)) {
                    return Err("Cargo.lock 최상위 version 은 정수여야 함 (#921)".to_string());
                }
                if !top_keys.insert("version".to_string()) {
                    return Err("Cargo.lock 최상위에 중복된 version 키 (#921)".to_string());
                }
            }
            LockSec::Package => {
                if k_segs.len() != 1 {
                    return Err(format!(
                        "Cargo.lock [[package]] 에 점 표기 키 금지: `{}` (#921)",
                        k_segs.join(".")
                    ));
                }
                let key = &k_segs[0];
                if !cur_pkg_keys.insert(key.clone()) {
                    return Err(format!(
                        "Cargo.lock [[package]] 에 중복된 키 `{key}` (#921)"
                    ));
                }
                let pkg = out.last_mut().expect("in package section");
                match key.as_str() {
                    "name" => match val {
                        TomlVal::Str(s) if !s.trim().is_empty() => pkg.name = s,
                        _ => {
                            return Err(
                                "Cargo.lock [[package]] name 은 비어 있지 않은 문자열이어야 함 (#921)"
                                    .to_string(),
                            );
                        }
                    },
                    "version" => match val {
                        TomlVal::Str(s) => pkg.version = Some(s),
                        _ => {
                            return Err(
                                "Cargo.lock [[package]] version 은 문자열이어야 함 (#921)"
                                    .to_string(),
                            );
                        }
                    },
                    "source" => match val {
                        TomlVal::Str(s) => pkg.source = Some(s),
                        _ => {
                            return Err(
                                "Cargo.lock [[package]] source 는 문자열이어야 함 (#921)"
                                    .to_string(),
                            );
                        }
                    },
                    "checksum" | "replace" => {
                        if !matches!(val, TomlVal::Str(_)) {
                            return Err(format!(
                                "Cargo.lock [[package]] {key} 는 문자열이어야 함 (#921)"
                            ));
                        }
                    }
                    "dependencies" => {
                        if !matches!(val, TomlVal::Array(_)) {
                            return Err(
                                "Cargo.lock [[package]] dependencies 는 배열이어야 함 (#921)"
                                    .to_string(),
                            );
                        }
                    }
                    other => {
                        return Err(format!(
                            "Cargo.lock [[package]] 에 인식할 수 없는 키 `{other}` (#921)"
                        ));
                    }
                }
            }
            LockSec::OtherTable => {
                let canon = k_segs.join(".");
                if !other_keys.insert(canon.clone()) {
                    return Err(format!(
                        "Cargo.lock 섹션에 중복된 키 `{canon}` (#921)"
                    ));
                }
            }
        }
    }
    ensure_prev_pkg_named(sec, &out)?;
    Ok(out)
}

#[cfg(test)]
fn parse_lock(text: &str) -> Vec<LockPkg> {
    parse_lock_checked(text).expect("valid Cargo.lock in parse_lock")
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
            "default-features" | "default_features" => match val {
                TomlVal::Bool(b) => {
                    spec.default_features = *b;
                    spec.default_features_explicit = Some(*b);
                }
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
            "package" => {
                spec.package = Some(
                    val_str(val)
                        .ok_or("package 값이 문자열이 아님")?
                        .to_string(),
                )
            }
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
            "registry" => {
                spec.registry = Some(
                    val_str(val)
                        .ok_or("registry 값이 문자열이 아님")?
                        .to_string(),
                )
            }
            "registry-index" | "registry_index" => {
                spec.registry_index = Some(
                    val_str(val)
                        .ok_or("registry-index 값이 문자열이 아님")?
                        .to_string(),
                )
            }
            "optional" => match val {
                TomlVal::Bool(_) => {}
                _ => return Err("optional 값이 불리언이 아님".to_string()),
            },
            other => {
                return Err(format!(
                    "의존성 스펙에 허용되지 않은 미지 키 `{other}` 가 있음"
                ))
            }
        }
    }
    Ok(spec)
}

fn flatten_toml_val(prefix: Vec<String>, val: &TomlVal, out: &mut Vec<(Vec<String>, TomlVal)>) {
    match val {
        TomlVal::Table(map) if !map.is_empty() => {
            for (k, v) in map {
                let mut next = prefix.clone();
                next.extend(split_toml_key_segments(k));
                flatten_toml_val(next, v, out);
            }
        }
        _ => out.push((prefix, val.clone())),
    }
}

fn flatten_all_doc_paths(doc: &TomlDoc) -> Vec<(Vec<String>, TomlVal)> {
    let mut out = Vec::new();
    for (sec, entries) in &doc.sections {
        let segs = split_toml_key_segments(sec);
        if entries.is_empty() && !segs.is_empty() {
            out.push((segs, TomlVal::Table(BTreeMap::new())));
            continue;
        }
        for (k, v) in entries {
            let mut full = segs.clone();
            full.extend(split_toml_key_segments(k));
            flatten_toml_val(full, v, &mut out);
        }
    }
    out
}

fn is_dep_kind_seg(s: &str) -> bool {
    matches!(
        s,
        "dependencies"
            | "dev-dependencies"
            | "dev_dependencies"
            | "build-dependencies"
            | "build_dependencies"
    )
}

fn check_no_patch_or_replace(where_label: &str, doc: &TomlDoc, errs: &mut Vec<String>) {
    let mut reported: BTreeSet<String> = BTreeSet::new();
    for arr_sec in doc.array_counts.keys() {
        let segs = split_toml_key_segments(arr_sec);
        if let Some(first) = segs.first().map(String::as_str) {
            if matches!(first, "patch" | "replace") && reported.insert(format!("[[{arr_sec}]]")) {
                errs.push(format!(
                    "{where_label}: 허용되지 않은 소스 오버라이드 배열 표제 `[[{arr_sec}]]` (`[patch]`·`[replace]` 금지, #1001)"
                ));
            }
        }
        if segs.len() >= 2
            && segs[0] == "workspace"
            && matches!(segs[1].as_str(), "patch" | "replace")
            && reported.insert(format!("[[{arr_sec}]]"))
        {
            errs.push(format!(
                "{where_label}: 허용되지 않은 워크스페이스 소스 오버라이드 `[[{arr_sec}]]` 금지 (#1001)"
            ));
        }
    }
    for (path, _) in flatten_all_doc_paths(doc) {
        if let Some(first) = path.first().map(String::as_str) {
            if matches!(first, "patch" | "replace") {
                let tag = path.iter().take(2).cloned().collect::<Vec<_>>().join(".");
                if reported.insert(tag.clone()) {
                    errs.push(format!(
                        "{where_label}: 허용되지 않은 소스 오버라이드 `[{tag}]` (`[patch.*]`·`[replace]` 금지, #1001)"
                    ));
                }
            }
        }
        if path.len() >= 2
            && path[0] == "workspace"
            && matches!(path[1].as_str(), "patch" | "replace")
        {
            let tag = path[..2].join(".");
            if reported.insert(tag.clone()) {
                errs.push(format!(
                    "{where_label}: 허용되지 않은 워크스페이스 소스 오버라이드 `[{tag}]` 금지 (#1001)"
                ));
            }
        }
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve_canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| normalize_lexical(path))
}

fn validate_dep_source(
    where_label: &str,
    dep: &str,
    spec: &DepSpec,
    base_dir: &Path,
    member_dirs_norm: &BTreeSet<PathBuf>,
    errs: &mut Vec<String>,
) {
    if let Some(reg) = &spec.registry {
        errs.push(format!(
            "{where_label}: 의존성 {dep} 의 `registry = \"{reg}\"` 는 공급망 고정 정책상 금지됨 (비표준 레지스트리 소스 전환 차단, #1001)"
        ));
    }
    if let Some(ri) = &spec.registry_index {
        errs.push(format!(
            "{where_label}: 의존성 {dep} 의 `registry-index = \"{ri}\"` 는 공급망 고정 정책상 금지됨 (임의 레지스트리 인덱스 전환 차단, #1001)"
        ));
    }
    if let Some(p) = &spec.path {
        if Path::new(p).is_absolute() || p.contains('\\') {
            errs.push(format!(
                "{where_label}: 의존성 {dep} 의 `path = \"{p}\"` 는 저장소 상대 경로만 허용됨 (#1001)"
            ));
            return;
        }
        let target = resolve_canonical(&base_dir.join(p));
        if !member_dirs_norm.contains(&target) {
            errs.push(format!(
                "{where_label}: 의존성 {dep} 의 `path = \"{p}\"` 대상이 검사된 워크스페이스 멤버가 아님 (비멤버·탈출 경로 금지, #1001)"
            ));
        }
    }
}

/// 한 매니페스트의 `[<section>]` 의존성 표를 읽는다.
/// 점 표기(`serde_json.workspace = true`, `dependencies.serde = "1"`), 인라인 표, `[dependencies.serde_json]` 표제를 모두 정규화해 받는다.
fn collect_deps(doc: &TomlDoc, section: &str) -> Result<BTreeMap<String, DepSpec>, String> {
    let root_segs = split_toml_key_segments(section);
    let mut raw: BTreeMap<String, BTreeMap<String, TomlVal>> = BTreeMap::new();
    for (full, val) in flatten_all_doc_paths(doc) {
        if full.len() < root_segs.len() || full[..root_segs.len()] != root_segs[..] {
            continue;
        }
        let tail = &full[root_segs.len()..];
        match tail {
            [] => match val {
                TomlVal::Table(t) if t.is_empty() => {}
                _ => return Err(format!("{section} 이 표가 아님")),
            },
            [dep] => match val {
                TomlVal::Str(ver) => {
                    if raw
                        .entry(dep.clone())
                        .or_default()
                        .insert("version".to_string(), TomlVal::Str(ver))
                        .is_some()
                    {
                        return Err(format!("{section}.{dep}.version 중복 선언"));
                    }
                }
                TomlVal::Table(t) if t.is_empty() => {
                    raw.entry(dep.clone()).or_default();
                }
                _ => return Err(format!("{section}.{dep} 값이 문자열·표가 아님")),
            },
            [dep, field] => {
                if raw
                    .entry(dep.clone())
                    .or_default()
                    .insert(field.clone(), val)
                    .is_some()
                {
                    return Err(format!("{section}.{dep}.{field} 중복 선언"));
                }
            }
            _ => {
                return Err(format!(
                    "{section}.{}: 중첩 의존성 하위 표 `{}` 는 지원하지 않음",
                    tail[0],
                    tail[1..].join(".")
                ))
            }
        }
    }
    let mut out = BTreeMap::new();
    for (name, table) in raw {
        out.insert(name, dep_spec_from_table(&table)?);
    }
    Ok(out)
}

/// 멤버 매니페스트 하나에 존재하는 모든 의존성 섹션 루트(`dependencies`, `dev[-_]dependencies`,
/// `build[-_]dependencies`, `target.<cfg>.<dep-kind>`)를 수집한다.
fn member_dep_sections(doc: &TomlDoc) -> Vec<String> {
    let mut roots: BTreeSet<String> = BTreeSet::new();
    for (full, _) in flatten_all_doc_paths(doc) {
        if let Some(first) = full.first().map(String::as_str) {
            if is_dep_kind_seg(first) {
                roots.insert(first.to_string());
            } else if first == "target" && full.len() >= 3 && is_dep_kind_seg(&full[2]) {
                roots.insert(full[..3].join("."));
            }
        }
    }
    roots.into_iter().collect()
}

/// 멤버 디렉터리(canonicalize 된 `base`) 기준 상대 경로를 심볼릭 링크를 따라 해소한다.
/// 존재하는 구성 요소는 canonicalize 하고, 아직 없는 구성 요소는 어휘적으로 붙인다.
/// 끊긴 심볼릭 링크·해소 실패·파일을 경유하는 경로는 None(fail-closed).
fn resolve_target_through_symlinks(base: &Path, raw: &str) -> Option<PathBuf> {
    use std::path::Component;
    let mut cur = base.to_path_buf();
    let comps: Vec<Component> = Path::new(raw).components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                cur.pop();
            }
            Component::Normal(name) => {
                cur.push(name);
                if fs::symlink_metadata(&cur).is_ok() {
                    cur = fs::canonicalize(&cur).ok()?;
                    if idx + 1 < comps.len() && !cur.is_dir() {
                        return None;
                    }
                }
            }
            _ => return None,
        }
    }
    Some(cur)
}

/// 명시 타깃(`[[bin]]`·`[lib]`·인라인 배열·`package.build`)의 path 가 멤버 디렉터리 안인지 검사한다.
/// 어휘적 `../` 탈출뿐 아니라 멤버 안 심볼릭 링크(`src/` 자체나 `src/main.rs`)를 경유한
/// 탈출도 canonicalize 후 멤버 디렉터리와 대조해 차단한다.
fn check_target_path_inside_member(
    rel: &str,
    label: &str,
    raw: &str,
    member_dir: &Path,
    errs: &mut Vec<String>,
) {
    if Path::new(raw).is_absolute() || raw.contains('\\') || raw.trim().is_empty() {
        errs.push(format!(
            "{rel}: {label} path `{raw}` 는 멤버 디렉터리 안의 상대 경로만 허용됨 (#1001)"
        ));
        return;
    }
    let base = normalize_lexical(member_dir);
    let target = normalize_lexical(&member_dir.join(raw));
    if !target.starts_with(&base) || target == base {
        errs.push(format!(
            "{rel}: {label} path `{raw}` 가 멤버 디렉터리 밖으로 탈출함 (#1001)"
        ));
        return;
    }
    let resolved = fs::canonicalize(member_dir)
        .ok()
        .and_then(|canonical_base| {
            resolve_target_through_symlinks(&canonical_base, raw)
                .filter(|t| t.starts_with(&canonical_base) && t != &canonical_base)
        });
    if resolved.is_none() {
        errs.push(format!(
            "{rel}: {label} path `{raw}` 가 멤버 디렉터리 밖으로 탈출함 (심볼릭 링크 경유 포함, #1001)"
        ));
    }
}

fn collect_target_paths(val: &TomlVal, out: &mut Vec<String>) {
    match val {
        TomlVal::Table(map) => {
            for (k, v) in map {
                if k == "path" {
                    if let TomlVal::Str(p) = v {
                        out.push(p.clone());
                    }
                }
            }
        }
        TomlVal::Array(items) => {
            for item in items {
                collect_target_paths(item, out);
            }
        }
        _ => {}
    }
}

fn parse_version_core(core: &str) -> Option<Vec<u64>> {
    let core = core.split(['-', '+']).next().unwrap_or("").trim();
    if core.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for seg in core.split('.') {
        let seg = seg.trim();
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out.push(seg.parse::<u64>().ok()?);
    }
    if out.len() > 3 {
        return None;
    }
    while out.len() < 3 {
        out.push(0);
    }
    Some(out)
}

/// 와일드카드(`*`/`x`)뿐 아니라 와일드카드 동등 범위(`>=0`, `>0.0.0`, `<999999`, 상한 없는 `>=1`)도 거부한다.
/// 허용 형태: 캐럿 의미의 맨 버전/`^`/`~`/`=`(전부 0인 코어 제외), 또는 하한(`>=`/`>`, 전부 0 제외)과
/// 하한의 다음 파괴 경계를 넘지 않는 상한(`<`/`<=`)을 함께 가진 범위뿐이다. 해석 불가 형태는 fail-closed.
fn is_wildcard_version_req(ver: &str) -> bool {
    let trimmed = ver.trim();
    if trimmed.is_empty() || trimmed.contains('*') {
        return true;
    }
    let mut lower: Option<Vec<u64>> = None;
    let mut upper: Option<Vec<u64>> = None;
    let mut bounded_single = false;
    for comp in trimmed.split(',') {
        let comp = comp.trim();
        if comp.is_empty() {
            return true;
        }
        let (op, core) = if let Some(rest) = comp.strip_prefix(">=") {
            (">=", rest)
        } else if let Some(rest) = comp.strip_prefix("<=") {
            ("<=", rest)
        } else if let Some(rest) = comp.strip_prefix('>') {
            (">", rest)
        } else if let Some(rest) = comp.strip_prefix('<') {
            ("<", rest)
        } else if let Some(rest) = comp.strip_prefix('^') {
            ("^", rest)
        } else if let Some(rest) = comp.strip_prefix('~') {
            ("~", rest)
        } else if let Some(rest) = comp.strip_prefix('=') {
            ("=", rest)
        } else {
            ("^", comp)
        };
        let Some(v) = parse_version_core(core) else {
            return true;
        };
        if v.iter().all(|n| *n == 0) {
            return true;
        }
        match op {
            "^" | "~" | "=" => bounded_single = true,
            ">=" | ">" => {
                if lower.is_some() {
                    return true;
                }
                lower = Some(v);
            }
            _ => {
                if upper.is_some() {
                    return true;
                }
                upper = Some(v);
            }
        }
    }
    if bounded_single {
        // 캐럿/틸드/정확 고정에 범위 비교자를 섞으면 의미가 넓어질 수 있어 거부한다.
        return lower.is_some() || upper.is_some();
    }
    match (lower, upper) {
        (Some(lo), Some(hi)) => {
            if hi <= lo {
                return true;
            }
            // 상한은 하한의 다음 파괴 경계(메이저>0이면 메이저+1, 0.x면 마이너+1, 0.0.x면 패치+1)를 넘을 수 없다.
            // 경계 계산이 오버플로하면(예: `>=0.18446744073709551615, <1`) 패닉 대신 fail-closed 로 거부한다.
            let boundary = if lo[0] > 0 {
                lo[0].checked_add(1).map(|n| vec![n, 0, 0])
            } else if lo[1] > 0 {
                lo[1].checked_add(1).map(|n| vec![0, n, 0])
            } else {
                lo[2].checked_add(1).map(|n| vec![0, 0, n])
            };
            match boundary {
                Some(boundary) => hi > boundary,
                None => true,
            }
        }
        _ => true,
    }
}

/// `idx` 위치 구성 요소를 1 올린 경계 버전을 만든다. 오버플로하면 None(상한 없음으로 취급할지는 호출자가 정한다).
fn version_boundary(v: &[u64], idx: usize) -> Option<Vec<u64>> {
    let mut out = vec![0u64; 3];
    out[..idx].copy_from_slice(&v[..idx]);
    out[idx] = v[idx].checked_add(1)?;
    Some(out)
}

/// Cargo.lock 에 고정된 버전이 선언된 버전 요구 범위를 만족하는지 판정한다.
/// 해석 불가·프리릴리스 lock 버전(정확 고정 제외)은 fail-closed 로 불만족 처리한다.
fn lock_version_satisfies_req(req: &str, lock_version: &str) -> bool {
    let lock_trimmed = lock_version.trim();
    let lock_core = lock_trimmed.split('+').next().unwrap_or("");
    if lock_core.contains('-') {
        // 프리릴리스 lock 버전은 정확히 그 버전을 고정한 요구만 만족한다.
        return req
            .split(',')
            .any(|comp| comp.trim().strip_prefix('=').map(str::trim) == Some(lock_core));
    }
    let Some(lock) = parse_version_core(lock_trimmed) else {
        return false;
    };
    if lock_core.split('.').count() != 3 {
        return false;
    }
    let trimmed = req.trim();
    if trimmed.is_empty() || trimmed.contains('*') {
        return false;
    }
    for comp in trimmed.split(',') {
        let comp = comp.trim();
        if comp.is_empty() {
            return false;
        }
        let (op, core) = if let Some(rest) = comp.strip_prefix(">=") {
            (">=", rest)
        } else if let Some(rest) = comp.strip_prefix("<=") {
            ("<=", rest)
        } else if let Some(rest) = comp.strip_prefix('>') {
            (">", rest)
        } else if let Some(rest) = comp.strip_prefix('<') {
            ("<", rest)
        } else if let Some(rest) = comp.strip_prefix('^') {
            ("^", rest)
        } else if let Some(rest) = comp.strip_prefix('~') {
            ("~", rest)
        } else if let Some(rest) = comp.strip_prefix('=') {
            ("=", rest)
        } else {
            ("^", comp)
        };
        let core = core.trim();
        if core.contains('-') {
            return false;
        }
        let Some(v) = parse_version_core(core) else {
            return false;
        };
        let precision = core
            .split('+')
            .next()
            .unwrap_or("")
            .split('.')
            .count()
            .min(3);
        // 경계가 오버플로하면 상한 비교는 항상 참, 하한 경계 비교는 항상 거짓이다.
        let below_boundary = |idx: usize| match version_boundary(&v, idx) {
            Some(boundary) => lock < boundary,
            None => true,
        };
        let at_or_above_boundary = |idx: usize| match version_boundary(&v, idx) {
            Some(boundary) => lock >= boundary,
            None => false,
        };
        let ok = match op {
            "^" => {
                // 캐럿: 명시 범위 안에서 0이 아닌 첫 구성 요소가 파괴 경계다.
                // 전부 0이면 명시된 마지막 구성 요소가 경계다(^0.0 := <0.1.0).
                let idx = (0..precision).find(|&i| v[i] > 0).unwrap_or(precision - 1);
                lock >= v && below_boundary(idx)
            }
            "~" => {
                let idx = if precision == 1 { 0 } else { 1 };
                lock >= v && below_boundary(idx)
            }
            "=" => lock >= v && below_boundary(precision - 1),
            ">=" => lock >= v,
            ">" => {
                if precision == 3 {
                    lock > v
                } else {
                    at_or_above_boundary(precision - 1)
                }
            }
            "<" => lock < v,
            _ => {
                if precision == 3 {
                    lock <= v
                } else {
                    below_boundary(precision - 1)
                }
            }
        };
        if !ok {
            return false;
        }
    }
    true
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

fn parse_strict_iso_date(s: &str) -> Option<Date> {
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
    crate::datetime::parse_date(s)
}

fn parse_strict_semver_num(s: &str) -> Option<u64> {
    if s.is_empty()
        || !s.bytes().all(|b| b.is_ascii_digit())
        || (s.len() > 1 && s.starts_with('0'))
    {
        return None;
    }
    s.parse::<u64>().ok()
}

fn is_valid_semver_ident_list(s: &str, forbid_numeric_leading_zero: bool) -> bool {
    !s.is_empty()
        && s.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && (!forbid_numeric_leading_zero
                    || !seg.bytes().all(|b| b.is_ascii_digit())
                    || seg.len() == 1
                    || !seg.starts_with('0'))
        })
}

/// SemVer 2.0.0 버전이 최소 정식 기준(`min`) 이상인지 엄격히 검사한다.
/// 동일 `(major, minor, patch)` 프리릴리스(`-alpha.1` 등)는 정식 릴리스보다 낮게 취급하고,
/// 선행 0(`0.042.0`)이나 비정상 식별자는 `None`(fail-closed)을 돌려준다.
fn parse_semver_release_at_least(ver: &str, min: (u64, u64, u64)) -> Option<bool> {
    let trimmed = ver.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_build = match trimmed.split_once('+') {
        Some((lhs, build)) => {
            if !is_valid_semver_ident_list(build, false) {
                return None;
            }
            lhs
        }
        None => trimmed,
    };
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) => {
            if !is_valid_semver_ident_list(pre, true) {
                return None;
            }
            (c, Some(pre))
        }
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parse_strict_semver_num(parts.next()?)?;
    let minor = parse_strict_semver_num(parts.next()?)?;
    let patch = parse_strict_semver_num(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let triple = (major, minor, patch);
    let ok = if triple > min {
        true
    } else if triple == min {
        prerelease.is_none()
    } else {
        false
    };
    Some(ok)
}

/// `deny.toml` 의 공급망·자문·라이선스·출처 거부 수준과 `Cargo.lock` 정합성을 검증한다 (#1108).
fn check_deny_toml(
    root: &Path,
    lock_exists: bool,
    lock_parse_ok: bool,
    lock_pkgs: &[LockPkg],
    today: Option<Date>,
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
    const ALLOWED_LICENSES_KEYS: &[&str] =
        &["unused-allowed-license", "allow", "confidence-threshold"];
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
                errs.push(
                    "deny.toml [advisories] db-path 는 비어 있지 않은 문자열이어야 함".to_string(),
                );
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
    let quick_xml_pkgs: Vec<&LockPkg> = lock_pkgs
        .iter()
        .filter(|p| p.name == "quick-xml")
        .collect();
    let quick_xml_absent_or_all_ge_0_41 = lock_exists
        && lock_parse_ok
        && quick_xml_pkgs.iter().all(|p| {
            p.version
                .as_deref()
                .and_then(|v| parse_semver_release_at_least(v, (0, 41, 0)))
                == Some(true)
        });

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
                    if quick_xml_absent_or_all_ge_0_41
                        && matches!(id, "RUSTSEC-2026-0194" | "RUSTSEC-2026-0195")
                    {
                        errs.push(format!(
                            "deny.toml [advisories] {id} 는 Cargo.lock 에 취약한 quick-xml (< 0.41.0) 이 없는 상태(부재 또는 >= 0.41.0)에서 이미 해소된 사문화 예외임 (unused-ignored-advisory 정합 위반, ignore 에서 제거할 것, #921, #1267)"
                        ));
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

fn strip_yaml_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut prev_ws = true;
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
            prev_ws = false;
            continue;
        } else if ch == '#' && prev_ws {
            return &line[..i];
        }
        prev_ws = ch.is_whitespace();
    }
    line
}

fn unquote_yaml_scalar(s: &str) -> Result<String, String> {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        let mut out = String::new();
        let mut chars = inner.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    return Err(format!(
                        "단일 따옴표 YAML 스칼라 내 이스케이프되지 않은 `'`: {t}"
                    ));
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }
    if t.starts_with('\'') {
        return Err(format!("닫히지 않은 단일 따옴표 YAML 스칼라: {t}"));
    }
    if let Some(inner) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('0') => out.push('\0'),
                    Some('a') => out.push('\u{7}'),
                    Some('b') => out.push('\u{8}'),
                    Some('t') | Some('\t') => out.push('\t'),
                    Some('n') => out.push('\n'),
                    Some('v') => out.push('\u{b}'),
                    Some('f') => out.push('\u{c}'),
                    Some('r') => out.push('\r'),
                    Some('e') => out.push('\u{1b}'),
                    Some(' ') => out.push(' '),
                    Some('"') => out.push('"'),
                    Some('/') => out.push('/'),
                    Some('\\') => out.push('\\'),
                    Some(kind @ ('x' | 'u' | 'U')) => {
                        let digits = match kind {
                            'x' => 2,
                            'u' => 4,
                            _ => 8,
                        };
                        let hex: String = chars.by_ref().take(digits).collect();
                        if hex.len() != digits || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                            return Err(format!(
                                "유효하지 않은 YAML 16진 이스케이프: \\{kind}{hex}"
                            ));
                        }
                        let code = u32::from_str_radix(&hex, 16).map_err(|_| {
                            format!("유효하지 않은 YAML 16진 이스케이프: \\{kind}{hex}")
                        })?;
                        let decoded = char::from_u32(code).ok_or_else(|| {
                            format!("유효하지 않은 YAML 유니코드 스칼라: \\{kind}{hex}")
                        })?;
                        out.push(decoded);
                    }
                    Some(other) => {
                        return Err(format!("지원하지 않는 YAML 문자열 이스케이프: \\{other}"));
                    }
                    None => return Err("끝나지 않은 YAML 문자열 이스케이프".to_string()),
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }
    if t.starts_with('"') {
        return Err(format!("닫히지 않은 큰따옴표 YAML 스칼라: {t}"));
    }
    Ok(t.to_string())
}

fn is_lower_hex_n(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && !s.bytes().all(|b| b == b'0')
}

fn is_yaml_block_scalar_header(val: &str) -> bool {
    let t = val.trim();
    let Some(first) = t.chars().next() else {
        return false;
    };
    if first != '|' && first != '>' {
        return false;
    }
    t[1..]
        .chars()
        .all(|c| c == '+' || c == '-' || c.is_ascii_digit())
}

fn split_yaml_kv(s: &str) -> Option<(&str, &str)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let bytes = s.as_bytes();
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
        } else if ch == ':' && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) {
            return Some((&s[..i], &s[i + 1..]));
        }
    }
    None
}

fn has_unquoted_flow_brace(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut expr_depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if q == b'"' && b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if i + 2 < bytes.len() && &bytes[i..i + 3] == b"${{" {
            expr_depth += 1;
            i += 3;
            continue;
        }
        if expr_depth > 0 && i + 1 < bytes.len() && &bytes[i..i + 2] == b"}}" {
            expr_depth -= 1;
            i += 2;
            continue;
        }
        if expr_depth == 0 && (b == b'{' || b == b'}') {
            return true;
        }
        i += 1;
    }
    expr_depth > 0
}

fn has_yaml_anchor_token(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                if q == '\'' && chars.get(i + 1) == Some(&'\'') {
                    // 단일 따옴표 스칼라 안의 `''` 는 이스케이프된 따옴표다.
                    i += 1;
                } else {
                    quote = None;
                }
            }
            i += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            // 따옴표는 스칼라 시작 위치(줄 시작, `:`/`-`/`[`/`{`/`,`/`?` 뒤)에서만 연다.
            // plain scalar 내부의 아포스트로피(`don't`)가 따옴표 상태를 열어 뒤의
            // 앵커(`[don't, &a ..]`)를 가리는 desync 우회를 막는다.
            let prev_non_ws = chars[..i].iter().rev().find(|c| !c.is_whitespace());
            let scalar_start = match prev_non_ws {
                None => true,
                Some(p) => matches!(p, ':' | '-' | '[' | '{' | ',' | '?'),
            };
            if scalar_start {
                quote = Some(ch);
            }
            i += 1;
            continue;
        }
        if ch == '&' || ch == '*' {
            let prev_ok = i == 0
                || chars[i - 1].is_whitespace()
                || matches!(chars[i - 1], ':' | '-' | '[' | '{' | ',');
            let next_ok = chars
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
            if prev_ok && next_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn parse_yaml_flow_sequence(raw: &str) -> Result<Vec<String>, String> {
    let t = raw.trim();
    if !balanced(t) {
        return Err(format!("닫히지 않은 흐름 시퀀스: `{t}`"));
    }
    let Some(inner) = t.strip_prefix('[').and_then(|x| x.strip_suffix(']')) else {
        return Err(format!("흐름 시퀀스 `[...]` 가 아님: `{t}`"));
    };
    let mut out = Vec::new();
    for part in split_top_level(inner, ',') {
        if part.is_empty() {
            continue;
        }
        if has_unquoted_flow_brace(&part) || part.contains('[') || part.contains(']') {
            return Err(format!("중첩 흐름 컬렉션은 지원하지 않음: `{part}`"));
        }
        let v = unquote_yaml_scalar(&part)?;
        let v = v.trim();
        if v.is_empty() {
            return Err(format!("빈 흐름 시퀀스 항목: `{t}`"));
        }
        out.push(v.to_string());
    }
    Ok(out)
}

fn validate_image_digest(
    rel: &str,
    line_no: usize,
    context: &str,
    raw: &str,
    errs: &mut Vec<String>,
) {
    let val = match unquote_yaml_scalar(raw) {
        Ok(v) => v,
        Err(e) => {
            errs.push(format!(
                "{rel}:{line_no}: {context} 이미지 스칼라 파싱 실패: {e}"
            ));
            return;
        }
    };
    let val = val.trim();
    let ok = !val.is_empty()
        && !val.contains("${{")
        && !val.chars().any(char::is_whitespace)
        && val
            .rsplit_once("@sha256:")
            .is_some_and(|(img, digest)| !img.is_empty() && is_lower_hex_n(digest, 64));
    if !ok {
        errs.push(format!(
            "{rel}:{line_no}: {context} image `{val}` must pin `@sha256:<64-lowercase-hex>` (#1001)"
        ));
    }
}

/// Dockerfile 명령 줄에서 heredoc 구분자(`<<EOF`, `<<-EOF`, `<<'EOF'`, `<<"EOF"`)를 찾는다.
/// 따옴표·이스케이프 안의 `<<` 와 here-string(`<<<`)은 제외한다.
fn dockerfile_heredoc_markers(line: &str) -> Vec<(String, bool)> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '\\' {
            i += 2;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            i += 1;
            continue;
        }
        if ch == '<' && i + 1 < chars.len() && chars[i + 1] == '<' {
            if i + 2 < chars.len() && chars[i + 2] == '<' {
                i += 3;
                continue;
            }
            let mut j = i + 2;
            let mut strip_tabs = false;
            if j < chars.len() && chars[j] == '-' {
                strip_tabs = true;
                j += 1;
            }
            let mut delim_quote: Option<char> = None;
            if j < chars.len() && (chars[j] == '"' || chars[j] == '\'') {
                delim_quote = Some(chars[j]);
                j += 1;
            }
            let start = j;
            while j < chars.len() {
                let c = chars[j];
                if let Some(q) = delim_quote {
                    if c == q {
                        break;
                    }
                } else if c.is_whitespace()
                    || matches!(c, '<' | '>' | '|' | '&' | ';' | '(' | ')' | '"' | '\'')
                {
                    break;
                }
                j += 1;
            }
            if j > start {
                let delim: String = chars[start..j].iter().collect();
                if delim_quote.is_some() && j < chars.len() {
                    j += 1;
                }
                out.push((delim, strip_tabs));
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Dockerfile 명령 줄의 선행 `--flag[=value]` 옵션을 정규화해 돌려주고, 옵션 뒤 첫 토큰 인덱스를 함께 돌려준다.
fn dockerfile_leading_options(tokens: &[&str]) -> (Vec<(String, Option<String>)>, usize) {
    let mut opts = Vec::new();
    let mut idx = 1usize;
    while idx < tokens.len() && tokens[idx].starts_with("--") {
        let norm: String = tokens[idx]
            .chars()
            .filter(|c| *c != '"' && *c != '\'' && *c != '\\')
            .collect();
        if let Some((name, val)) = norm.split_once('=') {
            opts.push((name.to_ascii_lowercase(), Some(val.to_string())));
            idx += 1;
        } else {
            let lower = norm.to_ascii_lowercase();
            // RUN 계열 플래그만 공백으로 띄운 값을 받는다. ADD `--link` 처럼 불리언 플래그가
            // 다음 토큰(예: 원격 URL)을 값으로 삼켜 검사를 우회하지 않게 한다.
            let takes_separate_value = matches!(
                lower.as_str(),
                "--mount" | "--network" | "--security" | "--device"
            );
            if takes_separate_value && idx + 1 < tokens.len() && !tokens[idx + 1].starts_with('-') {
                let val_norm: String = tokens[idx + 1]
                    .chars()
                    .filter(|c| *c != '"' && *c != '\'' && *c != '\\')
                    .collect();
                opts.push((lower, Some(val_norm)));
                idx += 2;
            } else {
                opts.push((lower, None));
                idx += 1;
            }
        }
    }
    (opts, idx)
}

/// `--mount` 옵션 값에서 `from=` 필드 값을 뽑는다(따옴표·백스래시 정규화, 키 대소문자 무시).
fn dockerfile_mount_from_values(spec: &str) -> Vec<String> {
    let mut out = Vec::new();
    for field in spec.split(',') {
        let field = field.trim();
        let Some((k, v)) = field.split_once('=') else {
            continue;
        };
        let key: String = k
            .chars()
            .filter(|c| *c != '"' && *c != '\'' && *c != '\\' && !c.is_whitespace())
            .collect();
        if !key.eq_ignore_ascii_case("from") {
            continue;
        }
        let val: String = v
            .chars()
            .filter(|c| *c != '"' && *c != '\'' && *c != '\\')
            .collect();
        let val = val.trim();
        if !val.is_empty() {
            out.push(val.to_string());
        }
    }
    out
}

/// 명령행에서 앞선 공백 구분 토큰 `n`개를 건너뛴 나머지 원문 슬라이스를 돌려준다.
fn dockerfile_skip_ws_tokens(s: &str, n: usize) -> &str {
    let mut rest = s.trim_start();
    for _ in 0..n {
        let trimmed = rest.trim_start();
        let end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
        rest = &trimmed[end..];
        if rest.is_empty() {
            return "";
        }
    }
    rest.trim_start()
}

/// Dockerfile 명령 인자를 BuildKit(`parseWords`)과 같은 규칙으로 단어 분해한다.
/// 따옴표 밖 공백에서만 단어를 나누고, 따옴표 문자는 단어에서 제거하며, 작은따옴표
/// 밖의 백슬래시는 다음 문자를 그대로 잇는다. 따옴표 안의 공백·`=`·`$` 는 같은
/// 단어의 일부로 남으므로 값 안의 `$VAR`·`APT_CONFIG=` 조각을 키로 오인하지 않는다.
/// 입력 끝에서 따옴표가 닫히지 않았으면 BuildKit 도 구문 오류로 빌드를 거부하므로
/// 그 따옴표 문자를 `Err` 로 돌려주어 호출부가 fail-closed 로 거부하게 한다 (`NB-1`).
fn dockerfile_parse_words(s: &str) -> Result<Vec<String>, char> {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\' && q != '\'' {
                    if let Some(next) = chars.next() {
                        word.push(next);
                    }
                } else {
                    word.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    in_word = true;
                } else if ch == '\\' {
                    if let Some(next) = chars.next() {
                        word.push(next);
                    }
                    in_word = true;
                } else if ch.is_whitespace() {
                    if in_word {
                        words.push(std::mem::take(&mut word));
                        in_word = false;
                    }
                } else {
                    word.push(ch);
                    in_word = true;
                }
            }
        }
    }
    if let Some(q) = quote {
        return Err(q);
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// Dockerfile JSON 배열 형식(`["src", "dest"]`)의 문자열 원소를 해석한다.
/// `\/`·`\uXXXX` 등 JSON 이스케이프도 복원하며, 형식 오류는 fail-closed로 돌려준다.
fn parse_dockerfile_json_array(s: &str) -> Result<Vec<String>, String> {
    let t = s.trim();
    let bytes = t.as_bytes();
    if bytes.first() != Some(&b'[') {
        return Err(format!("JSON 배열은 `[` 로 시작해야 함: `{t}`"));
    }
    let mut i = 1usize;
    let mut items: Vec<String> = Vec::new();
    let skip_ws = |i: &mut usize| {
        while *i < bytes.len() && bytes[*i].is_ascii_whitespace() {
            *i += 1;
        }
    };
    skip_ws(&mut i);
    if i < bytes.len() && bytes[i] == b']' {
        i += 1;
        skip_ws(&mut i);
        if i != bytes.len() {
            return Err(format!("JSON 배열 뒤에 불필요한 문자가 있음: `{t}`"));
        }
        return Ok(items);
    }
    loop {
        skip_ws(&mut i);
        if i >= bytes.len() || bytes[i] != b'"' {
            return Err(format!("JSON 배열 원소는 문자열이어야 함: `{t}`"));
        }
        i += 1;
        let mut out = String::new();
        let mut closed = false;
        while i < bytes.len() {
            let ch = t[i..].chars().next().unwrap();
            if ch == '"' {
                i += 1;
                closed = true;
                break;
            }
            if ch == '\\' {
                i += 1;
                if i >= bytes.len() {
                    return Err("끝나지 않은 JSON 문자열 이스케이프".to_string());
                }
                let esc = t[i..].chars().next().unwrap();
                i += esc.len_utf8();
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{8}'),
                    'f' => out.push('\u{c}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        if i + 4 > bytes.len() {
                            return Err("짧은 JSON \\u 이스케이프".to_string());
                        }
                        let hex = &t[i..i + 4];
                        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return Err(format!("유효하지 않은 JSON \\u 이스케이프: `{hex}`"));
                        }
                        let code = u32::from_str_radix(hex, 16)
                            .map_err(|_| format!("유효하지 않은 JSON \\u 이스케이프: `{hex}`"))?;
                        let decoded = char::from_u32(code).ok_or_else(|| {
                            format!("유효하지 않은 JSON \\u 코드포인트: {code:04x}")
                        })?;
                        out.push(decoded);
                        i += 4;
                    }
                    other => return Err(format!("지원하지 않는 JSON 이스케이프: \\{other}")),
                }
                continue;
            }
            if (ch as u32) < 0x20 {
                return Err("JSON 문자열에 제어 문자가 있음".to_string());
            }
            out.push(ch);
            i += ch.len_utf8();
        }
        if !closed {
            return Err(format!("닫히지 않은 JSON 문자열: `{t}`"));
        }
        items.push(out);
        skip_ws(&mut i);
        if i >= bytes.len() {
            return Err(format!("JSON 배열이 `]` 로 닫히지 않음: `{t}`"));
        }
        match bytes[i] {
            b',' => {
                i += 1;
            }
            b']' => {
                i += 1;
                skip_ws(&mut i);
                if i != bytes.len() {
                    return Err(format!("JSON 배열 뒤에 불필요한 문자가 있음: `{t}`"));
                }
                return Ok(items);
            }
            _ => return Err(format!("JSON 배열에 `,` 또는 `]` 가 필요함: `{t}`")),
        }
    }
}

/// 셸 명령을 따옴표를 존중해 토큰으로 나눈다. 연산자(`&&`·`||`·`;`·`|`·`&`·괄호·리다이렉션)는
/// 별도 토큰으로 남기고, 따옴표는 벗긴다. `#` 주석은 토큰 시작 위치에서만 인정한다.
fn shell_tokens(cmd: &str) -> Vec<String> {
    let chars: Vec<char> = cmd.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut has_cur = false;
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            if q == '"' && ch == '\\' && i + 1 < chars.len() {
                cur.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            i += 1;
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                has_cur = true;
                i += 1;
            }
            '\\' if i + 1 < chars.len() => {
                cur.push(chars[i + 1]);
                has_cur = true;
                i += 2;
            }
            '#' if !has_cur => break,
            '&' | '|' => {
                if has_cur {
                    out.push(std::mem::take(&mut cur));
                    has_cur = false;
                }
                if i + 1 < chars.len() && chars[i + 1] == ch {
                    out.push(format!("{ch}{ch}"));
                    i += 2;
                } else {
                    out.push(ch.to_string());
                    i += 1;
                }
            }
            ';' | '(' | ')' | '`' => {
                if has_cur {
                    out.push(std::mem::take(&mut cur));
                    has_cur = false;
                }
                out.push(ch.to_string());
                i += 1;
            }
            '>' | '<' => {
                // `2>` 처럼 fd 숫자가 붙은 리다이렉션은 숫자까지 연산자로 본다.
                if has_cur && !cur.chars().all(|c| c.is_ascii_digit()) {
                    out.push(std::mem::take(&mut cur));
                }
                let mut op = std::mem::take(&mut cur);
                has_cur = false;
                op.push(ch);
                i += 1;
                if i < chars.len() && chars[i] == ch {
                    op.push(ch);
                    i += 1;
                }
                if i < chars.len() && chars[i] == '&' {
                    op.push('&');
                    i += 1;
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '-') {
                        op.push(chars[i]);
                        i += 1;
                    }
                }
                out.push(op);
            }
            c if c.is_whitespace() => {
                if has_cur {
                    out.push(std::mem::take(&mut cur));
                    has_cur = false;
                }
                i += 1;
            }
            c => {
                cur.push(c);
                has_cur = true;
                i += 1;
            }
        }
    }
    if has_cur {
        out.push(cur);
    }
    out
}

fn is_shell_separator(tok: &str) -> bool {
    matches!(tok, "&&" | "||" | ";" | "|" | "&" | "(" | ")" | "`")
}

fn is_redirection(tok: &str) -> bool {
    let t = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    t.starts_with('>') || t.starts_with('<')
}

/// apt 패키지 인자가 `이름[:아키텍처]=버전` 으로 정확히 고정됐는지 본다 (#921).
/// 변수·글로브·로컬 .deb·버전 없는 이름은 그날 아카이브 상태에 따라 달라지므로 거부한다.
fn is_pinned_apt_package(tok: &str) -> bool {
    let Some((name, version)) = tok.split_once('=') else {
        return false;
    };
    if version.is_empty()
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '~' | ':'))
        || !version.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return false;
    }
    let (pkg, arch) = match name.split_once(':') {
        Some((p, a)) => (p, Some(a)),
        None => (name, None),
    };
    if let Some(a) = arch {
        if a.is_empty()
            || !a.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return false;
        }
    }
    !pkg.is_empty()
        && pkg.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && pkg
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '.' | '-'))
}

/// 값을 받지 않는 apt 플래그. 여기 없는 옵션은 해석을 확정할 수 없어 fail-closed 로 거부한다.
fn is_apt_flag_option(tok: &str) -> bool {
    matches!(
        tok,
        "-y" | "--yes"
            | "--assume-yes"
            | "--assume-no"
            | "-q"
            | "--quiet"
            | "-qq"
            | "-s"
            | "--simulate"
            | "--dry-run"
            | "--no-act"
            | "-d"
            | "--download-only"
            | "-f"
            | "--fix-broken"
            | "-m"
            | "--ignore-missing"
            | "--fix-missing"
            | "--no-install-recommends"
            | "--install-recommends"
            | "--no-install-suggests"
            | "--install-suggests"
            | "--allow-downgrades"
            | "--allow-remove-essential"
            | "--allow-change-held-packages"
            | "-V"
            | "--verbose-versions"
            | "--show-progress"
            | "-u"
            | "--show-upgraded"
            | "--only-upgrade"
            | "--no-upgrade"
            | "--reinstall"
            | "--purge"
            | "--auto-remove"
            | "--mark-auto"
            | "--mark-manual"
            | "--print-uris"
            | "--trivial-only"
            | "-h"
            | "--help"
            | "-v"
            | "--version"
    ) || (tok.len() > 2
        && tok.starts_with('-')
        && !tok.starts_with("--")
        && tok[1..].chars().all(|c| matches!(c, 'y' | 'q' | 's' | 'd' | 'f' | 'm' | 'u' | 'V')))
}

/// apt/apt-get 호출 하나(토큰열에서 명령 위치부터)를 검사하고 소비한 토큰 수를 돌려준다 (#921).
/// `install` 은 모든 패키지가 버전 고정돼야 하고, `upgrade` 계열·`build-dep`·`source` 는
/// 고정할 방법이 없어 거부한다. `-o`/`-c`/`-t` 처럼 소스·설정을 바꾸는 옵션도 거부한다.
fn check_apt_invocation(rel: &str, toks: &[String], errs: &mut Vec<String>) -> usize {
    let mut i = 1usize; // toks[0] 은 apt/apt-get
    let mut subcommand: Option<String> = None;
    let mut packages: Vec<String> = Vec::new();
    let mut only_packages = false;
    while i < toks.len() {
        let tok = &toks[i];
        if is_shell_separator(tok) {
            break;
        }
        if is_redirection(tok) {
            // `>&2` 처럼 대상이 붙은 형태는 다음 토큰을 먹지 않는다.
            if !tok.contains('&') {
                i += 1; // 리다이렉션 대상 건너뜀
            }
            i += 1;
            continue;
        }
        if !only_packages && tok == "--" {
            only_packages = true;
            i += 1;
            continue;
        }
        if !only_packages && tok.starts_with('-') && tok.len() > 1 {
            let (name, inline_val) = match tok.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (tok.as_str(), None),
            };
            if matches!(
                name,
                "-o" | "--option" | "-c" | "--config-file" | "-t" | "--target-release"
                    | "--default-release" | "-a" | "--host-architecture"
            ) {
                errs.push(format!(
                    "{rel}: Dockerfile apt 옵션 `{name}` 은 소스·설정을 바꿀 수 있어 허용되지 않음 (#921)"
                ));
                i += if inline_val.is_none() { 2 } else { 1 };
                continue;
            }
            if is_apt_flag_option(name) && inline_val.is_none() {
                i += 1;
                continue;
            }
            errs.push(format!(
                "{rel}: Dockerfile apt 옵션 `{tok}` 을 해석할 수 없어 거부함 (fail-closed, #921)"
            ));
            i += 1;
            continue;
        }
        if subcommand.is_none() {
            subcommand = Some(tok.clone());
        } else {
            packages.push(tok.clone());
        }
        i += 1;
    }
    match subcommand.as_deref() {
        None => errs.push(format!(
            "{rel}: Dockerfile apt 호출에 하위 명령이 없어 거부함 (fail-closed, #921)"
        )),
        Some("install") => {
            if packages.is_empty() {
                errs.push(format!(
                    "{rel}: Dockerfile `apt install` 에 패키지 인자가 없음 (표준입력·파일 경유 설치는 고정할 수 없어 거부, #921)"
                ));
            }
            for pkg in &packages {
                if !is_pinned_apt_package(pkg) {
                    errs.push(format!(
                        "{rel}: Dockerfile apt 패키지 `{pkg}` 에 버전 고정이 없음 (`이름=버전` 으로 고정한다, #921)"
                    ));
                }
            }
        }
        Some(cmd @ ("upgrade" | "dist-upgrade" | "full-upgrade" | "build-dep" | "source")) => {
            errs.push(format!(
                "{rel}: Dockerfile `apt {cmd}` 은 그날 아카이브의 최신판을 끌어오므로 허용되지 않음 (#921)"
            ));
        }
        Some(
            "update" | "clean" | "autoclean" | "remove" | "purge" | "autoremove" | "check"
            | "policy" | "show" | "search" | "depends" | "rdepends" | "list" | "download",
        ) => {
            if subcommand.as_deref() == Some("download") {
                for pkg in &packages {
                    if !is_pinned_apt_package(pkg) {
                        errs.push(format!(
                            "{rel}: Dockerfile apt 패키지 `{pkg}` 에 버전 고정이 없음 (`이름=버전` 으로 고정한다, #921)"
                        ));
                    }
                }
            }
        }
        Some(other) => errs.push(format!(
            "{rel}: Dockerfile apt 하위 명령 `{other}` 을 해석할 수 없어 거부함 (fail-closed, #921)"
        )),
    }
    i
}

/// 셸 명령 문자열 안의 모든 apt/apt-get 호출을 검사한다. `sh -c "..."` 처럼 공백을 품은
/// 토큰은 안쪽 명령으로 재귀 검사한다.
fn check_apt_shell(rel: &str, cmd: &str, depth: usize, errs: &mut Vec<String>) {
    if depth > 3 {
        errs.push(format!(
            "{rel}: Dockerfile 셸 명령 중첩이 너무 깊어 apt 고정을 확인할 수 없음 (fail-closed, #921)"
        ));
        return;
    }
    let toks = shell_tokens(cmd);
    check_apt_tokens(rel, &toks, depth, errs);
}

/// 한계: 명령어 이름을 변수·IFS 로 가린 호출(`a=apt-get; $a install ...`)은 추적하지
/// 않는다. 반대로 명령 위치가 아닌 `apt` 토큰(예: `echo apt-get`)도 호출로 간주해
/// 거부할 수 있다. 둘 다 의도적 난독화·설명 문자열 영역이라 fail-closed 쪽으로 둔다.
fn check_apt_tokens(rel: &str, toks: &[String], depth: usize, errs: &mut Vec<String>) {
    let mut i = 0usize;
    while i < toks.len() {
        let tok = &toks[i];
        if tok.starts_with("APT_CONFIG=") {
            errs.push(format!(
                "{rel}: Dockerfile `APT_CONFIG` 환경변수는 apt 소스·설정을 바꿀 수 있어 허용되지 않음 (#921)"
            ));
            i += 1;
            continue;
        }
        if tok.contains(char::is_whitespace) {
            check_apt_shell(rel, tok, depth + 1, errs);
            i += 1;
            continue;
        }
        let base = tok.rsplit('/').next().unwrap_or(tok);
        if base == "apt-get" || base == "apt" {
            i += check_apt_invocation(rel, &toks[i..], errs).max(1);
            continue;
        }
        i += 1;
    }
}

fn validate_dockerfile(rel: &str, dockerfile_path: &Path, errs: &mut Vec<String>) {
    let text = match fs::read_to_string(dockerfile_path) {
        Ok(t) => t,
        Err(e) => {
            errs.push(format!("{rel}: Dockerfile 읽기 실패: {e}"));
            return;
        }
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut stages: BTreeSet<String> = BTreeSet::new();
    let mut saw_from = false;
    let mut lines: Vec<String> = Vec::new();
    let mut run_heredoc_bodies: Vec<String> = Vec::new();
    let mut logical = String::new();
    let raw_lines: Vec<&str> = text.lines().collect();
    let mut idx = 0usize;
    while idx < raw_lines.len() {
        let raw = raw_lines[idx];
        idx += 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            if logical.is_empty() {
                lines.push(raw.to_string());
            }
            continue;
        }
        let line = raw.trim_end();
        if let Some(head) = line.strip_suffix('\\') {
            logical.push_str(head);
            continue;
        }
        logical.push_str(line);
        let complete = std::mem::take(&mut logical);
        // heredoc 본문은 명령이 아니므로 다음 명령으로 파싱하지 않고 통째로 건너뛴다.
        let mut pending = dockerfile_heredoc_markers(&complete);
        let mut missing_delim: Option<String> = None;
        let mut heredoc_body: Vec<String> = Vec::new();
        while !pending.is_empty() {
            let (delim, strip_tabs) = pending.remove(0);
            let mut found = false;
            while idx < raw_lines.len() {
                let body_line = raw_lines[idx].trim_end_matches('\r');
                idx += 1;
                heredoc_body.push(body_line.to_string());
                let candidate = if strip_tabs {
                    body_line.trim_start_matches('\t')
                } else {
                    body_line
                };
                if candidate == delim {
                    found = true;
                    break;
                }
            }
            if !found {
                missing_delim = Some(delim);
                break;
            }
        }
        if let Some(delim) = missing_delim {
            errs.push(format!(
                "{rel}: Dockerfile heredoc 종료자 `{delim}` 이(가) 누락됨 (fail-closed, #1001)"
            ));
            return;
        }
        {
            // RUN heredoc 본문은 셸 명령이므로 apt 고정 검사에서 빠지면 우회로가 된다 (#921).
            let head: Vec<&str> = complete.split_whitespace().take(2).collect();
            let is_run = head.first().is_some_and(|t| t.eq_ignore_ascii_case("run"))
                || (head.first().is_some_and(|t| t.eq_ignore_ascii_case("onbuild"))
                    && head.get(1).is_some_and(|t| t.eq_ignore_ascii_case("run")));
            if is_run {
                run_heredoc_bodies.extend(heredoc_body);
            }
        }
        lines.push(complete);
    }
    if !logical.trim().is_empty() {
        lines.push(logical);
    }
    for raw_line in &lines {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            let directive = line.strip_prefix('#').unwrap_or(line).trim();
            if let Some((k, v)) = directive.split_once('=') {
                if k.trim().eq_ignore_ascii_case("syntax") {
                    validate_image_digest(rel, 0, "Dockerfile `# syntax=`", v.trim(), errs);
                } else if k.trim().eq_ignore_ascii_case("escape") && v.trim() != "\\" {
                    errs.push(format!(
                        "{rel}: Dockerfile `# escape={}` 지시어는 허용되지 않음",
                        v.trim()
                    ));
                }
            }
            continue;
        }
        let mut tokens: Vec<&str> = line.split_whitespace().collect();
        let onbuild = tokens
            .first()
            .is_some_and(|t| t.eq_ignore_ascii_case("onbuild"));
        if onbuild {
            tokens.remove(0);
        }
        let Some(instr) = tokens.first() else {
            continue;
        };
        if instr.eq_ignore_ascii_case("from") {
            saw_from = true;
            let mut idx = 1;
            while idx < tokens.len() && tokens[idx].starts_with("--") {
                idx += if tokens[idx].contains('=') { 1 } else { 2 };
            }
            let Some(image) = tokens.get(idx) else {
                errs.push(format!("{rel}: Dockerfile `FROM` 이미지 누락"));
                continue;
            };
            if !image.eq_ignore_ascii_case("scratch")
                && (onbuild || !stages.contains(&image.to_ascii_lowercase()))
            {
                validate_image_digest(rel, 0, "Dockerfile `FROM`", image, errs);
            }
            if tokens
                .get(idx + 1)
                .is_some_and(|t| t.eq_ignore_ascii_case("as"))
            {
                if let Some(stage) = tokens.get(idx + 2) {
                    stages.insert(stage.to_ascii_lowercase());
                }
            }
        } else if instr.eq_ignore_ascii_case("copy") {
            for tok in &tokens[1..] {
                let normalized: String = tok
                    .chars()
                    .filter(|c| *c != '"' && *c != '\'' && *c != '\\')
                    .collect();
                let normalized_lower = normalized.to_ascii_lowercase();
                if let Some(from_lower) = normalized_lower.strip_prefix("--from=") {
                    // Dockerfile 명령·옵션은 대소문자를 무시하므로 `COPY --FROM=`도 동일하게 검사한다.
                    let src = &normalized[normalized.len() - from_lower.len()..];
                    if src.parse::<usize>().is_err()
                        && (onbuild || !stages.contains(&src.to_ascii_lowercase()))
                    {
                        validate_image_digest(rel, 0, "Dockerfile `COPY --from`", src, errs);
                    }
                }
            }
        } else if instr.eq_ignore_ascii_case("run") {
            // BuildKit `RUN --mount=...,from=<image>` 의 외부 이미지 참조도 다이제스트 고정 대상이다.
            let (opts, next_idx) = dockerfile_leading_options(&tokens);
            for (name, val) in opts {
                if name != "--mount" {
                    continue;
                }
                let Some(spec) = val else {
                    errs.push(format!(
                        "{rel}: Dockerfile `RUN --mount` 옵션에 값이 없음 (fail-closed, #1001)"
                    ));
                    continue;
                };
                for from_val in dockerfile_mount_from_values(&spec) {
                    if from_val.parse::<usize>().is_err()
                        && (onbuild || !stages.contains(&from_val.to_ascii_lowercase()))
                    {
                        validate_image_digest(
                            rel,
                            0,
                            "Dockerfile `RUN --mount from`",
                            &from_val,
                            errs,
                        );
                    }
                }
            }
            // apt 패키지 버전 고정 (#921): 베이스 다이제스트를 고정해도 apt 가 그날의
            // 최신 패키지를 끌어오면 같은 커밋이 다른 이미지가 된다.
            let skip = next_idx + if onbuild { 1 } else { 0 };
            let remainder = dockerfile_skip_ws_tokens(line, skip);
            if remainder.starts_with('[') {
                match parse_dockerfile_json_array(remainder) {
                    Ok(items) => check_apt_tokens(rel, &items, 0, errs),
                    Err(e) => errs.push(format!(
                        "{rel}: Dockerfile JSON 배열 `RUN` 파싱 실패: {e} (#921)"
                    )),
                }
            } else if !remainder.is_empty() {
                check_apt_shell(rel, remainder, 0, errs);
            }
        } else if instr.eq_ignore_ascii_case("env") || instr.eq_ignore_ascii_case("arg") {
            // APT_CONFIG 는 -o/-c 와 같은 소스·설정 변경 경로라 환경변수로도 막는다 (#921).
            // BuildKit 은 ENV 키의 따옴표·백슬래시 이스케이프를 확장 단계에서 벗기고
            // 변수 확장까지 하므로, 인용을 인식한 단어 단위로 키만 따옴표·백슬래시를
            // 제거해 비교하고 키에 변수 확장이 있으면 확정할 수 없어 fail-closed 로
            // 거부한다. 값 안의 `$VAR`(`ENV FOO="hello $USER"`)는 키가 아니므로 통과한다.
            let is_arg = instr.eq_ignore_ascii_case("arg");
            let args = match dockerfile_parse_words(dockerfile_skip_ws_tokens(
                line,
                if onbuild { 2 } else { 1 },
            )) {
                Ok(args) => args,
                Err(q) => {
                    // BuildKit 도 닫히지 않은 따옴표를 구문 오류로 거부하므로 fail-closed (`NB-1`).
                    errs.push(format!(
                        "{rel}: Dockerfile `{}` 인용부호 `{q}` 가 닫히지 않음 (fail-closed, #921)",
                        if is_arg { "ARG" } else { "ENV" }
                    ));
                    continue;
                }
            };
            // `ARG` 는 `ENV KEY value` 레거시 형식이 없고 BuildKit(Dockerfile 1.4+)은 공백 구분
            // 모든 단어를 독립된 빌드 인자 선언으로 해석하므로, `=` 유무와 무관하게 모든
            // 단어에서 `=` 앞부분(없으면 단어 전체)을 키로 검사한다 (`BLK-1`).
            // `ARG FOO APT_CONFIG=/tmp/evil.conf`, `ARG FOO=1 APT_CONFIG`, `ARG FOO $V` 의
            // 2번째 이후 키도 우회 없이 잡힌다.
            // `ENV` 는 첫 단어에 `=` 가 없을 때만 레거시 형식(`ENV KEY value`)이라 첫 단어만
            // 키이고 나머지 단어는 전부 값이다. 비레거시 `ENV` 에 `=` 없는 단어가 남으면
            // BuildKit 이 구문 오류로 빌드를 거부하므로 여기서도 fail-closed 로 거부한다 (`NB-1`).
            let env_legacy = !is_arg && args.first().is_some_and(|w| !w.contains('='));
            if !is_arg && !env_legacy {
                if let Some(word) = args.iter().find(|w| !w.contains('=')) {
                    errs.push(format!(
                        "{rel}: Dockerfile `ENV` 비레거시 형식의 단어 `{word}` 에 `=` 가 없음 (fail-closed, #921)"
                    ));
                    continue;
                }
            }
            let keys: Vec<&str> = if env_legacy {
                // 레거시 형식(`ENV KEY value`)은 첫 단어만 키이고 나머지는 전부 값이다.
                args.first().map(String::as_str).into_iter().collect()
            } else {
                // `ARG` 의 `=` 없는 단어(`ARG FOO APT_CONFIG`)도 단어 전체가 키다.
                args.iter()
                    .map(|w| w.split_once('=').map_or(w.as_str(), |(k, _)| k))
                    .collect()
            };
            // `dockerfile_parse_words` 가 따옴표·백슬래시를 이미 벗기지만, 작은따옴표 안의
            // 백슬래시처럼 단어에 그대로 남는 경우(`ENV 'APT\_CONFIG'=...`,
            // `ENV APT\\_CONFIG=...`)까지 닫기 위한 방어적 정규화다.
            if keys.iter().any(|k| {
                let normalized: String = k
                    .chars()
                    .filter(|c| *c != '"' && *c != '\'' && *c != '\\')
                    .collect();
                normalized == "APT_CONFIG" || normalized.contains('$')
            }) {
                errs.push(format!(
                    "{rel}: Dockerfile `APT_CONFIG` 환경변수는 apt 소스·설정을 바꿀 수 있어 허용되지 않음 (#921)"
                ));
            }
        } else if instr.eq_ignore_ascii_case("add") {
            // 원격 ADD(`http(s)://...`)는 `--checksum=` 고정이 있을 때만 허용한다.
            // 공백 구분 형식과 JSON 배열 형식(`ADD ["https://...", "/x"]`) 모두 검사한다.
            let (opts, next_idx) = dockerfile_leading_options(&tokens);
            let has_checksum = opts.iter().any(|(name, val)| {
                name == "--checksum" && val.as_deref().is_some_and(|v| !v.trim().is_empty())
            });
            let skip = next_idx + if onbuild { 1 } else { 0 };
            let remainder = dockerfile_skip_ws_tokens(line, skip);
            if remainder.starts_with('[') {
                match parse_dockerfile_json_array(remainder) {
                    Ok(items) if items.len() >= 2 => {
                        for src in &items[..items.len() - 1] {
                            let lower = src.to_ascii_lowercase();
                            if (lower.starts_with("http://") || lower.starts_with("https://"))
                                && !has_checksum
                            {
                                errs.push(format!(
                                    "{rel}: Dockerfile 원격 `ADD` 소스 `{src}` 에 `--checksum=` 고정이 없음 (#1001)"
                                ));
                            }
                        }
                    }
                    Ok(_) => errs.push(format!(
                        "{rel}: Dockerfile JSON 배열 `ADD` 는 원본과 대상 2개 이상의 문자열이 필요함 (#1001)"
                    )),
                    Err(e) => errs.push(format!(
                        "{rel}: Dockerfile JSON 배열 `ADD` 파싱 실패: {e} (#1001)"
                    )),
                }
            } else if tokens.len() > next_idx + 1 {
                for tok in &tokens[next_idx..tokens.len() - 1] {
                    let src: String = tok.chars().filter(|c| *c != '"' && *c != '\'').collect();
                    let lower = src.to_ascii_lowercase();
                    if (lower.starts_with("http://") || lower.starts_with("https://"))
                        && !has_checksum
                    {
                        errs.push(format!(
                            "{rel}: Dockerfile 원격 `ADD` 소스 `{src}` 에 `--checksum=` 고정이 없음 (#1001)"
                        ));
                    }
                }
            }
        }
    }
    for body_line in &run_heredoc_bodies {
        check_apt_shell(rel, body_line, 0, errs);
    }
    if !saw_from {
        errs.push(format!("{rel}: Dockerfile 에 `FROM` 명령이 없음"));
    }
}

struct LocalScanState<'a> {
    errs: &'a mut Vec<String>,
    checked_local: &'a mut BTreeSet<PathBuf>,
    stack: &'a mut Vec<PathBuf>,
}

fn validate_action_uses_ref(
    root: &Path,
    rel: &str,
    line_no: usize,
    raw_ref: &str,
    allow_local: bool,
    state: &mut LocalScanState<'_>,
) {
    let val = match unquote_yaml_scalar(raw_ref) {
        Ok(v) => v,
        Err(e) => {
            state
                .errs
                .push(format!("{rel}:{line_no}: `uses:` 스칼라 파싱 실패: {e}"));
            return;
        }
    };
    let val = val.trim();
    if val.is_empty() {
        state.errs.push(format!("{rel}:{line_no}: 빈 `uses:` 대상"));
        return;
    }
    if val.contains("${{") || val.starts_with('[') || val.starts_with('{') {
        state.errs.push(format!(
            "{rel}:{line_no}: `uses:` 대상 `{val}` 은 정적 고정 스칼라 문자열이어야 함"
        ));
        return;
    }
    if val.starts_with("./") {
        if val.contains('@') || val.contains('\\') {
            state.errs.push(format!(
                "{rel}:{line_no}: 로컬 참조 `{val}` 에 `@ref` 또는 백슬래시는 허용되지 않음"
            ));
            return;
        }
        if !allow_local {
            state.errs.push(format!(
                "{rel}:{line_no}: 로컬 액션 내부 중첩 로컬 참조 `{val}` 는 허용되지 않음 (fail-closed)"
            ));
            return;
        }
        let mut comps: Vec<std::ffi::OsString> = Vec::new();
        let mut escaped_root = false;
        for comp in Path::new(val).components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::Normal(c) => comps.push(c.to_os_string()),
                _ => {
                    escaped_root = true;
                    break;
                }
            }
        }
        if escaped_root || comps.is_empty() {
            state.errs.push(format!(
                "{rel}:{line_no}: 로컬 참조 `{val}` 가 저장소 루트 밖을 가리킴"
            ));
            return;
        }
        let mut target = root.to_path_buf();
        for c in &comps {
            target.push(c);
            if fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
                state.errs.push(format!(
                    "{rel}:{line_no}: 로컬 참조 `{val}` 경로에 심볼릭 링크가 포함됨 (탈출 차단)"
                ));
                return;
            }
        }
        let reusable_wf = val.starts_with("./.github/workflows/")
            && (val.ends_with(".yml") || val.ends_with(".yaml"));
        if reusable_wf {
            if !target.is_file() {
                state.errs.push(format!(
                    "{rel}:{line_no}: 로컬 재사용 워크플로 `{val}` 파일이 없음"
                ));
                return;
            }
            if state.stack.contains(&target) {
                state.errs.push(format!(
                    "{rel}:{line_no}: 로컬 재사용 워크플로 `{val}` 순환 참조 감지"
                ));
                return;
            }
            if state.checked_local.insert(target.clone()) {
                state.stack.push(target.clone());
                scan_yaml_file(
                    root,
                    &target,
                    true,
                    false,
                    state.errs,
                    state.checked_local,
                    state.stack,
                );
                state.stack.pop();
            }
            return;
        }
        if !val.starts_with("./.github/actions/") {
            state.errs.push(format!(
                "{rel}:{line_no}: 로컬 액션 `{val}` 은 `./.github/actions/<name>` 또는 `./.github/workflows/*.yml` 하위만 허용됨"
            ));
            return;
        }
        if !target.is_dir() {
            state.errs.push(format!(
                "{rel}:{line_no}: 로컬 액션 디렉터리 `{val}` 가 없음"
            ));
            return;
        }
        if target.join("action.yml").is_file() && target.join("action.yaml").is_file() {
            state.errs.push(format!(
                "{rel}:{line_no}: 로컬 액션 `{val}` 에 action.yml 과 action.yaml 이 동시에 있음 (정준 파일 하나만 허용, #1001)"
            ));
        }
        let manifest = if target.join("action.yml").is_file() {
            target.join("action.yml")
        } else if target.join("action.yaml").is_file() {
            target.join("action.yaml")
        } else {
            state.errs.push(format!(
                "{rel}:{line_no}: 로컬 액션 `{val}` 에 action.yml/action.yaml 이 없음"
            ));
            return;
        };
        if state.stack.contains(&target) {
            state
                .errs
                .push(format!("{rel}:{line_no}: 로컬 액션 `{val}` 순환 참조 감지"));
            return;
        }
        if state.checked_local.insert(target.clone()) {
            state.stack.push(target);
            scan_yaml_file(
                root,
                &manifest,
                false,
                true,
                state.errs,
                state.checked_local,
                state.stack,
            );
            state.stack.pop();
        }
        return;
    }
    if let Some(docker_rest) = val.strip_prefix("docker://") {
        let ok = !docker_rest.chars().any(char::is_whitespace)
            && docker_rest
                .rsplit_once("@sha256:")
                .is_some_and(|(img, digest)| !img.is_empty() && is_lower_hex_n(digest, 64));
        if !ok {
            state.errs.push(format!(
                "{rel}:{line_no}: docker action `{val}` must pin `@sha256:<64-lowercase-hex>` (#1001)"
            ));
        }
        return;
    }
    let Some((action_path, git_ref)) = val.rsplit_once('@') else {
        state.errs.push(format!(
            "{rel}:{line_no}: 원격 액션 `{val}` 에 `@<40-char-commit-sha>` 가 없음"
        ));
        return;
    };
    let segs: Vec<&str> = action_path.split('/').collect();
    if segs.len() < 2
        || segs
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == ".." || s.chars().any(char::is_whitespace))
    {
        state.errs.push(format!(
            "{rel}:{line_no}: 유효하지 않은 원격 액션 경로 `{action_path}` (`{val}`)"
        ));
        return;
    }
    if !is_lower_hex_n(git_ref, 40) {
        state.errs.push(format!(
            "{rel}:{line_no}: 액션 `{val}` 이 미고정 또는 비정준 ref `{git_ref}` 를 사용함 (40자 소문자 커밋 SHA 필수)"
        ));
    }
}

fn validate_runs_image(
    rel: &str,
    line_no: usize,
    action_dir: &Path,
    raw: &str,
    errs: &mut Vec<String>,
) {
    let val = match unquote_yaml_scalar(raw) {
        Ok(v) => v,
        Err(e) => {
            errs.push(format!("{rel}:{line_no}: `runs.image` 파싱 실패: {e}"));
            return;
        }
    };
    let val = val.trim();
    if let Some(rest) = val.strip_prefix("docker://") {
        let ok = !rest.chars().any(char::is_whitespace)
            && rest
                .rsplit_once("@sha256:")
                .is_some_and(|(img, digest)| !img.is_empty() && is_lower_hex_n(digest, 64));
        if !ok {
            errs.push(format!(
                "{rel}:{line_no}: docker action image `{val}` must pin `@sha256:<64-lowercase-hex>` (#1001)"
            ));
        }
    } else if val == "Dockerfile" {
        let df = action_dir.join("Dockerfile");
        if !df.is_file() {
            errs.push(format!(
                "{rel}:{line_no}: 로컬 Dockerfile 액션에 `Dockerfile` 이 없음"
            ));
        } else {
            validate_dockerfile(rel, &df, errs);
        }
    } else {
        errs.push(format!(
            "{rel}:{line_no}: 로컬 액션 `runs.image` 는 `Dockerfile` 또는 다이제스트 고정 `docker://...@sha256:<64-lowercase-hex>` 만 허용됨 (`{val}`)"
        ));
    }
}

#[derive(Default)]
struct ServiceTrack {
    name: String,
    indent: usize,
    line_no: usize,
    saw_image: bool,
    child_indent: Option<usize>,
}

fn flush_service_track(rel: &str, svc: &mut Option<ServiceTrack>, errs: &mut Vec<String>) {
    if let Some(s) = svc.take() {
        if !s.saw_image {
            errs.push(format!(
                "{rel}:{}: `services.{}` 블록에 `image:` 다이제스트 고정 항목이 없음 (fail-closed, #1001)",
                s.line_no, s.name
            ));
        }
    }
}

/// 워크플로 파일별로 허용된 쓰기 권한 스코프(#1001 validNB-1).
/// 실재 워크플로(codeql.yml, repos-bump.yml, roadmap-digest.yml, readme-results.yml)가
/// 필요로 하는 스코프만 허용하고 나머지 파일·스코프의 `write` 는 fail-closed로 차단한다.
fn allowed_write_scopes_for(rel: &str) -> &'static [&'static str] {
    match rel {
        ".github/workflows/codeql.yml" => &["security-events"],
        ".github/workflows/repos-bump.yml" => &["contents", "pull-requests"],
        ".github/workflows/roadmap-digest.yml" => &["issues"],
        // readme-results.yml: metrics/readme-results.json 입력으로 README.md의
        // klaw-results 마커 구간만 렌더링해 고정 봇 브랜치에 푸시하고 develop
        // 대상 PR을 생성/갱신/종료하는 단일 목적 워크플로라 contents와
        // pull-requests만 허용한다(2026-12-25 사용자 결정 C안, develop 직푸시
        // 금지·ruleset 유지). actions/issues 등 다른 쓰기 스코프는 허용하지 않는다.
        ".github/workflows/readme-results.yml" => &["contents", "pull-requests"],
        _ => &[],
    }
}

/// 단일행 `permissions: { scope: level, ... }` 흐름 매핑을 해석한다.
/// 형식 오류·중첩 매핑은 fail-closed로 오류를 돌려준다.
fn parse_yaml_permissions_flow_mapping(raw: &str) -> Result<Vec<(String, String)>, String> {
    let t = raw.trim();
    let Some(inner) = t.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Err(format!("단일행 `{{...}}` 흐름 매핑이어야 함: `{t}`"));
    };
    let inner = inner.trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let parts = split_top_level(inner, ',');
    let last = parts.len().saturating_sub(1);
    let mut out = Vec::new();
    for (idx, part) in parts.iter().enumerate() {
        let part = part.trim();
        if part.is_empty() {
            if idx == last {
                continue;
            }
            return Err(format!("빈 흐름 매핑 항목: `{t}`"));
        }
        let mut quote: Option<char> = None;
        let mut escaped = false;
        let mut colon_pos = None;
        for (ci, ch) in part.char_indices() {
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
            } else if ch == ':' {
                colon_pos = Some(ci);
                break;
            }
        }
        let Some(ci) = colon_pos else {
            return Err(format!("흐름 매핑 항목에 `:` 가 없음: `{part}`"));
        };
        let key = part[..ci].trim();
        let val = part[ci + 1..].trim();
        if key.is_empty() || val.is_empty() {
            return Err(format!("흐름 매핑 항목의 키/값이 비어 있음: `{part}`"));
        }
        if key.contains(['{', '}']) || val.contains(['{', '}']) {
            return Err(format!("중첩 흐름 매핑은 허용되지 않음: `{part}`"));
        }
        out.push((key.to_string(), val.to_string()));
    }
    Ok(out)
}

/// `permissions` 항목 하나(`scope: level`)를 파일별 허용목록과 대조한다.
fn check_permission_scope_entry(
    rel: &str,
    line_no: usize,
    context: &str,
    scope_raw: &str,
    level_raw: &str,
    errs: &mut Vec<String>,
) {
    let scope = match unquote_yaml_scalar(scope_raw.trim()) {
        Ok(s) => s,
        Err(e) => {
            errs.push(format!(
                "{rel}:{line_no}: {context} `permissions:` 스코프 파싱 실패: {e} (#1001)"
            ));
            return;
        }
    };
    let level = match unquote_yaml_scalar(level_raw.trim()) {
        Ok(s) => s,
        Err(e) => {
            errs.push(format!(
                "{rel}:{line_no}: {context} `permissions:` 권한 수준 파싱 실패: {e} (#1001)"
            ));
            return;
        }
    };
    let scope = scope.trim();
    let level = level.trim();
    if scope.is_empty() || scope.chars().any(char::is_whitespace) {
        errs.push(format!(
            "{rel}:{line_no}: {context} `permissions:` 스코프 이름이 유효하지 않음: `{scope_raw}` (#1001)"
        ));
        return;
    }
    match level.to_ascii_lowercase().as_str() {
        "read" | "none" => {}
        "write" => {
            if !allowed_write_scopes_for(rel).contains(&scope) {
                errs.push(format!(
                    "{rel}:{line_no}: {context} `permissions.{scope}: write` 는 이 워크플로 파일의 쓰기 허용목록에 없음 (#1001)"
                ));
            }
        }
        _ => errs.push(format!(
            "{rel}:{line_no}: {context} `permissions.{scope}: {level}` 권한 수준은 허용되지 않음 (read/write/none 만 허용, #1001)"
        )),
    }
}

/// `permissions:` 스칼라가 `write-all` 인지 검사하고, 흐름 매핑은 파일별 스코프 허용목록으로 대조한다.
/// 따옴표 스칼라는 복원해 비교하고, 블록 스칼라(`>`/`|` 등)는 호출부에서 fail-closed로 거부한다.
fn check_permissions_write_all(
    rel: &str,
    line_no: usize,
    context: &str,
    val: &str,
    errs: &mut Vec<String>,
) {
    let t = val.trim();
    if t.is_empty() || is_yaml_block_scalar_header(t) {
        return;
    }
    if t.starts_with('!') {
        errs.push(format!(
            "{rel}:{line_no}: {context} `permissions: {t}` YAML 태그는 허용되지 않음 (#1001)"
        ));
        return;
    }
    if t.starts_with('{') {
        match parse_yaml_permissions_flow_mapping(t) {
            Ok(entries) => {
                for (scope, level) in entries {
                    check_permission_scope_entry(rel, line_no, context, &scope, &level, errs);
                }
            }
            Err(e) => errs.push(format!(
                "{rel}:{line_no}: {context} `permissions:` 흐름 매핑 파싱 실패: {e} (#1001)"
            )),
        }
        return;
    }
    match unquote_yaml_scalar(t) {
        Ok(decoded) => {
            if decoded.trim().eq_ignore_ascii_case("write-all") {
                errs.push(format!(
                    "{rel}:{line_no}: {context} `permissions: write-all` 광역 권한은 금지됨 (#1001)"
                ));
            }
        }
        Err(e) => errs.push(format!(
            "{rel}:{line_no}: {context} `permissions:` 스칼라 파싱 실패: {e} (#1001)"
        )),
    }
}

/// 최상위 `on:` 값의 흐름 시퀀스·스칼라·블록 스칼라를 해석해 `pull_request_target` 포함 여부를 검사한다.
/// 블록 매핑(`on:` 값이 빈 경우)의 키는 호출부에서 별도로 검사한다.
fn check_on_trigger_value(rel: &str, line_no: usize, val: &str, errs: &mut Vec<String>) {
    let t = val.trim();
    if t.is_empty() || is_yaml_block_scalar_header(t) {
        return;
    }
    if t.starts_with('[') {
        match parse_yaml_flow_sequence(t) {
            Ok(items) => {
                for item in items {
                    if item.to_ascii_lowercase().contains("pull_request_target") {
                        errs.push(format!(
                            "{rel}:{line_no}: `pull_request_target` 트리거는 공급망 보안 정책상 금지됨"
                        ));
                    }
                }
            }
            Err(e) => errs.push(format!(
                "{rel}:{line_no}: `on:` 흐름 시퀀스 파싱 실패: {e} (#1001)"
            )),
        }
        return;
    }
    if t.starts_with('{') {
        errs.push(format!(
            "{rel}:{line_no}: `on:` 흐름 매핑은 허용되지 않음 (명시적 `on:` 블록 매핑 필수, #1001)"
        ));
        return;
    }
    match unquote_yaml_scalar(t) {
        Ok(decoded) => {
            if decoded
                .trim()
                .to_ascii_lowercase()
                .contains("pull_request_target")
            {
                errs.push(format!(
                    "{rel}:{line_no}: `pull_request_target` 트리거는 공급망 보안 정책상 금지됨"
                ));
            }
        }
        Err(e) => errs.push(format!(
            "{rel}:{line_no}: `on:` 스칼라 파싱 실패: {e} (#1001)"
        )),
    }
}

/// `runs-on` 라벨 고정 검사 (#921). `ubuntu-latest` 같은 가변 라벨은 같은 커밋이
/// 다른 날 다른 러너 이미지에서 돌아 공급망 고정을 깬다. 버전 고정 라벨
/// (`ubuntu-24.04`·`windows-2025`·`macos-15` 등)과 `self-hosted` 목록만 허용하고,
/// 표현식(`${{ matrix.os }}`)은 값을 확정할 수 없어 거부한다(fail-closed).
fn validate_runs_on(rel: &str, line_no: usize, val: &str, errs: &mut Vec<String>) {
    let val = val.trim();
    if val.is_empty() {
        errs.push(format!(
            "{rel}:{line_no}: `runs-on:` 값이 비어 있음 (버전 고정 라벨이나 `[self-hosted, ...]` 목록을 한 줄로 적을 것, #921)"
        ));
        return;
    }
    if val.contains("${{") {
        errs.push(format!(
            "{rel}:{line_no}: `runs-on: {val}` 표현식 라벨은 고정 여부를 확정할 수 없어 허용되지 않음 (#921)"
        ));
        return;
    }
    if let Some(inner) = val.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        let labels: Vec<String> = inner
            .split(',')
            .map(|s| unquote_yaml_scalar(s.trim()).unwrap_or_else(|_| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
        if labels.is_empty() || !labels.iter().any(|l| l == "self-hosted") {
            errs.push(format!(
                "{rel}:{line_no}: `runs-on: {val}` 목록 라벨은 `self-hosted` 를 포함해야 함 (#921)"
            ));
        }
        for label in &labels {
            if label.ends_with("-latest") {
                errs.push(format!(
                    "{rel}:{line_no}: `runs-on` 가변 라벨 `{label}` 은 허용되지 않음 (버전 고정, #921)"
                ));
            }
        }
        return;
    }
    let label = unquote_yaml_scalar(val).unwrap_or_else(|_| val.to_string());
    if is_pinned_runner_label(&label) {
        return;
    }
    errs.push(format!(
        "{rel}:{line_no}: `runs-on: {label}` 은 버전 고정 라벨이 아님 (`ubuntu-24.04` 처럼 고정하거나 `[self-hosted, ...]` 를 쓸 것, #921)"
    ));
}

fn is_pinned_runner_label(label: &str) -> bool {
    // 모양만이 아니라 알려진 호스티드 라벨만 허용한다 (ubuntu-99.99 같은
    // 존재하지 않는 라벨·오타도 게이트에서 잡는다). 새 라벨을 쓸 때는
    // 이 목록에 명시적으로 추가한다.
    matches!(
        label,
        "ubuntu-22.04"
            | "ubuntu-22.04-arm"
            | "ubuntu-24.04"
            | "ubuntu-24.04-arm"
            | "windows-2022"
            | "windows-2025"
            | "macos-13"
            | "macos-13-large"
            | "macos-13-xlarge"
            | "macos-14"
            | "macos-14-large"
            | "macos-14-xlarge"
            | "macos-15"
            | "macos-15-large"
            | "macos-15-xlarge"
            | "macos-15-intel"
            | "macos-26"
            | "macos-26-large"
            | "macos-26-xlarge"
            | "macos-26-intel"
    )
}

/// 라이선스 고지 생성 배선 검사 (#921). 정책 문서(`THIRD_PARTY_NOTICES.md`)와
/// 루트 Dockerfile(배포 이미지)의 생성 단계가 둘 다 있어야 하며, 하나라도
/// 없으면 fail-closed 로 오류다 (문서 삭제가 검사를 끄는 공허 통과 금지).
/// HTML 주석·셸 주석·echo 위장은 배선으로 세지 않는다.
fn check_license_notices_wiring(root: &Path, errs: &mut Vec<String>) {
    let notices_path = root.join("THIRD_PARTY_NOTICES.md");
    let notices = match fs::read_to_string(&notices_path) {
        Ok(n) => n,
        Err(_) => {
            errs.push(
                "THIRD_PARTY_NOTICES.md 가 없음 (라이선스 고지 정책 문서 삭제는 배선 검사를 끌 수 없음, #921)"
                    .to_string(),
            );
            String::new()
        }
    };
    // HTML 주석 구간을 제거한 뒤에만 명령 문구를 찾는다.
    let mut visible = String::with_capacity(notices.len());
    let mut rest = notices.as_str();
    loop {
        match rest.find("<!--") {
            Some(start) => {
                visible.push_str(&rest[..start]);
                match rest[start..].find("-->") {
                    Some(end) => rest = &rest[start + end + 3..],
                    None => break,
                }
            }
            None => {
                visible.push_str(rest);
                break;
            }
        }
    }
    let mentions_cmd = visible.contains("klaw-tools license-notices");
    if !mentions_cmd {
        errs.push(
            "THIRD_PARTY_NOTICES.md 에 `license-notices` 생성 명령이 없음 (정책과 생성 자동화 불일치, #921)"
                .to_string(),
        );
    }
    let dockerfile_path = root.join("Dockerfile");
    match fs::read_to_string(&dockerfile_path) {
        Ok(df) => {
            // 실제 RUN 단계에서 klaw-tools license-notices 를 실행하는 줄만
            // 배선으로 센다. echo/true 뒤에 문자열만 붙인 위장과 인라인
            // 주석 뒤 명령은 세지 않는다.
            // 백슬래시 줄연속을 합쳐 RUN 단계 전체를 한 줄로 본다.
            let joined = df.replace("\r\n", "\n").replace("\\\n", " ");
            let wired = joined.lines().any(|l| {
                let l = l.trim();
                if l.starts_with('#') {
                    return false;
                }
                let Some(run) = l.strip_prefix("RUN ") else {
                    return false;
                };
                // 따옴표 밖 `||`/`;` 는 실패 은폐로 보고 배선으로 세지 않고,
                // `&&` 분할도 따옴표 밖에서만 한다 (echo "x && ..." 위장 차단).
                // `#` 은 단어 시작 위치에서만 인라인 주석이다 (리터럴 '#'·\#·a#b
                // 뒤의 실패 은폐를 주석으로 버리지 않는다).
                let mut segments: Vec<&str> = Vec::new();
                let (mut in_s, mut in_d, mut start) = (false, false, 0usize);
                let mut prev_unescaped_redir = false;
                let mut at_word_start = true;
                let mut end = run.len();
                let bytes = run.as_bytes();
                let mut i = 0usize;
                while i < bytes.len() {
                    match bytes[i] {
                        // 작은따옴표 밖 백슬래시 이스케이프는 다음 바이트를
                        // 연산자·따옴표 토글로 세지 않는다 (\>&, \&& 위장 차단).
                        b'\\' if !in_s => {
                            prev_unescaped_redir = false;
                            at_word_start = false;
                            i += 2;
                            continue;
                        }
                        b'\'' if !in_d => {
                            in_s = !in_s;
                            prev_unescaped_redir = false;
                        }
                        b'"' if !in_s => {
                            in_d = !in_d;
                            prev_unescaped_redir = false;
                        }
                        b'#' if !in_s && !in_d && at_word_start => {
                            end = i;
                            break;
                        }
                        b';' if !in_s && !in_d => return false,
                        // 단일 |/& 도 ||/; 와 같은 실패 은폐라 거부한다
                        // (&& 분할은 아래에서 따로 처리).
                        b'|' if !in_s && !in_d => return false,
                        // fd 복제(2>&1, >&2, <&0, 2>&-)의 & 만 종료 코드를
                        // 전파한다. &> 는 dash 에서 백그라운드+리다이렉트로
                        // 해석돼 실패를 은폐하므로 거부한다. 직전 >/< 가
                        // 이스케이프된 리터럴이면 복제가 아니다.
                        b'&' if !in_s
                            && !in_d
                            && bytes.get(i + 1) != Some(&b'&')
                            && !(prev_unescaped_redir
                                && matches!(
                                    bytes.get(i + 1),
                                    Some(b'0'..=b'9' | b'-')
                                )) =>
                        {
                            return false;
                        }
                        b'&' if !in_s && !in_d && bytes.get(i + 1) == Some(&b'&') => {
                            segments.push(&run[start..i]);
                            i += 1;
                            start = i + 1;
                            prev_unescaped_redir = false;
                        }
                        b'>' | b'<' if !in_s && !in_d => {
                            prev_unescaped_redir = true;
                        }
                        _ => prev_unescaped_redir = false,
                    }
                    // 단어 시작은 이스케이프되지 않은 구분자 뒤에서만 참이다
                    // (\ # 의 # 은 주석이 아니다). 이스케이프된 바이트는
                    // 건너뛴 위치라 여기서 다시 보지 않는다.
                    at_word_start = !in_s
                        && !in_d
                        && matches!(bytes[i], b' ' | b'\t' | b'&' | b';' | b'|');
                    i += 1;
                }
                segments.push(&run[start..end]);
                segments.into_iter().map(str::trim).any(|seg| {
                    let mut toks = seg.split_whitespace();
                    let cmd = toks.next().unwrap_or("");
                    (cmd == "klaw-tools" || cmd.ends_with("/klaw-tools"))
                        && toks.next() == Some("license-notices")
                        && seg.contains("THIRD_PARTY_RUST_LICENSES.md")
                })
            });
            if !wired {
                errs.push(
                    "Dockerfile 에 `license-notices` 로 THIRD_PARTY_RUST_LICENSES.md 를 생성하는 단계가 없음 (배포 이미지에 크레이트 라이선스 고지 누락, #921)"
                        .to_string(),
                );
            }
        }
        Err(_) => errs.push(
            "루트 Dockerfile 이 없어 THIRD_PARTY_RUST_LICENSES.md 배포물 고지 생성을 확정할 수 없음 (#921)"
                .to_string(),
        ),
    }
}

fn scan_yaml_file(
    root: &Path,
    path: &Path,
    is_workflow: bool,
    check_runs_image: bool,
    errs: &mut Vec<String>,
    checked_local: &mut BTreeSet<PathBuf>,
    stack: &mut Vec<PathBuf>,
) {
    let rel = rel_path(root, path);
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            errs.push(format!("{rel}: YAML 파일 읽기 실패: {e}"));
            return;
        }
    };

    if text.starts_with('\u{feff}')
        || text.contains('\u{85}')
        || text.contains('\u{2028}')
        || text.contains('\u{2029}')
        || text.replace("\r\n", "").contains('\r')
    {
        errs.push(format!(
            "{rel}: BOM·NEL·단독 CR 등 비정준 줄바꿈/인코딩 표식은 허용되지 않음 (#1001)"
        ));
    }
    let mut block_scalar_indent: Option<usize> = None;
    let mut on_block_indent: Option<usize> = None;
    let mut permissions_block: Option<(usize, &'static str)> = None;
    let mut pending_uses_indent: Option<(usize, usize)> = None;
    let mut saw_top_permissions = false;
    let mut in_jobs = false;
    let mut current_job_indent: Option<usize> = None;
    let mut job_prop_indent: Option<usize> = None;
    let mut uses_count = 0usize;
    let mut runs_indent: Option<usize> = None;

    // container block tracking: (container_key_indent, line_no, saw_image, direct_child_indent)
    let mut container_block: Option<(usize, usize, bool, Option<usize>)> = None;
    // services block tracking: (services_key_indent, line_no, saw_any_service, service_entry_indent)
    let mut services_block: Option<(usize, usize, bool, Option<usize>)> = None;
    let mut cur_service: Option<ServiceTrack> = None;

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let leading_len = raw_line.len() - raw_line.trim_start_matches([' ', '\t']).len();
        let leading = &raw_line[..leading_len];
        if leading.contains('\t') {
            errs.push(format!("{rel}:{line_no}: YAML 탭 들여쓰기는 허용되지 않음"));
            continue;
        }
        let indent = leading.len();

        if let Some(base_indent) = block_scalar_indent {
            if raw_line.trim().is_empty() || indent > base_indent {
                continue;
            }
            block_scalar_indent = None;
        }

        let clean = strip_yaml_comment(raw_line).trim_end();
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(oi) = on_block_indent {
            // 들여쓰기 없는 블록 시퀀스(`on:\n- push`)는 indent == oi 목록 항목도 `on:` 소속으로 유지한다.
            if indent < oi || (indent == oi && !trimmed.starts_with('-')) {
                on_block_indent = None;
            }
        }
        if let Some((p_indent, _)) = permissions_block {
            if indent <= p_indent {
                permissions_block = None;
            }
        }

        if let Some((u_indent, u_line)) = pending_uses_indent {
            if indent > u_indent && !trimmed.starts_with('-') && split_yaml_kv(trimmed).is_none() {
                uses_count += 1;
                validate_action_uses_ref(
                    root,
                    &rel,
                    line_no,
                    trimmed,
                    is_workflow,
                    &mut LocalScanState {
                        errs: &mut *errs,
                        checked_local: &mut *checked_local,
                        stack: &mut *stack,
                    },
                );
                pending_uses_indent = None;
                continue;
            } else {
                errs.push(format!(
                    "{rel}:{u_line}: `uses:` 다음 들여쓰기 줄에 액션 참조가 없음"
                ));
                pending_uses_indent = None;
            }
        }

        if let Some(r_indent) = runs_indent {
            if indent <= r_indent {
                runs_indent = None;
            }
        }
        if let Some((c_indent, c_line, c_saw, _)) = container_block {
            if indent <= c_indent {
                if !c_saw {
                    errs.push(format!(
                        "{rel}:{c_line}: `container:` 블록에 `image:` 다이제스트 고정 항목이 없음 (fail-closed, #1001)"
                    ));
                }
                container_block = None;
            }
        }
        if let Some(s_indent) = cur_service.as_ref().map(|s| s.indent) {
            if indent <= s_indent {
                flush_service_track(&rel, &mut cur_service, errs);
            }
        }
        if let Some((s_indent, s_line, saw_any_svc, _)) = services_block {
            if indent <= s_indent {
                flush_service_track(&rel, &mut cur_service, errs);
                if !saw_any_svc {
                    errs.push(format!(
                        "{rel}:{s_line}: `services:` 블록이 비어 있음 (fail-closed, #1001)"
                    ));
                }
                services_block = None;
            }
        }

        if trimmed == "?" || trimmed.starts_with("? ") || trimmed == "---" || trimmed == "..." {
            errs.push(format!(
                "{rel}:{line_no}: 비정준 YAML 구문(`?`/`---`/`...`)은 허용되지 않음: `{trimmed}`"
            ));
            continue;
        }

        let mut key_indent = indent;
        let is_list_item = trimmed.starts_with('-');
        let candidate = if let Some(after_dash) = trimmed.strip_prefix('-') {
            let ws = after_dash.len() - after_dash.trim_start().len();
            if ws > 0 {
                key_indent = indent + 1 + ws;
                after_dash.trim_start()
            } else {
                trimmed
            }
        } else {
            trimmed
        };
        if candidate.is_empty() || candidate == "-" {
            continue;
        }
        if candidate.starts_with('?')
            || candidate.starts_with('!')
            || candidate.starts_with('"')
            || candidate.starts_with('\'')
            || candidate.starts_with('&')
            || candidate.starts_with('*')
            || has_yaml_anchor_token(candidate)
        {
            errs.push(format!(
                "{rel}:{line_no}: 따옴표 매핑 키·태그·앵커·별칭은 허용되지 않음(정준 블록 스타일 필수): `{candidate}`"
            ));
            continue;
        }

        // `permissions:` 블록 매핑 자식 줄 검사(`permissions:\n  write-all` 평문 스칼라 차단 + 파일별 쓰기 스코프 허용목록).
        if let Some((p_indent, ctx)) = permissions_block {
            if indent > p_indent {
                let Some((pk, pv)) = split_yaml_kv(candidate) else {
                    errs.push(format!(
                        "{rel}:{line_no}: {ctx} `permissions:` 블록 안의 비매핑 줄은 허용되지 않음: `{candidate}` (#1001)"
                    ));
                    continue;
                };
                check_permission_scope_entry(&rel, line_no, ctx, pk, pv, errs);
                continue;
            }
        }

        // 최상위 `on:` 블록 시퀀스(`on:\n  - pull_request_target`, `on:\n- pull_request_target`)도
        // 트리거 목록이므로 검사한다. 비매핑·비목록 평문 스칼라 줄(`on:\n  pull_request_target`)도 차단한다.
        if let Some(oi) = on_block_indent {
            if indent >= oi && is_list_item {
                let item = candidate.trim();
                if is_yaml_block_scalar_header(item) {
                    errs.push(format!(
                        "{rel}:{line_no}: `on:` 목록 항목 블록 스칼라는 허용되지 않음 (#1001)"
                    ));
                    block_scalar_indent = Some(indent);
                    continue;
                }
                match unquote_yaml_scalar(item) {
                    Ok(decoded) => {
                        if decoded.to_ascii_lowercase().contains("pull_request_target") {
                            errs.push(format!(
                                "{rel}:{line_no}: `pull_request_target` 트리거는 공급망 보안 정책상 금지됨"
                            ));
                        }
                    }
                    Err(e) => errs.push(format!(
                        "{rel}:{line_no}: `on:` 목록 항목 파싱 실패: {e} (#1001)"
                    )),
                }
                continue;
            } else if indent > oi && !is_list_item && split_yaml_kv(candidate).is_none() {
                if candidate
                    .to_ascii_lowercase()
                    .contains("pull_request_target")
                {
                    errs.push(format!(
                        "{rel}:{line_no}: `pull_request_target` 트리거는 공급망 보안 정책상 금지됨"
                    ));
                }
                errs.push(format!(
                    "{rel}:{line_no}: `on:` 블록 안의 비매핑·비목록 평문 스칼라 줄은 허용되지 않음: `{candidate}` (#1001)"
                ));
                continue;
            }
        }

        if indent == 0 {
            in_jobs = false;
            current_job_indent = None;
            job_prop_indent = None;
        } else if in_jobs {
            if let Some(ji) = current_job_indent {
                if indent <= ji && !is_list_item {
                    current_job_indent = Some(indent);
                    job_prop_indent = None;
                }
            } else if !is_list_item {
                current_job_indent = Some(indent);
                job_prop_indent = None;
            }
        }

        let Some((k_raw, v_raw)) = split_yaml_kv(candidate) else {
            if container_block.is_some() || services_block.is_some() {
                errs.push(format!(
                    "{rel}:{line_no}: `container`/`services` 블록 내부에 비매핑 줄은 허용되지 않음: `{candidate}`"
                ));
            }
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();
        if key == "<<" || key.contains('"') || key.contains('\'') {
            errs.push(format!(
                "{rel}:{line_no}: 병합 키(`<<`) 또는 따옴표 포함 키는 허용되지 않음: `{candidate}`"
            ));
            continue;
        }

        if has_unquoted_flow_brace(candidate) {
            let allowed_perm_flow = key == "permissions" && val.starts_with('{');
            if !allowed_perm_flow {
                errs.push(format!(
                    "{rel}:{line_no}: YAML 흐름 매핑(`{{...}}`)은 허용되지 않음(정준 블록 스타일만 허용): `{candidate}`"
                ));
                continue;
            }
        }

        if indent == 0 {
            if key == "permissions" {
                saw_top_permissions = true;
                check_permissions_write_all(&rel, line_no, "최상위", val, errs);
                if val.is_empty() {
                    permissions_block = Some((key_indent, "최상위"));
                }
            } else if key == "on" {
                check_on_trigger_value(&rel, line_no, val, errs);
                if val.is_empty() {
                    on_block_indent = Some(indent);
                }
            } else if key == "jobs" {
                in_jobs = true;
            } else if key == "pull_request_target" {
                errs.push(format!(
                    "{rel}:{line_no}: `pull_request_target` 트리거는 공급망 보안 정책상 금지됨"
                ));
            }
        } else if key == "pull_request_target" && !in_jobs {
            errs.push(format!(
                "{rel}:{line_no}: `pull_request_target` 트리거는 공급망 보안 정책상 금지됨"
            ));
        }

        if is_yaml_block_scalar_header(val) {
            if matches!(
                key,
                "uses" | "container" | "services" | "image" | "on" | "permissions" | "runs-on"
            ) {
                errs.push(format!(
                    "{rel}:{line_no}: `{key}: {val}` 블록 스칼라는 허용되지 않음 (#1001)"
                ));
            }
            block_scalar_indent = Some(key_indent);
            continue;
        }

        // Inside `container:` block: direct child `image:` only
        if let Some((c_indent, _, ref mut c_saw, ref mut child_indent)) = container_block {
            if indent > c_indent {
                let ci = *child_indent.get_or_insert(key_indent);
                if key_indent == ci && key == "image" {
                    if *c_saw {
                        errs.push(format!(
                            "{rel}:{line_no}: `container:` 블록에 중복된 `image:` 키가 있음 (#1001)"
                        ));
                    }
                    validate_image_digest(&rel, line_no, "container", val, errs);
                    *c_saw = true;
                    continue;
                }
            }
        }

        // Inside `services:` block: service header + direct child `image:` per service
        if let Some((s_indent, _, ref mut saw_any_svc, ref mut svc_indent_opt)) = services_block {
            if indent > s_indent {
                let svc_indent = *svc_indent_opt.get_or_insert(key_indent);
                if key_indent == svc_indent {
                    if is_list_item {
                        errs.push(format!(
                            "{rel}:{line_no}: `services:` 하위 항목은 서비스 이름 매핑이어야 함: `{trimmed}`"
                        ));
                        continue;
                    }
                    flush_service_track(&rel, &mut cur_service, errs);
                    *saw_any_svc = true;
                    if !val.is_empty() {
                        errs.push(format!(
                            "{rel}:{line_no}: `services.{key}` 는 `image:` 를 포함한 블록 매핑이어야 함 (`{val}`)"
                        ));
                        continue;
                    }
                    cur_service = Some(ServiceTrack {
                        name: key.to_string(),
                        indent: key_indent,
                        line_no,
                        saw_image: false,
                        child_indent: None,
                    });
                    continue;
                } else if let Some(ref mut svc) = cur_service {
                    if indent > svc.indent {
                        let sci = *svc.child_indent.get_or_insert(key_indent);
                        if key_indent == sci && key == "image" {
                            if svc.saw_image {
                                errs.push(format!(
                                    "{rel}:{line_no}: `services.{}` 에 중복된 `image:` 키가 있음 (#1001)",
                                    svc.name
                                ));
                            }
                            let ctx = format!("services.{}", svc.name);
                            validate_image_digest(&rel, line_no, &ctx, val, errs);
                            svc.saw_image = true;
                            continue;
                        }
                    }
                }
            }
        }

        // Job-level direct properties (`container:` / `services:` / `permissions:` etc.)
        if is_workflow && in_jobs && !is_list_item {
            if let Some(ji) = current_job_indent {
                if key_indent > ji {
                    let jpi = *job_prop_indent.get_or_insert(key_indent);
                    if key_indent == jpi && key == "runs-on" {
                        validate_runs_on(&rel, line_no, val, errs);
                    }
                    if key_indent == jpi && key == "permissions" {
                        check_permissions_write_all(&rel, line_no, "작업(job)", val, errs);
                        if val.is_empty() {
                            permissions_block = Some((key_indent, "작업(job)"));
                        }
                    }
                    if key_indent == jpi && (key == "container" || key == "services") {
                        if key == "container" {
                            if val.is_empty() {
                                container_block = Some((key_indent, line_no, false, None));
                            } else {
                                validate_image_digest(&rel, line_no, "container", val, errs);
                            }
                        } else if val.is_empty() {
                            services_block = Some((key_indent, line_no, false, None));
                        } else {
                            errs.push(format!(
                                "{rel}:{line_no}: `services:` 는 서비스 정의 블록 매핑이어야 함 (`{val}`, #1001)"
                            ));
                        }
                        continue;
                    }
                }
            }
        }

        if check_runs_image && key == "runs" {
            runs_indent = Some(indent);
            continue;
        }
        if key == "uses" {
            if val.is_empty() {
                pending_uses_indent = Some((key_indent, line_no));
            } else {
                uses_count += 1;
                validate_action_uses_ref(
                    root,
                    &rel,
                    line_no,
                    val,
                    is_workflow,
                    &mut LocalScanState {
                        errs: &mut *errs,
                        checked_local: &mut *checked_local,
                        stack: &mut *stack,
                    },
                );
            }
            continue;
        }
        if check_runs_image && key == "image" && runs_indent.is_some_and(|r| indent > r) {
            let action_dir = path.parent().unwrap_or(root);
            validate_runs_image(&rel, line_no, action_dir, val, errs);
        }
    }

    if let Some((_, u_line)) = pending_uses_indent {
        errs.push(format!("{rel}:{u_line}: 파일 끝 `uses:` 에 값이 없음"));
    }
    if let Some((_, c_line, c_saw, _)) = container_block {
        if !c_saw {
            errs.push(format!(
                "{rel}:{c_line}: `container:` 블록에 `image:` 다이제스트 고정 항목이 없음 (fail-closed, #1001)"
            ));
        }
    }
    flush_service_track(&rel, &mut cur_service, errs);
    if let Some((_, s_line, saw_any_svc, _)) = services_block {
        if !saw_any_svc {
            errs.push(format!(
                "{rel}:{s_line}: `services:` 블록이 비어 있음 (fail-closed, #1001)"
            ));
        }
    }
    if is_workflow {
        if !saw_top_permissions {
            errs.push(format!("{rel}: 최상위 명시 `permissions:` 블록이 없음"));
        }
        if uses_count == 0 {
            errs.push(format!(
                "{rel}: 워크플로에 `uses:` 스텝이 0개임 (공허 워크플로 차단)"
            ));
        }
    }
}

fn check_workflows_and_dockerfiles(root: &Path, errs: &mut Vec<String>) {
    let root_dockerfile = root.join("Dockerfile");
    if fs::symlink_metadata(&root_dockerfile).is_ok() {
        if fs::symlink_metadata(&root_dockerfile).is_ok_and(|m| m.file_type().is_symlink()) {
            errs.push("Dockerfile: 심볼릭 링크는 허용되지 않음 (#1001)".to_string());
        } else if root_dockerfile.is_file() {
            validate_dockerfile("Dockerfile", &root_dockerfile, errs);
        }
    }
    let wf_dir = root.join(".github").join("workflows");
    if !wf_dir.exists() {
        errs.push(".github/workflows 디렉터리가 없음 (#1001)".to_string());
        return;
    }
    let rd = match fs::read_dir(&wf_dir) {
        Ok(r) => r,
        Err(e) => {
            errs.push(format!(".github/workflows 디렉터리를 읽지 못함: {e}"));
            return;
        }
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in rd {
        match entry {
            Ok(ent) => {
                let p = ent.path();
                match fs::symlink_metadata(&p) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        errs.push(format!(
                            "{}: 워크플로 심볼릭 링크는 허용되지 않음 (#1001)",
                            rel_path(root, &p)
                        ));
                    }
                    Ok(meta) if meta.is_file() => {
                        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                        if ext == "yml" || ext == "yaml" {
                            files.push(p);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => errs.push(format!(
                        ".github/workflows 항목 메타데이터 읽기 실패 ({}): {e}",
                        rel_path(root, &p)
                    )),
                }
            }
            Err(e) => errs.push(format!(".github/workflows 항목 읽기 실패: {e}")),
        }
    }
    files.sort();
    if files.is_empty() {
        errs.push(".github/workflows 에 워크플로 파일(*.yml/*.yaml)이 없음".to_string());
        return;
    }
    let mut checked_local: BTreeSet<PathBuf> = BTreeSet::new();
    for f in &files {
        let mut stack: Vec<PathBuf> = Vec::new();
        scan_yaml_file(root, f, true, false, errs, &mut checked_local, &mut stack);
    }
}

// klaw-spec#45 allowlist extension (parity with klaw-gov supply-chain-check).
const DEPENDABOT_ALLOWED_DAYS: &[&str] = &[
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const DEPENDABOT_ALLOWED_UPDATE_TYPES: &[&str] = &["minor", "patch"];
const DEPENDABOT_ALLOWED_IGNORE_DEPENDENCIES: &[&str] = &["klaw-*", "ksem-*"];
const DEPENDABOT_ALLOWED_TIMEZONES: &[&str] = &["Asia/Seoul"];

fn is_valid_schedule_time(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 5 || b[2] != b':' {
        return false;
    }
    if !b[..2].iter().all(u8::is_ascii_digit) || !b[3..].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let hh = u32::from(b[0] - b'0') * 10 + u32::from(b[1] - b'0');
    let mm = u32::from(b[3] - b'0') * 10 + u32::from(b[4] - b'0');
    hh <= 23 && mm <= 59
}

#[derive(Default)]
struct DependabotEntry {
    ecosystem: String,
    directory: String,
    target_branch: String,
    interval: String,
    seen_keys: BTreeSet<String>,
    seen_schedule_keys: BTreeSet<String>,
    seen_commit_msg_keys: BTreeSet<String>,
    groups: BTreeMap<String, BTreeSet<String>>,
    group_update_types: BTreeMap<String, BTreeSet<String>>,
    update_types_item_groups: BTreeSet<String>,
    ignore_dependencies: Vec<String>,
    ignore_item_lines: usize,
    seen_group_subkeys: BTreeMap<String, BTreeSet<String>>,
}

/// `lower` 안에 자동 병합 금지 토큰(`auto-merge`/`automerge`)이 식별자 경계에서
/// 정확히 나타나는지 본다. 식별자 문자(`[a-z0-9_-]`) 안의 부분 문자열은 잡지 않으므로
/// `patterns: ["auto-merge-helper"]` 같은 무관한 의존성·패턴 이름은 허용하고,
/// `auto-merge: true`·`automerge: true`·`"auto-merge"`·`"auto-merge*"` 처럼 자동 병합을
/// 설정하는 정확한 토큰만 거부한다 (#1155 validNB-1).
fn has_auto_merge_token(lower: &str) -> bool {
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
    let bytes = lower.as_bytes();
    for needle in ["auto-merge", "automerge"] {
        let mut from = 0usize;
        while let Some(pos) = lower[from..].find(needle) {
            let start = from + pos;
            let end = start + needle.len();
            let before_ok = start == 0 || !is_ident(bytes[start - 1]);
            let after_ok = end == bytes.len() || !is_ident(bytes[end]);
            if before_ok && after_ok {
                return true;
            }
            from = start + 1;
        }
    }
    false
}

fn check_dependabot(root: &Path, errs: &mut Vec<String>) {
    let alt = root.join(".github").join("dependabot.yaml");
    if fs::symlink_metadata(&alt).is_ok() {
        errs.push(
            ".github/dependabot.yaml 대신 정준 경로 `.github/dependabot.yml` 만 사용해야 함 (#1001)"
                .to_string(),
        );
    }
    let path = root.join(".github").join("dependabot.yml");
    if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        errs.push(".github/dependabot.yml: 심볼릭 링크는 허용되지 않음 (#1001)".to_string());
        return;
    }
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            errs.push(format!(".github/dependabot.yml 을 읽지 못함: {e}"));
            return;
        }
    };

    let mut seen_top_keys: BTreeSet<String> = BTreeSet::new();
    let mut version_ok = false;
    let mut in_updates = false;
    let mut entries: Vec<DependabotEntry> = Vec::new();
    let mut in_schedule = false;
    let mut schedule_indent = 0usize;
    let mut in_groups = false;
    let mut groups_indent = 0usize;
    let mut cur_group: Option<(String, usize)> = None;
    let mut in_patterns = false;
    let mut patterns_indent = 0usize;
    let mut in_update_types = false;
    let mut update_types_indent = 0usize;
    let mut in_ignore = false;
    let mut ignore_indent = 0usize;
    let mut entry_dash_indent: Option<usize> = None;
    let mut in_commit_message = false;
    let mut commit_message_indent = 0usize;

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let leading_len = raw_line.len() - raw_line.trim_start_matches([' ', '\t']).len();
        let leading = &raw_line[..leading_len];
        if leading.contains('\t') {
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: YAML 탭 들여쓰기는 허용되지 않음"
            ));
            continue;
        }
        let clean = strip_yaml_comment(raw_line).trim_end();
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = leading.len();
        let lower = trimmed.to_ascii_lowercase();
        if has_auto_merge_token(&lower) {
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: 자동 병합(`auto-merge`) 설정은 금지됨: `{trimmed}`"
            ));
        }
        if trimmed == "---"
            || trimmed == "..."
            || trimmed.starts_with('?')
            || trimmed.starts_with('!')
            || has_yaml_anchor_token(trimmed)
            || has_unquoted_flow_brace(trimmed)
        {
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: 흐름 매핑·앵커·별칭·다중 문서는 허용되지 않음(정준 블록 스타일만 허용): `{trimmed}`"
            ));
            continue;
        }

        if indent == 0 {
            in_updates = false;
            in_schedule = false;
            in_groups = false;
            cur_group = None;
            in_patterns = false;
            in_update_types = false;
            in_ignore = false;
            in_commit_message = false;
            entry_dash_indent = None;
            let Some((k, v)) = split_yaml_kv(trimmed) else {
                errs.push(format!(
                    ".github/dependabot.yml:{line_no}: 최상위 `key: value` 형식이 아님: `{trimmed}`"
                ));
                continue;
            };
            let key = match unquote_yaml_scalar(k) {
                Ok(s) => s,
                Err(e) => {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: 키 파싱 실패: {e}"
                    ));
                    continue;
                }
            };
            let key = key.trim();
            if !seen_top_keys.insert(key.to_string()) {
                errs.push(format!(
                    ".github/dependabot.yml:{line_no}: 최상위 중복 키 `{key}` 는 허용되지 않음 (#1001)"
                ));
                continue;
            }
            let val = match unquote_yaml_scalar(v) {
                Ok(s) => s,
                Err(e) => {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: 값 파싱 실패: {e}"
                    ));
                    continue;
                }
            };
            let val = val.trim();
            match key {
                "version" if val == "2" => version_ok = true,
                "version" => errs.push(format!(
                    ".github/dependabot.yml:{line_no}: 최상위 `version` 은 `2` 여야 함 (got `{val}`)"
                )),
                "updates" if val.is_empty() => in_updates = true,
                "updates" => errs.push(format!(
                    ".github/dependabot.yml:{line_no}: `updates:` 는 블록 목록이어야 함"
                )),
                other => errs.push(format!(
                    ".github/dependabot.yml:{line_no}: 허용되지 않은 최상위 키 `{other}` (allowlist: version, updates)"
                )),
            }
            continue;
        }
        if !in_updates {
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: `updates:` 밖의 들여쓰기 항목은 허용되지 않음: `{trimmed}`"
            ));
            continue;
        }

        if let Some(after_dash) = trimmed.strip_prefix('-') {
            let ws = after_dash.len() - after_dash.trim_start().len();
            let item = after_dash.trim_start();
            if ws == 0 || item.is_empty() {
                errs.push(format!(
                    ".github/dependabot.yml:{line_no}: 잘못된 목록 항목 `{trimmed}`"
                ));
                continue;
            }
            // `patterns:` 와 같은 들여쓰기의 들여쓰기 없는 블록 시퀀스(`indent == patterns_indent`)도 유효한 YAML이다.
            if in_patterns && indent >= patterns_indent {
                if let (Some(ent), Some((gname, _))) = (entries.last_mut(), cur_group.as_ref()) {
                    match unquote_yaml_scalar(item) {
                        Ok(pat) => {
                            let pat = pat.trim();
                            if pat.is_empty() {
                                errs.push(format!(
                                    ".github/dependabot.yml:{line_no}: 빈 `patterns` 항목은 허용되지 않음"
                                ));
                            } else {
                                ent.groups
                                    .entry(gname.clone())
                                    .or_default()
                                    .insert(pat.to_string());
                            }
                        }
                        Err(e) => errs.push(format!(
                            ".github/dependabot.yml:{line_no}: `patterns` 항목 파싱 실패: {e}"
                        )),
                    }
                }
                continue;
            }
            if in_update_types && indent >= update_types_indent {
                if let (Some(ent), Some((gname, _))) = (entries.last_mut(), cur_group.as_ref()) {
                    ent.update_types_item_groups.insert(gname.clone());
                    match unquote_yaml_scalar(item) {
                        Ok(ut) => {
                            let ut = ut.trim();
                            if !DEPENDABOT_ALLOWED_UPDATE_TYPES.contains(&ut) {
                                errs.push(format!(
                                    ".github/dependabot.yml:{line_no}: `groups.{gname}.update-types` 값 `{ut}` 은 허용되지 않음 (allowlist: minor, patch; major 금지)"
                                ));
                            } else if !ent
                                .group_update_types
                                .entry(gname.clone())
                                .or_default()
                                .insert(ut.to_string())
                            {
                                errs.push(format!(
                                    ".github/dependabot.yml:{line_no}: `groups.{gname}.update-types` 값 `{ut}` 은 중복 허용되지 않음"
                                ));
                            }
                        }
                        Err(e) => errs.push(format!(
                            ".github/dependabot.yml:{line_no}: `update-types` 항목 파싱 실패: {e}"
                        )),
                    }
                }
                continue;
            }
            if in_ignore && indent > ignore_indent {
                if let Some(ent) = entries.last_mut() {
                    ent.ignore_item_lines += 1;
                    match split_yaml_kv(item) {
                        Some((k, v)) => {
                            let key = match unquote_yaml_scalar(k) {
                                Ok(s) => s,
                                Err(e) => {
                                    errs.push(format!(
                                        ".github/dependabot.yml:{line_no}: 키 파싱 실패: {e}"
                                    ));
                                    continue;
                                }
                            };
                            let key = key.trim();
                            if key != "dependency-name" {
                                errs.push(format!(
                                    ".github/dependabot.yml:{line_no}: `ignore` 항목에 허용되지 않은 키 `{key}` (allowlist: dependency-name)"
                                ));
                            } else {
                                match unquote_yaml_scalar(v) {
                                    Ok(name) => {
                                        let name = name.trim();
                                        if !DEPENDABOT_ALLOWED_IGNORE_DEPENDENCIES.contains(&name) {
                                            errs.push(format!(
                                                ".github/dependabot.yml:{line_no}: `ignore.dependency-name` 값 `{name}` 은 허용되지 않음 (allowlist: klaw-*, ksem-*)"
                                            ));
                                        } else if ent.ignore_dependencies.iter().any(|d| d == name) {
                                            errs.push(format!(
                                                ".github/dependabot.yml:{line_no}: `ignore.dependency-name` 값 `{name}` 은 중복 허용되지 않음"
                                            ));
                                        } else {
                                            ent.ignore_dependencies.push(name.to_string());
                                        }
                                    }
                                    Err(e) => errs.push(format!(
                                        ".github/dependabot.yml:{line_no}: 값 파싱 실패: {e}"
                                    )),
                                }
                            }
                        }
                        None => errs.push(format!(
                            ".github/dependabot.yml:{line_no}: `ignore` 항목은 `- dependency-name: ...` 형식이어야 함: `{trimmed}`"
                        )),
                    }
                }
                continue;
            }
            if let Some((k, v)) = split_yaml_kv(item) {
                let key = match unquote_yaml_scalar(k) {
                    Ok(s) => s,
                    Err(e) => {
                        errs.push(format!(
                            ".github/dependabot.yml:{line_no}: 키 파싱 실패: {e}"
                        ));
                        continue;
                    }
                };
                let key = key.trim();
                if key == "package-ecosystem" && entry_dash_indent.is_none_or(|d| indent == d) {
                    let eco = match unquote_yaml_scalar(v) {
                        Ok(s) => s,
                        Err(e) => {
                            errs.push(format!(
                                ".github/dependabot.yml:{line_no}: 생태계 값 파싱 실패: {e}"
                            ));
                            continue;
                        }
                    };
                    let mut ent = DependabotEntry {
                        ecosystem: eco.trim().to_string(),
                        ..DependabotEntry::default()
                    };
                    ent.seen_keys.insert("package-ecosystem".to_string());
                    entries.push(ent);
                    entry_dash_indent = Some(indent);
                    in_schedule = false;
                    in_groups = false;
                    cur_group = None;
                    in_patterns = false;
                    in_update_types = false;
                    in_ignore = false;
                    in_commit_message = false;
                    continue;
                }
            }
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: 지원하지 않는 업데이트 목록 항목(항목은 `- package-ecosystem:` 으로 시작해야 함): `{trimmed}`"
            ));
            continue;
        }

        if in_patterns && indent <= patterns_indent {
            in_patterns = false;
        }
        if in_update_types && indent <= update_types_indent {
            in_update_types = false;
        }
        if let Some((_, g_indent)) = cur_group {
            if indent <= g_indent {
                cur_group = None;
            }
        }
        if in_groups && indent <= groups_indent {
            in_groups = false;
        }
        if in_schedule && indent <= schedule_indent {
            in_schedule = false;
        }
        if in_commit_message && indent <= commit_message_indent {
            in_commit_message = false;
        }
        if in_ignore && indent <= ignore_indent {
            in_ignore = false;
        }
        if in_ignore && indent > ignore_indent {
            // `ignore` 목록 항목에 이어지는 추가 키(예: `versions`, `update-types`)는
            // 공급망 핀 고정을 약화하므로 `dependency-name` 외의 키를 전부 거부한다.
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: `ignore` 항목에는 `- dependency-name: ...` 단일 키만 허용됨(추가 키 거부): `{trimmed}`"
            ));
            continue;
        }

        let Some(ent) = entries.last_mut() else {
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: `updates` 항목은 `- package-ecosystem:` 목록이어야 함: `{trimmed}`"
            ));
            continue;
        };
        let Some((k, v)) = split_yaml_kv(trimmed) else {
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: `key: value` 형식이 아님: `{trimmed}`"
            ));
            continue;
        };
        let key = match unquote_yaml_scalar(k) {
            Ok(s) => s,
            Err(e) => {
                errs.push(format!(
                    ".github/dependabot.yml:{line_no}: 키 파싱 실패: {e}"
                ));
                continue;
            }
        };
        let key = key.trim();
        let val_raw = v.trim();
        if is_yaml_block_scalar_header(val_raw) {
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: 블록 스칼라(`{key}: {val_raw}`)는 허용되지 않음"
            ));
            continue;
        }

        if in_schedule && indent > schedule_indent {
            if !ent.seen_schedule_keys.insert(key.to_string()) {
                errs.push(format!(
                    ".github/dependabot.yml:{line_no}: `schedule` 내 중복 키 `{key}` 는 허용되지 않음"
                ));
                continue;
            }
            let val = match unquote_yaml_scalar(val_raw) {
                Ok(s) => s,
                Err(e) => {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: 값 파싱 실패: {e}"
                    ));
                    continue;
                }
            };
            let val = val.trim().to_string();
            match key {
                "interval" => ent.interval = val,
                "day" => {
                    if !DEPENDABOT_ALLOWED_DAYS.contains(&val.as_str()) {
                        errs.push(format!(
                            ".github/dependabot.yml:{line_no}: `schedule.day` 값 `{val}` 은 허용되지 않음 (allowlist: monday, tuesday, wednesday, thursday, friday, saturday, sunday)"
                        ));
                    }
                }
                "time" => {
                    if !is_valid_schedule_time(&val) {
                        errs.push(format!(
                            ".github/dependabot.yml:{line_no}: `schedule.time` 값 `{val}` 은 24시간 `HH:MM` 형식이어야 함 (00:00~23:59, 정확히 2자리:2자리)"
                        ));
                    }
                }
                "timezone" => {
                    if !DEPENDABOT_ALLOWED_TIMEZONES.contains(&val.as_str()) {
                        errs.push(format!(
                            ".github/dependabot.yml:{line_no}: `schedule.timezone` 값 `{val}` 은 허용되지 않음 (allowlist: Asia/Seoul)"
                        ));
                    }
                }
                other => errs.push(format!(
                    ".github/dependabot.yml:{line_no}: `schedule` 에 허용되지 않은 키 `{other}` (allowlist: interval, day, time, timezone)"
                )),
            }
            continue;
        }
        if in_commit_message && indent > commit_message_indent {
            if !ent.seen_commit_msg_keys.insert(key.to_string()) {
                errs.push(format!(
                    ".github/dependabot.yml:{line_no}: `commit-message` 내 중복 키 `{key}` 는 허용되지 않음"
                ));
                continue;
            }
            let val = match unquote_yaml_scalar(val_raw) {
                Ok(s) => s,
                Err(e) => {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: 값 파싱 실패: {e}"
                    ));
                    continue;
                }
            };
            match key {
                "prefix" => {
                    if val.trim().is_empty() {
                        errs.push(format!(
                            ".github/dependabot.yml:{line_no}: `commit-message.prefix` 가 비어 있음"
                        ));
                    }
                }
                other => errs.push(format!(
                    ".github/dependabot.yml:{line_no}: `commit-message` 에 허용되지 않은 키 `{other}` (allowlist: prefix)"
                )),
            }
            continue;
        }
        if in_groups && indent > groups_indent {
            if cur_group.is_none() {
                if !val_raw.is_empty() {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: `groups` 항목 `{key}` 는 블록 매핑이어야 함"
                    ));
                    continue;
                }
                if ent.groups.contains_key(key) {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: `groups` 내 중복 그룹명 `{key}` 는 허용되지 않음"
                    ));
                    continue;
                }
                cur_group = Some((key.to_string(), indent));
                ent.groups.entry(key.to_string()).or_default();
            } else if let Some((gname, _)) = cur_group.as_ref() {
                if !ent
                    .seen_group_subkeys
                    .entry(gname.clone())
                    .or_default()
                    .insert(key.to_string())
                {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: `groups.{gname}` 내 중복 키 `{key}` 는 허용되지 않음"
                    ));
                    continue;
                }
                if key == "patterns" {
                    if val_raw.is_empty() {
                        in_patterns = true;
                        patterns_indent = indent;
                    } else {
                        match parse_yaml_flow_sequence(val_raw) {
                            Ok(items) if !items.is_empty() => {
                                let set = ent.groups.entry(gname.clone()).or_default();
                                for item in items {
                                    set.insert(item);
                                }
                            }
                            Ok(_) => errs.push(format!(
                                ".github/dependabot.yml:{line_no}: `groups.{gname}.patterns` 흐름 시퀀스가 비어 있음"
                            )),
                            Err(e) => errs.push(format!(
                                ".github/dependabot.yml:{line_no}: `patterns` 흐름 시퀀스 파싱 실패: {e}"
                            )),
                        }
                    }
                } else if key == "update-types" {
                    if val_raw.is_empty() {
                        in_update_types = true;
                        update_types_indent = indent;
                    } else {
                        match parse_yaml_flow_sequence(val_raw) {
                            Ok(items) if !items.is_empty() => {
                                ent.update_types_item_groups.insert(gname.clone());
                                let set = ent.group_update_types.entry(gname.clone()).or_default();
                                for item in items {
                                    if !DEPENDABOT_ALLOWED_UPDATE_TYPES.contains(&item.as_str()) {
                                        errs.push(format!(
                                            ".github/dependabot.yml:{line_no}: `groups.{gname}.update-types` 값 `{item}` 은 허용되지 않음 (allowlist: minor, patch; major 금지)"
                                        ));
                                    } else if !set.insert(item.clone()) {
                                        errs.push(format!(
                                            ".github/dependabot.yml:{line_no}: `groups.{gname}.update-types` 값 `{item}` 은 중복 허용되지 않음"
                                        ));
                                    }
                                }
                            }
                            Ok(_) => errs.push(format!(
                                ".github/dependabot.yml:{line_no}: `groups.{gname}.update-types` 흐름 시퀀스가 비어 있음"
                            )),
                            Err(e) => errs.push(format!(
                                ".github/dependabot.yml:{line_no}: `update-types` 흐름 시퀀스 파싱 실패: {e}"
                            )),
                        }
                    }
                } else {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: `groups.{gname}` 에 허용되지 않은 키 `{key}` (allowlist: patterns, update-types)"
                    ));
                }
            }
            continue;
        }

        if !ent.seen_keys.insert(key.to_string()) {
            errs.push(format!(
                ".github/dependabot.yml:{line_no}: updates 항목 내 중복 키 `{key}` 는 허용되지 않음 (#1001)"
            ));
            continue;
        }
        let val = if val_raw.is_empty() {
            String::new()
        } else {
            match unquote_yaml_scalar(val_raw) {
                Ok(s) => s.trim().to_string(),
                Err(e) => {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: 값 파싱 실패: {e}"
                    ));
                    continue;
                }
            }
        };

        match key {
            "directory" => ent.directory = val,
            "target-branch" => ent.target_branch = val,
            "schedule" if val_raw.is_empty() => {
                in_schedule = true;
                schedule_indent = indent;
            }
            "schedule" => errs.push(format!(
                ".github/dependabot.yml:{line_no}: `schedule:` 는 블록 매핑이어야 함 (`{val_raw}`)"
            )),
            "groups" if val_raw.is_empty() => {
                in_groups = true;
                groups_indent = indent;
            }
            "groups" => errs.push(format!(
                ".github/dependabot.yml:{line_no}: `groups:` 는 블록 매핑이어야 함 (`{val_raw}`)"
            )),
            "commit-message" if val_raw.is_empty() => {
                in_commit_message = true;
                commit_message_indent = indent;
            }
            "commit-message" => errs.push(format!(
                ".github/dependabot.yml:{line_no}: `commit-message:` 는 블록 매핑이어야 함 (`{val_raw}`)"
            )),
            "ignore" if val_raw.is_empty() => {
                in_ignore = true;
                ignore_indent = indent;
            }
            "ignore" => errs.push(format!(
                ".github/dependabot.yml:{line_no}: `ignore:` 는 블록 목록이어야 함 (`{val_raw}`)"
            )),
            "open-pull-requests-limit" => {
                if val.is_empty() || !matches!(val.parse::<u32>(), Ok(1..=10)) {
                    errs.push(format!(
                        ".github/dependabot.yml:{line_no}: `open-pull-requests-limit` 은 1..=10 양의 정수여야 함 (`{val}`)"
                    ));
                }
            }
            other => errs.push(format!(
                ".github/dependabot.yml:{line_no}: updates 항목에 허용되지 않은 키 `{other}` (allowlist: package-ecosystem, directory, target-branch, schedule, open-pull-requests-limit, commit-message, groups, ignore)"
            )),
        }
    }

    if !version_ok {
        errs.push(".github/dependabot.yml 에 `version: 2` 가 없음".to_string());
    }

    const REQUIRED_ECOSYSTEMS: &[&str] = &["cargo", "github-actions", "docker"];
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for ent in &entries {
        if ent.ecosystem.is_empty() {
            errs.push(
                ".github/dependabot.yml updates 항목에 `package-ecosystem` 이 없음".to_string(),
            );
            continue;
        }
        if !REQUIRED_ECOSYSTEMS.contains(&ent.ecosystem.as_str()) {
            errs.push(format!(
                ".github/dependabot.yml 에 허용되지 않은 `package-ecosystem: \"{}\"` 항목이 있음",
                ent.ecosystem
            ));
            continue;
        }
        *counts.entry(ent.ecosystem.clone()).or_insert(0) += 1;
        if ent.directory != "/" {
            errs.push(format!(
                ".github/dependabot.yml `{}` 항목의 `directory` 가 `\"/\"` 가 아님 ({:?})",
                ent.ecosystem, ent.directory
            ));
        }
        if ent.target_branch != "develop" {
            errs.push(format!(
                ".github/dependabot.yml `{}` 항목의 `target-branch` 가 `\"develop\"` 이 아님 ({:?})",
                ent.ecosystem, ent.target_branch
            ));
        }
        if ent.interval != "weekly" {
            errs.push(format!(
                ".github/dependabot.yml `{}` 항목의 `schedule.interval` 이 `\"weekly\"` 가 아님 ({:?})",
                ent.ecosystem, ent.interval
            ));
        }
        for (gname, pats) in &ent.groups {
            if pats.is_empty() {
                errs.push(format!(
                    ".github/dependabot.yml `{}` 항목의 그룹 `{gname}` 에 비어 있지 않은 `patterns` 가 없음",
                    ent.ecosystem
                ));
            }
        }
        for (gname, uts) in &ent.group_update_types {
            for ut in uts {
                if !DEPENDABOT_ALLOWED_UPDATE_TYPES.contains(&ut.as_str()) {
                    errs.push(format!(
                        ".github/dependabot.yml `{}` 항목의 그룹 `{gname}` update-types 값 `{ut}` 은 허용되지 않음 (allowlist: minor, patch)",
                        ent.ecosystem
                    ));
                }
            }
        }
        for (gname, subkeys) in &ent.seen_group_subkeys {
            if subkeys.contains("update-types") && !ent.update_types_item_groups.contains(gname) {
                errs.push(format!(
                    ".github/dependabot.yml `{}` 항목의 그룹 `{gname}` 의 `update-types:` 가 비어 있음 (허용값 minor, patch 중 하나 이상 필요)",
                    ent.ecosystem
                ));
            }
        }
        if ent.seen_keys.contains("ignore") && ent.ignore_item_lines == 0 {
            errs.push(format!(
                ".github/dependabot.yml `{}` 항목의 `ignore:` 가 비어 있음 (`- dependency-name:` 항목 필요)",
                ent.ecosystem
            ));
        }
        if ent.ecosystem == "cargo" {
            let has_group = ent
                .groups
                .get("rustcrypto-digest")
                .is_some_and(|s| s.contains("sha2") && s.contains("md-5"));
            if !has_group {
                errs.push(
                    ".github/dependabot.yml `cargo` 항목에 `rustcrypto-digest` 그룹(`sha2`, `md-5`)이 없음"
                        .to_string(),
                );
            }
        }
        if ent.ecosystem == "github-actions" {
            let has_group = ent
                .groups
                .get("codeql-action")
                .is_some_and(|s| s.contains("github/codeql-action/*"));
            if !has_group {
                errs.push(
                    ".github/dependabot.yml `github-actions` 항목에 `codeql-action` 그룹(`github/codeql-action/*`)이 없음"
                        .to_string(),
                );
            }
        }
    }

    for req_eco in REQUIRED_ECOSYSTEMS {
        let count = counts.get(*req_eco).copied().unwrap_or(0);
        if count == 0 {
            errs.push(format!(
                ".github/dependabot.yml 에 `package-ecosystem: \"{req_eco}\"` 항목이 없음"
            ));
        } else if count > 1 {
            errs.push(format!(
                ".github/dependabot.yml `{req_eco}` 항목이 중복({count}개) — 생태계별 하나만 허용"
            ));
        }
    }
}

fn collect_cargo_config_paths(
    dir: &Path,
    root: &Path,
    out: &mut Vec<PathBuf>,
    errs: &mut Vec<String>,
) {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            errs.push(format!(
                "{}: Cargo config 탐색을 위한 디렉터리 읽기 실패: {e}",
                rel_path(root, dir)
            ));
            return;
        }
    };
    for entry in rd {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                errs.push(format!(
                    "{}: Cargo config 탐색 항목 읽기 실패: {e}",
                    rel_path(root, dir)
                ));
                continue;
            }
        };
        let p = entry.path();
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                errs.push(format!(
                    "{}: Cargo config 탐색 파일 형식 확인 실패: {e}",
                    rel_path(root, &p)
                ));
                continue;
            }
        };
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy();
        let is_cargo_dir_name = name.eq_ignore_ascii_case(".cargo");
        let is_cargo_config_name =
            name.eq_ignore_ascii_case("config.toml") || name.eq_ignore_ascii_case("config");
        if name.eq_ignore_ascii_case("rust-toolchain") {
            errs.push(format!(
                "{}: 레거시 `rust-toolchain` 파일은 허용되지 않음 (루트 `rust-toolchain.toml` 만 허용, #1001)",
                rel_path(root, &p)
            ));
        } else if name.eq_ignore_ascii_case("rust-toolchain.toml") {
            if dir != root {
                errs.push(format!(
                    "{}: 하위 디렉터리 `rust-toolchain.toml` 오버라이드는 허용되지 않음 (루트 `rust-toolchain.toml` 만 허용, #1001)",
                    rel_path(root, &p)
                ));
            } else if ft.is_symlink() {
                errs.push("rust-toolchain.toml: 심볼릭 링크는 허용되지 않음 (#1001)".to_string());
            } else if name.as_ref() != "rust-toolchain.toml" {
                errs.push(format!(
                    "{}: 대소문자 변형 툴체인 파일명은 허용되지 않음 (`rust-toolchain.toml` 만 허용, #1001)",
                    rel_path(root, &p)
                ));
            }
        }
        if is_cargo_dir_name && name.as_ref() != ".cargo" {
            errs.push(format!(
                "{}: 대소문자 변형 `.cargo` 경로는 허용되지 않음 (#1001)",
                rel_path(root, &p)
            ));
            continue;
        }
        if ft.is_symlink()
            && (is_cargo_dir_name
                || is_cargo_config_name
                || dir
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(".cargo"))
                || p.is_dir())
        {
            if dir == root.join("crates") {
                // crates/ 바로 아래 심볼릭 링크(끊긴 것 포함)는 워크스페이스 멤버 검사에서 거부한다.
                continue;
            }
            errs.push(format!(
                "{}: `.cargo`/디렉터리 심볼릭 링크는 허용되지 않음 (#1001)",
                rel_path(root, &p)
            ));
            continue;
        }
        if ft.is_dir() {
            // `.git`·`target` 만 스킵한다. `build`·`.lake`·`.klaw-bin` 도 Cargo 가 설정을 읽는
            // 디렉터리이므로 하위 `.cargo/config.toml` 을 빠짐없이 검사한다 (#1001).
            if matches!(name.to_ascii_lowercase().as_str(), ".git" | "target") {
                continue;
            }
            collect_cargo_config_paths(&p, root, out, errs);
        } else if dir
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(".cargo"))
        {
            if !is_cargo_config_name {
                errs.push(format!(
                    "{}: `.cargo` 내부에 허용되지 않은 파일 `{name}` (allowlist: config.toml, config; credentials 등 금지, #1001)",
                    rel_path(root, &p)
                ));
            } else if name.as_ref() != "config.toml" && name.as_ref() != "config" {
                errs.push(format!(
                    "{}: 대소문자 변형 Cargo 설정 파일명은 허용되지 않음 (`config.toml` 또는 `config` 만 허용, #1001)",
                    rel_path(root, &p)
                ));
            } else if ft.is_file() {
                out.push(p);
            } else {
                errs.push(format!(
                    "{}: `.cargo` 설정 항목은 일반 파일이어야 함 (#1001)",
                    rel_path(root, &p)
                ));
            }
        }
    }
}

fn check_cargo_config(root: &Path, errs: &mut Vec<String>) {
    let mut config_paths: Vec<PathBuf> = Vec::new();
    collect_cargo_config_paths(root, root, &mut config_paths, errs);
    config_paths.sort();
    for path in config_paths {
        let rel = rel_path(root, &path);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                errs.push(format!("{rel} 읽기 실패: {e}"));
                continue;
            }
        };
        let doc = match parse_manifest(&text) {
            Ok(d) => d,
            Err(e) => {
                errs.push(format!("{rel} 파싱 실패: {e}"));
                continue;
            }
        };
        const ALLOWED_NET_KEYS: &[&str] = &[
            "offline",
            "git-fetch-with-cli",
            "retry",
            "git-low-speed-limit",
        ];
        for arr_sec in doc.array_counts.keys() {
            errs.push(format!(
                "{rel}: 배열 표제 `[[{arr_sec}]]` 는 허용되지 않음 (config allowlist: `[net]` 만 허용, #1001)"
            ));
        }
        for (full, val) in flatten_all_doc_paths(&doc) {
            if full.first().map(String::as_str) != Some("net") {
                errs.push(format!(
                    "{rel}: `[{}]` 설정은 허용되지 않음 (config allowlist: `[net]` 만 허용; `[source.*]` 소스 대체·`[build]` `rustflags`/`rustc-wrapper`·`[registries]` 금지, #1001)",
                    full.join(".")
                ));
                continue;
            }
            if full.len() == 1 {
                continue;
            }
            if full.len() != 2 || !ALLOWED_NET_KEYS.contains(&full[1].as_str()) {
                errs.push(format!(
                    "{rel}: `[net]` 키 `{}` 는 허용되지 않음 (allowlist: {}, #1001)",
                    full[1..].join("."),
                    ALLOWED_NET_KEYS.join(", ")
                ));
                continue;
            }
            let type_ok = match full[1].as_str() {
                "offline" | "git-fetch-with-cli" => matches!(val, TomlVal::Bool(_)),
                "retry" | "git-low-speed-limit" => matches!(val, TomlVal::Int(n) if n >= 0),
                _ => false,
            };
            if !type_ok {
                errs.push(format!(
                    "{rel}: `[net]` 키 `{}` 값 형식이 올바르지 않음 (#1001)",
                    full[1]
                ));
            }
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
struct LakefileDoc {
    top: BTreeMap<String, TomlVal>,
    tables: BTreeMap<String, BTreeMap<String, TomlVal>>,
    arrays: BTreeMap<String, Vec<BTreeMap<String, TomlVal>>>,
}

fn parse_lakefile_toml(text: &str) -> Result<LakefileDoc, String> {
    #[derive(Clone)]
    enum Target {
        Top,
        Table(String),
        ArrayElem(String, usize),
    }
    let statements = split_toml_statements(text)?;
    let mut doc = LakefileDoc::default();
    let mut cur = Target::Top;
    for stmt in statements {
        let line = stmt.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("[[") {
            if !line.ends_with("]]") {
                return Err(format!("배열 표제가 닫히지 않음: {line}"));
            }
            let name = normalize_toml_key(line[2..line.len() - 2].trim())?;
            if doc.top.contains_key(&name) || doc.tables.contains_key(&name) {
                return Err(format!("표/키와 배열 표제 `[[{name}]]` 가 충돌함"));
            }
            let vec = doc.arrays.entry(name.clone()).or_default();
            vec.push(BTreeMap::new());
            cur = Target::ArrayElem(name, vec.len() - 1);
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') {
                return Err(format!("표제가 닫히지 않음: {line}"));
            }
            let name = normalize_toml_key(line[1..line.len() - 1].trim())?;
            if doc.top.contains_key(&name) || doc.arrays.contains_key(&name) {
                return Err(format!("키/배열 표제와 `[{name}]` 가 충돌함"));
            }
            if doc.tables.contains_key(&name) {
                return Err(format!("중복된 표제 `[{name}]`"));
            }
            doc.tables.insert(name.clone(), BTreeMap::new());
            cur = Target::Table(name);
            continue;
        }
        let Some((key, val)) = split_key_val(line) else {
            return Err(format!("key = value 가 아님: {line}"));
        };
        let parsed = parse_value(val.trim())?;
        let key_norm = normalize_toml_key(key.trim())?;
        match &cur {
            Target::Top => {
                if doc.tables.contains_key(&key_norm) || doc.arrays.contains_key(&key_norm) {
                    return Err(format!("최상위 키 `{key_norm}` 가 기존 표제와 충돌함"));
                }
                if doc.top.insert(key_norm.clone(), parsed).is_some() {
                    return Err(format!("최상위에 중복된 키: {key_norm}"));
                }
            }
            Target::Table(sec) => {
                let map = doc.tables.entry(sec.clone()).or_default();
                if map.insert(key_norm.clone(), parsed).is_some() {
                    return Err(format!("[{sec}] 에 중복된 키: {key_norm}"));
                }
            }
            Target::ArrayElem(arr, idx) => {
                let elem = &mut doc.arrays.get_mut(arr).unwrap()[*idx];
                if elem.insert(key_norm.clone(), parsed).is_some() {
                    return Err(format!("[[{arr}]] 항목에 중복된 키: {key_norm}"));
                }
            }
        }
    }
    for arr_key in ["lean_lib", "lean_exe", "extern_lib", "require"] {
        if let Some(v) = doc.top.remove(arr_key) {
            match v {
                TomlVal::Array(items) => {
                    let mut tables = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            TomlVal::Table(t) => tables.push(t),
                            _ => {
                                return Err(format!(
                                    "최상위 `{arr_key}` 배열 원소는 인라인 표여야 함"
                                ));
                            }
                        }
                    }
                    doc.arrays.insert(arr_key.to_string(), tables);
                }
                _ => {
                    return Err(format!(
                        "최상위 `{arr_key}` 는 `[[{arr_key}]]` 또는 표 배열이어야 함"
                    ));
                }
            }
        }
    }
    Ok(doc)
}

fn is_strict_semver_xyz(ver: &str) -> bool {
    let parts: Vec<&str> = ver.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    parts.into_iter().all(|seg| {
        !seg.is_empty()
            && seg.bytes().all(|b| b.is_ascii_digit())
            && (seg == "0" || !seg.starts_with('0'))
    })
}

fn is_pinned_lean_toolchain(line: &str) -> bool {
    if line.is_empty() || line.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some(ver) = line.strip_prefix("leanprover/lean4:v") else {
        return false;
    };
    is_strict_semver_xyz(ver)
}

fn is_valid_https_git_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    !rest.split('/').any(|seg| seg == "..")
}

fn is_safe_rel_subdir(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('/')
        && !s.contains('\\')
        && !s.chars().any(|c| c.is_control())
        && s.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn has_noncanonical_text_markers(text: &str) -> bool {
    text.starts_with('\u{feff}')
        || text.contains('\u{85}')
        || text.contains('\u{2028}')
        || text.contains('\u{2029}')
        || text.replace("\r\n", "").contains('\r')
}

/// JSON 문자열 리터럴·유니코드 이스케이프(`\uXXXX`)까지 복원하여 객체 내 중복 키를 탐지한다.
fn find_json_duplicate_key(text: &str) -> Result<Option<String>, String> {
    fn skip_ws(b: &[u8], pos: &mut usize) {
        while *pos < b.len() && matches!(b[*pos], b' ' | b'\t' | b'\n' | b'\r') {
            *pos += 1;
        }
    }
    fn scan_str(text: &str, b: &[u8], pos: &mut usize) -> Result<String, String> {
        if b.get(*pos) != Some(&b'"') {
            return Err("JSON 문자열 시작 따옴표가 없음".to_string());
        }
        let start = *pos;
        *pos += 1;
        while *pos < b.len() {
            match b[*pos] {
                b'\\' => {
                    *pos += 2;
                }
                b'"' => {
                    *pos += 1;
                    return serde_json::from_str::<String>(&text[start..*pos])
                        .map_err(|e| format!("JSON 문자열 디코딩 실패: {e}"));
                }
                _ => {
                    *pos += 1;
                }
            }
        }
        Err("닫히지 않은 JSON 문자열".to_string())
    }
    fn scan_val(
        text: &str,
        b: &[u8],
        pos: &mut usize,
        depth: usize,
    ) -> Result<Option<String>, String> {
        if depth > 64 {
            return Err("JSON 중첩 깊이 상한(64) 초과".to_string());
        }
        skip_ws(b, pos);
        let Some(&ch) = b.get(*pos) else {
            return Err("예상치 못한 JSON 끝".to_string());
        };
        match ch {
            b'{' => {
                *pos += 1;
                skip_ws(b, pos);
                if b.get(*pos) == Some(&b'}') {
                    *pos += 1;
                    return Ok(None);
                }
                let mut seen = BTreeSet::new();
                loop {
                    skip_ws(b, pos);
                    let key = scan_str(text, b, pos)?;
                    if !seen.insert(key.clone()) {
                        return Ok(Some(key));
                    }
                    skip_ws(b, pos);
                    if b.get(*pos) != Some(&b':') {
                        return Err("JSON 객체 키 뒤에 `:` 가 없음".to_string());
                    }
                    *pos += 1;
                    if let Some(dup) = scan_val(text, b, pos, depth + 1)? {
                        return Ok(Some(dup));
                    }
                    skip_ws(b, pos);
                    match b.get(*pos) {
                        Some(b',') => {
                            *pos += 1;
                        }
                        Some(b'}') => {
                            *pos += 1;
                            return Ok(None);
                        }
                        _ => return Err("JSON 객체 구분자 `,` 또는 `}` 가 없음".to_string()),
                    }
                }
            }
            b'[' => {
                *pos += 1;
                skip_ws(b, pos);
                if b.get(*pos) == Some(&b']') {
                    *pos += 1;
                    return Ok(None);
                }
                loop {
                    if let Some(dup) = scan_val(text, b, pos, depth + 1)? {
                        return Ok(Some(dup));
                    }
                    skip_ws(b, pos);
                    match b.get(*pos) {
                        Some(b',') => {
                            *pos += 1;
                        }
                        Some(b']') => {
                            *pos += 1;
                            return Ok(None);
                        }
                        _ => return Err("JSON 배열 구분자 `,` 또는 `]` 가 없음".to_string()),
                    }
                }
            }
            b'"' => {
                let _ = scan_str(text, b, pos)?;
                Ok(None)
            }
            _ => {
                let start = *pos;
                while *pos < b.len()
                    && !matches!(
                        b[*pos],
                        b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}'
                    )
                {
                    *pos += 1;
                }
                if *pos == start {
                    return Err("비어 있는 JSON 토큰".to_string());
                }
                Ok(None)
            }
        }
    }
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let dup = scan_val(text, bytes, &mut pos, 0)?;
    if dup.is_some() {
        return Ok(dup);
    }
    skip_ws(bytes, &mut pos);
    if pos != bytes.len() {
        return Err("JSON 최상위 값 뒤에 여분 토큰이 있음".to_string());
    }
    Ok(None)
}

fn scan_stray_lake_configs(dir: &Path, root: &Path, errs: &mut Vec<String>) {
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            errs.push(format!(
                "{}: Lake 설정 탐색 디렉터리 읽기 실패: {e}",
                rel_path(root, dir)
            ));
            return;
        }
    };
    let mut entries: Vec<fs::DirEntry> = Vec::new();
    for item in rd {
        match item {
            Ok(e) => entries.push(e),
            Err(e) => errs.push(format!(
                "{}: Lake 설정 탐색 항목 읽기 실패: {e}",
                rel_path(root, dir)
            )),
        }
    }
    entries.sort_by_key(|e| e.file_name());
    let lean_dir = root.join("lean");
    let pilot_dir = root.join("pilot");
    for entry in entries {
        let p = entry.path();
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy();
        let lower = name.to_ascii_lowercase();
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                errs.push(format!(
                    "{}: Lake 설정 탐색 파일 형식 확인 실패: {e}",
                    rel_path(root, &p)
                ));
                continue;
            }
        };
        if matches!(lower.as_str(), "lakefile.lean" | "lake-manifest.toml") {
            errs.push(format!(
                "{}: 그늘/레거시 Lake 설정 파일 `{name}` 은 허용되지 않음 (`lakefile.toml`·`lake-manifest.json` 만 허용, #921)",
                rel_path(root, &p)
            ));
            continue;
        }
        if matches!(
            lower.as_str(),
            "lean-toolchain" | "lake-manifest.json" | "lakefile.toml"
        ) {
            let in_canonical_proj = dir == lean_dir || dir == pilot_dir;
            if !in_canonical_proj {
                errs.push(format!(
                    "{}: 허용되지 않은 위치의 Lake/Lean 설정 파일 `{name}` (`lean/`·`pilot/` 만 허용, #921)",
                    rel_path(root, &p)
                ));
                continue;
            }
            if name.as_ref() != lower.as_str() {
                errs.push(format!(
                    "{}: 대소문자 변형 Lake/Lean 설정 파일명 `{name}` 은 허용되지 않음 (`{lower}` 만 허용, #921)",
                    rel_path(root, &p)
                ));
                continue;
            }
        }
        if ft.is_dir() && !ft.is_symlink() {
            if matches!(
                lower.as_str(),
                ".git" | "target" | ".lake" | ".klaw-bin" | ".klaw-isolated"
            ) {
                continue;
            }
            scan_stray_lake_configs(&p, root, errs);
        }
    }
}

fn unescape_rust_string(lit: &str) -> Result<String, String> {
    if let Some(after_r) = lit.strip_prefix('r') {
        let hashes = after_r.bytes().take_while(|&b| b == b'#').count();
        let rest = &after_r[hashes..];
        let suffix = format!("\"{}", "#".repeat(hashes));
        let Some(inner) = rest.strip_prefix('"').and_then(|s| s.strip_suffix(&suffix)) else {
            return Err("닫히지 않은 Rust 원시 문자열 리터럴".to_string());
        };
        return Ok(inner.to_string());
    }
    let Some(inner) = lit.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return Err("Rust 문자열 리터럴이 큰따옴표로 감싸져 있지 않음".to_string());
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('0') => out.push('\0'),
            Some('\n') => {
                while chars.peek().is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r')) {
                    chars.next();
                }
            }
            Some('\r') => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                while chars.peek().is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r')) {
                    chars.next();
                }
            }
            Some('x') => {
                let mut hex = String::new();
                for _ in 0..2 {
                    let Some(h) = chars.next() else {
                        return Err("불완전한 \\x 이스케이프".to_string());
                    };
                    hex.push(h);
                }
                let byte = u8::from_str_radix(&hex, 16)
                    .map_err(|_| format!("잘못된 \\x 이스케이프: \\x{hex}"))?;
                if byte > 0x7f {
                    return Err(format!("비 ASCII \\x 이스케이프: \\x{hex}"));
                }
                out.push(byte as char);
            }
            Some('u') => {
                if chars.next() != Some('{') {
                    return Err("\\u 뒤에 `{` 가 없음".to_string());
                }
                let mut hex = String::new();
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                    if c != '_' {
                        hex.push(c);
                    }
                }
                let code = u32::from_str_radix(&hex, 16)
                    .map_err(|_| format!("잘못된 \\u 이스케이프: {hex}"))?;
                let Some(decoded) = char::from_u32(code) else {
                    return Err(format!("유효하지 않은 유니코드 스칼라: {code:#x}"));
                };
                out.push(decoded);
            }
            Some(other) => return Err(format!("지원하지 않는 Rust 문자열 이스케이프: \\{other}")),
            None => return Err("문자열 끝의 미완성 이스케이프".to_string()),
        }
    }
    Ok(out)
}

#[derive(Debug)]
enum RustTok {
    Ident(String),
    StrLit(String),
    Pound,
    LBracket,
    RBracket,
    LParen,
    RParen,
    LBrace,
    RBrace,
    Colon,
    Amp,
    Eq,
    Semi,
    Other,
}

fn tokenize_rust_top_level(src: &str) -> Result<Vec<RustTok>, String> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut toks = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth != 0 {
                return Err("닫히지 않은 Rust 블록 주석".to_string());
            }
            continue;
        }
        // Raw string literal r"..." or r#"..."# (not r#ident raw identifier)
        if b == b'r' {
            let mut j = i + 1;
            while bytes.get(j) == Some(&b'#') {
                j += 1;
            }
            if bytes.get(j) == Some(&b'"') {
                let hashes = j - (i + 1);
                let start = i;
                j += 1;
                let mut closed = false;
                while j < bytes.len() {
                    if bytes[j] == b'"' {
                        let mut k = 0usize;
                        while k < hashes && bytes.get(j + 1 + k) == Some(&b'#') {
                            k += 1;
                        }
                        if k == hashes {
                            j += 1 + hashes;
                            closed = true;
                            break;
                        }
                    }
                    j += 1;
                }
                if !closed {
                    return Err("닫히지 않은 Rust 원시 문자열".to_string());
                }
                toks.push(RustTok::StrLit(src[start..j].to_string()));
                i = j;
                continue;
            }
        }
        if b == b'"' {
            let start = i;
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    closed = true;
                    break;
                } else {
                    i += 1;
                }
            }
            if !closed {
                return Err("닫히지 않은 Rust 문자열 리터럴".to_string());
            }
            toks.push(RustTok::StrLit(src[start..i].to_string()));
            continue;
        }
        // Character literal vs lifetime ('a, '_)
        if b == b'\'' {
            if bytes.get(i + 1) == Some(&b'\\') {
                let mut j = i + 2;
                while j < bytes.len() && bytes[j] != b'\'' && bytes[j] != b'\n' {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'\'') {
                    i = j + 1;
                    toks.push(RustTok::Other);
                    continue;
                }
            } else if let Some(rest) = src.get(i + 1..) {
                let mut chs = rest.chars();
                if let Some(c1) = chs.next() {
                    if c1 != '\'' && c1 != '\n' && c1 != '\r' && chs.next() == Some('\'') {
                        i += 1 + c1.len_utf8() + 1;
                        toks.push(RustTok::Other);
                        continue;
                    }
                }
            }
            // Lifetime token: consume ' and optional identifier
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            toks.push(RustTok::Other);
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            toks.push(RustTok::Ident(src[start..i].to_string()));
            continue;
        }
        let tok = match b {
            b'#' => RustTok::Pound,
            b'[' => RustTok::LBracket,
            b']' => RustTok::RBracket,
            b'(' => RustTok::LParen,
            b')' => RustTok::RParen,
            b'{' => RustTok::LBrace,
            b'}' => RustTok::RBrace,
            b':' => RustTok::Colon,
            b'&' => RustTok::Amp,
            b'=' => RustTok::Eq,
            b';' => RustTok::Semi,
            _ => RustTok::Other,
        };
        toks.push(tok);
        i += 1;
    }
    Ok(toks)
}

/// `#[cfg(test)]` 항목과 함수/모듈 중괄호 내부를 제외한 최상위 `const <NAME>: &str = "...";` 값을 추출한다.
fn extract_top_level_rust_str_const(src: &str, target_name: &str) -> Result<String, String> {
    let toks = tokenize_rust_top_level(src)?;
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut skip_next_item = false;
    let mut found: Vec<String> = Vec::new();
    while i < toks.len() {
        // Track #[cfg(test)] at top level
        if brace_depth == 0
            && matches!(toks.get(i), Some(RustTok::Pound))
            && matches!(toks.get(i + 1), Some(RustTok::LBracket))
        {
            let mut j = i + 2;
            let mut bdepth = 1usize;
            let mut is_cfg_test = false;
            let mut attr_idents: Vec<&str> = Vec::new();
            while j < toks.len() && bdepth > 0 {
                match &toks[j] {
                    RustTok::LBracket => bdepth += 1,
                    RustTok::RBracket => bdepth -= 1,
                    RustTok::Ident(id) => attr_idents.push(id.as_str()),
                    _ => {}
                }
                j += 1;
            }
            if attr_idents.first().copied() == Some("cfg") && attr_idents.contains(&"test") {
                is_cfg_test = true;
            }
            if is_cfg_test {
                skip_next_item = true;
            }
            i = j;
            continue;
        }
        if skip_next_item && brace_depth == 0 {
            // Skip attributes chained onto the cfg(test) item
            if matches!(toks.get(i), Some(RustTok::Pound))
                && matches!(toks.get(i + 1), Some(RustTok::LBracket))
            {
                continue;
            }
            // Advance until the item's `;` or `{ ... }` finishes at top level
            while i < toks.len() {
                match &toks[i] {
                    RustTok::LBrace => {
                        brace_depth += 1;
                        i += 1;
                        while i < toks.len() && brace_depth > 0 {
                            match &toks[i] {
                                RustTok::LBrace => brace_depth += 1,
                                RustTok::RBrace => brace_depth -= 1,
                                _ => {}
                            }
                            i += 1;
                        }
                        break;
                    }
                    RustTok::Semi if brace_depth == 0 => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            skip_next_item = false;
            continue;
        }
        match &toks[i] {
            RustTok::LBrace => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            RustTok::RBrace => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            RustTok::Ident(kw) if kw == "const" && brace_depth == 0 => {
                if let Some(RustTok::Ident(name)) = toks.get(i + 1) {
                    if name == target_name {
                        // Advance to `=` before `;`
                        let mut j = i + 2;
                        while j < toks.len() && !matches!(toks[j], RustTok::Eq | RustTok::Semi) {
                            j += 1;
                        }
                        if !matches!(toks.get(j), Some(RustTok::Eq)) {
                            return Err(format!("`const {target_name}` 선언에 `=` 가 없음"));
                        }
                        let Some(RustTok::StrLit(raw_lit)) = toks.get(j + 1) else {
                            return Err(format!(
                                "`const {target_name}` 값이 단일 문자열 리터럴이 아님"
                            ));
                        };
                        if !matches!(toks.get(j + 2), Some(RustTok::Semi)) {
                            return Err(format!(
                                "`const {target_name}` 문자열 리터럴 뒤에 `;` 가 없음 (연산/매크로 우회 금지)"
                            ));
                        }
                        found.push(unescape_rust_string(raw_lit)?);
                        i = j + 3;
                        continue;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    match found.len() {
        1 => Ok(found.into_iter().next().unwrap()),
        0 => Err(format!("최상위 `const {target_name}` 상수를 찾지 못함")),
        n => Err(format!("최상위 `const {target_name}` 상수가 {n}번 중복 선언됨")),
    }
}

fn read_regular_non_symlink_utf8(
    root: &Path,
    path: &Path,
    errs: &mut Vec<String>,
) -> Option<String> {
    let rel = rel_path(root, path);
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => {
            errs.push(format!("{rel} 이 없음 (#921)"));
            return None;
        }
    };
    if meta.file_type().is_symlink() {
        errs.push(format!("{rel}: 심볼릭 링크는 허용되지 않음 (#921)"));
        return None;
    }
    if !meta.is_file() {
        errs.push(format!("{rel}: 일반 파일이 아님 (#921)"));
        return None;
    }
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            errs.push(format!("{rel} 읽기 실패: {e} (#921)"));
            return None;
        }
    };
    if has_noncanonical_text_markers(&text) {
        errs.push(format!(
            "{rel}: BOM·NEL·단독 CR 등 비정준 줄바꿈/인코딩 표식은 허용되지 않음 (#921)"
        ));
    }
    Some(text)
}

/// `lean/lakefile.toml`·`pilot/lakefile.toml` 의 `[leanOptions]` 고정값 (#921).
///
/// Lean 툴체인 판이 바뀌면 경고 수준·린터·암묵 바인딩 기본값이 바뀔 수 있어, 세부 옵션을
/// 코드·매니페스트에 명시하지 않으면 같은 커밋의 진단과 해석 의미가 조용히 달라진다.
/// 두 Lake 프로젝트가 이 표를 정확히 같은 값으로 유지하도록 강제한다.
///
/// TOML 점 키는 부모와 자식을 함께 적을 수 없으므로(예: `linter.all` 과 `linter.all.x`)
/// 잎 키만 두고, 목록에 없는 키는 거부한다.
const LAKE_LEAN_OPTIONS: &[(&str, bool)] = &[
    ("autoImplicit", true),
    ("linter.all", false),
    ("linter.constructorNameAsVariable", true),
    ("linter.deprecated", true),
    ("linter.missingDocs", false),
    ("linter.suspiciousUnexpanderPatterns", true),
    ("linter.unusedVariables", true),
    ("relaxedAutoImplicit", true),
    ("warningAsError", false),
];

/// `lean/`·`pilot/` Lake 프로젝트 고정(`lean-toolchain`, `lake-manifest.json` `fixedToolchain: true`,
/// `lakefile.toml`)과 `crates/klaw-emit` 생성 상수 3종의 정합을 검사한다 (#921).
fn check_lake_projects(root: &Path, errs: &mut Vec<String>) {
    scan_stray_lake_configs(root, root, errs);

    const PROJECTS: &[(&str, &str, &str)] = &[
        ("lean", "klawc", "KLawC"),
        ("pilot", "klaw", "KLaw"),
    ];

    let mut toolchains: BTreeMap<&'static str, String> = BTreeMap::new();
    let mut lean_manifest_raw: Option<String> = None;
    let mut lean_lakefile_doc: Option<LakefileDoc> = None;

    for &(dir_name, expected_pkg, expected_lib) in PROJECTS {
        let proj_dir = root.join(dir_name);
        match fs::symlink_metadata(&proj_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    errs.push(format!(
                        "{dir_name}/ 디렉터리는 심볼릭 링크일 수 없음 (#921)"
                    ));
                    continue;
                }
                if !meta.is_dir() {
                    errs.push(format!("{dir_name}/ 가 디렉터리가 아님 (#921)"));
                    continue;
                }
            }
            Err(_) => {
                errs.push(format!(
                    "{dir_name}/ Lake 프로젝트 디렉터리가 없음 (삭제는 공급망 검사를 끌 수 없음, #921)"
                ));
                continue;
            }
        }

        // 1. lean-toolchain
        if let Some(tc_raw) =
            read_regular_non_symlink_utf8(root, &proj_dir.join("lean-toolchain"), errs)
        {
            let line = tc_raw
                .strip_suffix("\r\n")
                .or_else(|| tc_raw.strip_suffix('\n'))
                .unwrap_or(&tc_raw);
            if !is_pinned_lean_toolchain(line) {
                errs.push(format!(
                    "{dir_name}/lean-toolchain: `leanprover/lean4:vX.Y.Z` 정확 릴리스 태그 1줄로 고정되어야 함 (현재: {line:?}, #921)"
                ));
            } else {
                toolchains.insert(dir_name, line.to_string());
            }
        }

        // 2. lakefile.toml
        let mut required_names: BTreeSet<String> = BTreeSet::new();
        if let Some(lf_raw) =
            read_regular_non_symlink_utf8(root, &proj_dir.join("lakefile.toml"), errs)
        {
            match parse_lakefile_toml(&lf_raw) {
                Ok(doc) => {
                    const ALLOWED_LAKEFILE_TOP_KEYS: &[&str] = &["name", "defaultTargets"];
                    for k in doc.top.keys() {
                        if !ALLOWED_LAKEFILE_TOP_KEYS.contains(&k.as_str()) {
                            errs.push(format!(
                                "{dir_name}/lakefile.toml: 허용되지 않은 최상위 키 `{k}` (`name`, `defaultTargets` 외 패키지 키 금지, #921)"
                            ));
                        }
                    }
                    match doc.top.get("name").and_then(val_str) {
                        Some(n) if n == expected_pkg => {}
                        other => errs.push(format!(
                            "{dir_name}/lakefile.toml: 최상위 `name` 은 `{expected_pkg}` 여야 함 (현재: {other:?}, #921)"
                        )),
                    }
                    let targets_ok = matches!(
                        doc.top.get("defaultTargets"),
                        Some(TomlVal::Array(items))
                            if items.len() == 1 && val_str(&items[0]) == Some(expected_lib)
                    );
                    if !targets_ok {
                        errs.push(format!(
                            "{dir_name}/lakefile.toml: `defaultTargets = [\"{expected_lib}\"]` 로 고정되어야 함 (#921)"
                        ));
                    }
                    const ALLOWED_LAKEFILE_ARRAYS: &[&str] = &["lean_lib", "require"];
                    for aname in doc.arrays.keys() {
                        if !ALLOWED_LAKEFILE_ARRAYS.contains(&aname.as_str()) {
                            errs.push(format!(
                                "{dir_name}/lakefile.toml: 허용되지 않은 배열 표제 `[[{aname}]]` (`[[lean_lib]]`, `[[require]]` 외 타깃/옵션 배열 금지, #921)"
                            ));
                        }
                    }
                    match doc.arrays.get("lean_lib") {
                        Some(libs) if libs.len() == 1 => {
                            if libs[0].get("name").and_then(val_str) != Some(expected_lib) {
                                errs.push(format!(
                                    "{dir_name}/lakefile.toml: `[[lean_lib]]` 의 `name` 은 `{expected_lib}` 여야 함 (#921)"
                                ));
                            }
                        }
                        _ => errs.push(format!(
                            "{dir_name}/lakefile.toml: `[[lean_lib]]` 선언이 정확히 1개 있어야 함 (#921)"
                        )),
                    }
                    // 2b. [leanOptions] 고정 (#921): 경고 수준·린터·암묵 바인딩 설정을
                    //     툴체인 기본값에 맡기지 않고 고정값과 정확히 대조한다.
                    match doc.tables.get("leanOptions") {
                        Some(opts) => {
                            for (k, v) in opts {
                                match LAKE_LEAN_OPTIONS.iter().find(|(name, _)| name == k) {
                                    Some((_, expected)) => match v {
                                        TomlVal::Bool(got) if got == expected => {}
                                        _ => errs.push(format!(
                                            "{dir_name}/lakefile.toml: [leanOptions] `{k}` 는 불리언 `{expected}` 로 고정되어야 함 (현재: {v:?}, #921)"
                                        )),
                                    },
                                    None => errs.push(format!(
                                        "{dir_name}/lakefile.toml: [leanOptions] 에 허용되지 않은 키 `{k}` (#921)"
                                    )),
                                }
                            }
                            for (k, _) in LAKE_LEAN_OPTIONS {
                                if !opts.contains_key(*k) {
                                    errs.push(format!(
                                        "{dir_name}/lakefile.toml: [leanOptions] 에 `{k}` 고정값이 없음 (#921)"
                                    ));
                                }
                            }
                        }
                        None => errs.push(format!(
                            "{dir_name}/lakefile.toml: `[leanOptions]` 표가 없음 — 경고 수준·린터 설정을 툴체인 기본값에 맡기지 말고 고정해야 함 (#921)"
                        )),
                    }
                    // TOML 1.0 에서 `[[lean_lib]]` 뒤의 `[lean_lib.leanOptions]` 는 `lean_lib[0].leanOptions`
                    // 서브테이블로 결합되어 패키지 고정값을 덮어쓰며, 알 수 없는 다른 표는 Lake 가 무시하므로
                    // `[leanOptions]` 외의 모든 단일 표를 fail-closed 로 차단한다.
                    for tname in doc.tables.keys() {
                        if tname != "leanOptions" && tname != "require" {
                            errs.push(format!(
                                "{dir_name}/lakefile.toml: 허용되지 않은 표 `[{tname}]` (`[leanOptions]` 외 패키지 표 금지, #921)"
                            ));
                        }
                    }
                    const ALLOWED_LEAN_LIB_KEYS: &[&str] = &["name", "defaultFacets"];
                    if let Some(libs) = doc.arrays.get("lean_lib") {
                        for (idx, lib) in libs.iter().enumerate() {
                            for k in lib.keys() {
                                if k == "leanOptions" || k.starts_with("leanOptions.") {
                                    errs.push(format!(
                                        "{dir_name}/lakefile.toml: `[[lean_lib]]` #{idx} 의 대상별 `leanOptions` (`{k}`) 는 허용되지 않음 (패키지 고정값 덮어쓰기 금지, #921)"
                                    ));
                                } else if !ALLOWED_LEAN_LIB_KEYS.contains(&k.as_str()) {
                                    errs.push(format!(
                                        "{dir_name}/lakefile.toml: `[[lean_lib]]` #{idx} 에 허용되지 않은 키 `{k}` (`name`, `defaultFacets` 외 타깃 키 금지, #921)"
                                    ));
                                }
                            }
                            if let Some(df) = lib.get("defaultFacets") {
                                if !matches!(
                                    df,
                                    TomlVal::Array(items)
                                        if items.len() == 1 && val_str(&items[0]) == Some("leanArts")
                                ) {
                                    errs.push(format!(
                                        "{dir_name}/lakefile.toml: `[[lean_lib]]` #{idx} 의 `defaultFacets` 는 `[\"leanArts\"]` 만 허용됨 (현재: {df:?}, #921)"
                                    ));
                                }
                            }
                        }
                    }
                    if doc.tables.contains_key("require") {
                        errs.push(format!(
                            "{dir_name}/lakefile.toml: `[require]` 단일 표는 허용되지 않음 (`[[require]]` 배열 표제 사용, #921)"
                        ));
                    }
                    if let Some(reqs) = doc.arrays.get("require") {
                        for (idx, req) in reqs.iter().enumerate() {
                            let rname = match req.get("name").and_then(val_str) {
                                Some(n) if !n.trim().is_empty() => n.to_string(),
                                _ => {
                                    errs.push(format!(
                                        "{dir_name}/lakefile.toml: `[[require]]` #{idx} 에 `name` 이 없음 (#921)"
                                    ));
                                    continue;
                                }
                            };
                            if !required_names.insert(rname.clone()) {
                                errs.push(format!(
                                    "{dir_name}/lakefile.toml: 중복된 `[[require]]` `{rname}` (#921)"
                                ));
                            }
                            if req.contains_key("path") {
                                errs.push(format!(
                                    "{dir_name}/lakefile.toml: `[[require]]` `{rname}` 에 로컬/외부 `path` 의존성은 허용되지 않음 (#921)"
                                ));
                            }
                            if req.contains_key("branch") {
                                errs.push(format!(
                                    "{dir_name}/lakefile.toml: `[[require]]` `{rname}` 에 가변 `branch` 는 허용되지 않음 (#921)"
                                ));
                            }
                            match req.get("git").and_then(val_str) {
                                Some(u) if is_valid_https_git_url(u) => {}
                                _ => errs.push(format!(
                                    "{dir_name}/lakefile.toml: `[[require]]` `{rname}` 은 유효한 `https://` `git` URL 이 필요함 (#921)"
                                )),
                            }
                            let rev_ok = req.get("rev").and_then(val_str).is_some_and(|r| {
                                is_lower_hex_n(r, 40)
                                    || r.strip_prefix('v').is_some_and(is_strict_semver_xyz)
                            });
                            if !rev_ok {
                                errs.push(format!(
                                    "{dir_name}/lakefile.toml: `[[require]]` `{rname}` 의 `rev` 는 40자 소문자 커밋 SHA 또는 `vX.Y.Z` 태그여야 함 (#921)"
                                ));
                            }
                        }
                    }
                    if dir_name == "lean" {
                        lean_lakefile_doc = Some(doc);
                    }
                }
                Err(e) => errs.push(format!("{dir_name}/lakefile.toml 파싱 실패: {e} (#921)")),
            }
        }

        // 3. lake-manifest.json
        if let Some(mf_raw) =
            read_regular_non_symlink_utf8(root, &proj_dir.join("lake-manifest.json"), errs)
        {
            match find_json_duplicate_key(&mf_raw) {
                Ok(Some(dup)) => errs.push(format!(
                    "{dir_name}/lake-manifest.json: JSON 중복 키 `{dup}` 는 허용되지 않음 (#921)"
                )),
                Ok(None) => {}
                Err(e) => errs.push(format!(
                    "{dir_name}/lake-manifest.json 파싱 실패: {e} (#921)"
                )),
            }
            match serde_json::from_str::<Value>(&mf_raw) {
                Ok(Value::Object(obj)) => {
                    const ALLOWED_MANIFEST_KEYS: &[&str] = &[
                        "version",
                        "packagesDir",
                        "packages",
                        "name",
                        "lakeDir",
                        "fixedToolchain",
                    ];
                    for k in obj.keys() {
                        if !ALLOWED_MANIFEST_KEYS.contains(&k.as_str()) {
                            errs.push(format!(
                                "{dir_name}/lake-manifest.json: 허용되지 않은 최상위 키 `{k}` (#921)"
                            ));
                        }
                    }
                    match obj.get("version").and_then(Value::as_str) {
                        Some(v) if !v.trim().is_empty() => {}
                        _ => errs.push(format!(
                            "{dir_name}/lake-manifest.json: 비어 있지 않은 문자열 `version` 이 필요함 (#921)"
                        )),
                    }
                    match obj.get("name").and_then(Value::as_str) {
                        Some(n) if n == expected_pkg => {}
                        other => errs.push(format!(
                            "{dir_name}/lake-manifest.json: `name` 은 `{expected_pkg}` 여야 함 (현재: {other:?}, #921)"
                        )),
                    }
                    if obj.get("lakeDir").and_then(Value::as_str) != Some(".lake") {
                        errs.push(format!(
                            "{dir_name}/lake-manifest.json: `lakeDir` 은 `\".lake\"` 로 고정되어야 함 (#921)"
                        ));
                    }
                    if obj.get("packagesDir").and_then(Value::as_str) != Some(".lake/packages") {
                        errs.push(format!(
                            "{dir_name}/lake-manifest.json: `packagesDir` 은 `\".lake/packages\"` 로 고정되어야 함 (#921)"
                        ));
                    }
                    if obj.get("fixedToolchain") != Some(&Value::Bool(true)) {
                        errs.push(format!(
                            "{dir_name}/lake-manifest.json: `fixedToolchain` 이 불리언 `true` 로 고정되어야 함 (#921)"
                        ));
                    }
                    match obj.get("packages") {
                        Some(Value::Array(pkgs)) => {
                            let mut locked_names = BTreeSet::new();
                            for (idx, pkg) in pkgs.iter().enumerate() {
                                let Some(pobj) = pkg.as_object() else {
                                    errs.push(format!(
                                        "{dir_name}/lake-manifest.json: `packages[{idx}]` 가 JSON 객체가 아님 (#921)"
                                    ));
                                    continue;
                                };
                                let pname = match pobj.get("name").and_then(Value::as_str) {
                                    Some(n) if !n.trim().is_empty() => n.to_string(),
                                    _ => {
                                        errs.push(format!(
                                            "{dir_name}/lake-manifest.json: `packages[{idx}]` 에 `name` 이 없음 (#921)"
                                        ));
                                        continue;
                                    }
                                };
                                if !locked_names.insert(pname.clone()) {
                                    errs.push(format!(
                                        "{dir_name}/lake-manifest.json: `packages` 에 중복된 패키지 `{pname}` (#921)"
                                    ));
                                }
                                if pobj.get("type").and_then(Value::as_str) != Some("git") {
                                    errs.push(format!(
                                        "{dir_name}/lake-manifest.json: 패키지 `{pname}` 의 `type` 은 `\"git\"` 이어야 함 (`path` 등 미고정 출처 금지, #921)"
                                    ));
                                }
                                match pobj.get("url").and_then(Value::as_str) {
                                    Some(u) if is_valid_https_git_url(u) => {}
                                    _ => errs.push(format!(
                                        "{dir_name}/lake-manifest.json: 패키지 `{pname}` 의 `url` 은 유효한 `https://` 주소여야 함 (#921)"
                                    )),
                                }
                                match pobj.get("rev").and_then(Value::as_str) {
                                    Some(r) if is_lower_hex_n(r, 40) => {}
                                    other => errs.push(format!(
                                        "{dir_name}/lake-manifest.json: 패키지 `{pname}` 의 `rev` 는 40자 소문자 커밋 SHA 여야 함 (현재: {other:?}, #921)"
                                    )),
                                }
                                if let Some(ir_val) = pobj.get("inputRev") {
                                    if !ir_val.is_null() {
                                        let ir_ok = ir_val.as_str().is_some_and(|ir| {
                                            is_lower_hex_n(ir, 40)
                                                || ir
                                                    .strip_prefix('v')
                                                    .is_some_and(is_strict_semver_xyz)
                                        });
                                        if !ir_ok {
                                            errs.push(format!(
                                                "{dir_name}/lake-manifest.json: 패키지 `{pname}` 의 `inputRev` 는 가변 브랜치일 수 없으며 40자 커밋 SHA 또는 `vX.Y.Z` 태그여야 함 (#921)"
                                            ));
                                        }
                                    }
                                }
                                if let Some(sd_val) = pobj.get("subDir") {
                                    if !sd_val.is_null()
                                        && !sd_val.as_str().is_some_and(is_safe_rel_subdir)
                                    {
                                        errs.push(format!(
                                            "{dir_name}/lake-manifest.json: 패키지 `{pname}` 의 `subDir` 경로가 안전하지 않음 (#921)"
                                        ));
                                    }
                                }
                            }
                            if required_names.is_empty() && !pkgs.is_empty() {
                                errs.push(format!(
                                    "{dir_name}/lake-manifest.json: `{dir_name}/lakefile.toml` 에 `[[require]]` 가 없는데 `packages` 가 비어 있지 않음 (#921)"
                                ));
                            }
                            for req_name in &required_names {
                                if !locked_names.contains(req_name) {
                                    errs.push(format!(
                                        "{dir_name}/lakefile.toml 의 `[[require]]` `{req_name}` 이 `{dir_name}/lake-manifest.json` `packages` 에 고정되지 않음 (#921)"
                                    ));
                                }
                            }
                        }
                        _ => errs.push(format!(
                            "{dir_name}/lake-manifest.json: `packages` 배열이 없음 (#921)"
                        )),
                    }
                    if dir_name == "lean" {
                        lean_manifest_raw = Some(mf_raw);
                    }
                }
                Ok(_) => errs.push(format!(
                    "{dir_name}/lake-manifest.json: 최상위 값이 JSON 객체가 아님 (#921)"
                )),
                Err(e) => errs.push(format!(
                    "{dir_name}/lake-manifest.json JSON 파싱 실패: {e} (#921)"
                )),
            }
        }
    }

    if let (Some(lean_tc), Some(pilot_tc)) = (toolchains.get("lean"), toolchains.get("pilot")) {
        if lean_tc != pilot_tc {
            errs.push(format!(
                "lean/lean-toolchain ({lean_tc}) 과 pilot/lean-toolchain ({pilot_tc}) 의 Lean 툴체인 태그가 다름 (#921)"
            ));
        }
    }

    // 4. crates/klaw-emit/src/lib.rs 생성 프로젝트 상수(TOOLCHAIN·LAKE_MANIFEST·LAKEFILE) 3중 정합.
    //    `crates/klaw-emit` 디렉터리 삭제·이름 변경·심볼릭 링크·비디렉터리 치환으로 3번째 정합 다리가
    //    조용히 생략되지 않도록 필수 존재를 fail-closed 로 강제한다 (INV-03, #921).
    if let Ok(cmeta) = fs::symlink_metadata(root.join("crates")) {
        if cmeta.file_type().is_symlink() {
            errs.push("crates/ 디렉터리는 심볼릭 링크일 수 없음 (#921)".to_string());
            return;
        }
    }
    let emit_crate_dir = root.join("crates/klaw-emit");
    match fs::symlink_metadata(&emit_crate_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                errs.push(
                    "crates/klaw-emit/ 디렉터리는 심볼릭 링크일 수 없음 (#921)".to_string(),
                );
                return;
            }
            if !meta.is_dir() {
                errs.push("crates/klaw-emit/ 가 디렉터리가 아님 (#921)".to_string());
                return;
            }
        }
        Err(_) => {
            errs.push(
                "crates/klaw-emit/ 필수 생성기 디렉터리가 없음 (삭제·이름 변경으로 3중 정합 검사를 끌 수 없음, #921)"
                    .to_string(),
            );
            return;
        }
    }
    let emit_src_dir = emit_crate_dir.join("src");
    match fs::symlink_metadata(&emit_src_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                errs.push("crates/klaw-emit/src: 심볼릭 링크는 허용되지 않음 (#921)".to_string());
                return;
            }
            if !meta.is_dir() {
                errs.push("crates/klaw-emit/src: 디렉터리가 아님 (#921)".to_string());
                return;
            }
        }
        Err(_) => {
            errs.push("crates/klaw-emit/src 디렉터리가 없음 (#921)".to_string());
            return;
        }
    }
    let emit_lib = emit_src_dir.join("lib.rs");
    let Some(emit_src) = read_regular_non_symlink_utf8(root, &emit_lib, errs) else {
        return;
    };

    match extract_top_level_rust_str_const(&emit_src, "TOOLCHAIN") {
        Ok(emit_tc) => {
            if !emit_tc.ends_with('\n') {
                errs.push(
                    "crates/klaw-emit/src/lib.rs: `TOOLCHAIN` 상수는 줄바꿈(`\\n`)으로 끝나야 함 (#921)"
                        .to_string(),
                );
            }
            let emit_line = emit_tc.strip_suffix('\n').unwrap_or(&emit_tc);
            if !is_pinned_lean_toolchain(emit_line) {
                errs.push(format!(
                    "crates/klaw-emit/src/lib.rs: `TOOLCHAIN` 상수가 유효한 `leanprover/lean4:vX.Y.Z` 태그가 아님 ({emit_line:?}, #921)"
                ));
            } else if let Some(lean_tc) = toolchains.get("lean") {
                if emit_line != lean_tc {
                    errs.push(format!(
                        "crates/klaw-emit/src/lib.rs 의 `TOOLCHAIN` ({emit_line}) 이 lean/lean-toolchain ({lean_tc}) 과 다름 (#921)"
                    ));
                }
            }
        }
        Err(e) => errs.push(format!(
            "crates/klaw-emit/src/lib.rs: `TOOLCHAIN` 상수 확인 실패: {e} (#921)"
        )),
    }

    match extract_top_level_rust_str_const(&emit_src, "LAKE_MANIFEST") {
        Ok(emit_mf) => {
            if let Ok(Some(dup)) = find_json_duplicate_key(&emit_mf) {
                errs.push(format!(
                    "crates/klaw-emit/src/lib.rs: `LAKE_MANIFEST` 에 JSON 중복 키 `{dup}` 가 있음 (#921)"
                ));
            }
            if let Some(lean_mf) = &lean_manifest_raw {
                if emit_mf.trim() != lean_mf.trim() {
                    errs.push(
                        "crates/klaw-emit/src/lib.rs 의 `LAKE_MANIFEST` 상수가 lean/lake-manifest.json 과 다름 (#921)"
                            .to_string(),
                    );
                }
            }
        }
        Err(e) => errs.push(format!(
            "crates/klaw-emit/src/lib.rs: `LAKE_MANIFEST` 상수 확인 실패: {e} (#921)"
        )),
    }

    match extract_top_level_rust_str_const(&emit_src, "LAKEFILE") {
        Ok(emit_lf) => match parse_lakefile_toml(&emit_lf) {
            Ok(emit_doc) => {
                if let Some(lean_doc) = &lean_lakefile_doc {
                    if emit_doc.top != lean_doc.top || emit_doc.tables != lean_doc.tables {
                        errs.push(
                            "crates/klaw-emit/src/lib.rs 의 `LAKEFILE` 최상위/표 설정이 lean/lakefile.toml 과 다름 (#921)"
                                .to_string(),
                        );
                    }
                    let mut emit_arrays_norm = emit_doc.arrays.clone();
                    let mut lean_arrays_norm = lean_doc.arrays.clone();
                    let default_facets_ok = emit_arrays_norm
                        .get_mut("lean_lib")
                        .and_then(|libs| libs.first_mut())
                        .map(|lib| match lib.remove("defaultFacets") {
                            Some(TomlVal::Array(items)) => {
                                items.len() == 1 && val_str(&items[0]) == Some("leanArts")
                            }
                            None | Some(_) => false,
                        })
                        .unwrap_or(false);
                    if let Some(lean_lib) = lean_arrays_norm
                        .get_mut("lean_lib")
                        .and_then(|libs| libs.first_mut())
                    {
                        if let Some(v) = lean_lib.remove("defaultFacets") {
                            if !matches!(
                                v,
                                TomlVal::Array(ref items)
                                    if items.len() == 1 && val_str(&items[0]) == Some("leanArts")
                            ) {
                                errs.push(
                                    "lean/lakefile.toml 의 `defaultFacets` 가 허용된 `[\"leanArts\"]` 와 다름 (#921)"
                                        .to_string(),
                                );
                            }
                        }
                    }
                    if !default_facets_ok || emit_arrays_norm != lean_arrays_norm {
                        errs.push(
                            "crates/klaw-emit/src/lib.rs 의 `LAKEFILE` `[[lean_lib]]`/배열 설정이 lean/lakefile.toml 과 정합하지 않음 (`defaultFacets = [\"leanArts\"]` 외 발산 금지, #921)"
                                .to_string(),
                        );
                    }
                }
            }
            Err(e) => errs.push(format!(
                "crates/klaw-emit/src/lib.rs: `LAKEFILE` TOML 파싱 실패: {e} (#921)"
            )),
        },
        Err(e) => errs.push(format!(
            "crates/klaw-emit/src/lib.rs: `LAKEFILE` 상수 확인 실패: {e} (#921)"
        )),
    }
}

/// 저장소 루트 하나를 검사해 위반 사유 목록을 돌려준다(빈 목록이면 통과, 시스템 시계 미의존 `INV-06`).
#[allow(dead_code)]
pub fn check_root(root: &Path) -> Vec<String> {
    check_root_with_today(root, None)
}

/// 기준일 `today`(`Some(date)` 이면 `deny.toml` `ignore.expiry < date` 만료 경과도 함께 거부)로 저장소 루트를 검사한다.
pub fn check_root_with_today(root: &Path, today: Option<Date>) -> Vec<String> {
    let mut errs: Vec<String> = Vec::new();

    // 0. 워크플로·Dockerfile·Dependabot·Cargo 설정 allowlist 검사 (#1001).
    check_workflows_and_dockerfiles(root, &mut errs);
    check_license_notices_wiring(root, &mut errs);
    check_dependabot(root, &mut errs);
    check_cargo_config(root, &mut errs);
    check_lake_projects(root, &mut errs);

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
        check_no_patch_or_replace("루트 Cargo.toml", doc, &mut errs);
        if let Some(top) = doc.sections.get("") {
            for k in top.keys() {
                let first = split_toml_key_segments(k)
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                if !matches!(
                    first.as_str(),
                    "workspace" | "profile" | "patch" | "replace"
                ) {
                    errs.push(format!(
                        "루트 Cargo.toml 최상위에 허용되지 않은 키 `{k}` 가 있음 (#1001)"
                    ));
                }
            }
        }
        if doc.sections.contains_key("package") {
            errs.push(
                "루트 Cargo.toml 에 [package] 가 있음 (가상 워크스페이스 전용이어야 함, #1001)"
                    .to_string(),
            );
        }
        for sec in doc.sections.keys() {
            let segs = split_toml_key_segments(sec);
            if let Some(first) = segs.first().map(String::as_str) {
                if is_dep_kind_seg(first) || first == "target" {
                    errs.push(format!(
                        "루트 Cargo.toml 은 가상 워크스페이스이므로 `[{sec}]` 를 직접 선언할 수 없음 (#1001)"
                    ));
                }
            }
        }
        let ws_leaves: Vec<(Vec<String>, TomlVal)> = flatten_all_doc_paths(doc)
            .into_iter()
            .filter(|(p, _)| p.first().map(String::as_str) == Some("workspace"))
            .collect();
        if ws_leaves.is_empty() && !doc.sections.contains_key("workspace") {
            errs.push("루트 Cargo.toml 에 [workspace] 가 없음".to_string());
        } else {
            let has_resolver_2 = ws_leaves
                .iter()
                .any(|(p, v)| p.len() == 2 && p[1] == "resolver" && val_str(v) == Some("2"));
            if !has_resolver_2 {
                errs.push("루트 Cargo.toml [workspace] 에 `resolver = \"2\"` 가 없음".to_string());
            }
            for (p, v) in &ws_leaves {
                if p.len() >= 2 {
                    match p[1].as_str() {
                        "members" => {
                            let valid_members = matches!(
                                v,
                                TomlVal::Array(items)
                                    if items.len() == 1 && val_str(&items[0]) == Some("crates/*")
                            );
                            if !valid_members {
                                errs.push(
                                    "루트 Cargo.toml [workspace] members 는 `[\"crates/*\"]` 로 고정되어야 함 (#1001)"
                                        .to_string(),
                                );
                            }
                        }
                        "resolver" | "dependencies" | "patch" | "replace" => {}
                        other => errs.push(format!(
                            "루트 Cargo.toml `[workspace]` 키 `{other}` 는 허용되지 않음 (`exclude`/`default-members` 우회 금지, #1001)"
                        )),
                    }
                }
            }
        }
        match collect_deps(doc, "workspace.dependencies") {
            Ok(deps) => ws_deps = deps,
            Err(e) => errs.push(format!("[workspace.dependencies] 파싱 실패: {e}")),
        }
        let prof_leaves: Vec<(Vec<String>, TomlVal)> = flatten_all_doc_paths(doc)
            .into_iter()
            .filter(|(p, _)| p.first().map(String::as_str) == Some("profile"))
            .collect();
        for key in ROOT_RELEASE_CHECKS {
            let has_release_true = prof_leaves.iter().any(|(p, v)| {
                p.len() == 3 && p[1] == "release" && p[2] == *key && *v == TomlVal::Bool(true)
            });
            if !has_release_true {
                errs.push(format!(
                    "[profile.release] 에 {key} = true 가 없음 (검사와 배포의 산술·단언 의미가 갈린다)"
                ));
            }
        }
        for (p, v) in &prof_leaves {
            if let Some(last) = p.last() {
                if ROOT_RELEASE_CHECKS.contains(&last.as_str()) && *v != TomlVal::Bool(true) {
                    errs.push(format!(
                        "루트 Cargo.toml `[{}]` 프로필의 `{last}` 가 true 가 아님 (산술·단언 약화 금지, #1001)",
                        p[..p.len().saturating_sub(1)].join(".")
                    ));
                }
            }
        }
    }

    // 2. 루트 Cargo.lock 과 멤버의 죽은 Cargo.lock.
    let (lock_exists, lock_parse_ok, lock_pkgs) = match fs::read_to_string(root.join("Cargo.lock"))
    {
        Ok(text) => match parse_lock_checked(&text) {
            Ok(pkgs) => (true, true, pkgs),
            Err(e) => {
                errs.push(format!("워크스페이스 루트 Cargo.lock 파싱 실패: {e}"));
                (true, false, Vec::new())
            }
        },
        Err(_) => {
            errs.push("워크스페이스 루트 Cargo.lock 이 없음".to_string());
            (false, false, Vec::new())
        }
    };

    // 2b. 유지보수 중단된 chrono 재유입 차단 (#921, RUSTSEC-2026-0543).
    // time 전환 뒤 deny.toml ignore 를 제거했으므로, lock 에 다시 들어오면 여기서 닫는다.
    if lock_pkgs.iter().any(|p| p.name == "chrono") {
        errs.push(
            "Cargo.lock 에 유지보수 중단된 chrono 가 있음 (time 으로 전환할 것, RUSTSEC-2026-0543, #921)"
                .to_string(),
        );
    }

    // 2c. 취약한 quick-xml (< 0.41.0) 회귀 차단 (#921, RUSTSEC-2026-0194/RUSTSEC-2026-0195).
    // klaw-ingest v0.1.2 갱신 뒤 deny.toml ignore 를 비웠으므로, lock 에 0.41.0 미만이나
    // 파싱 불가 버전이 다시 들어오면 오프라인에서도 즉시 닫는다.
    for pkg in lock_pkgs.iter().filter(|p| p.name == "quick-xml") {
        let ver = pkg.version.as_deref().unwrap_or("").trim();
        match parse_semver_release_at_least(ver, (0, 41, 0)) {
            Some(true) => {}
            Some(false) => errs.push(format!(
                "Cargo.lock 에 취약한 quick-xml ({ver} < 0.41.0) 이 있음 (0.41.0 이상으로 고정할 것, RUSTSEC-2026-0194/RUSTSEC-2026-0195, #921)"
            )),
            None => errs.push(format!(
                "Cargo.lock 의 quick-xml 버전({ver:?})이 유효한 SemVer 가 아님 (0.41.0 이상 고정 확인 불가, #921)"
            )),
        }
    }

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
                        // symlink_metadata 로 심볼릭 링크 자체를 검사한다. 디렉터리 심볼릭 링크는
                        // 저장소 밖 유효 패키지를 워크스페이스 멤버로 끌어들일 수 있으므로 전면 거부한다.
                        // 끊긴 심볼릭 링크도 조용히 건너뛰지 않고 errs 에 기록한다 (INV-03).
                        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("?");
                        match fs::symlink_metadata(&p) {
                            Ok(meta) if meta.file_type().is_symlink() => {
                                errs.push(format!(
                                    "crates/ 항목 `{name}` 은 심볼릭 링크이므로 허용되지 않음 (#1001)"
                                ));
                            }
                            Ok(meta) if meta.is_dir() => member_dirs.push(p),
                            Ok(_) => {}
                            Err(err) => {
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
    let member_dirs_norm: BTreeSet<PathBuf> =
        member_dirs.iter().map(|d| resolve_canonical(d)).collect();

    // 의존성 이름 → (멤버, 유효 피처 선언) 목록.
    let mut member_deps: BTreeMap<String, Vec<(String, DepSpec)>> = BTreeMap::new();
    let mut used_ws_deps: BTreeSet<String> = BTreeSet::new();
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
        check_no_patch_or_replace(&format!("{rel}/Cargo.toml"), &doc, &mut errs);
        for (p, _) in flatten_all_doc_paths(&doc) {
            if p.first().map(String::as_str) == Some("target")
                && !(p.len() >= 3 && is_dep_kind_seg(&p[2]))
            {
                errs.push(format!(
                    "{rel}/Cargo.toml: 허용되지 않은 `[target]` 설정 `{}` (`target.<cfg>.dependencies` 만 허용, #1001)",
                    p.join(".")
                ));
            }
        }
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
        for auto_key in ["autoexamples", "autotests", "autobenches"] {
            if bool_field(&doc, "package", auto_key) == Some(true) {
                errs.push(format!(
                    "{rel}: 패키지 {name} 에 {auto_key} = true 가 있음 (타깃 자동 발견 금지, #1001)"
                ));
            }
        }
        if let Some(build_path) = str_field(&doc, "package", "build") {
            check_target_path_inside_member(&rel, "package.build", build_path, dir, &mut errs);
        }
        for (path_segs, val) in flatten_all_doc_paths(&doc) {
            let first = path_segs.first().map(String::as_str).unwrap_or("");
            let inline_under_package = first == "package"
                && path_segs.len() == 2
                && matches!(
                    path_segs[1].as_str(),
                    "lib" | "bin" | "test" | "example" | "bench"
                );
            if inline_under_package {
                let mut paths = Vec::new();
                collect_target_paths(&val, &mut paths);
                for raw in &paths {
                    check_target_path_inside_member(
                        &rel,
                        &format!("{} 인라인 타깃", path_segs[1]),
                        raw,
                        dir,
                        &mut errs,
                    );
                }
            } else if matches!(first, "lib" | "bin" | "test" | "example" | "bench") {
                if path_segs.len() == 2 && path_segs[1] == "path" {
                    if let TomlVal::Str(raw) = &val {
                        check_target_path_inside_member(
                            &rel,
                            &format!("[{first}]"),
                            raw,
                            dir,
                            &mut errs,
                        );
                    }
                } else if path_segs.len() == 1 {
                    let mut paths = Vec::new();
                    collect_target_paths(&val, &mut paths);
                    for raw in &paths {
                        check_target_path_inside_member(
                            &rel,
                            &format!("{first} 인라인 타깃"),
                            raw,
                            dir,
                            &mut errs,
                        );
                    }
                }
            } else if path_segs.len() == 1 && path_segs[0] == "path" {
                // `[[bin]]`/`[[test]]` 등 배열 표제의 키는 최상위 섹션으로 수집된다.
                if let TomlVal::Str(raw) = &val {
                    check_target_path_inside_member(&rel, "배열 타깃", raw, dir, &mut errs);
                }
            }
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
                if spec.workspace {
                    used_ws_deps.insert(dep.clone());
                } else {
                    // 핀 대조는 별칭이 아니라 실제 패키지 이름(effective name) 기준이다.
                    // `sj = { package = "serde_json", .. }` 같은 rename 으로 핀을 우회할 수 없다.
                    let direct_effective = spec.package.as_deref().unwrap_or(&dep);
                    let pin_exists = ws_deps.iter().any(|(pin_name, pin_spec)| {
                        pin_name == &dep
                            || pin_spec.package.as_deref().unwrap_or(pin_name) == direct_effective
                    });
                    if pin_exists {
                        errs.push(format!(
                            "{rel}: 의존성 {dep} (실제 패키지 {direct_effective}) 은 [workspace.dependencies] 핀이 있는데 workspace = true 상속 없이 직접 선언됨 (핀 이탈 금지, #1001)"
                        ));
                    }
                }
                if spec.workspace {
                    if spec.default_features_explicit == Some(false) {
                        errs.push(format!(
                            "{rel}: 의존성 {dep} 의 `workspace = true` 선언에 `default-features = false` 를 함께 지정할 수 없음 (#1001)"
                        ));
                    }
                    if spec.version.is_some()
                        || spec.git.is_some()
                        || spec.path.is_some()
                        || spec.tag.is_some()
                        || spec.rev.is_some()
                        || spec.branch.is_some()
                        || spec.registry.is_some()
                        || spec.registry_index.is_some()
                    {
                        errs.push(format!(
                            "{rel}: 의존성 {dep} 의 `workspace = true` 선언에 소스/버전 오버라이드 키를 함께 지정할 수 없음 (#1001)"
                        ));
                    }
                } else {
                    validate_dep_source(&sec_where, &dep, &spec, dir, &member_dirs_norm, &mut errs);
                }
                let effective = if spec.workspace {
                    match ws_deps.get(&dep) {
                        Some(base) => {
                            let mut merged = base.clone();
                            if spec.default_features_explicit == Some(true) {
                                merged.default_features = true;
                            }
                            merged.features.extend(spec.features.iter().cloned());
                            if spec.package.is_some() {
                                if merged.package.is_some() && merged.package != spec.package {
                                    errs.push(format!(
                                        "{rel}: {dep} 의 `package` 가 [workspace.dependencies] 와 다름"
                                    ));
                                }
                                merged.package = spec.package.clone();
                            }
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
                let effective_name = effective.package.clone().unwrap_or_else(|| dep.clone());
                if let Some(req) = &effective.version {
                    if effective.git.is_none() && effective.path.is_none() {
                        let lock_matches: Vec<&LockPkg> = lock_pkgs
                            .iter()
                            .filter(|pkg| {
                                pkg.name == effective_name
                                    && pkg
                                        .source
                                        .as_deref()
                                        .is_some_and(|src| src.starts_with("registry+"))
                            })
                            .collect();
                        if lock_matches.is_empty() {
                            errs.push(format!(
                                "{rel}: 레지스트리 의존성 {effective_name} 이 Cargo.lock 에 없음 (lock 없는 의존성 추가 금지, #1001)"
                            ));
                        } else if !lock_matches.iter().any(|pkg| {
                            pkg.version
                                .as_deref()
                                .is_some_and(|v| lock_version_satisfies_req(req, v))
                        }) {
                            // 이름만 같고 lock 버전이 요구 범위를 벗어난 경우(rename 우회 포함)도 거부한다.
                            let lock_versions: Vec<&str> = lock_matches
                                .iter()
                                .filter_map(|pkg| pkg.version.as_deref())
                                .collect();
                            errs.push(format!(
                                "{rel}: 레지스트리 의존성 {effective_name} 의 Cargo.lock 버전({})이 요구 범위 {req:?} 를 만족하지 않음 (lock 버전 불일치, #1001)",
                                lock_versions.join(", ")
                            ));
                        }
                    }
                }
                if let Some(git) = &effective.git {
                    if let Some(branch) = &effective.branch {
                        errs.push(format!(
                            "{rel}: git 의존성 {effective_name} 이 가변 branch = \"{branch}\" 로 고정됨 (tag 또는 rev 를 쓴다)"
                        ));
                    }
                    if effective.tag.is_none() && effective.rev.is_none() {
                        errs.push(format!(
                            "{rel}: git 의존성 {effective_name} 에 tag 또는 rev 가 없음"
                        ));
                    }
                    if effective.tag.is_some() && effective.rev.is_some() {
                        errs.push(format!(
                            "{rel}: git 의존성 {effective_name} 에 tag 와 rev 가 함께 있음 (하나만 고정한다)"
                        ));
                    }
                    if let Some(rev) = &effective.rev {
                        if !is_lower_hex_n(rev, 40) {
                            errs.push(format!(
                                "{rel}: git 의존성 {effective_name} 의 `rev = \"{rev}\"` 은 40자 소문자 커밋 SHA 여야 함 (#1001)"
                            ));
                        }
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
                    .entry(effective_name)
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
            // 매칭 항목이 하나도 없으면 정책 우회이므로 fail-closed 로 거부한다 (#1155 BLK-1).
            let Some(obj) = repos.get("repos").and_then(Value::as_object) else {
                errs.push(format!(
                    "repos.lock.json: `repos` 객체가 없어 git 의존성 {url} 의 항목을 대조할 수 없음 (#1001)"
                ));
                continue;
            };
            let mut matched_any = false;
            for (name, info) in obj {
                let repo_url = info.get("url").and_then(Value::as_str).unwrap_or("");
                if normalize_url(repo_url) != *url {
                    continue;
                }
                matched_any = true;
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
            if !matched_any {
                errs.push(format!(
                    "repos.lock.json 에 git 의존성 {url} 항목이 없음 (Cargo.toml·Cargo.lock 과 같은 태그·커밋으로 고정한다, #1001)"
                ));
            }
        }
    }

    // 8. [workspace.dependencies] 의 버전 와일드카드·소스(path/registry)·git 선언 규칙을 본다.
    {
        // 같은 실제 패키지를 가리키는 핀이 둘 이상이면 어느 핀이 정본인지 모호하므로 거부한다.
        let mut ws_effective: BTreeMap<String, String> = BTreeMap::new();
        for (dep, spec) in &ws_deps {
            let effective = spec.package.clone().unwrap_or_else(|| dep.clone());
            if let Some(prev) = ws_effective.insert(effective.clone(), dep.clone()) {
                errs.push(format!(
                    "[workspace.dependencies] {prev} 와 {dep} 가 같은 실제 패키지 {effective} 를 가리킴 (핀 중복 금지, #1001)"
                ));
            }
        }
    }
    for (dep, spec) in &ws_deps {
        if spec.git.is_some() && !used_ws_deps.contains(dep) {
            errs.push(format!(
                "[workspace.dependencies] {dep} 은 git 의존성인데 어느 멤버도 사용하지 않음 (미사용 출처 선언 금지, #1001)"
            ));
        }
        if spec.tag.as_deref().is_some_and(|t| t.trim().is_empty())
            || spec.rev.as_deref().is_some_and(|r| r.trim().is_empty())
        {
            errs.push(format!(
                "[workspace.dependencies] {dep} 의 tag/rev 가 비어 있음 (#1001)"
            ));
        }
        check_dep_version_pin("[workspace.dependencies]", dep, spec, &mut errs);
        validate_dep_source(
            "[workspace.dependencies]",
            dep,
            spec,
            root,
            &member_dirs_norm,
            &mut errs,
        );
        if let Some(git) = &spec.git {
            if spec.tag.is_none() && spec.rev.is_none() {
                errs.push(format!(
                    "[workspace.dependencies] {dep} ({git}) 에 tag 또는 rev 가 없음"
                ));
            }
            if spec.tag.is_some() && spec.rev.is_some() {
                errs.push(format!(
                    "[workspace.dependencies] {dep} 에 tag 와 rev 가 함께 있음 (하나만 고정한다)"
                ));
            }
            if let Some(rev) = &spec.rev {
                if !is_lower_hex_n(rev, 40) {
                    errs.push(format!(
                        "[workspace.dependencies] {dep} 의 `rev = \"{rev}\"` 은 40자 소문자 커밋 SHA 여야 함 (#1001)"
                    ));
                }
            }
            if spec.branch.is_some() {
                errs.push(format!(
                    "[workspace.dependencies] {dep} 이 branch 로 고정됨 (tag 또는 rev 를 쓴다)"
                ));
            }
        }
    }

    // 9. deny.toml 거부 수준·만료일·출처 정합 검사 (#1108).
    if !lock_exists || lock_parse_ok {
        check_deny_toml(root, lock_exists, lock_parse_ok, &lock_pkgs, today, &mut errs);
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
        Err(_) => crate::datetime::today_utc(),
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
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n\
             [[package]]\nname = \"regex\"\nversion = \"1.11.0\"\n\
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
               {{ id = \"RUSTSEC-2099-0001\", expiry = \"2027-03-21\", allow = [\"klaw-xml\"], reason = \"fixture test advisory\" }},\n\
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

    const CHECKOUT_SHA: &str = "3d3c42e5aac5ba805825da76410c181273ba90b1";
    const DIGEST_64: &str = "a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd";

    fn valid_ci_yml() -> String {
        format!(
            "name: CI\non:\n  push:\n    branches: [develop]\npermissions:\n  contents: read\njobs:\n  check:\n    runs-on: ubuntu-24.04\n    steps:\n      - uses: actions/checkout@{CHECKOUT_SHA}\n      - run: echo ok\n"
        )
    }

    fn valid_dependabot_yml() -> &'static str {
        "version: 2\nupdates:\n  - package-ecosystem: \"cargo\"\n    directory: \"/\"\n    target-branch: \"develop\"\n    schedule:\n      interval: \"weekly\"\n    open-pull-requests-limit: 5\n    commit-message:\n      prefix: \"chore(deps)\"\n    groups:\n      rustcrypto-digest:\n        patterns:\n          - \"sha2\"\n          - \"md-5\"\n  - package-ecosystem: \"github-actions\"\n    directory: \"/\"\n    target-branch: \"develop\"\n    schedule:\n      interval: \"weekly\"\n    open-pull-requests-limit: 5\n    commit-message:\n      prefix: \"ci(deps)\"\n    groups:\n      codeql-action:\n        patterns:\n          - \"github/codeql-action/*\"\n  - package-ecosystem: \"docker\"\n    directory: \"/\"\n    target-branch: \"develop\"\n    schedule:\n      interval: \"weekly\"\n    open-pull-requests-limit: 3\n    commit-message:\n      prefix: \"chore(deps)\"\n"
    }

    const LAKE_LEAN_OPTIONS_BLOCK: &str = "[leanOptions]\nautoImplicit = true\nlinter.all = false\nlinter.constructorNameAsVariable = true\nlinter.deprecated = true\nlinter.missingDocs = false\nlinter.suspiciousUnexpanderPatterns = true\nlinter.unusedVariables = true\nrelaxedAutoImplicit = true\nwarningAsError = false\n\n";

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
        write(&root, ".github/workflows/ci.yml", &valid_ci_yml());
        write(
            &root,
            "THIRD_PARTY_NOTICES.md",
            "# 고지\n`klaw-tools license-notices` 로 생성한다.\n",
        );
        write(
            &root,
            "Dockerfile",
            &format!(
                "FROM ubuntu:26.04@sha256:{DIGEST_64}\n\
                 RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"
            ),
        );
        write(&root, ".github/dependabot.yml", valid_dependabot_yml());
        let deps =
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n";
        write(&root, "crates/a/Cargo.toml", &member_manifest("a", deps));
        write(&root, "crates/b/Cargo.toml", &member_manifest("b", deps));
        write(&root, "lean/lean-toolchain", "leanprover/lean4:v4.35.0\n");
        write(
            &root,
            "lean/lakefile.toml",
            &format!(
                "name = \"klawc\"\ndefaultTargets = [\"KLawC\"]\n\n{LAKE_LEAN_OPTIONS_BLOCK}[[lean_lib]]\nname = \"KLawC\"\n"
            ),
        );
        write(
            &root,
            "lean/lake-manifest.json",
            "{\"version\": \"1.3.0\",\n \"packagesDir\": \".lake/packages\",\n \"packages\": [],\n \"name\": \"klawc\",\n \"lakeDir\": \".lake\",\n \"fixedToolchain\": true}\n",
        );
        write(&root, "pilot/lean-toolchain", "leanprover/lean4:v4.35.0\n");
        write(
            &root,
            "pilot/lakefile.toml",
            &format!(
                "name = \"klaw\"\ndefaultTargets = [\"KLaw\"]\n\n{LAKE_LEAN_OPTIONS_BLOCK}[[lean_lib]]\nname = \"KLaw\"\n"
            ),
        );
        write(
            &root,
            "pilot/lake-manifest.json",
            "{\"version\": \"1.3.0\",\n \"packagesDir\": \".lake/packages\",\n \"packages\": [],\n \"name\": \"klaw\",\n \"lakeDir\": \".lake\",\n \"fixedToolchain\": true}\n",
        );
        write_valid_emit_stub(&root);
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
    fn inv10_issue1269_strip_comment_cfg_test_and_toml_comment_controls() {
        // #1271 validNB1+2 fix: lexer-based Rust outer/inner attribute scanner.
        // Handles line & nested block comments, raw/cooked strings & char literals,
        // multi-line and same-line multi-attribute blocks, paren-less (`#[inline]`) and
        // name-value (`#[doc = "..."]`) attributes, `pub(...)`/fn qualifiers, inner
        // `#![allow(...)]` attributes, and `dead_code` | `unused` | `warnings` lint groups.
        enum AttrTok {
            OuterAttr(String),
            InnerAttr(String),
            Ident(String),
            StrLit,
            Other,
        }
        fn raw_str_hashes(chars: &[char], idx: usize) -> Option<(usize, usize)> {
            let start = if chars.get(idx) == Some(&'b') && chars.get(idx + 1) == Some(&'r') {
                idx + 2
            } else if chars.get(idx) == Some(&'r') {
                idx + 1
            } else {
                return None;
            };
            let mut hashes = 0usize;
            while chars.get(start + hashes) == Some(&'#') {
                hashes += 1;
            }
            if chars.get(start + hashes) == Some(&'"') {
                Some((start + hashes + 1, hashes))
            } else {
                None
            }
        }
        fn skip_raw_str(
            chars: &[char],
            mut i: usize,
            hashes: usize,
            mut out: Option<&mut String>,
        ) -> Option<usize> {
            while i < chars.len() {
                let c = chars[i];
                if let Some(buf) = out.as_deref_mut() {
                    buf.push(c);
                }
                i += 1;
                if c == '"' {
                    let mut ok = true;
                    for h in 0..hashes {
                        if chars.get(i + h) != Some(&'#') {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        if let Some(buf) = out.as_deref_mut() {
                            for _ in 0..hashes {
                                buf.push('#');
                            }
                        }
                        return Some(i + hashes);
                    }
                }
            }
            None
        }
        fn skip_cooked_str(
            chars: &[char],
            mut i: usize,
            mut out: Option<&mut String>,
        ) -> Option<usize> {
            let mut escaped = false;
            while i < chars.len() {
                let c = chars[i];
                if let Some(buf) = out.as_deref_mut() {
                    buf.push(c);
                }
                i += 1;
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    return Some(i);
                }
            }
            None
        }
        fn try_skip_char_lit(
            chars: &[char],
            i: usize,
            mut out: Option<&mut String>,
        ) -> Option<usize> {
            if chars.get(i) != Some(&'\'') {
                return None;
            }
            if chars.get(i + 1) == Some(&'\\') {
                let mut k = i + 2;
                while k < chars.len() && chars[k] != '\n' {
                    if chars[k] == '\'' {
                        if let Some(buf) = out.as_deref_mut() {
                            for &ch in &chars[i..=k] {
                                buf.push(ch);
                            }
                        }
                        return Some(k + 1);
                    }
                    k += 1;
                }
                return None;
            }
            if let Some(&body) = chars.get(i + 1) {
                if body != '\'' && body != '\n' && chars.get(i + 2) == Some(&'\'') {
                    if let Some(buf) = out.as_deref_mut() {
                        buf.push('\'');
                        buf.push(body);
                        buf.push('\'');
                    }
                    return Some(i + 3);
                }
            }
            None
        }
        fn skip_ws_and_comments(chars: &[char], mut i: usize) -> Option<usize> {
            while i < chars.len() {
                if chars[i].is_whitespace() {
                    i += 1;
                } else if chars[i] == '/' && chars.get(i + 1) == Some(&'/') {
                    i += 2;
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                } else if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    i += 2;
                    let mut depth = 1usize;
                    while i < chars.len() && depth > 0 {
                        if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                            depth += 1;
                            i += 2;
                        } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                            depth -= 1;
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                    if depth != 0 {
                        return None;
                    }
                } else {
                    break;
                }
            }
            Some(i)
        }
        fn consume_balanced_group(
            chars: &[char],
            open_idx: usize,
            open_ch: char,
            close_ch: char,
        ) -> Option<(String, usize)> {
            let mut i = open_idx + 1;
            let mut depth = 1usize;
            let mut out = String::new();
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'/') {
                    out.push(' ');
                    i += 2;
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    out.push(' ');
                    i = skip_ws_and_comments(chars, i)?;
                    continue;
                }
                if let Some((after_open, hashes)) = raw_str_hashes(chars, i) {
                    for &ch in &chars[i..after_open] {
                        out.push(ch);
                    }
                    i = skip_raw_str(chars, after_open, hashes, Some(&mut out))?;
                    continue;
                }
                if chars[i] == 'b' && chars.get(i + 1) == Some(&'"') {
                    out.push('b');
                    out.push('"');
                    i = skip_cooked_str(chars, i + 2, Some(&mut out))?;
                    continue;
                }
                if chars[i] == '"' {
                    out.push('"');
                    i = skip_cooked_str(chars, i + 1, Some(&mut out))?;
                    continue;
                }
                if let Some(after_char) = try_skip_char_lit(chars, i, Some(&mut out)) {
                    i = after_char;
                    continue;
                }
                let c = chars[i];
                i += 1;
                if c == open_ch {
                    depth += 1;
                    out.push(c);
                } else if c == close_ch {
                    depth -= 1;
                    if depth == 0 {
                        return Some((out, i));
                    }
                    out.push(c);
                } else {
                    out.push(c);
                }
            }
            None
        }
        fn tokenize_rust_items(src: &str) -> Option<Vec<AttrTok>> {
            let chars: Vec<char> = src.chars().collect();
            let mut toks = Vec::new();
            let mut i = 0usize;
            while i < chars.len() {
                i = skip_ws_and_comments(&chars, i)?;
                if i >= chars.len() {
                    break;
                }
                if let Some((after_open, hashes)) = raw_str_hashes(&chars, i) {
                    i = skip_raw_str(&chars, after_open, hashes, None)?;
                    toks.push(AttrTok::StrLit);
                    continue;
                }
                if chars[i] == 'b' && chars.get(i + 1) == Some(&'"') {
                    i = skip_cooked_str(&chars, i + 2, None)?;
                    toks.push(AttrTok::StrLit);
                    continue;
                }
                if chars[i] == '"' {
                    i = skip_cooked_str(&chars, i + 1, None)?;
                    toks.push(AttrTok::StrLit);
                    continue;
                }
                if let Some(after_char) = try_skip_char_lit(&chars, i, None) {
                    i = after_char;
                    toks.push(AttrTok::Other);
                    continue;
                }
                if chars[i] == '#' {
                    let after_hash = skip_ws_and_comments(&chars, i + 1)?;
                    if chars.get(after_hash) == Some(&'[') {
                        let (inner, next_i) =
                            consume_balanced_group(&chars, after_hash, '[', ']')?;
                        toks.push(AttrTok::OuterAttr(inner));
                        i = next_i;
                        continue;
                    }
                    if chars.get(after_hash) == Some(&'!') {
                        let after_bang = skip_ws_and_comments(&chars, after_hash + 1)?;
                        if chars.get(after_bang) == Some(&'[') {
                            let (inner, next_i) =
                                consume_balanced_group(&chars, after_bang, '[', ']')?;
                            toks.push(AttrTok::InnerAttr(inner));
                            i = next_i;
                            continue;
                        }
                    }
                    toks.push(AttrTok::Other);
                    i += 1;
                    continue;
                }
                if chars[i] == 'r'
                    && chars.get(i + 1) == Some(&'#')
                    && chars
                        .get(i + 2)
                        .map(|c| c.is_ascii_alphabetic() || *c == '_')
                        .unwrap_or(false)
                {
                    let start = i + 2;
                    let mut end = start;
                    while end < chars.len()
                        && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                    {
                        end += 1;
                    }
                    let id: String = chars[start..end].iter().collect();
                    toks.push(AttrTok::Ident(id));
                    i = end;
                    continue;
                }
                if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
                    let start = i;
                    let mut end = i;
                    while end < chars.len()
                        && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                    {
                        end += 1;
                    }
                    let id: String = chars[start..end].iter().collect();
                    i = end;
                    if id == "pub" {
                        let look = skip_ws_and_comments(&chars, i)?;
                        if chars.get(look) == Some(&'(') {
                            let (_, after_vis) =
                                consume_balanced_group(&chars, look, '(', ')')?;
                            i = after_vis;
                        }
                    }
                    toks.push(AttrTok::Ident(id));
                    continue;
                }
                toks.push(AttrTok::Other);
                i += 1;
            }
            Some(toks)
        }
        fn split_top_level(s: &str) -> Option<Vec<String>> {
            let chars: Vec<char> = s.chars().collect();
            let mut parts = Vec::new();
            let mut depth = 0i32;
            let mut cur = String::new();
            let mut i = 0usize;
            while i < chars.len() {
                if let Some((after_open, hashes)) = raw_str_hashes(&chars, i) {
                    for &ch in &chars[i..after_open] {
                        cur.push(ch);
                    }
                    i = skip_raw_str(&chars, after_open, hashes, Some(&mut cur))?;
                    continue;
                }
                if chars[i] == 'b' && chars.get(i + 1) == Some(&'"') {
                    cur.push('b');
                    cur.push('"');
                    i = skip_cooked_str(&chars, i + 2, Some(&mut cur))?;
                    continue;
                }
                if chars[i] == '"' {
                    cur.push('"');
                    i = skip_cooked_str(&chars, i + 1, Some(&mut cur))?;
                    continue;
                }
                if let Some(after_char) = try_skip_char_lit(&chars, i, Some(&mut cur)) {
                    i = after_char;
                    continue;
                }
                let c = chars[i];
                i += 1;
                match c {
                    '(' | '[' | '{' => {
                        depth += 1;
                        cur.push(c);
                    }
                    ')' | ']' | '}' => {
                        depth -= 1;
                        if depth < 0 {
                            return None;
                        }
                        cur.push(c);
                    }
                    ',' if depth == 0 => {
                        let item = cur.trim().to_string();
                        if item.is_empty() {
                            return None;
                        }
                        parts.push(item);
                        cur.clear();
                    }
                    _ => cur.push(c),
                }
            }
            if depth != 0 {
                return None;
            }
            let tail = cur.trim().to_string();
            if !tail.is_empty() {
                parts.push(tail);
            }
            Some(parts)
        }
        enum MetaItem {
            Word(String),
            NameValue,
            List(String, String),
        }
        fn normalize_attr_path(raw_path: &str) -> Option<String> {
            let compact: String = raw_path.chars().filter(|c| !c.is_whitespace()).collect();
            let stripped = compact.strip_prefix("::").unwrap_or(&compact);
            let stripped = stripped.strip_prefix("r#").unwrap_or(stripped);
            if stripped.is_empty()
                || !stripped
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
            {
                return None;
            }
            Some(stripped.to_string())
        }
        fn parse_meta_item(raw: &str) -> Option<MetaItem> {
            let trimmed = raw.trim();
            // #1271 validNB-1: Rust accepts a trailing comma in meta-item lists
            // (`#[cfg(test,)]`, `#[cfg(any(test,),)]`). Strip exactly one trailing
            // comma (never more, so `test,,` stays rejected).
            let t = match trimmed.strip_suffix(',') {
                Some(s) => s.trim_end(),
                None => trimmed,
            };
            if t.is_empty() {
                return None;
            }
            let chars: Vec<char> = t.chars().collect();
            let mut i = 0usize;
            while i < chars.len() {
                if let Some((after_open, hashes)) = raw_str_hashes(&chars, i) {
                    i = skip_raw_str(&chars, after_open, hashes, None)?;
                    continue;
                }
                if chars[i] == 'b' && chars.get(i + 1) == Some(&'"') {
                    i = skip_cooked_str(&chars, i + 2, None)?;
                    continue;
                }
                if chars[i] == '"' {
                    i = skip_cooked_str(&chars, i + 1, None)?;
                    continue;
                }
                if let Some(after_char) = try_skip_char_lit(&chars, i, None) {
                    i = after_char;
                    continue;
                }
                if chars[i] == '(' {
                    let path_raw: String = chars[..i].iter().collect();
                    let path = normalize_attr_path(&path_raw)?;
                    let (inner, after_close) = consume_balanced_group(&chars, i, '(', ')')?;
                    if !chars[after_close..].iter().all(|c| c.is_whitespace()) {
                        return None;
                    }
                    return Some(MetaItem::List(path, inner));
                }
                if chars[i] == '=' {
                    let path_raw: String = chars[..i].iter().collect();
                    let path = normalize_attr_path(&path_raw)?;
                    let rhs: String = chars[i + 1..].iter().collect();
                    if rhs.trim().is_empty() {
                        return None;
                    }
                    let _ = path;
                    return Some(MetaItem::NameValue);
                }
                i += 1;
            }
            normalize_attr_path(t).map(MetaItem::Word)
        }
        // True when the cfg expression is false in non-test builds (test-only gate).
        fn cfg_requires_test(raw_pred: &str) -> bool {
            let Some(meta) = parse_meta_item(raw_pred) else {
                return false;
            };
            match meta {
                MetaItem::Word(path) => path == "test",
                MetaItem::NameValue => false,
                MetaItem::List(path, inner) => {
                    let Some(items) = split_top_level(&inner) else {
                        return false;
                    };
                    match path.as_str() {
                        "all" => items.iter().any(|p| cfg_requires_test(p)),
                        "any" => !items.is_empty() && items.iter().all(|p| cfg_requires_test(p)),
                        _ => false,
                    }
                }
            }
        }
        fn meta_is_dead_code_suppression(meta: &MetaItem) -> bool {
            match meta {
                MetaItem::Word(_) | MetaItem::NameValue => false,
                MetaItem::List(path, inner) => match path.as_str() {
                    "allow" | "expect" => {
                        let Some(items) = split_top_level(inner) else {
                            return true;
                        };
                        items.iter().any(|item| match parse_meta_item(item) {
                            Some(MetaItem::Word(lint)) => {
                                matches!(lint.as_str(), "dead_code" | "unused" | "warnings")
                            }
                            Some(MetaItem::NameValue) => false,
                            Some(MetaItem::List(_, _)) | None => true,
                        })
                    }
                    "cfg_attr" => {
                        let Some(items) = split_top_level(inner) else {
                            return true;
                        };
                        if items.len() < 2 {
                            return true;
                        }
                        items.iter().skip(1).any(|nested| match parse_meta_item(nested) {
                            Some(m) => meta_is_dead_code_suppression(&m),
                            None => true,
                        })
                    }
                    _ => false,
                },
            }
        }
        fn is_cfg_test_only_without_dead_code_allow(src: &str, fn_name: &str) -> bool {
            let Some(toks) = tokenize_rust_items(src) else {
                return false;
            };
            for tok in &toks {
                if let AttrTok::InnerAttr(body) = tok {
                    let Some(meta) = parse_meta_item(body) else {
                        return false;
                    };
                    if meta_is_dead_code_suppression(&meta) {
                        return false;
                    }
                }
            }
            let mut matched = false;
            let mut pending_attrs: Vec<&str> = Vec::new();
            let mut in_qualifiers = false;
            let mut k = 0usize;
            while k < toks.len() {
                match &toks[k] {
                    AttrTok::OuterAttr(body) => {
                        if in_qualifiers {
                            pending_attrs.clear();
                            in_qualifiers = false;
                        }
                        pending_attrs.push(body.as_str());
                        k += 1;
                    }
                    AttrTok::InnerAttr(_) => {
                        k += 1;
                    }
                    AttrTok::Ident(id)
                        if matches!(
                            id.as_str(),
                            "pub" | "const" | "async" | "unsafe" | "extern"
                        ) =>
                    {
                        in_qualifiers = true;
                        if id == "extern" && matches!(toks.get(k + 1), Some(AttrTok::StrLit)) {
                            k += 2;
                        } else {
                            k += 1;
                        }
                    }
                    AttrTok::Ident(id) if id == "fn" => {
                        if let Some(AttrTok::Ident(name)) = toks.get(k + 1) {
                            if name == fn_name {
                                matched = true;
                                let mut has_cfg_test = false;
                                let mut has_suppression = false;
                                for attr_body in &pending_attrs {
                                    let Some(meta) = parse_meta_item(attr_body) else {
                                        return false;
                                    };
                                    if let MetaItem::List(path, inner) = &meta {
                                        if path == "cfg" && cfg_requires_test(inner) {
                                            has_cfg_test = true;
                                        }
                                    }
                                    if meta_is_dead_code_suppression(&meta) {
                                        has_suppression = true;
                                    }
                                }
                                if !has_cfg_test || has_suppression {
                                    return false;
                                }
                            }
                        }
                        pending_attrs.clear();
                        in_qualifiers = false;
                        k += 2;
                    }
                    _ => {
                        pending_attrs.clear();
                        in_qualifiers = false;
                        k += 1;
                    }
                }
            }
            matched
        }

        let live_src = include_str!("supply_chain.rs");
        // 1. 정적 계약 양성/음성 대조(#1269): strip_comment(및 parse_lock)는 #[cfg(test)] 한정이어야 하며
        //    #[allow(dead_code)] 억제로 비테스트 dead_code 를 숨기거나 무속성으로 노출할 수 없다.
        assert!(
            is_cfg_test_only_without_dead_code_allow(live_src, "strip_comment"),
            "strip_comment must be gated with #[cfg(test)] without allow(dead_code)"
        );
        assert!(
            is_cfg_test_only_without_dead_code_allow(live_src, "parse_lock"),
            "parse_lock must remain #[cfg(test)]-gated"
        );
        assert!(
            !is_cfg_test_only_without_dead_code_allow(live_src, "balanced"),
            "production helper `balanced` must serve as negative control (not #[cfg(test)])"
        );
        assert!(
            !is_cfg_test_only_without_dead_code_allow(
                "fn strip_comment(line: &str) -> &str { line }\n",
                "strip_comment"
            ),
            "ungated strip_comment snippet must fail #[cfg(test)] contract"
        );
        assert!(
            !is_cfg_test_only_without_dead_code_allow(
                "#[cfg(test)]\n#[allow(dead_code)]\nfn strip_comment(line: &str) -> &str { line }\n",
                "strip_comment"
            ),
            "allow(dead_code) suppression must fail #[cfg(test)] contract"
        );

        // #1271 validNB negative controls: suppression spellings (whitespace
        // `allow (dead_code)`, `allow(unused)`, `expect(dead_code)`, cfg_attr,
        // `not(test)` gate, `any(test, feature)`) must all fail the contract.
        for suppressed in [
            "#[cfg(test)]\n#[allow (dead_code)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n#[allow(unused)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n#[expect(dead_code)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n#[cfg_attr(not(test), allow(dead_code))]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n#[ allow ( dead_code ) ]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(not(test))]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(any(test, feature = \"x\"))]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(any())]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n#[allow(warnings)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n#[expect(warnings)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[allow(\n    dead_code\n)]\n#[cfg(test)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[allow(dead_code)]\n#[inline]\n#[cfg(test)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[allow(dead_code)]\n#[doc = \"helper\"]\n#[cfg(test)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(all(test, unix))] #[allow(dead_code)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(all(test, unix))] #[cfg_attr(not(test), allow(dead_code))]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[allow(dead_code)] /* trailing block comment */\n#[cfg(test)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[allow(/* nested /* block */ */ dead_code)]\n#[cfg(test)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#![allow(dead_code)]\n#[cfg(test)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n#[allow(r#dead_code, reason = \"suppressed\")]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n#[allow(dead_code)]\npub(crate) fn strip_comment(line: &str) -> &str { line }\n",
            // #1271 validNB-1: a single trailing comma is normalized only where Rust allows it;
            // it must never turn a non-test-only gate or suppression into a pass, and a double
            // comma (`test,,`, invalid Rust) stays rejected.
            "#[cfg(not(test),)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(any(test, feature = \"x\"),)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test,,)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test,)]\n#[allow(dead_code)]\nfn strip_comment(line: &str) -> &str { line }\n",
        ] {
            assert!(
                !is_cfg_test_only_without_dead_code_allow(suppressed, "strip_comment"),
                "suppressed/ungated spelling must fail contract: {suppressed:?}"
            );
        }
        // #1271 validNB positive controls: whitespace-normalized `cfg(test)`,
        // `cfg(all(test, ..))`, trailing line/block comments, multi-line `#[cfg(\n test\n)]`,
        // paren-less (`#[inline]`, `#[must_use]`) and name-value (`#[doc = "..."]`) attributes,
        // and `pub(crate)` / `const` qualifiers must pass the contract.
        for gated in [
            "#[ cfg ( test ) ]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(all(test, feature = \"x,y)z\"))]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(any(test,))]\nfn strip_comment(line: &str) -> &str { line }\n",
            // #1271 validNB-1: valid Rust trailing-comma spellings (`rustc --cfg test` accepts).
            "#[cfg(test,)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(any(test,),)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(all(test, unix),)]\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)] // trailing comment\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(test)]\n// doc comment between\nfn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(\n    test\n)]\n/* nested /* block */ comment */\n#[inline]\n#[doc = \"helper\"]\npub(crate) const fn strip_comment(line: &str) -> &str { line }\n",
            "#[cfg(r#test)]\n#[r#inline]\nfn strip_comment(line: &str) -> &str { line }\n",
        ] {
            assert!(
                is_cfg_test_only_without_dead_code_allow(gated, "strip_comment"),
                "gated spelling must pass contract: {gated:?}"
            );
        }

        // 2. strip_comment 및 본경로 split_toml_statements / parse_lock_checked 양·음성 대조(INV-10):
        //    기본 문자열의 \" 이스케이프 뒤 # 는 보존하고, 리터럴 문자열의 \ 뒤 닫는 ' 이후 # 는 주석으로 제거한다.
        assert_eq!(
            strip_comment("name = \"a\\\"#b\" # trailing"),
            "name = \"a\\\"#b\" "
        );
        assert_eq!(strip_comment("name = 'a\\'#주석'"), "name = 'a\\'");
        assert_eq!(
            split_toml_statements("name = \"a\\\"#b\" # trailing\n").unwrap(),
            vec!["name = \"a\\\"#b\"".to_string()]
        );
        assert_eq!(
            split_toml_statements("name = 'a\\'#주석\n").unwrap(),
            vec!["name = 'a\\'".to_string()]
        );
        assert!(
            split_toml_statements("name = \"unclosed # not comment\n").is_err(),
            "unclosed basic string containing # must fail closed"
        );

        let tree = valid_tree("strip_comment_cfg_1269");
        let clean_deny = deny_toml().replace(
            "ignore = [\n{ id = \"RUSTSEC-2099-0001\", expiry = \"2027-03-21\", allow = [\"klaw-xml\"], reason = \"fixture test advisory\" },\n]",
            "ignore = []",
        );
        assert_ne!(clean_deny, deny_toml());
        write(&tree.root, "deny.toml", &clean_deny);

        // 양성: 주석 처리된 취약 quick-xml 블록과 빌드 메타 안의 문자가 섞이지 않은 정상 lock + 주석은 통과.
        let commented_out_vuln = format!(
            "{}\n# [[package]]\n# name = \"quick-xml\"\n# version = \"0.37.5\"\n[[package]] # pkg comment\nname = 'quick-xml' # literal name\nversion = \"0.42.0\" # safe\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
            lockfile()
        );
        write(&tree.root, "Cargo.lock", &commented_out_vuln);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성: 인라인 주석이 붙은 실제 취약 quick-xml 블록은 주석 제거 뒤에도 정확히 거부된다.
        let inline_comment_vuln = format!(
            "{}\n[[package]] # pkg comment\nname = 'quick-xml' # literal name\nversion = \"0.37.5\" # vulnerable\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
            lockfile()
        );
        write(&tree.root, "Cargo.lock", &inline_comment_vuln);
        assert!(
            has_err(&check_root(&tree.root), &["quick-xml", "0.37.5 < 0.41.0", "#921"]),
            "vulnerable quick-xml with trailing TOML comments must be rejected"
        );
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
    fn issue_921_runs_on_must_be_pinned() {
        let tree = valid_tree("runs_on");
        // Positive: 버전 고정 라벨과 self-hosted 목록은 통과한다.
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        let self_hosted = valid_ci_yml().replace(
            "runs-on: ubuntu-24.04",
            "runs-on: [self-hosted, klaw-corpus]",
        );
        write(&tree.root, ".github/workflows/ci.yml", &self_hosted);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        // Negative: 가변 라벨·표현식·빈 값은 거부한다.
        for bad in [
            "ubuntu-latest",
            "windows-latest",
            "ubuntu-99.99",
            "${{ matrix.os }}",
            "[ubuntu-latest]",
            "ubuntu",
        ] {
            let wf = valid_ci_yml().replace("runs-on: ubuntu-24.04", &format!("runs-on: {bad}"));
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["runs-on"]),
                "runs-on `{bad}` must be rejected: {errs:?}"
            );
        }
    }

    #[test]
    fn issue_921_runs_on_block_scalar_is_rejected() {
        // 블록 스칼라 본문이 ubuntu-latest 여도 검증 없이 통과하면 안 된다.
        let tree = valid_tree("runs_on_block");
        for header in [">-", "|-", ">", "|"] {
            let wf = valid_ci_yml().replace(
                "runs-on: ubuntu-24.04",
                &format!("runs-on: {header}\n      ubuntu-latest"),
            );
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["runs-on"]),
                "block scalar runs-on `{header}` must be rejected: {errs:?}"
            );
        }
        // 음성 대조: 고정 라벨로 되돌리면 통과한다.
        write(&tree.root, ".github/workflows/ci.yml", &valid_ci_yml());
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_chrono_reintroduction_is_reported() {
        let tree = valid_tree("chrono_ban");
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        let mut lock = lockfile();
        lock.push_str(
            "\n[[package]]\nname = \"chrono\"\nversion = \"0.4.46\"\n\
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        );
        write(&tree.root, "Cargo.lock", &lock);
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["chrono", "RUSTSEC-2026-0543"]), "{errs:?}");
    }

    #[test]
    fn issue_921_license_notices_wiring_is_enforced() {
        let tree = valid_tree("license_wiring");
        // Positive 대조: 정책 문서와 생성 단계가 배선돼 있으면 통과한다.
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        // Negative: 정책 문서를 지우면 검사가 꺼지지 않고 오류다 (INV-03).
        fs::remove_file(tree.root.join("THIRD_PARTY_NOTICES.md")).unwrap();
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["THIRD_PARTY_NOTICES.md"]), "{errs:?}");
        // Negative: HTML 주석 속 명령 문구는 배선이 아니다.
        write(
            &tree.root,
            "THIRD_PARTY_NOTICES.md",
            "# 고지\n정책만 있음 <!-- klaw-tools license-notices -->\n",
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["license-notices"]), "{errs:?}");
        // Negative: 정책만 있고 생성 명령·Dockerfile 단계가 없으면 거부한다.
        write(&tree.root, "THIRD_PARTY_NOTICES.md", "# 고지\n정책만 있음\n");
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["license-notices"]), "{errs:?}");
        // Negative: 명령은 적었으나 Dockerfile 생성 단계가 없으면 거부한다.
        write(
            &tree.root,
            "THIRD_PARTY_NOTICES.md",
            "# 고지\n`klaw-tools license-notices` 로 생성한다.\n",
        );
        write(
            &tree.root,
            "Dockerfile",
            &format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\nRUN echo ok\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["Dockerfile", "THIRD_PARTY_RUST_LICENSES.md"]),
            "{errs:?}"
        );
        // Positive: 생성 단계까지 배선하면 통과한다. 주석 줄만으로는 안 된다.
        write(
            &tree.root,
            "Dockerfile",
            &format!(
                "FROM ubuntu:26.04@sha256:{DIGEST_64}\n\
                 # license-notices THIRD_PARTY_RUST_LICENSES.md\nRUN echo ok\n"
            ),
        );
        assert!(has_err(&check_root(&tree.root), &["Dockerfile"]));
        // Negative: echo/인라인 주석 위장은 배선이 아니다.
        for fake in [
            "RUN echo klaw-tools license-notices THIRD_PARTY_RUST_LICENSES.md",
            "RUN true # klaw-tools license-notices THIRD_PARTY_RUST_LICENSES.md",
            "RUN echo \"x && target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\"",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md || true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md; true",
            "RUN echo 'x && target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md'",
            "RUN echo \"x\\\" && target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\"",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md | true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md & true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md &>/dev/null",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md &>>/tmp/lic.log",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\>&true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\<&true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\&& true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\>&2>/dev/null",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\<&0</dev/null",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md '#' || true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\# || true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md--#x || true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\ # || true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\;# || true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\&# || true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \\|# || true",
            "RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md >\\ &2>/dev/null",
        ] {
            write(
                &tree.root,
                "Dockerfile",
                &format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n{fake}\n"),
            );
            assert!(
                has_err(&check_root(&tree.root), &["Dockerfile"]),
                "fake wiring `{fake}` must be rejected"
            );
        }
        write(
            &tree.root,
            "Dockerfile",
            &format!(
                "FROM ubuntu:26.04@sha256:{DIGEST_64}\n\
                 RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"
            ),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        // Positive: 리다이렉션(2>&1)은 실패 은폐가 아니라 통과한다.
        write(
            &tree.root,
            "Dockerfile",
            &format!(
                "FROM ubuntu:26.04@sha256:{DIGEST_64}\n\
                 RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md 2>&1\n"
            ),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        for redir in [
            ">&2",
            "<&0",
            "2>&-",
            "# generate notices; see #921 || true",
            "\\",
        ] {
            write(
                &tree.root,
                "Dockerfile",
                &format!(
                    "FROM ubuntu:26.04@sha256:{DIGEST_64}\n\
                     RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md {redir}\n"
                ),
            );
            assert_eq!(check_root(&tree.root), Vec::<String>::new(), "{redir}");
        }
        // Positive: CRLF 줄연속도 합쳐서 배선으로 인정한다 (패닉 금지).
        write(
            &tree.root,
            "Dockerfile",
            &format!(
                "FROM ubuntu:26.04@sha256:{DIGEST_64}\r\n\
                 RUN target/release/klaw-tools \\\r\n  license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\r\n"
            ),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    fn dockerfile_with_run(run: &str) -> String {
        format!(
            "FROM ubuntu:26.04@sha256:{DIGEST_64}\n{run}\n\
             RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"
        )
    }

    #[test]
    fn issue_921_apt_packages_must_be_version_pinned() {
        let tree = valid_tree("aptpin");
        // 양성: 버전 고정(에포크·아키텍처 접미사·따옴표·옵션 혼합 포함)은 통과한다.
        write(
            &tree.root,
            "Dockerfile",
            &dockerfile_with_run(
                "RUN apt-get update && apt-get install -y --no-install-recommends \
                 ca-certificates=20261130ubuntu0.26.04.1 \"curl=8.18.0-1ubuntu2.9\" \
                 git=1:2.53.0-1ubuntu1.2 jq:amd64=1.8.1-4ubuntu2.2 -q \
                 && rm -rf /var/lib/apt/lists/*",
            ),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        // 음성: 미고정 패키지는 거부하고, 고정하면 같은 검사를 통과한다.
        write(
            &tree.root,
            "Dockerfile",
            &dockerfile_with_run("RUN apt-get update && apt-get install -y curl git=1:2.53.0-1ubuntu1.2"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["apt 패키지 `curl`", "버전 고정"]),
            "미고정 curl 을 잡아야 한다: {errs:?}"
        );
        write(
            &tree.root,
            "Dockerfile",
            &dockerfile_with_run("RUN apt-get update && apt-get install -y curl=8.18.0-1ubuntu2.9 git=1:2.53.0-1ubuntu1.2"),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_921_apt_pin_bypasses_are_reported() {
        let tree = valid_tree("aptbypass");
        let cases: &[&str] = &[
            "RUN apt install -y curl",
            "RUN /usr/bin/apt-get install -y curl",
            "RUN sudo apt-get install -y curl",
            "RUN DEBIAN_FRONTEND=noninteractive apt-get install -y curl",
            "RUN sh -c \"apt-get install -y curl\"",
            "RUN [\"apt-get\", \"install\", \"-y\", \"curl\"]",
            "RUN apt-get install -y $PKGS",
            "RUN apt-get install -y curl=*",
            "RUN apt-get install -y curl=",
            "RUN apt-get install -y ./curl.deb",
            "RUN apt-get upgrade -y",
            "RUN apt-get dist-upgrade -y",
            "RUN apt-get build-dep -y curl",
            "RUN apt-get -o Dir::Etc::sourcelist=/tmp/x.list install -y curl=8.18.0-1ubuntu2.9",
            "RUN echo curl | xargs apt-get install -y",
            "RUN apt-get install -y --frobnicate curl=8.18.0-1ubuntu2.9",
            "RUN apt-get install curl -y",
            "RUN <<EOF\napt-get install -y curl\nEOF",
            "RUN echo `apt-get install -y curl`",
            "RUN X=`apt-get install -y curl`",
            "RUN sh -c \"x=`apt-get install -y curl`\"",
            "RUN <<EOF\nX=`apt-get install -y curl`\nEOF",
            "RUN APT_CONFIG=/tmp/evil.conf apt-get install -y curl=8.18.0-1ubuntu2.9",
            "ENV APT_CONFIG=/tmp/evil.conf",
            "ENV \"APT_CONFIG\"=\"/tmp/evil.conf\"",
            "ENV 'APT_CONFIG' '/tmp/evil.conf'",
            "ARG \"APT_CONFIG\"=/tmp/evil.conf",
            "ENV APT\\_CONFIG=/tmp/evil.conf",
            "ENV \\APT_CONFIG=/tmp/evil.conf",
            "ENV APT_CONFIG\\=/tmp/evil.conf",
            "ENV $V=/tmp/evil.conf",
            "RUN apt-get install -y --allow-unauthenticated curl=8.18.0-1ubuntu2.9",
        ];
        for (n, run) in cases.iter().enumerate() {
            write(&tree.root, "Dockerfile", &dockerfile_with_run(run));
            let errs = check_root(&tree.root);
            assert!(
                errs.iter().any(|e| e.contains("apt") && e.contains("#921")),
                "우회 사례 {n} `{run}` 을 잡아야 한다: {errs:?}"
            );
        }
        // 음성 대조: 고정된 형태로 바꾸면 전부 통과한다.
        write(
            &tree.root,
            "Dockerfile",
            &dockerfile_with_run("RUN apt-get update && apt-get install -y curl=8.18.0-1ubuntu2.9 && apt-get clean"),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        write(
            &tree.root,
            "Dockerfile",
            &dockerfile_with_run("RUN echo `apt-get install -y curl=8.18.0-1ubuntu2.9`"),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        write(
            &tree.root,
            "Dockerfile",
            &dockerfile_with_run(
                "ENV FOO=\"bar\"\nRUN apt-get install -y curl=8.18.0-1ubuntu2.9",
            ),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        // 값 쪽 변수 확장은 키가 아니므로 통과한다.
        write(
            &tree.root,
            "Dockerfile",
            &dockerfile_with_run(
                "ENV PATH=$PATH:/opt/bin\nRUN apt-get install -y curl=8.18.0-1ubuntu2.9",
            ),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue921_env_dollar_value_is_not_a_key() {
        // Round 4 validNB-1 회귀: 값 안의 `$VAR` 는 키가 아니므로 거부하지 않는다.
        let tree = valid_tree("envfp");
        let positives: &[&str] = &[
            "ENV FOO=\"hello $USER\"",
            "ENV CMD=\"sh -c $FOO\"",
            "ENV \"FOO\" \"$BAR\"",
            "ENV FOO $BAR",
            "ENV FOO=\"a $BAR=1 b\"",
            "ENV MSG=\"say APT_CONFIG=1\"",
            "ARG FOO=$BAR",
            "ENV FOO=\"x\" BAR=\"$Y\"",
            // 다중 ARG: 2번째 이후 단어도 독립된 키다 — 값 쪽 변수는 통과한다 (`BLK-1`).
            "ARG FOO BAR=\"$USER\"",
            "ARG FOO=1 BAR",
            "ARG FOO=1 BAR=2",
            "ARG FOO=\"a $USER\" BAR=\"b $Y\"",
            "ARG FOO='hello $USER'",
            // 작은따옴표 값·이중따옴표 이스케이프·이중백슬래시는 값이므로 통과한다 (`NB-1`).
            "ENV FOO='hello $USER'",
            "ENV FOO=\"he said \\\"hi\\\" $USER\"",
            "ENV FOO='a\\\\b $USER'",
            "ENV FOO=\"a\\\\b $USER\"",
        ];
        for (n, line) in positives.iter().enumerate() {
            write(
                &tree.root,
                "Dockerfile",
                &dockerfile_with_run(&format!(
                    "{line}\nRUN apt-get install -y curl=8.18.0-1ubuntu2.9"
                )),
            );
            assert_eq!(
                check_root(&tree.root),
                Vec::<String>::new(),
                "값 쪽 `$VAR` 양성 사례 {n} `{line}` 는 통과해야 한다"
            );
        }
        // 키 위치의 `APT_CONFIG`·변수 확장은 계속 fail-closed 로 거부한다.
        let negatives: &[&str] = &[
            "ENV $V=/tmp/evil.conf",
            "ENV \"$V\"=/tmp/evil.conf",
            "ENV APT_CONFIG$UNDEF=/tmp/evil.conf",
            "ENV \"APT_CONFIG$UNDEF\"=/tmp/evil.conf",
            "ENV FOO=\"x\" $BAR=1",
            "ENV FOO=1 APT_CONFIG=/tmp/evil.conf",
            "ENV APT_CONFIG /tmp/evil.conf",
            "ENV \"APT_CONFIG\" \"/tmp/evil.conf\"",
            "ENV APT\\_CONFIG=/tmp/evil.conf",
            "ENV \\APT_CONFIG=/tmp/evil.conf",
            "ARG APT_CONFIG",
            "ARG $V=/tmp/evil.conf",
            "ENV $V /tmp/evil.conf",
            // 다중 ARG: 2번째 이후 단어의 APT_CONFIG·$ 키를 우회 없이 잡는다 (`BLK-1`).
            "ARG FOO APT_CONFIG=/tmp/evil.conf",
            "ARG FOO APT_CONFIG",
            "ARG FOO=1 APT_CONFIG",
            "ARG FOO $V=/tmp/evil.conf",
            "ARG FOO=1 $V",
            "ARG FOO=\"hello $USER\" APT_CONFIG",
            "ARG FOO BAR APT_CONFIG",
            "ARG \"APT_CONFIG\"=/tmp/evil.conf",
            // 백슬래시 정규화 경계: 작은따옴표 안의 백슬래시와 이중백슬래시 키 (`NB-1`).
            "ENV 'APT\\_CONFIG'=/tmp/evil.conf",
            "ENV APT\\\\_CONFIG=/tmp/evil.conf",
        ];
        for (n, line) in negatives.iter().enumerate() {
            write(
                &tree.root,
                "Dockerfile",
                &dockerfile_with_run(&format!(
                    "{line}\nRUN apt-get install -y curl=8.18.0-1ubuntu2.9"
                )),
            );
            let errs = check_root(&tree.root);
            assert!(
                errs.iter().any(|e| e.contains("apt") && e.contains("#921")),
                "키 위치 우회 사례 {n} `{line}` 을 잡아야 한다: {errs:?}"
            );
        }
    }

    #[test]
    fn inv10_issue921_malformed_env_arg_fail_closed() {
        // 코멘트 8164692362 합당 NB-1: BuildKit 이 구문 오류로 빌드를 거부하는 미닫힘 따옴표와
        // 비레거시 `ENV` 의 `=` 없는 단어를 정적 공급망 게이트에서도 fail-closed 로 거부한다.
        let tree = valid_tree("envmalformed");
        let negatives: &[&str] = &[
            "ENV FOO=\"hello $USER",
            "ENV FOO=\"hello APT_CONFIG=/tmp/evil.conf",
            "ENV FOO='hello $USER",
            "ARG FOO=\"hello $USER",
            "ARG FOO='hello $USER",
            "ARG FOO=\"bar APT_CONFIG=/tmp/evil.conf",
            "ENV FOO=1 $PAIR",
            "ENV FOO=1 APT_CONFIG",
            "ENV FOO=\"hello $USER\" APT_CONFIG",
            "ENV FOO=1 BAR",
            "ENV \"FOO\"=1 BAR",
        ];
        for (n, line) in negatives.iter().enumerate() {
            write(
                &tree.root,
                "Dockerfile",
                &dockerfile_with_run(&format!(
                    "{line}\nRUN apt-get install -y curl=8.18.0-1ubuntu2.9"
                )),
            );
            let errs = check_root(&tree.root);
            assert!(
                errs.iter().any(|e| {
                    e.contains("#921") && (e.contains("닫히지 않음") || e.contains("비레거시"))
                }),
                "손상된 ENV/ARG 사례 {n} `{line}` 을 fail-closed 로 잡아야 한다: {errs:?}"
            );
        }
        // 양성 대조: 따옴표를 닫고 비레거시 `ENV` 를 모두 `KEY=VALUE` 로 쓰면 통과한다.
        let positives: &[&str] = &[
            "ENV FOO=\"hello $USER\"",
            "ENV FOO='hello $USER'",
            "ENV FOO=1 BAR=2",
            "ARG FOO BAR",
            "ARG FOO=\"hello $USER\"",
        ];
        for (n, line) in positives.iter().enumerate() {
            write(
                &tree.root,
                "Dockerfile",
                &dockerfile_with_run(&format!(
                    "{line}\nRUN apt-get install -y curl=8.18.0-1ubuntu2.9"
                )),
            );
            assert_eq!(
                check_root(&tree.root),
                Vec::<String>::new(),
                "정상 ENV/ARG 양성 사례 {n} `{line}` 는 통과해야 한다"
            );
        }
    }

    #[test]
    fn issue_921_repository_tree_passes() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let today = crate::datetime::date_from_ymd(2026, 12, 21).unwrap();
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
        let on_time = crate::datetime::date_from_ymd(2027, 3, 21).unwrap();
        let expired = crate::datetime::date_from_ymd(2027, 3, 22).unwrap();

        // 양성 대조: 만료 당일(2027-03-21)까지는 정상 통과한다.
        assert_eq!(
            check_root_with_today(&tree.root, Some(on_time)),
            Vec::<String>::new()
        );

        // 1. 만료 익일(2027-03-22) 경과 시 즉시 거부
        let errs = check_root_with_today(&tree.root, Some(expired));
        assert!(
            has_err(&errs, &["RUSTSEC-2099-0001", "2027-03-21", "경과"]),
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
        let on_time = crate::datetime::date_from_ymd(2027, 3, 21).unwrap();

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
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", std_deps),
        );
        write(
            &tree.root,
            "crates/b/Cargo.toml",
            &member_manifest("b", std_deps),
        );
        write(&tree.root, "Cargo.lock", &lockfile());
        let errs = check_root_with_today(&tree.root, Some(on_time));
        assert!(
            has_err(
                &errs,
                &["Cargo.lock 레지스트리 출처", "allow-registry 에 없음"]
            ),
            "Cargo.lock 레지스트리 사용 중 allow-registry = [] 를 잡아야 한다: {errs:?}"
        );
    }

    #[test]
    fn inv10_issue1001_patch_and_replace_source_overrides_rejected() {
        let tree = valid_tree("patch_replace_1001");
        let base_root = root_manifest();
        let base_member = member_manifest(
            "a",
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n",
        );

        // 1. Root [patch.*] / [replace] / quoted / unicode-escaped / dotted / inline-table / [[patch]] variants
        for (label, mutated) in [
            (
                "root [patch.crates-io]",
                format!("{base_root}\n[patch.crates-io]\nserde = {{ path = \"crates/a\" }}\n"),
            ),
            (
                "root [\"\\u0070atch\".crates-io]",
                format!(
                    "{base_root}\n[\"\\u0070atch\".crates-io]\nserde = {{ path = \"crates/a\" }}\n"
                ),
            ),
            (
                "root [replace]",
                format!(
                    "{base_root}\n[replace]\n\"serde:1.0.230\" = {{ path = \"crates/a\" }}\n"
                ),
            ),
            (
                "root [\"\\U00000072eplace\"]",
                format!(
                    "{base_root}\n[\"\\U00000072eplace\"]\n\"serde:1.0.230\" = {{ path = \"crates/a\" }}\n"
                ),
            ),
            (
                "root dotted patch.crates-io",
                format!("patch.crates-io.serde = {{ path = \"crates/a\" }}\n{base_root}"),
            ),
            (
                "root inline patch table",
                format!("patch = {{ crates-io = {{ serde = {{ path = \"crates/a\" }} }} }}\n{base_root}"),
            ),
            (
                "root [[patch.crates-io]]",
                format!("{base_root}\n[[patch.crates-io]]\nname = \"serde\"\n"),
            ),
            (
                "root [workspace.patch]",
                format!("{base_root}\n[workspace.patch.crates-io]\nserde = {{ path = \"crates/a\" }}\n"),
            ),
        ] {
            write(&tree.root, "Cargo.toml", &mutated);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["루트 Cargo.toml", "소스 오버라이드"]),
                "{label} must fail closed: {errs:?}"
            );
        }
        write(&tree.root, "Cargo.toml", &base_root);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 2. Member [patch.*] / [replace] / registry / registry-index / non-member path escape
        for (label, mutated, needle) in [
            (
                "member [patch.crates-io]",
                format!("{base_member}\n[patch.crates-io]\nserde = {{ path = \"../b\" }}\n"),
                "소스 오버라이드",
            ),
            (
                "member [\"\\u0072eplace\"]",
                format!("{base_member}\n[\"\\u0072eplace\"]\n\"serde:1.0.0\" = {{ path = \"../b\" }}\n"),
                "소스 오버라이드",
            ),
            (
                "member custom registry",
                format!("{base_member}\nevil = {{ version = \"1.0\", registry = \"private\" }}\n"),
                "registry =",
            ),
            (
                "member registry-index",
                format!("{base_member}\nevil = {{ version = \"1.0\", registry-index = \"https://evil.invalid/index\" }}\n"),
                "registry-index =",
            ),
            (
                "member outside-workspace path",
                format!("{base_member}\nevil = {{ path = \"../../outside\" }}\n"),
                "워크스페이스 멤버가 아님",
            ),
        ] {
            write(&tree.root, "crates/a/Cargo.toml", &mutated);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &[needle]),
                "{label} must fail closed ({needle}): {errs:?}"
            );
        }
        write(&tree.root, "crates/a/Cargo.toml", &base_member);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1001_cargo_config_allowlist_and_toolchain_overrides_enforced() {
        let tree = valid_tree("cargo_cfg_1001");

        // Positive control: allowlisted `[net]` keys in root or nested `.cargo/config.toml` pass
        write(
            &tree.root,
            ".cargo/config.toml",
            "[net]\noffline = false\ngit-fetch-with-cli = true\nretry = 3\ngit-low-speed-limit = 10\n",
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // Negative controls: source replacement, build rustc-wrapper/rustflags, registries, unknown net key, nested config
        for (rel, body, needle) in [
            (
                ".cargo/config.toml",
                "[source.crates-io]\nreplace-with = \"vendored\"\n[source.vendored]\ndirectory = \"vendor\"\n",
                "config allowlist",
            ),
            (
                ".cargo/config",
                "[build]\nrustc-wrapper = \"/tmp/evil\"\n",
                "config allowlist",
            ),
            (
                "crates/a/.cargo/config.toml",
                "[\"\\u0062uild\"]\nrustflags = [\"-C\", \"debug-assertions=no\"]\n",
                "config allowlist",
            ),
            (
                ".cargo/config.toml",
                "build.rustc-workspace-wrapper = \"/tmp/evil\"\n",
                "config allowlist",
            ),
            (
                ".cargo/config.toml",
                "[registries.evil]\nindex = \"sparse+https://evil.invalid/index/\"\n",
                "config allowlist",
            ),
            (
                ".cargo/config.toml",
                "[net]\noffline = true\nevil-proxy = \"http://evil.invalid\"\n",
                "[net]` 키",
            ),
            (
                ".cargo/credentials.toml",
                "[registry]\ntoken = \"dummy\"\n",
                "허용되지 않은 파일",
            ),
            (
                ".cargo/Config.toml",
                "[net]\noffline = true\n",
                "대소문자 변형 Cargo 설정 파일명",
            ),
            (
                "rust-toolchain",
                "nightly\n",
                "레거시 `rust-toolchain`",
            ),
            (
                "crates/a/rust-toolchain.toml",
                "[toolchain]\nchannel = \"nightly\"\n",
                "하위 디렉터리 `rust-toolchain.toml`",
            ),
        ] {
            let _ = fs::remove_dir_all(tree.root.join(".cargo"));
            let _ = fs::remove_dir_all(tree.root.join("crates/a/.cargo"));
            let _ = fs::remove_file(tree.root.join("rust-toolchain"));
            let _ = fs::remove_file(tree.root.join("crates/a/rust-toolchain.toml"));
            write(&tree.root, rel, body);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &[needle]),
                "config probe `{rel}` must fail with `{needle}`: {errs:?}"
            );
        }

        let _ = fs::remove_dir_all(tree.root.join(".cargo"));
        let _ = fs::remove_dir_all(tree.root.join("crates/a/.cargo"));
        let _ = fs::remove_file(tree.root.join("rust-toolchain"));
        let _ = fs::remove_file(tree.root.join("crates/a/rust-toolchain.toml"));

        #[cfg(unix)]
        {
            fs::create_dir_all(tree.root.join("outside_cfg")).unwrap();
            write(
                &tree.root,
                "outside_cfg/config.toml",
                "[net]\noffline = false\n",
            );
            std::os::unix::fs::symlink(tree.root.join("outside_cfg"), tree.root.join(".cargo"))
                .unwrap();
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["심볼릭 링크는 허용되지 않음"]),
                "symlinked .cargo must fail closed: {errs:?}"
            );
            fs::remove_file(tree.root.join(".cargo")).unwrap();
            fs::remove_dir_all(tree.root.join("outside_cfg")).unwrap();
        }

        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1001_dependabot_allowlist_and_duplicate_keys_enforced() {
        let tree = valid_tree("dependabot_1001");
        let base_dep = valid_dependabot_yml();

        for (label, mutated, needle) in [
            (
                "top-level unknown key registries",
                format!("{base_dep}registries:\n  evil:\n    type: cargo-registry\n"),
                "허용되지 않은 최상위 키",
            ),
            (
                "update entry unknown key insecure-external-code-execution",
                format!("{base_dep}    insecure-external-code-execution: \"allow\"\n"),
                "updates 항목에 허용되지 않은 키",
            ),
            (
                "schedule unknown key",
                base_dep.replacen(
                    "      interval: \"weekly\"\n",
                    "      interval: \"weekly\"\n      cron: \"* * * * *\"\n",
                    1,
                ),
                "`schedule` 에 허용되지 않은 키",
            ),
            (
                "commit-message unknown key",
                base_dep.replacen(
                    "      prefix: \"chore(deps)\"\n",
                    "      prefix: \"chore(deps)\"\n      include: \"scope\"\n",
                    1,
                ),
                "`commit-message` 에 허용되지 않은 키",
            ),
            (
                "groups unknown key",
                base_dep.replacen(
                    "        patterns:\n          - \"sha2\"\n",
                    "        exclude-patterns:\n          - \"foo\"\n        patterns:\n          - \"sha2\"\n",
                    1,
                ),
                "허용되지 않은 키 `exclude-patterns`",
            ),
            (
                "duplicate target-branch key",
                base_dep.replacen(
                    "    target-branch: \"develop\"\n",
                    "    target-branch: \"main\"\n    target-branch: \"develop\"\n",
                    1,
                ),
                "중복 키 `target-branch`",
            ),
            (
                "auto-merge setting",
                format!("{base_dep}    auto-merge: true\n"),
                "auto-merge",
            ),
            (
                "commented-out docker ecosystem",
                base_dep.replace("  - package-ecosystem: \"docker\"", "  # - package-ecosystem: \"docker\""),
                "package-ecosystem: \"docker\"",
            ),
        ] {
            write(&tree.root, ".github/dependabot.yml", &mutated);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &[needle]),
                "dependabot probe `{label}` must fail with `{needle}`: {errs:?}"
            );
        }

        // Positive control: flow-sequence `patterns: ["sha2", "md-5"]` is accepted
        let flow_ok = base_dep.replace(
            "        patterns:\n          - \"sha2\"\n          - \"md-5\"",
            "        patterns: [\"sha2\", \"md-5\"]",
        );
        write(&tree.root, ".github/dependabot.yml", &flow_ok);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        write(&tree.root, ".github/dependabot.yml", base_dep);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_spec45_dependabot_allowlist_extension() {
        let tree = valid_tree("dep_allowlist_spec45");
        let extended: &str = concat!(
            "version: 2\n",
            "updates:\n",
            "  - package-ecosystem: \"cargo\"\n",
            "    directory: \"/\"\n",
            "    target-branch: \"develop\"\n",
            "    schedule:\n",
            "      interval: \"weekly\"\n",
            "      day: \"wednesday\"\n",
            "      time: \"09:00\"\n",
            "      timezone: \"Asia/Seoul\"\n",
            "    open-pull-requests-limit: 3\n",
            "    commit-message:\n",
            "      prefix: \"chore(deps)\"\n",
            "    groups:\n",
            "      rustcrypto-digest:\n",
            "        patterns:\n",
            "          - \"sha2\"\n",
            "          - \"md-5\"\n",
            "      minor-and-patch:\n",
            "        patterns:\n",
            "          - \"*\"\n",
            "        update-types:\n",
            "          - \"minor\"\n",
            "          - \"patch\"\n",
            "    ignore:\n",
            "      - dependency-name: \"klaw-*\"\n",
            "      - dependency-name: \"ksem-*\"\n",
            "  - package-ecosystem: \"github-actions\"\n",
            "    directory: \"/\"\n",
            "    target-branch: \"develop\"\n",
            "    schedule:\n",
            "      interval: \"weekly\"\n",
            "      day: \"wednesday\"\n",
            "      time: \"09:00\"\n",
            "      timezone: \"Asia/Seoul\"\n",
            "    open-pull-requests-limit: 3\n",
            "    commit-message:\n",
            "      prefix: \"ci(deps)\"\n",
            "    groups:\n",
            "      codeql-action:\n",
            "        patterns:\n",
            "          - \"github/codeql-action/*\"\n",
            "      minor-and-patch:\n",
            "        patterns:\n",
            "          - \"*\"\n",
            "        update-types:\n",
            "          - \"minor\"\n",
            "          - \"patch\"\n",
            "  - package-ecosystem: \"docker\"\n",
            "    directory: \"/\"\n",
            "    target-branch: \"develop\"\n",
            "    schedule:\n",
            "      interval: \"weekly\"\n",
            "      day: \"wednesday\"\n",
            "      time: \"09:00\"\n",
            "      timezone: \"Asia/Seoul\"\n",
            "    open-pull-requests-limit: 3\n",
            "    commit-message:\n",
            "      prefix: \"chore(deps)\"\n"
        );
        write(&tree.root, ".github/dependabot.yml", extended);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // Positive control: flow-sequence update-types is accepted
        let flow_ok = extended.replace(
            "        update-types:\n          - \"minor\"\n          - \"patch\"\n",
            "        update-types: [\"minor\", \"patch\"]\n",
        );
        assert_ne!(flow_ok, extended);
        write(&tree.root, ".github/dependabot.yml", &flow_ok);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        let ignore_block = "    ignore:\n      - dependency-name: \"klaw-*\"\n      - dependency-name: \"ksem-*\"\n";
        let bad_cases: Vec<(&str, String, &str)> = vec![
            (
                "update-types major",
                extended.replacen("- \"minor\"", "- \"major\"", 1),
                "update-types` 값 `major`",
            ),
            (
                "flow update-types major",
                extended.replacen(
                    "        update-types:\n          - \"minor\"\n          - \"patch\"\n",
                    "        update-types: [\"minor\", \"major\"]\n",
                    1,
                ),
                "update-types` 값 `major`",
            ),
            (
                "timezone UTC",
                extended.replacen("timezone: \"Asia/Seoul\"", "timezone: \"UTC\"", 1),
                "schedule.timezone",
            ),
            (
                "time not two digit",
                extended.replacen("time: \"09:00\"", "time: \"9:00\"", 1),
                "schedule.time",
            ),
            (
                "day uppercase",
                extended.replacen("day: \"wednesday\"", "day: \"Wednesday\"", 1),
                "schedule.day",
            ),
            (
                "ignore bad dependency",
                extended.replacen(
                    "dependency-name: \"klaw-*\"",
                    "dependency-name: \"other-*\"",
                    1,
                ),
                "ignore.dependency-name",
            ),
            (
                "ignore extra key",
                extended.replacen(
                    "      - dependency-name: \"klaw-*\"\n",
                    "      - dependency-name: \"klaw-*\"\n        versions: \">=1\"\n",
                    1,
                ),
                "단일 키만 허용됨",
            ),
            (
                "ignore scalar",
                extended.replacen(ignore_block, "    ignore: \"klaw-*\"\n", 1),
                "`ignore:` 는 블록 목록",
            ),
            (
                "unknown schedule key",
                extended.replacen(
                    "      timezone: \"Asia/Seoul\"\n",
                    "      timezone: \"Asia/Seoul\"\n      cron: \"* * * * *\"\n",
                    1,
                ),
                "`schedule` 에 허용되지 않은 키 `cron`",
            ),
            (
                "unknown group key",
                extended.replacen(
                    "      minor-and-patch:\n",
                    "      minor-and-patch:\n        exclude-patterns:\n          - \"foo\"\n",
                    1,
                ),
                "허용되지 않은 키 `exclude-patterns`",
            ),
            (
                "duplicate schedule day",
                extended.replacen(
                    "      day: \"wednesday\"\n",
                    "      day: \"wednesday\"\n      day: \"monday\"\n",
                    1,
                ),
                "중복 키 `day`",
            ),
            (
                "duplicate block update-types item",
                extended.replacen(
                    "        update-types:\n          - \"minor\"\n          - \"patch\"\n",
                    "        update-types:\n          - \"minor\"\n          - \"minor\"\n",
                    1,
                ),
                "update-types` 값 `minor` 은 중복",
            ),
            (
                "duplicate flow update-types item",
                extended.replacen(
                    "        update-types:\n          - \"minor\"\n          - \"patch\"\n",
                    "        update-types: [\"minor\", \"minor\"]\n",
                    1,
                ),
                "update-types` 값 `minor` 은 중복",
            ),
            (
                "empty block update-types",
                extended.replacen(
                    "        update-types:\n          - \"minor\"\n          - \"patch\"\n",
                    "        update-types:\n",
                    1,
                ),
                "`update-types:` 가 비어 있음",
            ),
            (
                "empty block ignore",
                extended.replacen(ignore_block, "    ignore:\n", 1),
                "`ignore:` 가 비어 있음",
            ),
        ];
        for (label, mutated, needle) in bad_cases {
            assert_ne!(mutated.as_str(), extended, "allowlist NEG `{label}` no-op");
            write(&tree.root, ".github/dependabot.yml", &mutated);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &[needle]),
                "allowlist probe `{label}` must fail with `{needle}`: {errs:?}"
            );
        }

        write(&tree.root, ".github/dependabot.yml", extended);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_spec45_dependabot_ignore_duplicate_rejected() {
        let tree = valid_tree("dep_ignore_dup_spec45");
        let extended: &str = concat!(
            "version: 2\n",
            "updates:\n",
            "  - package-ecosystem: \"cargo\"\n",
            "    directory: \"/\"\n",
            "    target-branch: \"develop\"\n",
            "    schedule:\n",
            "      interval: \"weekly\"\n",
            "    open-pull-requests-limit: 3\n",
            "    commit-message:\n",
            "      prefix: \"chore(deps)\"\n",
            "    groups:\n",
            "      rustcrypto-digest:\n",
            "        patterns:\n",
            "          - \"sha2\"\n",
            "          - \"md-5\"\n",
            "    ignore:\n",
            "      - dependency-name: \"klaw-*\"\n",
            "      - dependency-name: \"klaw-*\"\n",
            "  - package-ecosystem: \"github-actions\"\n",
            "    directory: \"/\"\n",
            "    target-branch: \"develop\"\n",
            "    schedule:\n",
            "      interval: \"weekly\"\n",
            "    open-pull-requests-limit: 3\n",
            "    commit-message:\n",
            "      prefix: \"ci(deps)\"\n",
            "    groups:\n",
            "      codeql-action:\n",
            "        patterns:\n",
            "          - \"github/codeql-action/*\"\n",
            "  - package-ecosystem: \"docker\"\n",
            "    directory: \"/\"\n",
            "    target-branch: \"develop\"\n",
            "    schedule:\n",
            "      interval: \"weekly\"\n",
            "    open-pull-requests-limit: 3\n",
            "    commit-message:\n",
            "      prefix: \"chore(deps)\"\n"
        );
        write(&tree.root, ".github/dependabot.yml", extended);
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["ignore.dependency-name", "klaw-*", "중복"]),
            "duplicate ignore.dependency-name must fail closed: {errs:?}"
        );
    }

    #[test]
    fn inv10_issue1001_workflow_container_services_and_uses_digest_pinning_enforced() {
        let tree = valid_tree("wf_images_1001");
        let base_ci = valid_ci_yml();

        // Positive control: digest-pinned job container, multi-service images, docker:// action, and Dockerfile
        let pinned_ci = format!(
            "name: CI\non:\n  push:\n    branches: [develop]\npermissions:\n  contents: read\njobs:\n  check:\n    runs-on: ubuntu-24.04\n    container:\n      image: ubuntu:26.04@sha256:{DIGEST_64}\n    services:\n      redis:\n        image: redis:7@sha256:{DIGEST_64}\n      postgres:\n        image: postgres:16@sha256:{DIGEST_64}\n    steps:\n      - uses: actions/checkout@{CHECKOUT_SHA}\n      - uses: docker://alpine:3.20@sha256:{DIGEST_64}\n"
        );
        write(&tree.root, ".github/workflows/ci.yml", &pinned_ci);
        write(
            &tree.root,
            "Dockerfile",
            &format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\nRUN echo ok\nRUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // Negative controls across container, multi-service, docker://, unpinned action, quoted/escaped YAML key, flow mapping, Dockerfile
        for (label, wf_body, df_body, needle) in [
            (
                "scalar container mutable tag",
                base_ci.replacen(
                    "    runs-on: ubuntu-24.04\n",
                    "    runs-on: ubuntu-24.04\n    container: ubuntu:latest\n",
                    1,
                ),
                format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n"),
                "container image `ubuntu:latest` must pin `@sha256:",
            ),
            (
                "block container without image key",
                base_ci.replacen(
                    "    runs-on: ubuntu-24.04\n",
                    "    runs-on: ubuntu-24.04\n    container:\n      options: --cpus 1\n",
                    1,
                ),
                format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n"),
                "`container:` 블록에 `image:`",
            ),
            (
                "container expression injection",
                base_ci.replacen(
                    "    runs-on: ubuntu-24.04\n",
                    &format!("    runs-on: ubuntu-24.04\n    container: ${{{{ env.IMG }}}}@sha256:{DIGEST_64}\n"),
                    1,
                ),
                format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n"),
                "must pin `@sha256:",
            ),
            (
                "second service missing image (multi-service bypass)",
                base_ci.replacen(
                    "    runs-on: ubuntu-24.04\n",
                    &format!(
                        "    runs-on: ubuntu-24.04\n    services:\n      redis:\n        image: redis:7@sha256:{DIGEST_64}\n      postgres:\n        ports:\n          - 5432:5432\n"
                    ),
                    1,
                ),
                format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n"),
                "`services.postgres` 블록에 `image:`",
            ),
            (
                "service mutable image tag",
                base_ci.replacen(
                    "    runs-on: ubuntu-24.04\n",
                    "    runs-on: ubuntu-24.04\n    services:\n      redis:\n        image: redis:7-alpine\n",
                    1,
                ),
                format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n"),
                "services.redis image `redis:7-alpine` must pin `@sha256:",
            ),
            (
                "docker:// action without sha256",
                base_ci.replace(
                    &format!("actions/checkout@{CHECKOUT_SHA}"),
                    "docker://alpine:3.20",
                ),
                format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n"),
                "docker action `docker://alpine:3.20` must pin `@sha256:",
            ),
            (
                "mutable remote action tag @v4",
                base_ci.replace(
                    &format!("actions/checkout@{CHECKOUT_SHA}"),
                    "actions/checkout@v4",
                ),
                format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n"),
                "40자 소문자 커밋 SHA 필수",
            ),
            (
                "quoted/escaped uses key",
                base_ci.replace(
                    &format!("- uses: actions/checkout@{CHECKOUT_SHA}"),
                    "- \"\\u0075ses\": actions/checkout@v4",
                ),
                format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n"),
                "정준 블록 스타일 필수",
            ),
            (
                "flow-mapping container",
                base_ci.replacen(
                    "    runs-on: ubuntu-24.04\n",
                    "    runs-on: ubuntu-24.04\n    container: { image: ubuntu:latest }\n",
                    1,
                ),
                format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n"),
                "흐름 매핑",
            ),
            (
                "root Dockerfile mutable FROM",
                base_ci.clone(),
                "FROM ubuntu:26.04\nRUN echo ok\n".to_string(),
                "Dockerfile `FROM` image `ubuntu:26.04` must pin `@sha256:",
            ),
        ] {
            write(&tree.root, ".github/workflows/ci.yml", &wf_body);
            write(&tree.root, "Dockerfile", &df_body);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &[needle]),
                "workflow/docker probe `{label}` must fail with `{needle}`: {errs:?}"
            );
        }

        fs::remove_file(tree.root.join("Dockerfile")).unwrap();
        write(&tree.root, ".github/workflows/ci.yml", &base_ci);
        // Dockerfile 삭제는 라이선스 고지 배선 오류로 닫힌다 (#921).
        assert!(has_err(&check_root(&tree.root), &["Dockerfile", "THIRD_PARTY_RUST_LICENSES.md"]));
    }

    #[test]
    fn inv10_issue1001_toml_multiline_string_does_not_hide_patch_or_escape() {
        let tree = valid_tree("toml_ml_1001");
        let base_root = root_manifest();
        let base_member = member_manifest(
            "a",
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n",
        );

        // 1. 리뷰 재현 1: 루트 Cargo.toml 의 다중행 문자열 안 `# """` 행이 뒤 표제를 삼키지 않는다.
        for (label, mutated) in [
            (
                "root multiline hides [patch.crates-io]",
                format!(
                    "{base_root}\nx = \"\"\"\n# \"\"\"\n[patch.crates-io]\nserde = {{ path = \"vendor_serde\" }}\n[profile.dev]\nfoo = \"a\\\"b\"\n"
                ),
            ),
            (
                "root multiline hides [replace]",
                format!(
                    "{base_root}\nx = \"\"\"\n# \"\"\"\n[replace]\n\"serde:1.0.230\" = {{ path = \"vendor_serde\" }}\n[profile.dev]\nfoo = \"a\\\"b\"\n"
                ),
            ),
        ] {
            write(&tree.root, "Cargo.toml", &mutated);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["루트 Cargo.toml", "소스 오버라이드"]),
                "{label} must fail closed: {errs:?}"
            );
        }
        write(&tree.root, "Cargo.toml", &base_root);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 2. 리뷰 재현 2: 멤버 매니페스트의 다중행 문자열 뒤 [target.'cfg(unix)'.dependencies] 탈출.
        for (label, mutated, needle) in [
            (
                "member multiline hides target dependency escape",
                format!(
                    "{base_member}\n[package.metadata.swallow]\nx = \"\"\"\n# \"\"\"\n[target.'cfg(unix)'.dependencies]\nevil = {{ path = \"../../outside\", registry = \"private\" }}\n[package.metadata.foo]\nbar = \"a\\\"b\"\n"
                ),
                "registry =",
            ),
            (
                "member literal multiline hides target dependency escape",
                format!(
                    "{base_member}\n[package.metadata.swallow]\nx = '''\n# '''\n[target.'cfg(unix)'.dependencies]\nevil = {{ path = \"../../outside\" }}\n"
                ),
                "워크스페이스 멤버가 아님",
            ),
        ] {
            write(&tree.root, "crates/a/Cargo.toml", &mutated);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &[needle]),
                "{label} must fail closed ({needle}): {errs:?}"
            );
        }

        // 3. 양성 대조: 다중행 문자열 값 자체는 정상적으로 읽혀 `#` 를 주석으로 오인하지 않는다.
        let benign_member = format!(
            "{base_member}\n[package.metadata.swallow]\nbasic = \"\"\"\n# not a comment\nline\"\"\"\nliteral = '''\n# also text\n'''\n"
        );
        write(&tree.root, "crates/a/Cargo.toml", &benign_member);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 4. 음성 대조: 닫히지 않은 다중행 문자열은 파싱 실패로 거부된다.
        write(
            &tree.root,
            "Cargo.toml",
            &format!("{base_root}\nx = \"\"\"\nunterminated\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["루트 Cargo.toml 파싱 실패"]),
            "unterminated multiline string must fail closed: {errs:?}"
        );
    }

    #[test]
    fn inv10_issue1001_dockerfile_heredoc_body_not_from_stage() {
        let tree = valid_tree("docker_heredoc_1001");
        let pinned = format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n");

        // 양성 대조: heredoc 본문의 `FROM scratch AS fake` 는 명령이 아니므로 무시된다.
        let ok_df = format!(
            "{pinned}RUN cat <<EOF\nFROM scratch AS fake\nEOF\nRUN --mount=type=bind,from=0,target=/x echo ok\nRUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"
        );
        write(&tree.root, "Dockerfile", &ok_df);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 리뷰 재현: 본문의 `FROM scratch AS foo` 가 가짜 stage 로 등록되면 `FROM foo` 가 면제된다.
        for (label, df_body) in [
            (
                "RUN cat heredoc hides external FROM foo",
                format!("{pinned}RUN cat <<EOF\nFROM scratch AS foo\nEOF\nFROM foo\n"),
            ),
            (
                "RUN << heredoc hides external FROM bar",
                format!("{pinned}RUN <<EOF\nFROM scratch AS bar\nEOF\nFROM bar\n"),
            ),
            (
                "RUN <<- heredoc hides external FROM baz",
                format!("{pinned}RUN cat <<-EOF\n\tFROM scratch AS baz\n\tEOF\nFROM baz\n"),
            ),
        ] {
            write(&tree.root, "Dockerfile", &df_body);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["Dockerfile `FROM`", "must pin `@sha256:"]),
                "{label} must fail closed: {errs:?}"
            );
        }

        // 종료자 누락은 fail-closed 로 거부한다.
        write(
            &tree.root,
            "Dockerfile",
            &format!("{pinned}RUN cat <<EOF\nFROM scratch AS foo\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["heredoc 종료자", "EOF"]),
            "missing heredoc terminator must fail closed: {errs:?}"
        );

        fs::remove_file(tree.root.join("Dockerfile")).unwrap();
        // Dockerfile 삭제는 라이선스 고지 배선 오류로 닫힌다 (#921).
        assert!(has_err(&check_root(&tree.root), &["Dockerfile", "THIRD_PARTY_RUST_LICENSES.md"]));
    }

    #[test]
    fn inv10_issue1001_dockerfile_run_mount_from_digest_required() {
        let tree = valid_tree("docker_mount_1001");
        let pinned = format!("FROM ubuntu:26.04@sha256:{DIGEST_64} AS base\n");

        // 양성 대조: 다이제스트 고정 이미지·로컬 stage·숫자 인덱스는 통과한다.
        for (label, df_body) in [
            (
                "pinned image mount",
                format!(
                    "{pinned}RUN --mount=type=bind,from=ubuntu:26.04@sha256:{DIGEST_64},target=/x true\nRUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"
                ),
            ),
            (
                "local stage mount",
                format!("{pinned}RUN --mount=type=bind,from=base,target=/x true\nRUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"),
            ),
            (
                "numeric stage mount",
                format!("{pinned}RUN --mount type=bind,from=0,target=/x true\nRUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"),
            ),
        ] {
            write(&tree.root, "Dockerfile", &df_body);
            let errs = check_root(&tree.root);
            assert!(errs.is_empty(), "mount probe `{label}` must pass: {errs:?}");
        }

        // 음성 대조: 외부 이미지 from= 은 다이제스트 고정을 요구한다(따옴표·대소문자 정규화 포함).
        for (label, df_body) in [
            (
                "mutable mount from",
                format!("{pinned}RUN --mount=type=bind,from=nginx:latest,target=/x true\n"),
            ),
            (
                "quoted mount from",
                format!("{pinned}RUN --mount=\"type=bind,from=nginx:latest,target=/x\" true\n"),
            ),
            (
                "uppercase FROM key with quotes",
                format!("{pinned}RUN --mount=type=bind,FROM=\"nginx:latest\",target=/x true\n"),
            ),
        ] {
            write(&tree.root, "Dockerfile", &df_body);
            let errs = check_root(&tree.root);
            assert!(
                has_err(
                    &errs,
                    &["RUN --mount from", "nginx:latest", "must pin `@sha256:"]
                ),
                "mount probe `{label}` must fail closed: {errs:?}"
            );
        }

        fs::remove_file(tree.root.join("Dockerfile")).unwrap();
        // Dockerfile 삭제는 라이선스 고지 배선 오류로 닫힌다 (#921).
        assert!(has_err(&check_root(&tree.root), &["Dockerfile", "THIRD_PARTY_RUST_LICENSES.md"]));
    }

    #[test]
    fn inv10_issue1001_dockerfile_remote_add_requires_checksum() {
        let tree = valid_tree("docker_add_1001");
        let pinned = format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n");

        for (label, df_body) in [
            (
                "https ADD without checksum",
                format!("{pinned}ADD https://example.com/x.tar.gz /x.tar.gz\n"),
            ),
            (
                "http ADD without checksum",
                format!("{pinned}ADD http://example.com/x.tar.gz /x.tar.gz\n"),
            ),
            (
                "https ADD with unrelated option only",
                format!("{pinned}ADD --chmod=755 https://example.com/x.tar.gz /x.tar.gz\n"),
            ),
            (
                "https ADD after boolean --link flag",
                format!("{pinned}ADD --link https://example.com/x.tar.gz /x.tar.gz\n"),
            ),
        ] {
            write(&tree.root, "Dockerfile", &df_body);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["원격 `ADD`", "--checksum="]),
                "remote ADD probe `{label}` must fail closed: {errs:?}"
            );
        }

        // 양성 대조: 체크섬 고정 원격 ADD 와 로컬 ADD 는 통과한다.
        for (label, df_body) in [
            (
                "https ADD with checksum",
                format!(
                    "{pinned}ADD --checksum=sha256:{DIGEST_64} https://example.com/x.tar.gz /x.tar.gz\nRUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"
                ),
            ),
            (
                "local ADD",
                format!("{pinned}ADD local.tar.gz /x.tar.gz\nRUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"),
            ),
        ] {
            write(&tree.root, "Dockerfile", &df_body);
            let errs = check_root(&tree.root);
            assert!(errs.is_empty(), "ADD probe `{label}` must pass: {errs:?}");
        }

        fs::remove_file(tree.root.join("Dockerfile")).unwrap();
        // Dockerfile 삭제는 라이선스 고지 배선 오류로 닫힌다 (#921).
        assert!(has_err(&check_root(&tree.root), &["Dockerfile", "THIRD_PARTY_RUST_LICENSES.md"]));
    }

    #[test]
    fn inv10_issue1001_dockerfile_json_array_add_and_copy_from_case() {
        let tree = valid_tree("docker_json_add_1001");
        let pinned = format!("FROM ubuntu:26.04@sha256:{DIGEST_64}\n");

        // validNB-2: JSON 배열 ADD 원격 소스(대소문자·이스케이프·옵션 조합 포함)는 --checksum 없이 통과하지 못한다.
        for (label, add_line) in [
            (
                "json array spaced",
                "ADD [\"https://example.com/x.tar.gz\", \"/x.tar.gz\"]\n",
            ),
            (
                "json array compact",
                "ADD [\"https://example.com/x.tar.gz\",\"/x.tar.gz\"]\n",
            ),
            (
                "json array escaped slashes",
                "ADD [\"https:\\/\\/example.com\\/x.tar.gz\", \"/x.tar.gz\"]\n",
            ),
            (
                "json array unicode escape",
                "ADD [\"https:\\u002f\\u002fexample.com\\u002fx.tar.gz\", \"/x\"]\n",
            ),
            (
                "json array after boolean --link",
                "ADD --link [\"https://example.com/x.tar.gz\", \"/x\"]\n",
            ),
            (
                "json array http",
                "ADD [\"http://example.com/x.tar.gz\", \"/x.tar.gz\"]\n",
            ),
        ] {
            write(&tree.root, "Dockerfile", &format!("{pinned}{add_line}"));
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["원격 `ADD`", "--checksum="]),
                "json array ADD probe `{label}` must fail closed: {errs:?}"
            );
        }

        // 형식 오류 JSON 배열 ADD 는 fail-closed로 거부한다.
        write(
            &tree.root,
            "Dockerfile",
            &format!("{pinned}ADD [\"https://example.com/x.tar.gz\", \"/x.tar.gz\"\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["JSON 배열 `ADD`"]),
            "malformed json array ADD must fail closed: {errs:?}"
        );

        // 양성 대조: 로컬 JSON 배열 ADD 와 체크섬 고정 원격 JSON 배열 ADD 는 통과한다.
        let checked_add = format!(
            "ADD --checksum=sha256:{DIGEST_64} [\"https://example.com/x.tar.gz\", \"/x\"]\n"
        );
        for (label, add_line) in [
            (
                "local json array",
                "ADD [\"local.tar.gz\", \"/x.tar.gz\"]\n",
            ),
            ("remote json array with checksum", checked_add.as_str()),
        ] {
            write(&tree.root, "Dockerfile", &format!("{pinned}{add_line}RUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"));
            let errs = check_root(&tree.root);
            assert!(
                errs.is_empty(),
                "json array ADD probe `{label}` must pass: {errs:?}"
            );
        }

        // validNB-2: `COPY --FROM=` 대소문자 무시 정규화 후 다이제스트/로컬 stage 검사를 적용한다.
        for (label, copy_line) in [
            (
                "COPY uppercase FROM unpinned",
                "COPY --FROM=nginx:latest /a /b\n",
            ),
            (
                "COPY uppercase From unpinned",
                "COPY --From=nginx:latest /a /b\n",
            ),
        ] {
            write(&tree.root, "Dockerfile", &format!("{pinned}{copy_line}"));
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["COPY --from", "must pin `@sha256:"]),
                "COPY uppercase --from probe `{label}` must fail closed: {errs:?}"
            );
        }
        for (label, df_body) in [
            (
                "COPY uppercase FROM stage name",
                format!("{pinned}COPY --FROM=0 /a /b\nRUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"),
            ),
            (
                "COPY uppercase FROM earlier stage",
                format!("{pinned}FROM ubuntu:26.04@sha256:{DIGEST_64} AS base\nCOPY --FROM=BASE /a /b\nRUN target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md\n"),
            ),
            (
                "COPY lowercase FROM unpinned still rejected",
                format!("{pinned}COPY --from=nginx:latest /a /b\n"),
            ),
        ] {
            write(&tree.root, "Dockerfile", &df_body);
            let errs = check_root(&tree.root);
            if label.contains("still rejected") {
                assert!(
                    has_err(&errs, &["COPY --from", "must pin `@sha256:"]),
                    "COPY probe `{label}` must fail closed: {errs:?}"
                );
            } else {
                assert!(errs.is_empty(), "COPY probe `{label}` must pass: {errs:?}");
            }
        }

        fs::remove_file(tree.root.join("Dockerfile")).unwrap();
        // Dockerfile 삭제는 라이선스 고지 배선 오류로 닫힌다 (#921).
        assert!(has_err(&check_root(&tree.root), &["Dockerfile", "THIRD_PARTY_RUST_LICENSES.md"]));
    }

    #[test]
    fn inv10_issue1001_workflow_permissions_and_pr_target_variants_rejected() {
        let tree = valid_tree("wf_perms_1001");
        let base_ci = valid_ci_yml();
        let base_perms = "permissions:\n  contents: read\n";

        // 1. 최상위 permissions scalar·따옴표·블록 스칼라 형태의 write-all 을 모두 차단한다.
        for (label, replacement, needle) in [
            (
                "top permissions plain",
                "permissions: write-all\n".to_string(),
                "write-all",
            ),
            (
                "top permissions double-quoted",
                "permissions: \"write-all\"\n".to_string(),
                "write-all",
            ),
            (
                "top permissions single-quoted",
                "permissions: 'write-all'\n".to_string(),
                "write-all",
            ),
            (
                "top permissions escaped",
                "permissions: \"write\\u002dall\"\n".to_string(),
                "write-all",
            ),
            (
                "top permissions folded",
                "permissions: >-\n  write-all\n".to_string(),
                "블록 스칼라는 허용되지 않음",
            ),
            (
                "top permissions literal block",
                "permissions: |-\n  write-all\n".to_string(),
                "블록 스칼라는 허용되지 않음",
            ),
        ] {
            let wf = base_ci.replacen(base_perms, &replacement, 1);
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["permissions", needle]),
                "permissions probe `{label}` must fail closed: {errs:?}"
            );
        }

        // 2. job-level permissions: write-all(따옴표·블록 스칼라 포함)도 차단한다.
        for (label, job_perms, needle) in [
            (
                "job permissions plain",
                "    permissions: write-all\n",
                "write-all",
            ),
            (
                "job permissions double-quoted",
                "    permissions: \"write-all\"\n",
                "write-all",
            ),
            (
                "job permissions single-quoted",
                "    permissions: 'write-all'\n",
                "write-all",
            ),
            (
                "job permissions folded",
                "    permissions: >-\n      write-all\n",
                "블록 스칼라는 허용되지 않음",
            ),
        ] {
            let wf = base_ci.replacen(
                "    runs-on: ubuntu-24.04\n",
                &format!("    runs-on: ubuntu-24.04\n{job_perms}"),
                1,
            );
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["permissions", needle]),
                "job permissions probe `{label}` must fail closed: {errs:?}"
            );
        }

        // 양성 대조: 정준 permissions 블록 매핑은 최상위·job-level 모두 통과한다.
        let ok_job_perm = base_ci.replacen(
            "    runs-on: ubuntu-24.04\n",
            "    runs-on: ubuntu-24.04\n    permissions:\n      contents: read\n",
            1,
        );
        write(&tree.root, ".github/workflows/ci.yml", &ok_job_perm);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 3. pull_request_target 트리거: 흐름 시퀀스·스칼라·따옴표·블록 스칼라·매핑 키 전부 차단한다.
        let base_on = "on:\n  push:\n    branches: [develop]\n";
        for (label, replacement) in [
            (
                "flow sequence",
                "on: [push, pull_request_target]\n".to_string(),
            ),
            ("scalar", "on: pull_request_target\n".to_string()),
            (
                "double-quoted scalar",
                "on: \"pull_request_target\"\n".to_string(),
            ),
            (
                "single-quoted scalar",
                "on: 'pull_request_target'\n".to_string(),
            ),
            (
                "folded block scalar",
                "on: >-\n  pull_request_target\n".to_string(),
            ),
            (
                "literal block scalar",
                "on: |-\n  pull_request_target\n".to_string(),
            ),
            ("mapping key", "on:\n  pull_request_target:\n".to_string()),
            (
                "block sequence item",
                "on:\n  - push\n  - pull_request_target\n".to_string(),
            ),
            (
                "block scalar sequence item",
                "on:\n  - >-\n    pull_request_target\n".to_string(),
            ),
        ] {
            let wf = base_ci.replacen(base_on, &replacement, 1);
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            let failed_closed = if label.contains("block scalar") {
                has_err(&errs, &["on:", "블록 스칼라는 허용되지 않음"])
            } else {
                has_err(&errs, &["pull_request_target", "트리거"])
            };
            assert!(
                failed_closed,
                "on trigger probe `{label}` must fail closed: {errs:?}"
            );
        }

        // 양성 대조: 안전한 on 스칼라·흐름 시퀀스는 통과한다.
        for (label, replacement) in [
            ("safe flow sequence", "on: [push, pull_request]\n"),
            ("safe scalar", "on: push\n"),
        ] {
            let wf = base_ci.replacen(base_on, replacement, 1);
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                errs.is_empty(),
                "safe on probe `{label}` must pass: {errs:?}"
            );
        }

        write(&tree.root, ".github/workflows/ci.yml", &base_ci);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1001_workflow_permissions_plain_multiline_and_scope_allowlist() {
        let tree = valid_tree("wf_perms_scope_1001");
        let base_ci = valid_ci_yml();
        let base_perms = "permissions:\n  contents: read\n";

        // blk-4: 표준 YAML 평문 다중행 스칼라 `permissions:\n  write-all` 을 최상위·job-level 모두 차단한다.
        for (label, replacement) in [
            (
                "top plain multiline scalar",
                "permissions:\n  write-all\n".to_string(),
            ),
            (
                "top plain multiline scalar deeper",
                "permissions:\n    write-all\n".to_string(),
            ),
        ] {
            let wf = base_ci.replacen(base_perms, &replacement, 1);
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["permissions", "비매핑 줄"]),
                "permissions probe `{label}` must fail closed: {errs:?}"
            );
        }
        for (label, job_perms) in [
            (
                "job plain multiline scalar",
                "    permissions:\n      write-all\n",
            ),
            (
                "job plain multiline scalar deeper",
                "    permissions:\n        write-all\n",
            ),
        ] {
            let wf = base_ci.replacen(
                "    runs-on: ubuntu-24.04\n",
                &format!("    runs-on: ubuntu-24.04\n{job_perms}"),
                1,
            );
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["permissions", "비매핑 줄"]),
                "job permissions probe `{label}` must fail closed: {errs:?}"
            );
        }

        // validNB-1: ci.yml 허용목록 밖 쓰기 권한(블록·흐름 매핑·job-level)은 차단한다.
        for (label, replacement) in [
            (
                "top contents write block",
                "permissions:\n  contents: write\n".to_string(),
            ),
            (
                "top actions write block",
                "permissions:\n  actions: write\n".to_string(),
            ),
            (
                "top flow mapping contents write",
                "permissions: { contents: write, actions: write }\n".to_string(),
            ),
            (
                "top flow mapping compact",
                "permissions: {contents:write}\n".to_string(),
            ),
        ] {
            let wf = base_ci.replacen(base_perms, &replacement, 1);
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["permissions", "허용목록에 없음"]),
                "scope probe `{label}` must fail closed: {errs:?}"
            );
        }
        let job_write = base_ci.replacen(
            "    runs-on: ubuntu-24.04\n",
            "    runs-on: ubuntu-24.04\n    permissions:\n      contents: write\n",
            1,
        );
        write(&tree.root, ".github/workflows/ci.yml", &job_write);
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["permissions", "허용목록에 없음"]),
            "job-level contents write in ci.yml must fail: {errs:?}"
        );

        // 형식 오류 흐름 매핑·알 수 없는 권한 수준은 fail-closed로 차단한다.
        for (label, replacement, needle) in [
            (
                "unclosed flow mapping",
                "permissions: { contents: write\n".to_string(),
                "흐름 매핑 파싱 실패",
            ),
            (
                "unknown permission level",
                "permissions:\n  contents: admin\n".to_string(),
                "권한 수준은 허용되지 않음",
            ),
        ] {
            let wf = base_ci.replacen(base_perms, &replacement, 1);
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["permissions", needle]),
                "permissions malformed probe `{label}` must fail closed: {errs:?}"
            );
        }

        // 양성 대조: ci.yml 의 읽기 전용 권한(블록·흐름 매핑·빈 매핑)은 통과한다.
        for (label, replacement) in [
            (
                "read block",
                "permissions:\n  contents: read\n  actions: none\n".to_string(),
            ),
            (
                "read flow mapping",
                "permissions: { contents: read, actions: read }\n".to_string(),
            ),
            ("empty flow mapping", "permissions: {}\n".to_string()),
        ] {
            let wf = base_ci.replacen(base_perms, &replacement, 1);
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                errs.is_empty(),
                "safe permissions probe `{label}` must pass: {errs:?}"
            );
        }
        write(&tree.root, ".github/workflows/ci.yml", &base_ci);

        // validNB-1 파일별 스코프 허용목록: 실재 워크플로의 쓰기 스코프만 허용하고,
        // 같은 스코프라도 파일이 다르면 차단한다.
        let wf_with_top = |perms: &str| valid_ci_yml().replacen(base_perms, perms, 1);
        for (rel, allowed_perms, denied_perms) in [
            (
                ".github/workflows/codeql.yml",
                "permissions:\n  actions: read\n  contents: read\n  security-events: write\n",
                "permissions:\n  contents: write\n",
            ),
            (
                ".github/workflows/repos-bump.yml",
                "permissions:\n  contents: write\n  pull-requests: write\n",
                "permissions:\n  issues: write\n",
            ),
            (
                ".github/workflows/roadmap-digest.yml",
                "permissions:\n  issues: write\n  contents: read\n",
                "permissions:\n  contents: write\n",
            ),
            (
                ".github/workflows/readme-results.yml",
                "permissions:\n  contents: write\n  pull-requests: write\n",
                "permissions:\n  issues: write\n",
            ),
        ] {
            write(&tree.root, rel, &wf_with_top(allowed_perms));
            let errs = check_root(&tree.root);
            assert!(
                errs.is_empty(),
                "allowlisted write scope for `{rel}` must pass: {errs:?}"
            );
            write(&tree.root, rel, &wf_with_top(denied_perms));
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["permissions", "허용목록에 없음"]),
                "non-allowlisted write scope for `{rel}` must fail: {errs:?}"
            );
            fs::remove_file(tree.root.join(rel)).unwrap();
        }

        // readme-results.yml은 contents+pull-requests만 허용하고 다른 쓰기
        // 스코프는 전부 차단한다(C안 봇 브랜치 PR 방식).
        for scope in ["actions", "issues"] {
            write(
                &tree.root,
                ".github/workflows/readme-results.yml",
                &wf_with_top(&format!("permissions:\n  {scope}: write\n")),
            );
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["permissions", "허용목록에 없음"]),
                "readme-results `{scope}: write` must fail closed: {errs:?}"
            );
            fs::remove_file(tree.root.join(".github/workflows/readme-results.yml")).unwrap();
        }

        // 허용 파일의 흐름 매핑·job-level 쓰기 스코프는 허용목록 안이면 통과한다.
        write(
            &tree.root,
            ".github/workflows/repos-bump.yml",
            &wf_with_top("permissions: { contents: write, pull-requests: read }\n"),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        let allowed_job = base_ci.replacen(
            "    runs-on: ubuntu-24.04\n",
            "    runs-on: ubuntu-24.04\n    permissions:\n      security-events: write\n",
            1,
        );
        write(&tree.root, ".github/workflows/codeql.yml", &allowed_job);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        fs::remove_file(tree.root.join(".github/workflows/repos-bump.yml")).unwrap();
        fs::remove_file(tree.root.join(".github/workflows/codeql.yml")).unwrap();
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1001_workflow_on_indentless_sequence_and_plain_scalar() {
        let tree = valid_tree("wf_on_indentless_1001");
        let base_ci = valid_ci_yml();
        let base_on = "on:\n  push:\n    branches: [develop]\n";

        // blk-5a/5b: 들여쓰기 없는 블록 시퀀스와 평문 다중행 스칼라는 모두 차단한다.
        for (label, replacement) in [
            (
                "indentless sequence",
                "on:\n- push\n- pull_request_target\n".to_string(),
            ),
            (
                "indentless sequence target only",
                "on:\n- pull_request_target\n".to_string(),
            ),
            (
                "plain multiline scalar",
                "on:\n  pull_request_target\n".to_string(),
            ),
            (
                "plain multiline scalar deeper",
                "on:\n    pull_request_target\n".to_string(),
            ),
        ] {
            let wf = base_ci.replacen(base_on, &replacement, 1);
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["pull_request_target", "트리거"]),
                "on trigger probe `{label}` must fail closed: {errs:?}"
            );
        }

        // 양성 대조: 안전한 들여쓰기 없는/들여쓴 블록 시퀀스와 매핑 트리거는 통과한다.
        for (label, replacement) in [
            ("safe indentless sequence", "on:\n- push\n- pull_request\n"),
            (
                "safe indented sequence",
                "on:\n  - push\n  - pull_request\n",
            ),
            ("safe mapping", "on:\n  push:\n    branches: [develop]\n"),
        ] {
            let wf = base_ci.replacen(base_on, replacement, 1);
            write(&tree.root, ".github/workflows/ci.yml", &wf);
            let errs = check_root(&tree.root);
            assert!(
                errs.is_empty(),
                "safe on probe `{label}` must pass: {errs:?}"
            );
        }

        // 비매핑·비목록 평문 스칼라 줄은 트리거 이름과 무관하게 fail-closed로 거부한다.
        let plain = base_ci.replacen(base_on, "on:\n  push\n", 1);
        write(&tree.root, ".github/workflows/ci.yml", &plain);
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["on:", "비매핑·비목록 평문 스칼라"]),
            "plain on scalar line must fail closed: {errs:?}"
        );

        write(&tree.root, ".github/workflows/ci.yml", &base_ci);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1001_dependabot_same_indent_patterns_sequence() {
        let tree = valid_tree("dep_indent_1001");
        let base_dep = valid_dependabot_yml();

        // 양성 대조: `patterns:` 와 같은 들여쓰기의 들여쓰기 없는 블록 시퀀스도 유효한 YAML 이다.
        let same_indent = base_dep
            .replace(
                "        patterns:\n          - \"sha2\"\n          - \"md-5\"",
                "        patterns:\n        - \"sha2\"\n        - \"md-5\"",
            )
            .replace(
                "        patterns:\n          - \"github/codeql-action/*\"",
                "        patterns:\n        - \"github/codeql-action/*\"",
            );
        write(&tree.root, ".github/dependabot.yml", &same_indent);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조: 같은 들여쓰기 시퀀스라도 필수 그룹 항목이 빠지면 여전히 거부한다.
        let missing = same_indent.replace("        - \"md-5\"\n", "");
        write(&tree.root, ".github/dependabot.yml", &missing);
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["rustcrypto-digest", "없음"]),
            "missing md-5 in same-indent patterns must fail: {errs:?}"
        );

        // 음성 대조: 같은 들여쓰기 시퀀스의 빈 패턴 항목은 계속 거부한다.
        let empty = same_indent.replace("        - \"md-5\"\n", "        - \"\"\n");
        write(&tree.root, ".github/dependabot.yml", &empty);
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["빈 `patterns` 항목"]),
            "empty pattern in same-indent sequence must fail: {errs:?}"
        );

        write(&tree.root, ".github/dependabot.yml", base_dep);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1001_cargo_config_in_previously_skipped_dirs_scanned() {
        let tree = valid_tree("cargo_cfg_skip_1001");
        for rel in [
            "build/.cargo/config.toml",
            ".lake/.cargo/config.toml",
            ".klaw-bin/.cargo/config.toml",
            "crates/a/.klaw-bin/.cargo/config.toml",
        ] {
            write(
                &tree.root,
                rel,
                "[source.crates-io]\nreplace-with = \"vendored\"\n[source.vendored]\ndirectory = \"vendor\"\n",
            );
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["config allowlist"]),
                "cargo config under previously skipped dir `{rel}` must fail closed: {errs:?}"
            );
            let p = tree.root.join(rel);
            fs::remove_file(&p).unwrap();
            if let Some(parent) = p.parent() {
                let _ = fs::remove_dir_all(parent);
            }
        }

        // 양성 대조: 해당 디렉터리에 .cargo 설정이 없으면 통과한다.
        write(&tree.root, "build/README.md", "harmless\n");
        write(&tree.root, ".klaw-bin/tool.txt", "harmless\n");
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        let _ = fs::remove_dir_all(tree.root.join("build"));
        let _ = fs::remove_dir_all(tree.root.join(".klaw-bin"));
        let _ = fs::remove_dir_all(tree.root.join(".lake"));
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn inv10_issue1001_crates_symlink_member_rejected() {
        let tree = valid_tree("crates_symlink_1001");
        let outside = tree.root.join("outside_member");
        fs::create_dir_all(&outside).unwrap();
        write(&outside, "Cargo.toml", &member_manifest("klaw-extra", ""));
        std::os::unix::fs::symlink(&outside, tree.root.join("crates/klaw-extra")).unwrap();
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/ 항목", "klaw-extra", "심볼릭 링크"]),
            "symlink directory under crates/ must be rejected: {errs:?}"
        );
        // 음성 대조: 심볼릭 링크를 제거하면 통과한다.
        fs::remove_file(tree.root.join("crates/klaw-extra")).unwrap();
        fs::remove_dir_all(&outside).unwrap();
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1155_wildcard_equivalent_version_reqs_rejected() {
        for bad in [
            ">=0",
            ">=0.0.0",
            ">0.0.0",
            "<999999",
            ">=1",
            ">=1, <999999",
            "0",
            "^0",
        ] {
            assert!(is_wildcard_version_req(bad), "{bad} must be rejected");
        }
        for good in [
            "1",
            "0.14",
            "^1.2",
            "~1.2.3",
            "=1.2.3",
            ">=1, <2",
            ">=0.14, <0.15",
        ] {
            assert!(!is_wildcard_version_req(good), "{good} must pass");
        }
        let tree = valid_tree("wildcard_equiv_1155");
        write(
            &tree.root,
            "Cargo.toml",
            &root_manifest().replace("version = \"1\"", "version = \">=0\""),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["와일드카드"]), "{errs:?}");
    }

    #[test]
    fn inv10_issue1155_flow_anchor_alias_rejected() {
        let tree = valid_tree("flow_anchor_1155");
        write(
            &tree.root,
            ".github/workflows/ci.yml",
            &format!(
                "name: CI\nos: [&a pull_request_target]\non: [*a]\npermissions:\n  contents: read\njobs:\n  check:\n    runs-on: ubuntu-24.04\n    steps:\n      - uses: actions/checkout@{CHECKOUT_SHA}\n"
            ),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["앵커"]), "{errs:?}");
        // 양성 대조: 정준 워크플로는 통과한다.
        write(&tree.root, ".github/workflows/ci.yml", &valid_ci_yml());
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1155_registry_dep_missing_from_lock_and_pin_deviation() {
        let tree = valid_tree("lock_missing_1155");
        let deps = "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\nitoa = \"1\"\n";
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", deps),
        );
        write(
            &tree.root,
            "crates/b/Cargo.toml",
            &member_manifest("b", deps),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["itoa", "Cargo.lock 에 없음"]), "{errs:?}");

        // workspace 핀 이탈 직접 선언.
        let tree = valid_tree("pin_deviation_1155");
        let deps = "klaw-xml.workspace = true\nserde_json = \"2\"\nregex.workspace = true\n";
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", deps),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["serde_json", "핀 이탈"]), "{errs:?}");
    }

    #[test]
    fn inv10_issue1155_target_path_escape_and_auto_discovery() {
        let tree = valid_tree("target_escape_1155");
        let deps =
            "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\n";
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", deps)
                .replace("path = \"src/main.rs\"", "path = \"../../outside.rs\""),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["멤버 디렉터리 밖"]), "{errs:?}");

        let tree = valid_tree("autoexamples_1155");
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", deps).replace(
                "autobins = false\n",
                "autobins = false\nautoexamples = true\nbuild = \"../../evil-build.rs\"\n",
            ),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["autoexamples = true"]), "{errs:?}");
        assert!(has_err(&errs, &["package.build"]), "{errs:?}");

        // 인라인 타깃 배열의 멤버 밖 path.
        let tree = valid_tree("inline_target_1155");
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", deps).replace(
                "[[bin]]\nname = \"a\"\npath = \"src/main.rs\"\n",
                "test = [{ name = \"t\", path = \"../outside.rs\" }]\n",
            ),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["인라인 타깃"]), "{errs:?}");
    }

    #[test]
    fn inv10_issue1155_unused_workspace_git_dep_rejected() {
        let tree = valid_tree("unused_ws_git_1155");
        write(
            &tree.root,
            "Cargo.toml",
            &root_manifest().replace(
                "[profile.release]",
                "unused-git = { git = \"https://example.invalid/repo\", tag = \"\" }\n\n[profile.release]",
            ),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["unused-git", "사용하지 않음"]), "{errs:?}");
        assert!(has_err(&errs, &["unused-git", "비어 있음"]), "{errs:?}");
    }
    #[test]
    fn inv10_issue1155_anchor_apostrophe_desync_rejected() {
        // plain scalar 내부 아포스트로피가 따옴표 상태를 열어 뒤 앵커를 가리면 안 된다.
        assert!(has_yaml_anchor_token("os: [don't, &a pull_request_target]"));
        assert!(has_yaml_anchor_token("on: [*a]"));
        assert!(has_yaml_anchor_token(
            "os: [say\"hi, &a pull_request_target]"
        ));
        // 양성 대조: 스칼라 시작 위치의 따옴표 안 앵커 모양은 앵커가 아니다.
        assert!(!has_yaml_anchor_token("name: \"&a not an anchor\""));
        assert!(!has_yaml_anchor_token("- '&a not an anchor'"));
        assert!(!has_yaml_anchor_token("name: 'it''s &a not an anchor'"));
        assert!(!has_yaml_anchor_token("name: don't"));

        let tree = valid_tree("anchor_desync_1155");
        write(
            &tree.root,
            ".github/workflows/ci.yml",
            &format!(
                "name: CI\nos: [don't, &a pull_request_target]\non: [*a]\npermissions:\n  contents: read\njobs:\n  check:\n    runs-on: ubuntu-24.04\n    steps:\n      - uses: actions/checkout@{CHECKOUT_SHA}\n"
            ),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["앵커"]), "{errs:?}");
        // 양성 대조: 정준 워크플로는 통과한다.
        write(&tree.root, ".github/workflows/ci.yml", &valid_ci_yml());
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1155_rename_pin_bypass_and_lock_version_mismatch_rejected() {
        // 요구 범위 판정 단위 대조.
        assert!(lock_version_satisfies_req("1", "1.0.157"));
        assert!(!lock_version_satisfies_req("2", "1.0.157"));
        assert!(lock_version_satisfies_req("0.14", "0.14.5"));
        assert!(!lock_version_satisfies_req("0.14", "0.15.0"));
        assert!(!lock_version_satisfies_req("~1.2", "1.3.0"));
        assert!(lock_version_satisfies_req(">=1, <2", "1.5.0"));
        assert!(!lock_version_satisfies_req(">=1, <2", "2.0.0"));

        // rename 으로 workspace 핀(serde_json = "1")을 우회하고 lock 1.x 와 어긋난 "2" 를 선언.
        let tree = valid_tree("rename_bypass_1155");
        let deps = "klaw-xml.workspace = true\nsj = { package = \"serde_json\", version = \"2\" }\nregex.workspace = true\n";
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", deps),
        );
        write(
            &tree.root,
            "crates/b/Cargo.toml",
            &member_manifest("b", deps),
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["sj", "serde_json", "핀 이탈"]), "{errs:?}");
        assert!(
            has_err(&errs, &["serde_json", "Cargo.lock 버전", "만족하지 않음"]),
            "{errs:?}"
        );

        // 핀이 없는 패키지도 lock 버전이 요구 범위를 벗어나면 거부한다.
        let tree = valid_tree("lock_version_mismatch_1155");
        write(
            &tree.root,
            "Cargo.lock",
            &format!(
                "{}\n[[package]]\nname = \"itoa\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
                lockfile()
            ),
        );
        let deps = "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\nitoa = \"2\"\n";
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", deps),
        );
        write(
            &tree.root,
            "crates/b/Cargo.toml",
            &member_manifest("b", deps),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["itoa", "Cargo.lock 버전", "만족하지 않음"]),
            "{errs:?}"
        );

        // 양성 대조: 핀이 없는 패키지의 rename 이 lock 버전과 맞으면 통과한다.
        let deps = "klaw-xml.workspace = true\nserde_json.workspace = true\nregex.workspace = true\nit = { package = \"itoa\", version = \"1\" }\n";
        write(
            &tree.root,
            "crates/a/Cargo.toml",
            &member_manifest("a", deps),
        );
        write(
            &tree.root,
            "crates/b/Cargo.toml",
            &member_manifest("b", deps),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn inv10_issue1155_target_path_symlink_escape_rejected() {
        // src/ 디렉터리 자체가 멤버 밖을 가리키는 심볼릭 링크.
        let tree = valid_tree("target_symlink_dir_1155");
        let outside = tree.root.join("outside_src");
        fs::create_dir_all(&outside).unwrap();
        write(&outside, "main.rs", "fn main() {}\n");
        std::os::unix::fs::symlink(&outside, tree.root.join("crates/a/src")).unwrap();
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/a", "멤버 디렉터리 밖"]),
            "symlinked src/ must be rejected: {errs:?}"
        );
        // 양성 대조: 실제 src/main.rs 가 멤버 안에 있으면 통과한다.
        fs::remove_file(tree.root.join("crates/a/src")).unwrap();
        write(&tree.root, "crates/a/src/main.rs", "fn main() {}\n");
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // src/main.rs 파일 자체가 멤버 밖을 가리키는 심볼릭 링크.
        let tree = valid_tree("target_symlink_file_1155");
        let outside_file = tree.root.join("outside_main.rs");
        write(&tree.root, "outside_main.rs", "fn main() {}\n");
        fs::create_dir_all(tree.root.join("crates/a/src")).unwrap();
        std::os::unix::fs::symlink(&outside_file, tree.root.join("crates/a/src/main.rs")).unwrap();
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/a", "멤버 디렉터리 밖"]),
            "symlinked src/main.rs must be rejected: {errs:?}"
        );
    }

    #[test]
    fn inv10_issue1155_wildcard_boundary_overflow_fail_closed() {
        // 경계 +1 이 오버플로하는 범위는 패닉 없이 거부한다.
        for bad in [
            ">=0.18446744073709551615, <1",
            ">=18446744073709551615, <18446744073709551615.0.1",
            ">=0.0.18446744073709551615, <0.1",
        ] {
            assert!(is_wildcard_version_req(bad), "{bad} must be rejected");
        }
        // 양성 대조: 정상 범위는 통과한다.
        for good in [">=1, <2", ">=0.14, <0.15", ">=0.0.3, <0.0.4"] {
            assert!(!is_wildcard_version_req(good), "{good} must pass");
        }
    }

    #[test]
    fn inv10_issue1155_repos_lock_matching_entry_required() {
        // 음성 대조: 유효한 JSON 이지만 URL 매칭 항목이 없으면 정책 우회이므로 fail-closed 로 거부한다.
        for (label, body) in [
            ("empty repos object", "{\"repos\": {}}\n".to_string()),
            (
                "unrelated repository only",
                format!(
                    "{{\"repos\": {{\"other\": {{\"url\": \"https://github.com/klaw-lean4/other.git\", \"tag\": \"v0.1.0\", \"rev\": \"{GIT_SHA}\"}}}}}}\n"
                ),
            ),
            ("missing repos object", "{}\n".to_string()),
            ("repos is not an object", "{\"repos\": []}\n".to_string()),
        ] {
            let tree = valid_tree("repos_match_1155");
            write(&tree.root, "repos.lock.json", &body);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["repos.lock.json", "klaw-ingest", "없음"]),
                "repos.lock.json probe `{label}` must fail closed: {errs:?}"
            );
        }

        // 양성 대조: URL 매칭 항목이 있으면 통과하고, 무관한 추가 항목은 무시한다.
        let tree = valid_tree("repos_match_ok_1155");
        let with_unrelated = format!(
            "{{\n  \"schema\": 1,\n  \"repos\": {{\n    \"other\": {{\"url\": \"https://github.com/klaw-lean4/other.git\", \"tag\": \"v9.9.9\", \"rev\": \"{}\"}},\n    \"klaw-ingest\": {{\"url\": \"{GIT_URL}.git\", \"tag\": \"v0.1.0\", \"rev\": \"{GIT_SHA}\", \"bins\": [\"klaw-xml\"]}}\n  }}\n}}\n",
            "b".repeat(40)
        );
        write(&tree.root, "repos.lock.json", &with_unrelated);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        write(&tree.root, "repos.lock.json", &repos_lock());
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1155_dependabot_auto_merge_token_boundary() {
        let base_dep = valid_dependabot_yml();

        // 음성 대조: 실제 자동 병합 설정/패턴(정확한 토큰)은 계속 거부한다.
        let anchored = [
            (
                "key auto-merge",
                format!("{base_dep}    auto-merge: true\n"),
                "자동 병합",
            ),
            (
                "key automerge",
                format!("{base_dep}    automerge: true\n"),
                "자동 병합",
            ),
            (
                "quoted auto-merge key",
                format!("{base_dep}    \"auto-merge\": true\n"),
                "자동 병합",
            ),
            (
                "exact auto-merge pattern",
                base_dep.replace(
                    "          - \"md-5\"\n",
                    "          - \"md-5\"\n          - \"auto-merge\"\n",
                ),
                "자동 병합",
            ),
            (
                "auto-merge glob pattern",
                base_dep.replace(
                    "        patterns:\n          - \"sha2\"\n          - \"md-5\"",
                    "        patterns: [\"sha2\", \"md-5\", \"auto-merge*\"]",
                ),
                "자동 병합",
            ),
        ];
        for (label, mutated, needle) in anchored {
            let tree = valid_tree("dep_auto_merge_neg_1155");
            write(&tree.root, ".github/dependabot.yml", &mutated);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &[needle]),
                "dependabot auto-merge probe `{label}` must fail with `{needle}`: {errs:?}"
            );
        }

        // 양성 대조: auto-merge 를 이름 일부로만 담은 무관한 패턴/그룹은 허용한다.
        let tree = valid_tree("dep_auto_merge_pos_1155");
        let helper_patterns = base_dep.replace(
            "          - \"md-5\"\n",
            "          - \"md-5\"\n          - \"auto-merge-helper\"\n          - \"automerge-helper\"\n",
        );
        write(&tree.root, ".github/dependabot.yml", &helper_patterns);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        let helper_group = base_dep.replace(
            "      rustcrypto-digest:\n        patterns:\n          - \"sha2\"\n          - \"md-5\"\n",
            "      rustcrypto-digest:\n        patterns:\n          - \"sha2\"\n          - \"md-5\"\n      auto-merge-helper:\n        patterns:\n          - \"auto-merge-helper\"\n",
        );
        write(&tree.root, ".github/dependabot.yml", &helper_group);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    fn write_valid_emit_stub(root: &Path) {
        let manifest = concat!(
            "[package]\nname = \"klaw-emit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            "rust-version = \"1.100\"\npublish = false\ndescription = \"test emit crate\"\n",
            "license = \"Apache-2.0\"\nautobins = false\n\n",
            "[lib]\npath = \"src/lib.rs\"\n",
        );
        write(root, "crates/klaw-emit/Cargo.toml", manifest);
        write(
            root,
            "crates/klaw-emit/src/lib.rs",
            concat!(
                "pub fn cow_lt<'a>(s: &'a str) -> std::borrow::Cow<'_, str> { s.into() }\n",
                "const LAKEFILE: &str = \"name = \\\"klawc\\\"\\ndefaultTargets = [\\\"KLawC\\\"]\\n\\n[leanOptions]\\nautoImplicit = true\\nlinter.all = false\\nlinter.constructorNameAsVariable = true\\nlinter.deprecated = true\\nlinter.missingDocs = false\\nlinter.suspiciousUnexpanderPatterns = true\\nlinter.unusedVariables = true\\nrelaxedAutoImplicit = true\\nwarningAsError = false\\n\\n[[lean_lib]]\\nname = \\\"KLawC\\\"\\ndefaultFacets = [\\\"leanArts\\\"]\\n\";\n",
                "const TOOLCHAIN: &str = \"leanprover/lean4:v4.35.0\\n\";\n",
                "const LAKE_MANIFEST: &str = \"{\\\"version\\\": \\\"1.3.0\\\",\\n \\\"packagesDir\\\": \\\".lake/packages\\\",\\n \\\"packages\\\": [],\\n \\\"name\\\": \\\"klawc\\\",\\n \\\"lakeDir\\\": \\\".lake\\\",\\n \\\"fixedToolchain\\\": true}\\n\";\n",
                "#[cfg(test)]\nmod tests {\n    const TOOLCHAIN: &str = \"ignored-in-cfg-test\";\n}\n",
            ),
        );
    }

    #[test]
    fn inv10_issue921_lake_fixed_toolchain_and_duplicate_key_guards() {
        let tree = valid_tree("lake_fixed_tc_921");
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 1: fixedToolchain: false (기존 저장소 상태) 거부.
        for proj in ["lean", "pilot"] {
            let pkg = if proj == "lean" { "klawc" } else { "klaw" };
            for bad_val in ["false", "\"true\"", "1", "null"] {
                write(
                    &tree.root,
                    &format!("{proj}/lake-manifest.json"),
                    &format!(
                        "{{\"version\": \"1.3.0\", \"packagesDir\": \".lake/packages\", \"packages\": [], \"name\": \"{pkg}\", \"lakeDir\": \".lake\", \"fixedToolchain\": {bad_val}}}\n"
                    ),
                );
                let errs = check_root(&tree.root);
                assert!(
                    has_err(&errs, &[&format!("{proj}/lake-manifest.json"), "fixedToolchain"]),
                    "{proj} fixedToolchain={bad_val} must fail: {errs:?}"
                );
            }
            // 음성 대조 2: JSON 중복 키 및 유니코드 이스케이프 중복 키(`fixed\u0054oolchain`) 우회 거부.
            for dup_json in [
                format!(
                    "{{\"version\": \"1.3.0\", \"packagesDir\": \".lake/packages\", \"packages\": [], \"name\": \"{pkg}\", \"lakeDir\": \".lake\", \"fixedToolchain\": false, \"fixedToolchain\": true}}\n"
                ),
                format!(
                    "{{\"version\": \"1.3.0\", \"packagesDir\": \".lake/packages\", \"packages\": [], \"name\": \"{pkg}\", \"lakeDir\": \".lake\", \"fixedToolchain\": false, \"fixed\\u0054oolchain\": true}}\n"
                ),
            ] {
                write(&tree.root, &format!("{proj}/lake-manifest.json"), &dup_json);
                let errs = check_root(&tree.root);
                assert!(
                    has_err(&errs, &[&format!("{proj}/lake-manifest.json"), "중복 키", "fixedToolchain"]),
                    "{proj} duplicate fixedToolchain key must fail: {errs:?}"
                );
            }
            // 양성 복원
            write(
                &tree.root,
                &format!("{proj}/lake-manifest.json"),
                &format!(
                    "{{\"version\": \"1.3.0\",\n \"packagesDir\": \".lake/packages\",\n \"packages\": [],\n \"name\": \"{pkg}\",\n \"lakeDir\": \".lake\",\n \"fixedToolchain\": true}}\n"
                ),
            );
            assert_eq!(check_root(&tree.root), Vec::<String>::new());
        }
    }

    #[test]
    fn inv10_issue921_lake_toolchain_tag_shadow_and_packages_pinning() {
        let tree = valid_tree("lake_tc_pkgs_921");

        // 음성 대조 1: 가변 채널·접두사 누락·프리릴리스·2/4분절·빈 분절·선행 0·다중 줄 툴체인은
        // parity 비교로 우회 통과하지 못하고 태그 형식 검증 자체("정확 릴리스 태그 1줄")에서 거부되어야 한다.
        for pos_tc in [
            "leanprover/lean4:v4.35.0",
            "leanprover/lean4:v0.0.0",
            "leanprover/lean4:v10.20.300",
        ] {
            assert!(
                is_pinned_lean_toolchain(pos_tc),
                "valid pinned toolchain {pos_tc:?} must be accepted"
            );
        }
        for bad_tc in [
            "v4.35.0\n",
            "leanprover/lean4:stable\n",
            "leanprover/lean4:nightly-2026-01-01\n",
            "leanprover/lean4:v4.35.0-rc1\n",
            "leanprover/lean4:4.35.0\n",
            "leanprover/lean4:v4.35\n",
            "leanprover/lean4:v4.35.0.1\n",
            "leanprover/lean4:v4..0\n",
            "leanprover/lean4:v.35.0\n",
            "leanprover/lean4:v4.35.\n",
            "leanprover/lean4:v04.35.0\n",
            "leanprover/lean4:v4.035.0\n",
            "leanprover/lean4:v4.35.00\n",
            "leanprover/lean4:v4.35.0\n\n",
            " leanprover/lean4:v4.35.0\n",
        ] {
            write(&tree.root, "pilot/lean-toolchain", bad_tc);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["pilot/lean-toolchain", "정확 릴리스 태그 1줄"]),
                "bad toolchain {bad_tc:?} must fail pinned-tag validation: {errs:?}"
            );
        }
        // 세 곳(lean/, pilot/, klaw-emit TOOLCHAIN)이 동시에 잘못된 태그(v04.35.0, v4.35, v4..0)여도 거부해야 한다.
        let orig_emit_tc =
            fs::read_to_string(tree.root.join("crates/klaw-emit/src/lib.rs")).unwrap();
        for bad_ver in ["v04.35.0", "v4.35", "v4..0"] {
            let tc_line = format!("leanprover/lean4:{bad_ver}\n");
            write(&tree.root, "lean/lean-toolchain", &tc_line);
            write(&tree.root, "pilot/lean-toolchain", &tc_line);
            write(
                &tree.root,
                "crates/klaw-emit/src/lib.rs",
                &orig_emit_tc.replace("v4.35.0", bad_ver),
            );
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["lean/lean-toolchain", "정확 릴리스 태그 1줄"])
                    && has_err(&errs, &["pilot/lean-toolchain", "정확 릴리스 태그 1줄"]),
                "3-way simultaneous bad semver {bad_ver:?} must still fail: {errs:?}"
            );
        }
        write(
            &tree.root,
            "lean/lean-toolchain",
            "leanprover/lean4:v4.35.0\n",
        );
        write(
            &tree.root,
            "pilot/lean-toolchain",
            "leanprover/lean4:v4.35.0\n",
        );
        write(&tree.root, "crates/klaw-emit/src/lib.rs", &orig_emit_tc);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 2: lean/ 과 pilot/ 의 버전 불일치 거부.
        write(&tree.root, "pilot/lean-toolchain", "leanprover/lean4:v4.34.0\n");
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["lean/lean-toolchain", "pilot/lean-toolchain", "다름"]),
            "divergent lean vs pilot toolchain must fail: {errs:?}"
        );
        write(&tree.root, "pilot/lean-toolchain", "leanprover/lean4:v4.35.0\n");
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 3: 그늘 설정(lakefile.lean) 및 여분 루트 lean-toolchain 거부.
        write(&tree.root, "lean/lakefile.lean", "-- shadow\n");
        assert!(has_err(&check_root(&tree.root), &["lean/lakefile.lean", "그늘"]));
        fs::remove_file(tree.root.join("lean/lakefile.lean")).unwrap();

        write(&tree.root, "lean-toolchain", "leanprover/lean4:v4.35.0\n");
        assert!(has_err(&check_root(&tree.root), &["lean-toolchain", "허용되지 않은 위치"]));
        fs::remove_file(tree.root.join("lean-toolchain")).unwrap();
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 4: packages 의 path 출처·비-40자 rev·가변 inputRev·미선언 패키지 거부,
        // 양성 대조: [[require]] 와 40자 소문자 커밋 SHA 로 잠긴 git 패키지는 통과.
        let sha40 = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
        write(
            &tree.root,
            "pilot/lakefile.toml",
            &format!(
                "name = \"klaw\"\ndefaultTargets = [\"KLaw\"]\n\n[leanOptions]\nautoImplicit = true\nlinter.all = false\nlinter.constructorNameAsVariable = true\nlinter.deprecated = true\nlinter.missingDocs = false\nlinter.suspiciousUnexpanderPatterns = true\nlinter.unusedVariables = true\nrelaxedAutoImplicit = true\nwarningAsError = false\n\n[[lean_lib]]\nname = \"KLaw\"\n\n[[require]]\nname = \"std\"\ngit = \"https://github.com/leanprover/std4\"\nrev = \"{sha40}\"\n"
            ),
        );
        // 잠금 누락(빈 packages) 거부
        assert!(has_err(
            &check_root(&tree.root),
            &["pilot/lakefile.toml", "std", "packages"]
        ));
        // path 타입 거부
        write(
            &tree.root,
            "pilot/lake-manifest.json",
            "{\"version\": \"1.3.0\", \"packagesDir\": \".lake/packages\", \"packages\": [{\"type\": \"path\", \"name\": \"std\", \"dir\": \"../std\"}], \"name\": \"klaw\", \"lakeDir\": \".lake\", \"fixedToolchain\": true}\n",
        );
        assert!(has_err(&check_root(&tree.root), &["pilot/lake-manifest.json", "std", "\"git\""]));
        // 짧은 rev 및 가변 브랜치 inputRev 거부
        write(
            &tree.root,
            "pilot/lake-manifest.json",
            "{\"version\": \"1.3.0\", \"packagesDir\": \".lake/packages\", \"packages\": [{\"type\": \"git\", \"name\": \"std\", \"url\": \"https://github.com/leanprover/std4\", \"rev\": \"a1b2c3d\", \"inputRev\": \"main\"}], \"name\": \"klaw\", \"lakeDir\": \".lake\", \"fixedToolchain\": true}\n",
        );
        let errs = check_root(&tree.root);
        assert!(has_err(&errs, &["pilot/lake-manifest.json", "40자 소문자 커밋 SHA"]));
        assert!(has_err(&errs, &["pilot/lake-manifest.json", "inputRev"]));

        // 양성 대조: 40자 소문자 SHA + 태그 inputRev 고정 시 통과
        write(
            &tree.root,
            "pilot/lake-manifest.json",
            &format!(
                "{{\"version\": \"1.3.0\", \"packagesDir\": \".lake/packages\", \"packages\": [{{\"type\": \"git\", \"name\": \"std\", \"url\": \"https://github.com/leanprover/std4\", \"rev\": \"{sha40}\", \"inputRev\": \"v4.35.0\"}}], \"name\": \"klaw\", \"lakeDir\": \".lake\", \"fixedToolchain\": true}}\n"
            ),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue921_lake_lean_options_pinned() {
        let tree = valid_tree("lake_lean_options_921");
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        let lean_lf = format!(
            "name = \"klawc\"\ndefaultTargets = [\"KLawC\"]\n\n{LAKE_LEAN_OPTIONS_BLOCK}[[lean_lib]]\nname = \"KLawC\"\n"
        );
        let pilot_lf = format!(
            "name = \"klaw\"\ndefaultTargets = [\"KLaw\"]\n\n{LAKE_LEAN_OPTIONS_BLOCK}[[lean_lib]]\nname = \"KLaw\"\n"
        );
        let emit_orig = fs::read_to_string(tree.root.join("crates/klaw-emit/src/lib.rs")).unwrap();

        // 음성 대조 1: [leanOptions] 표 누락은 lean/·pilot/ 모두에서 거부되고 복원하면 통과.
        for (proj, path, lf) in [
            ("lean", "lean/lakefile.toml", &lean_lf),
            ("pilot", "pilot/lakefile.toml", &pilot_lf),
        ] {
            let no_opts = lf.replace(LAKE_LEAN_OPTIONS_BLOCK, "");
            write(&tree.root, path, &no_opts);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &[&format!("{proj}/lakefile.toml"), "[leanOptions]", "없음"]),
                "{proj} missing [leanOptions] must fail: {errs:?}"
            );
            write(&tree.root, path, lf);
            assert_eq!(check_root(&tree.root), Vec::<String>::new());
        }

        // 음성 대조 2: 고정값 변경(불리언 반전)·비불리언 값·키 누락 거부.
        for bad in [
            ("warningAsError = true", "warningAsError"),
            ("warningAsError = \"false\"", "warningAsError"),
            ("linter.unusedVariables = false", "linter.unusedVariables"),
        ] {
            let good = if bad.0.starts_with("warningAsError") {
                "warningAsError = false"
            } else {
                "linter.unusedVariables = true"
            };
            write(
                &tree.root,
                "lean/lakefile.toml",
                &lean_lf.replace(good, bad.0),
            );
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["lean/lakefile.toml", "[leanOptions]", bad.1, "불리언"]),
                "lean leanOptions {} must fail: {errs:?}",
                bad.0
            );
            write(&tree.root, "lean/lakefile.toml", &lean_lf);
            assert_eq!(check_root(&tree.root), Vec::<String>::new());
        }
        write(
            &tree.root,
            "pilot/lakefile.toml",
            &pilot_lf.replace("linter.missingDocs = false\n", ""),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(
                &errs,
                &["pilot/lakefile.toml", "[leanOptions]", "linter.missingDocs", "고정값이 없음"]
            ),
            "pilot leanOptions missing key must fail: {errs:?}"
        );
        write(&tree.root, "pilot/lakefile.toml", &pilot_lf);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 3: 목록에 없는 키는 lean/·pilot/·klaw-emit 상수를 3중으로
        // 같게 바꿔도 allowlist 가 거부한다(동기화된 새 옵션의 우회 추가 금지).
        let extra_key = "linter.extra = true\n";
        let lean_extra = lean_lf.replace("linter.deprecated = true\n", &format!("linter.deprecated = true\n{extra_key}"));
        let pilot_extra = pilot_lf.replace("linter.deprecated = true\n", &format!("linter.deprecated = true\n{extra_key}"));
        write(&tree.root, "lean/lakefile.toml", &lean_extra);
        write(&tree.root, "pilot/lakefile.toml", &pilot_extra);
        let needle = "linter.deprecated = true\\nlinter.missingDocs";
        assert!(emit_orig.contains(needle), "emit stub escaped needle missing");
        write(
            &tree.root,
            "crates/klaw-emit/src/lib.rs",
            &emit_orig.replace(needle, "linter.deprecated = true\\nlinter.extra = true\\nlinter.missingDocs"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["lean/lakefile.toml", "[leanOptions]", "허용되지 않은 키", "linter.extra"])
                && has_err(&errs, &["pilot/lakefile.toml", "[leanOptions]", "허용되지 않은 키", "linter.extra"]),
            "synced extra leanOptions key must fail allowlist in both projects: {errs:?}"
        );
        write(&tree.root, "lean/lakefile.toml", &lean_lf);
        write(&tree.root, "pilot/lakefile.toml", &pilot_lf);
        write(&tree.root, "crates/klaw-emit/src/lib.rs", &emit_orig);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 4: 대상별 leanOptions 덮어쓰기와 [lean_lib.leanOptions] 그늘 표 거부.
        let lib_override = pilot_lf.replace(
            "[[lean_lib]]\nname = \"KLaw\"\n",
            "[[lean_lib]]\nname = \"KLaw\"\nleanOptions = { warningAsError = true }\n",
        );
        write(&tree.root, "pilot/lakefile.toml", &lib_override);
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["pilot/lakefile.toml", "leanOptions", "대상별"]),
            "per-target leanOptions override must fail: {errs:?}"
        );
        write(
            &tree.root,
            "pilot/lakefile.toml",
            &format!("{pilot_lf}\n[lean_lib.leanOptions]\nwarningAsError = true\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["pilot/lakefile.toml", "허용되지 않은 표", "lean_lib.leanOptions"]),
            "shadow [lean_lib.leanOptions] table must fail: {errs:?}"
        );
        write(&tree.root, "pilot/lakefile.toml", &pilot_lf);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 4b (P1..P4 우회 차단):
        // P1: [[lean_lib]] 점 키(`leanOptions.warningAsError = true`) — pilot 단독 및 lean+emit 동기화 모두 거부.
        let lib_dotted_pilot = pilot_lf.replace(
            "[[lean_lib]]\nname = \"KLaw\"\n",
            "[[lean_lib]]\nname = \"KLaw\"\nleanOptions.warningAsError = true\n",
        );
        write(&tree.root, "pilot/lakefile.toml", &lib_dotted_pilot);
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["pilot/lakefile.toml", "leanOptions.warningAsError", "대상별"]),
            "P1 dotted leanOptions in [[lean_lib]] must fail: {errs:?}"
        );
        write(&tree.root, "pilot/lakefile.toml", &pilot_lf);

        let lib_dotted_lean = lean_lf.replace(
            "[[lean_lib]]\nname = \"KLawC\"\n",
            "[[lean_lib]]\nname = \"KLawC\"\nleanOptions.warningAsError = true\n",
        );
        let emit_dotted = emit_orig.replace(
            "[[lean_lib]]\\nname = \\\"KLawC\\\"",
            "[[lean_lib]]\\nname = \\\"KLawC\\\"\\nleanOptions.warningAsError = true",
        );
        write(&tree.root, "lean/lakefile.toml", &lib_dotted_lean);
        write(&tree.root, "crates/klaw-emit/src/lib.rs", &emit_dotted);
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["lean/lakefile.toml", "leanOptions.warningAsError", "대상별"]),
            "P1 synced lean+emit dotted leanOptions must fail: {errs:?}"
        );
        write(&tree.root, "lean/lakefile.toml", &lean_lf);
        write(&tree.root, "crates/klaw-emit/src/lib.rs", &emit_orig);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // P2: 최상위(doc.top) 및 [[lean_lib]] 의 `moreLeanArgs = ["-DwarningAsError=true"]` 우회 거부.
        write(
            &tree.root,
            "pilot/lakefile.toml",
            &format!("moreLeanArgs = [\"-DwarningAsError=true\"]\n{pilot_lf}"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["pilot/lakefile.toml", "허용되지 않은 최상위 키", "moreLeanArgs"]),
            "P2 top-level moreLeanArgs must fail allowlist: {errs:?}"
        );
        write(
            &tree.root,
            "pilot/lakefile.toml",
            &pilot_lf.replace(
                "[[lean_lib]]\nname = \"KLaw\"\n",
                "[[lean_lib]]\nname = \"KLaw\"\nmoreLeanArgs = [\"-DwarningAsError=true\"]\n",
            ),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["pilot/lakefile.toml", "[[lean_lib]]", "허용되지 않은 키", "moreLeanArgs"]),
            "P2 [[lean_lib]] moreLeanArgs must fail allowlist: {errs:?}"
        );

        // [[lean_lib]] 의 잘못된 defaultFacets 값 거부 + 허용된 ["leanArts"] 양성 대조.
        write(
            &tree.root,
            "pilot/lakefile.toml",
            &pilot_lf.replace(
                "[[lean_lib]]\nname = \"KLaw\"\n",
                "[[lean_lib]]\nname = \"KLaw\"\ndefaultFacets = [\"o\"]\n",
            ),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["pilot/lakefile.toml", "defaultFacets", "leanArts"]),
            "invalid defaultFacets in [[lean_lib]] must fail: {errs:?}"
        );
        write(
            &tree.root,
            "pilot/lakefile.toml",
            &pilot_lf.replace(
                "[[lean_lib]]\nname = \"KLaw\"\n",
                "[[lean_lib]]\nname = \"KLaw\"\ndefaultFacets = [\"leanArts\"]\n",
            ),
        );
        assert_eq!(
            check_root(&tree.root),
            Vec::<String>::new(),
            "allowed defaultFacets = [\"leanArts\"] must pass"
        );

        // P3: [[lean_exe]] (및 [[extern_lib]]) 배열 표제 우회 거부.
        write(
            &tree.root,
            "pilot/lakefile.toml",
            &format!("{pilot_lf}\n[[lean_exe]]\nname = \"Runner\"\nleanOptions = {{ warningAsError = true }}\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["pilot/lakefile.toml", "허용되지 않은 배열 표제", "[[lean_exe]]"]),
            "P3 [[lean_exe]] array header must fail allowlist: {errs:?}"
        );

        // P4: [[lean_lib.leanOptions]] Array LeanOption `{ name, value }` 표제 우회 거부.
        write(
            &tree.root,
            "pilot/lakefile.toml",
            &format!("{pilot_lf}\n[[lean_lib.leanOptions]]\nname = \"warningAsError\"\nvalue = true\n"),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["pilot/lakefile.toml", "허용되지 않은 배열 표제", "[[lean_lib.leanOptions]]"]),
            "P4 [[lean_lib.leanOptions]] array header must fail allowlist: {errs:?}"
        );
        write(&tree.root, "pilot/lakefile.toml", &pilot_lf);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 5: klaw-emit LAKEFILE 상수에서 [leanOptions] 만 빼면 3중 정합이 거부.
        let escaped_block = "[leanOptions]\\nautoImplicit = true\\nlinter.all = false\\nlinter.constructorNameAsVariable = true\\nlinter.deprecated = true\\nlinter.missingDocs = false\\nlinter.suspiciousUnexpanderPatterns = true\\nlinter.unusedVariables = true\\nrelaxedAutoImplicit = true\\nwarningAsError = false\\n\\n";
        assert!(emit_orig.contains(escaped_block), "emit stub escaped leanOptions missing");
        write(
            &tree.root,
            "crates/klaw-emit/src/lib.rs",
            &emit_orig.replace(escaped_block, ""),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/klaw-emit/src/lib.rs", "LAKEFILE"]),
            "emit LAKEFILE without leanOptions must fail parity: {errs:?}"
        );
        write(&tree.root, "crates/klaw-emit/src/lib.rs", &emit_orig);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue921_emit_constants_parity_and_symlink_fail_closed() {
        let tree = valid_tree("lake_emit_parity_921");
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 1: klaw-emit LAKE_MANIFEST 의 fixedToolchain: false 발산 거부.
        let orig_emit = fs::read_to_string(tree.root.join("crates/klaw-emit/src/lib.rs")).unwrap();
        write(
            &tree.root,
            "crates/klaw-emit/src/lib.rs",
            &orig_emit.replace("\\\"fixedToolchain\\\": true", "\\\"fixedToolchain\\\": false"),
        );
        assert!(has_err(
            &check_root(&tree.root),
            &["crates/klaw-emit/src/lib.rs", "LAKE_MANIFEST"]
        ));

        // 음성 대조 2: klaw-emit TOOLCHAIN 발산 거부.
        write(
            &tree.root,
            "crates/klaw-emit/src/lib.rs",
            &orig_emit.replace("v4.35.0", "v4.34.0"),
        );
        assert!(has_err(
            &check_root(&tree.root),
            &["crates/klaw-emit/src/lib.rs", "TOOLCHAIN"]
        ));

        // 음성 대조 3: klaw-emit LAKEFILE 의 허용되지 않은 타깃 발산 및 defaultFacets 누락 거부.
        write(
            &tree.root,
            "crates/klaw-emit/src/lib.rs",
            &orig_emit.replace("leanArts", "o"),
        );
        assert!(has_err(
            &check_root(&tree.root),
            &["crates/klaw-emit/src/lib.rs", "LAKEFILE"]
        ));
        write(
            &tree.root,
            "crates/klaw-emit/src/lib.rs",
            &orig_emit.replace("\\ndefaultFacets = [\\\"leanArts\\\"]", ""),
        );
        let errs = check_root(&tree.root);
        assert!(
            has_err(
                &errs,
                &["crates/klaw-emit/src/lib.rs", "LAKEFILE", "defaultFacets"]
            ),
            "emit LAKEFILE missing defaultFacets must fail: {errs:?}"
        );

        // 양성 복원 + lean/lakefile.toml 의 선택적 defaultFacets = ["leanArts"] 양성 대조
        write(&tree.root, "crates/klaw-emit/src/lib.rs", &orig_emit);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        let orig_lean_lf = fs::read_to_string(tree.root.join("lean/lakefile.toml")).unwrap();
        write(
            &tree.root,
            "lean/lakefile.toml",
            &format!("{orig_lean_lf}defaultFacets = [\"leanArts\"]\n"),
        );
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
        write(&tree.root, "lean/lakefile.toml", &orig_lean_lf);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 음성 대조 4: 필수 디렉터리(crates/klaw-emit/, crates/klaw-emit/src, pilot/) 삭제·이름 변경·비디렉터리 치환은
        // 3중 정합 검사를 조용히 끄지 못하고 fail-closed 로 거부해야 한다 (INV-03, #921).
        fs::remove_dir_all(tree.root.join("crates/klaw-emit")).unwrap();
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/klaw-emit/", "필수 생성기 디렉터리가 없음", "#921"]),
            "missing crates/klaw-emit must fail closed: {errs:?}"
        );
        write_valid_emit_stub(&tree.root);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        fs::rename(
            tree.root.join("crates/klaw-emit"),
            tree.root.join("crates/klaw-emit-renamed"),
        )
        .unwrap();
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/klaw-emit/", "필수 생성기 디렉터리가 없음", "#921"]),
            "renamed crates/klaw-emit must fail closed: {errs:?}"
        );
        fs::rename(
            tree.root.join("crates/klaw-emit-renamed"),
            tree.root.join("crates/klaw-emit"),
        )
        .unwrap();
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        fs::remove_dir_all(tree.root.join("crates/klaw-emit/src")).unwrap();
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/klaw-emit/src 디렉터리가 없음", "#921"]),
            "missing crates/klaw-emit/src must fail closed: {errs:?}"
        );
        write(&tree.root, "crates/klaw-emit/src", "not-a-dir\n");
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/klaw-emit/src: 디렉터리가 아님", "#921"]),
            "non-dir crates/klaw-emit/src must fail closed: {errs:?}"
        );
        fs::remove_file(tree.root.join("crates/klaw-emit/src")).unwrap();

        fs::remove_dir_all(tree.root.join("crates/klaw-emit")).unwrap();
        write(&tree.root, "crates/klaw-emit", "not-a-dir\n");
        let errs = check_root(&tree.root);
        assert!(
            has_err(&errs, &["crates/klaw-emit/ 가 디렉터리가 아님", "#921"]),
            "non-dir crates/klaw-emit must fail closed: {errs:?}"
        );
        fs::remove_file(tree.root.join("crates/klaw-emit")).unwrap();
        write_valid_emit_stub(&tree.root);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        fs::remove_dir_all(tree.root.join("pilot")).unwrap();
        assert!(has_err(&check_root(&tree.root), &["pilot/", "없음"]));

        #[cfg(unix)]
        {
            let tree2 = valid_tree("lake_symlink_921");
            let ext = std::env::temp_dir().join(format!("klaw_ext_tc_{}", std::process::id()));
            fs::write(&ext, "leanprover/lean4:v4.35.0\n").unwrap();
            fs::remove_file(tree2.root.join("lean/lean-toolchain")).unwrap();
            std::os::unix::fs::symlink(&ext, tree2.root.join("lean/lean-toolchain")).unwrap();
            let errs = check_root(&tree2.root);
            let _ = fs::remove_file(&ext);
            assert!(
                has_err(&errs, &["lean/lean-toolchain", "심볼릭 링크"]),
                "symlinked lean-toolchain must fail: {errs:?}"
            );

            let ext_emit = std::env::temp_dir().join(format!("klaw_ext_emit_{}", std::process::id()));
            let _ = fs::remove_dir_all(&ext_emit);
            write_valid_emit_stub(&ext_emit);
            let ext_emit_crate = ext_emit.join("crates/klaw-emit");

            let tree3 = valid_tree("lake_emit_dir_symlink_921");
            fs::remove_dir_all(tree3.root.join("crates/klaw-emit")).unwrap();
            std::os::unix::fs::symlink(&ext_emit_crate, tree3.root.join("crates/klaw-emit")).unwrap();
            let errs = check_root(&tree3.root);
            assert!(
                has_err(&errs, &["crates/klaw-emit/ 디렉터리는 심볼릭 링크일 수 없음 (#921)"]),
                "symlinked crates/klaw-emit must fail: {errs:?}"
            );

            let tree4 = valid_tree("lake_emit_src_symlink_921");
            fs::remove_dir_all(tree4.root.join("crates/klaw-emit/src")).unwrap();
            std::os::unix::fs::symlink(ext_emit_crate.join("src"), tree4.root.join("crates/klaw-emit/src")).unwrap();
            let errs = check_root(&tree4.root);
            let _ = fs::remove_dir_all(&ext_emit);
            assert!(
                has_err(&errs, &["crates/klaw-emit/src: 심볼릭 링크는 허용되지 않음 (#921)"]),
                "symlinked crates/klaw-emit/src must fail: {errs:?}"
            );
        }
    }

    #[test]
    fn issue_921_quick_xml_regression_and_stale_advisory_ignore_are_rejected() {
        let tree = valid_tree("quick_xml_921_r1");
        let clean_deny = deny_toml().replace(
            "ignore = [\n{ id = \"RUSTSEC-2099-0001\", expiry = \"2027-03-21\", allow = [\"klaw-xml\"], reason = \"fixture test advisory\" },\n]",
            "ignore = []",
        );
        assert_ne!(clean_deny, deny_toml(), "clean_deny fixture replacement must apply");

        let lock_with_quick_xml = |vers: &[&str]| -> String {
            let mut lock = lockfile();
            for v in vers {
                lock.push_str(&format!(
                    "\n[[package]]\nname = \"quick-xml\"\nversion = \"{v}\"\n\
                     source = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
                ));
            }
            lock
        };

        // 1. 양성 대조: quick-xml 부재(#1267) 및 quick-xml >= 0.41.0 (0.41.0 경계, 0.41.0+build.1, 0.42.0, 1.0.0) + ignore = [] 통과.
        write(&tree.root, "deny.toml", &clean_deny);
        write(&tree.root, "Cargo.lock", &lockfile());
        assert_eq!(
            check_root(&tree.root),
            Vec::<String>::new(),
            "quick-xml absent with clean deny.toml must pass (#1267 positive control)"
        );
        for ok_ver in ["0.41.0", "0.41.0+build.1", "0.42.0", "0.42.0+build.1", "1.0.0"] {
            write(&tree.root, "Cargo.lock", &lock_with_quick_xml(&[ok_ver]));
            assert_eq!(
                check_root(&tree.root),
                Vec::<String>::new(),
                "quick-xml {ok_ver} with clean deny.toml must pass"
            );
        }

        // 2. 음성 대조 A (사문화 ignore 잔재 — pickle validNB-1 >=0.41.0 경계 핀 + Muse validNB-1 #1267 부재 시 차단):
        for lock_case in [
            ("absent", lockfile()),
            ("0.41.0", lock_with_quick_xml(&["0.41.0"])),
            ("0.41.0+build.1", lock_with_quick_xml(&["0.41.0+build.1"])),
            ("0.42.0", lock_with_quick_xml(&["0.42.0"])),
        ] {
            write(&tree.root, "Cargo.lock", &lock_case.1);
            for adv_id in ["RUSTSEC-2026-0194", "RUSTSEC-2026-0195"] {
                let stale_deny = clean_deny.replace(
                    "ignore = []",
                    &format!(
                        "ignore = [\n  {{ id = \"{adv_id}\", expiry = \"2027-03-21\", allow = [\"klaw-xml\"], reason = \"stale quick-xml ignore\" }},\n]"
                    ),
                );
                write(&tree.root, "deny.toml", &stale_deny);
                let errs = check_root(&tree.root);
                assert!(
                    has_err(&errs, &[adv_id, "unused-ignored-advisory", "#921"]),
                    "stale {adv_id} on quick-xml {} must be rejected: {errs:?}",
                    lock_case.0
                );
            }
        }

        // 3. 음성 대조 B (취약 버전 회귀 및 중복 잠금·프리릴리스·비정상 SemVer fail-closed):
        write(&tree.root, "deny.toml", &clean_deny);
        for bad_vers in [
            vec!["0.37.5"],
            vec!["0.40.99"],
            vec!["0.41.0-alpha.1"],
            vec!["0.42.0", "0.37.5"],
        ] {
            write(&tree.root, "Cargo.lock", &lock_with_quick_xml(&bad_vers));
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["quick-xml", "< 0.41.0", "RUSTSEC-2026-0194", "#921"]),
                "vulnerable quick-xml {bad_vers:?} must be rejected: {errs:?}"
            );
        }
        for malformed in [
            "",
            "0.42",
            "0.42.0.1",
            "00.42.0",
            "0.042.0",
            "0.42.0-",
            "0.42.0-01",
            "0.42.0+",
            "0.42.0+a..b",
            "0.42.0+bad space",
            "not-semver",
        ] {
            write(&tree.root, "Cargo.lock", &lock_with_quick_xml(&[malformed]));
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["quick-xml", "SemVer", "#921"]),
                "malformed quick-xml version {malformed:?} must fail closed: {errs:?}"
            );
        }

        // 4. INV-10 대조 C (Muse blk-1 — Cargo.lock TOML 표제·키·다중행 문자열 변형 표기 양성/음성 쌍 및 chrono 동시 방어):
        let variant_blocks: &[(&str, &str, &str)] = &[
            ("spaced_hdr", "[[ package ]]", "name = \"quick-xml\""),
            ("tab_hdr", "[[\tpackage\t]]", "name = \"quick-xml\""),
            ("dquoted_hdr", "[[\"package\"]]", "name = \"quick-xml\""),
            ("squoted_hdr", "[['package']]", "name = \"quick-xml\""),
            ("unicode_hdr", "[[ \"\\u0070ackage\" ]]", "name = \"quick-xml\""),
            ("dquoted_key", "[[package]]", "\"name\" = \"quick-xml\""),
            ("squoted_key", "[[package]]", "'name' = 'quick-xml'"),
            ("unicode_key", "[[package]]", "\"\\u006eame\" = \"\\u0071uick-xml\""),
            ("multiline_val", "[[ package ]]", "\"name\" = \"\"\"quick-xml\"\"\""),
            ("multiline_lit_val", "[['package']]", "'name' = '''quick-xml'''"),
        ];
        for (label, hdr, name_line) in variant_blocks {
            // 양성: 변형 표기 + 안전 버전(0.42.0) => 통과
            let ok_lock = format!(
                "{}\n{hdr}\n{name_line}\n\"version\" = '0.42.0'\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
                lockfile()
            );
            write(&tree.root, "Cargo.lock", &ok_lock);
            assert_eq!(
                check_root(&tree.root),
                Vec::<String>::new(),
                "variant {label} with safe quick-xml 0.42.0 must pass"
            );

            // 음성: 동일 변형 표기 + 취약 버전(0.37.5) => 거부
            let bad_lock = format!(
                "{}\n{hdr}\n{name_line}\n'version' = \"\"\"0.37.5\"\"\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
                lockfile()
            );
            write(&tree.root, "Cargo.lock", &bad_lock);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["quick-xml", "0.37.5 < 0.41.0", "#921"]),
                "variant {label} with vulnerable quick-xml 0.37.5 must be rejected: {errs:?}"
            );
        }

        // chrono 재유입 가드도 동일한 변형 표기([[ package ]] + "name" = 'chrono')에서 우회 불가 확인
        let chrono_variant = format!(
            "{}\n[[ package ]]\n\"name\" = 'chrono'\n'version' = \"0.4.38\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
            lockfile()
        );
        write(&tree.root, "Cargo.lock", &chrono_variant);
        assert!(
            has_err(&check_root(&tree.root), &["chrono", "RUSTSEC-2026-0543", "#921"]),
            "variant chrono block must be rejected"
        );

        // 5. 음성 대조 D (인식 불가 헤더·인라인 배열 밀수·중복 키·누락 name fail-closed):
        for (bad_label, bad_tail) in [
            ("unknown_array_hdr", "[[packages]]\nname = \"quick-xml\"\nversion = \"0.37.5\"\n"),
            ("nested_array_hdr", "[[package.sub]]\nname = \"quick-xml\"\n"),
            ("single_bracket_pkg", "[package]\nname = \"quick-xml\"\nversion = \"0.37.5\"\n"),
            ("spaced_double_bracket", "[ [package] ]\nname = \"quick-xml\"\nversion = \"0.37.5\"\n"),
            ("unknown_table_hdr", "[unknown]\nfoo = \"bar\"\n"),
            ("dup_name_key", "[[package]]\nname = \"quick-xml\"\n\"name\" = \"safe\"\nversion = \"0.37.5\"\n"),
            ("dup_ver_key", "[[package]]\nname = \"quick-xml\"\nversion = \"0.37.5\"\n'version' = \"0.42.0\"\n"),
            ("missing_pkg_name", "[[package]]\nversion = \"0.37.5\"\n"),
            ("unknown_pkg_key", "[[package]]\nname = \"quick-xml\"\nversion = \"0.42.0\"\nextra = \"1\"\n"),
        ] {
            let bad_lock = format!("{}\n{bad_tail}", lockfile());
            write(&tree.root, "Cargo.lock", &bad_lock);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["Cargo.lock 파싱 실패"]),
                "malformed/unrecognized Cargo.lock case {bad_label} must fail closed: {errs:?}"
            );
        }
        let inline_pkg_smuggle = format!(
            "version = 4\npackage = [{{ name = \"quick-xml\", version = \"0.37.5\" }}]\n"
        );
        write(&tree.root, "Cargo.lock", &inline_pkg_smuggle);
        assert!(
            has_err(&check_root(&tree.root), &["Cargo.lock 파싱 실패", "최상위"]),
            "top-level inline package array smuggling must fail closed"
        );

        // 5b. lock 존재+파싱실패 시 check_deny_toml 스킵 고정 (#1268, M5/N6):
        //     유효한 allow = ["klaw-xml"] 가 있는 기본 deny.toml 상태에서 파싱 실패 오류만 내고
        //     빈 lock_pkgs 기인 허위 deny.toml 연쇄 오류는 발생하지 않아야 한다.
        write(&tree.root, "deny.toml", &deny_toml());
        let parse_fail_errs = check_root(&tree.root);
        assert!(
            has_err(
                &parse_fail_errs,
                &["워크스페이스 루트 Cargo.lock 파싱 실패"]
            ),
            "broken Cargo.lock must still fail closed: {parse_fail_errs:?}"
        );
        assert!(
            !parse_fail_errs.iter().any(|e| e.contains("deny.toml")),
            "broken Cargo.lock must skip check_deny_toml cascade errors (#1268): {parse_fail_errs:?}"
        );

        // 6. 복원 후 양성 대조 재확인
        write(&tree.root, "deny.toml", &clean_deny);
        write(&tree.root, "Cargo.lock", &lock_with_quick_xml(&["0.42.0"]));
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn issue_1268_lock_parse_failure_skips_deny_toml_cascade_inv10() {
        let tree = valid_tree("lock_parse_fail_skip_deny_1268");
        assert_eq!(
            check_root(&tree.root),
            Vec::<String>::new(),
            "baseline valid tree with allow=[\"klaw-xml\"] must pass"
        );

        let weakened_stale_deny = deny_toml()
            .replace("yanked = \"deny\"", "yanked = \"warn\"")
            .replace("RUSTSEC-2099-0001", "RUSTSEC-2026-0194");
        assert_ne!(weakened_stale_deny, deny_toml());

        // 1. State (lock_exists=true, lock_parse_ok=false):
        //    다양한 Cargo.lock 파싱 실패 입력에서 fail-closed(`Cargo.lock 파싱 실패`)는 유지하되,
        //    `check_deny_toml` 은 스킵되어 빈 `lock_pkgs` 로 인한 허위 `allow 크레이트가 Cargo.lock 에 없음` 등
        //    `deny.toml` 오류가 섞이지 않아야 한다 (#1268, M5/N6 사살).
        for (bad_label, broken_lock) in [
            (
                "unclosed_header_syntax",
                "version = 4\n[[package]\nname = \"klaw-xml\"\nversion = \"0.1.0\"\n".to_string(),
            ),
            (
                "unknown_array_header",
                format!(
                    "{}\n[[packages]]\nname = \"quick-xml\"\nversion = \"0.42.0\"\n",
                    lockfile()
                ),
            ),
            (
                "duplicate_pkg_key",
                format!(
                    "{}\n[[package]]\nname = \"quick-xml\"\nversion = \"0.42.0\"\n'version' = \"0.42.0\"\n",
                    lockfile()
                ),
            ),
            (
                "top_level_inline_smuggle",
                "version = 4\npackage = [{ name = \"klaw-xml\", version = \"0.1.0\" }]\n".to_string(),
            ),
        ] {
            write(&tree.root, "Cargo.lock", &broken_lock);

            write(&tree.root, "deny.toml", &deny_toml());
            let errs_valid_deny = check_root(&tree.root);
            assert!(
                has_err(&errs_valid_deny, &["워크스페이스 루트 Cargo.lock 파싱 실패"]),
                "case {bad_label} must fail closed on Cargo.lock parse failure: {errs_valid_deny:?}"
            );
            assert!(
                !errs_valid_deny.iter().any(|e| e.contains("deny.toml")),
                "case {bad_label} must not emit spurious deny.toml cascade errors: {errs_valid_deny:?}"
            );

            // `yanked = "warn"` + 사문화 `RUSTSEC-2026-0194` 가 있거나 `deny.toml` 이 없어도
            // 파싱 실패 중에는 L7876 게이트가 `check_deny_toml` 호출 자체를 건너뛰어야 한다.
            write(&tree.root, "deny.toml", &weakened_stale_deny);
            let errs_weak_deny = check_root(&tree.root);
            assert_eq!(
                errs_weak_deny, errs_valid_deny,
                "case {bad_label} must skip check_deny_toml completely while Cargo.lock fails to parse"
            );
            assert!(
                !errs_weak_deny.iter().any(|e| e.contains("deny.toml")),
                "case {bad_label} must emit zero deny.toml errors while lock parse fails: {errs_weak_deny:?}"
            );
        }

        // 2. State (lock_exists=true, lock_parse_ok=true) 전이 대조 (INV-10 음성·양성 쌍):
        //    유효한 Cargo.lock 을 복구하는 즉시 `check_deny_toml` 이 재가동되어 약화된 정책·사문화 예외·유령 allow 를 차단하고,
        //    정상 deny.toml 로 되돌리면 오류 0건으로 통과해야 한다.
        write(&tree.root, "Cargo.lock", &lockfile());
        let errs_restored_lock_weak_deny = check_root(&tree.root);
        assert!(
            has_err(&errs_restored_lock_weak_deny, &["deny.toml", "yanked"]),
            "once Cargo.lock parses cleanly, weakened yanked policy must be rejected: {errs_restored_lock_weak_deny:?}"
        );
        assert!(
            has_err(
                &errs_restored_lock_weak_deny,
                &["RUSTSEC-2026-0194", "unused-ignored-advisory"]
            ),
            "once Cargo.lock parses cleanly, stale quick-xml ignore must be rejected: {errs_restored_lock_weak_deny:?}"
        );

        let ghost_allow_deny = deny_toml().replace(
            "allow = [\"klaw-xml\"]",
            "allow = [\"ghost-missing-crate\"]",
        );
        assert_ne!(ghost_allow_deny, deny_toml());
        write(&tree.root, "deny.toml", &ghost_allow_deny);
        assert!(
            has_err(
                &check_root(&tree.root),
                &["allow 크레이트(ghost-missing-crate)가 Cargo.lock 에 없음"]
            ),
            "parsed Cargo.lock must reject allow crate absent from lockfile"
        );

        write(&tree.root, "deny.toml", &deny_toml());
        assert_eq!(
            check_root(&tree.root),
            Vec::<String>::new(),
            "positive control: valid Cargo.lock + valid deny.toml must pass with zero errors"
        );

        // 3. State (lock_exists=false, lock_parse_ok=false) 분기 대조 (`!lock_exists` 보존):
        //    Cargo.lock 자체가 없을 때는 `check_deny_toml` 이 스킵되지 않고 실행되어 `deny.toml` 정책 약화는 함께 잡되,
        //    유효한 `allow = ["klaw-xml"]` 에 대해서는 허위 미존재 오류를 내지 않아야 한다.
        fs::remove_file(tree.root.join("Cargo.lock")).unwrap();
        let errs_missing_lock_valid_deny = check_root(&tree.root);
        assert!(
            has_err(
                &errs_missing_lock_valid_deny,
                &["워크스페이스 루트 Cargo.lock 이 없음"]
            ),
            "missing Cargo.lock must fail closed: {errs_missing_lock_valid_deny:?}"
        );
        assert!(
            !errs_missing_lock_valid_deny
                .iter()
                .any(|e| e.contains("deny.toml")),
            "missing Cargo.lock with valid deny.toml must emit zero deny.toml errors: {errs_missing_lock_valid_deny:?}"
        );

        write(&tree.root, "deny.toml", &weakened_stale_deny);
        let errs_missing_lock_weak_deny = check_root(&tree.root);
        assert!(
            has_err(
                &errs_missing_lock_weak_deny,
                &["워크스페이스 루트 Cargo.lock 이 없음"]
            ),
            "missing Cargo.lock error must be reported: {errs_missing_lock_weak_deny:?}"
        );
        assert!(
            has_err(&errs_missing_lock_weak_deny, &["deny.toml", "yanked"]),
            "missing Cargo.lock (!lock_exists) must still run check_deny_toml static policy checks: {errs_missing_lock_weak_deny:?}"
        );
        assert!(
            !errs_missing_lock_weak_deny
                .iter()
                .any(|e| e.contains("RUSTSEC-2026-0194")),
            "missing Cargo.lock (!lock_exists) must not trigger lock-dependent stale ignore error: {errs_missing_lock_weak_deny:?}"
        );

        // 4. `check_deny_toml` 내부 방어선(`lock_exists && lock_parse_ok`) 단위 대조:
        //    직접 호출 시에도 `lock_parse_ok == false` 이면 `RUSTSEC-2026-0194` 사문화 판정을 유보해야 한다.
        let stale_only_deny = deny_toml().replace("RUSTSEC-2099-0001", "RUSTSEC-2026-0194");
        write(&tree.root, "deny.toml", &stale_only_deny);
        let mut direct_errs = Vec::new();
        check_deny_toml(&tree.root, true, false, &[], None, &mut direct_errs);
        assert!(
            !direct_errs
                .iter()
                .any(|e| e.contains("unused-ignored-advisory")),
            "check_deny_toml with lock_parse_ok=false must not fire stale quick-xml ignore error: {direct_errs:?}"
        );

        // 최종 원복 양성 대조
        write(&tree.root, "Cargo.lock", &lockfile());
        write(&tree.root, "deny.toml", &deny_toml());
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }

    #[test]
    fn inv10_issue1268_check_deny_toml_skip_when_lock_unparseable() {
        let tree = valid_tree("deny_skip_unparseable_lock_1268");
        let base_deny = deny_toml();
        let base_lock = lockfile();

        // 1. 양성 대조(lock_exists=true, lock_parse_ok=true): 정상 lock + 정상 deny.toml 은 오류 0건 통과.
        assert_eq!(check_root(&tree.root), Vec::<String>::new());

        // 2. 핵심 계약(lock_exists=true, lock_parse_ok=false — qwen M5 / pickle N6 사살):
        //    Cargo.lock 이 존재하나 파싱에 실패하면, 루트 Cargo.lock 파싱 실패 오류로 fail-closed(INV-03)를
        //    유지하되 빈 lock_pkgs 에 대해 check_deny_toml 을 실행해 가짜 deny.toml 연쇄 오류를 내지 않아야 한다.
        let unparseable_locks: &[(&str, &str)] = &[
            ("unknown_array_hdr", "[[packages]]\nname = \"klaw-xml\"\n"),
            ("unclosed_array_hdr", "[[package]\nname = \"klaw-xml\"\n"),
            (
                "duplicate_pkg_key",
                "version = 4\n[[package]]\nname = \"klaw-xml\"\n\"name\" = \"dup\"\n",
            ),
            (
                "top_inline_pkg_smuggle",
                "version = 4\npackage = [{ name = \"klaw-xml\", version = \"0.1.0\" }]\n",
            ),
        ];
        for (label, bad_lock) in unparseable_locks {
            write(&tree.root, "deny.toml", &base_deny);
            write(&tree.root, "Cargo.lock", bad_lock);
            let errs = check_root(&tree.root);
            assert!(
                has_err(&errs, &["워크스페이스 루트 Cargo.lock 파싱 실패"]),
                "unparseable Cargo.lock `{label}` must fail closed: {errs:?}"
            );
            assert!(
                !errs.iter().any(|e| e.contains("deny.toml")),
                "check_deny_toml must be skipped when Cargo.lock exists but fails to parse (`{label}`): {errs:?}"
            );
        }

        // deny.toml 자체에 정책 위반(wildcards = "warn", 사문화 RUSTSEC-2026-0194)이 함께 있더라도
        // lock_exists && !lock_parse_ok 구간에서는 L7876 가드가 check_deny_toml 호출 자체를 건너뜀을 고정한다.
        let broken_deny = base_deny
            .replace("wildcards = \"deny\"", "wildcards = \"warn\"")
            .replace("id = \"RUSTSEC-2099-0001\"", "id = \"RUSTSEC-2026-0194\"");
        assert_ne!(broken_deny, base_deny);
        write(&tree.root, "deny.toml", &broken_deny);
        write(&tree.root, "Cargo.lock", "[[packages]]\nname = \"klaw-xml\"\n");
        let errs_broken_deny_bad_lock = check_root(&tree.root);
        assert!(
            has_err(
                &errs_broken_deny_bad_lock,
                &["워크스페이스 루트 Cargo.lock 파싱 실패"]
            ),
            "unparseable lock with broken deny.toml must still fail closed on lock parse: {errs_broken_deny_bad_lock:?}"
        );
        assert!(
            !errs_broken_deny_bad_lock.iter().any(|e| e.contains("deny.toml")),
            "L7876 `!lock_exists || lock_parse_ok` must skip check_deny_toml when lock exists and parse failed: {errs_broken_deny_bad_lock:?}"
        );

        // 3. 음성 대조 A(lock_exists=false, lock_parse_ok=false — `!lock_exists` 분기 고정):
        //    Cargo.lock 이 아예 없을 때는 check_deny_toml 이 실행되어 deny.toml 위반을 함께 차단해야 한다.
        fs::remove_file(tree.root.join("Cargo.lock")).unwrap();
        let absent_lock_bad_deny = broken_deny.replace(
            "allow-registry = [\"https://github.com/rust-lang/crates.io-index\"]",
            "allow-registry = []",
        );
        write(&tree.root, "deny.toml", &absent_lock_bad_deny);
        let errs_absent_lock = check_root(&tree.root);
        assert!(
            has_err(&errs_absent_lock, &["워크스페이스 루트 Cargo.lock 이 없음"]),
            "missing Cargo.lock must be reported: {errs_absent_lock:?}"
        );
        assert!(
            has_err(
                &errs_absent_lock,
                &["deny.toml [bans] 에 wildcards = \"deny\" 가 없음"]
            ),
            "check_deny_toml must run when Cargo.lock is absent (`!lock_exists`): {errs_absent_lock:?}"
        );
        assert!(
            has_err(
                &errs_absent_lock,
                &["Cargo.lock 이 없을 때 deny.toml [sources] 에 비어 있지 않은 allow-registry 가 없음"]
            ),
            "absent-lock allow-registry guard must fire: {errs_absent_lock:?}"
        );

        // 4. 음성 대조 B(lock_exists=true, lock_parse_ok=true — `lock_parse_ok` 분기 고정):
        //    유효한 Cargo.lock 복원 시 check_deny_toml 이 즉시 재활성화되어 정책 위반과 사문화 예외를 모두 거부한다.
        write(&tree.root, "Cargo.lock", &base_lock);
        write(&tree.root, "deny.toml", &broken_deny);
        let errs_valid_lock_bad_deny = check_root(&tree.root);
        assert!(
            has_err(
                &errs_valid_lock_bad_deny,
                &["deny.toml [bans] 에 wildcards = \"deny\" 가 없음"]
            ),
            "valid Cargo.lock must run check_deny_toml policy checks: {errs_valid_lock_bad_deny:?}"
        );
        assert!(
            has_err(
                &errs_valid_lock_bad_deny,
                &["RUSTSEC-2026-0194", "unused-ignored-advisory", "#921"]
            ),
            "valid Cargo.lock must reject stale RUSTSEC-2026-0194 ignore: {errs_valid_lock_bad_deny:?}"
        );

        // 5. check_deny_toml 내부 `lock_exists && lock_parse_ok` 방어선(L2086-2087) 직접 대조:
        //    직접 호출 시에도 lock_parse_ok=false 면 quick-xml 사문화 오판을 내지 않고, lock_parse_ok=true 면 거부한다.
        let mut direct_unparsed_errs = Vec::new();
        check_deny_toml(&tree.root, true, false, &[], None, &mut direct_unparsed_errs);
        assert!(
            !has_err(&direct_unparsed_errs, &["RUSTSEC-2026-0194", "사문화 예외"]),
            "direct check_deny_toml with lock_parse_ok=false must not claim quick-xml advisory is stale: {direct_unparsed_errs:?}"
        );
        let mut direct_parsed_errs = Vec::new();
        check_deny_toml(&tree.root, true, true, &[], None, &mut direct_parsed_errs);
        assert!(
            has_err(&direct_parsed_errs, &["RUSTSEC-2026-0194", "사문화 예외"]),
            "direct check_deny_toml with lock_parse_ok=true and absent quick-xml must reject stale advisory: {direct_parsed_errs:?}"
        );

        // 6. 복원 후 양성 대조 재확인
        write(&tree.root, "deny.toml", &base_deny);
        write(&tree.root, "Cargo.lock", &base_lock);
        assert_eq!(check_root(&tree.root), Vec::<String>::new());
    }
}

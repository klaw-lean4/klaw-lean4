//! 릴리스 기준 검사와 릴리스 준비 (`scripts/release_check.py` Rust 포팅, #155, #366).
//!
//! - `klaw-tools release-check check [--head REV] [--allow-major] [--worktree] [--root DIR]`
//! - `klaw-tools release-check bump [--head REV] [--root DIR]`
//! - `klaw-tools release-check prepare X.Y.Z --data D --build-commit S [--date D] [--root DIR]`
//! - `klaw-tools release-check notes [X.Y.Z] [--root DIR]`
//!
//! 판정은 "첫 일치"가 아니라 "검사한 모든 값"으로 한다(#724). 버전 번호는 범위를 넘으면
//! 패닉 대신 오류로 끝나고, 절은 중복·순서·날짜를 함께 보고, 빌드 커밋 줄은 펜스 밖에서만
//! 찾고, 스냅샷 목록은 적어 둔 해시를 다시 계산해 대조한다.

use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 같은 데이터에서 판정 결과(발견, 등급, IR, 생성 Lean)를 바꿀 수 있는 경로.
const RESULT_PATHS: &[&str] = &[
    // 루트 빌드 설정도 판정 결과를 바꿀 수 있다: 워크스페이스 구성·의존성 고정·툴체인 판.
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "crates",
    "lean/KLawC",
    "lean/KLawC.lean",
    "lean/lakefile.toml",
    "lean/lake-manifest.json",
    "lean/lean-toolchain",
    "pilot",
];

type Semver = (u64, u64, u64);

#[derive(Debug, Clone)]
struct Section {
    ver: String,
    date: Option<String>,
    data: Option<String>,
    line: usize,
    body: String,
    /// 펜스·주석 밖에서 찾은 빌드 커밋. 줄이 여러 개면 첫 줄만 담고 개수를 센다.
    build: Option<String>,
    build_lines: usize,
}

fn git_cmd(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| format!("git 실행 실패: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn git_ok(root: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn parse_version(text: &str) -> Result<Semver, String> {
    let s = text.trim();
    let re = Regex::new(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$").unwrap();
    let Some(c) = re.captures(s) else {
        return Err(format!("버전 형식이 X.Y.Z 가 아님: {s:?}"));
    };
    let mut parts = [0u64; 3];
    for (k, idx) in [1usize, 2, 3].into_iter().enumerate() {
        parts[k] = c[idx]
            .parse::<u64>()
            .map_err(|_| format!("버전 번호가 u64 범위를 넘음: {s:?}"))?;
    }
    Ok((parts[0], parts[1], parts[2]))
}

fn fmt_ver(v: Semver) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

fn show_file(root: &Path, rev: Option<&str>, rel: &str) -> Result<String, String> {
    if let Some(r) = rev {
        git_cmd(root, &["show", &format!("{r}:{rel}")])
    } else {
        fs::read_to_string(root.join(rel)).map_err(|e| format!("{rel} 읽기 실패: {e}"))
    }
}

fn read_version(root: &Path, rev: Option<&str>) -> Result<String, String> {
    Ok(show_file(root, rev, "VERSION")?.trim().to_string())
}

/// 릴리스 태그 목록. `v` 뒤가 `X.Y.Z` 모양인데 숫자가 범위를 넘는 태그는 따로 돌려준다
/// (조용히 건너뛰면 그 태그보다 낮은 VERSION 이 통과한다).
fn release_tags(root: &Path) -> Result<(Vec<(Semver, String)>, Vec<String>), String> {
    static SHAPE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let shape = SHAPE.get_or_init(|| Regex::new(r"^v\d+\.\d+\.\d+$").expect("valid tag shape"));
    let out = git_cmd(root, &["tag", "-l", "v*"])?;
    let mut tags: Vec<(Semver, String)> = Vec::new();
    let mut bad = Vec::new();
    for name in out.split_whitespace() {
        match parse_version(&name[1..]) {
            Ok(v) => tags.push((v, name.to_string())),
            Err(_) if shape.is_match(name) => bad.push(name.to_string()),
            // `v1.0.0-rc1` 처럼 릴리스 태그가 아닌 이름은 릴리스 판정에 쓰지 않는다.
            Err(_) => {}
        }
    }
    tags.sort();
    bad.sort();
    Ok((tags, bad))
}

fn previous_tag(root: &Path, head: &str) -> Result<Option<(Semver, String)>, String> {
    git_cmd(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{head}^{{commit}}"),
        ],
    )
    .map_err(|e| format!("릴리스 머리 {head} 를 찾지 못함: {e}"))?;
    // `git tag --merged <head> v*` 단일 호출로 조상 태그만 한 번에 모아 태그 수에 비례하는 프로세스 생성을 없앤다.
    let out = git_cmd(root, &["tag", "--merged", head, "-l", "v*"])?;
    let mut tags: Vec<(Semver, String)> = out
        .split_whitespace()
        .filter_map(|name| {
            parse_version(&name[1..])
                .ok()
                .map(|v| (v, name.to_string()))
        })
        .collect();
    tags.sort();
    Ok(tags.pop())
}

fn result_paths_changed(root: &Path, a: &str, b: &str) -> Result<Vec<String>, String> {
    let mut args = vec!["diff", "--name-only", a, b, "--"];
    args.extend_from_slice(RESULT_PATHS);
    let out = git_cmd(root, &args)?;
    let mut files: Vec<String> = out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    files.sort();
    Ok(files)
}

/// 실제 빌드 산출물 디렉터리만 무시 파일 탐지에서 뺀다.
/// 이름이 `build`·`dist`·`target` 인 일반 모듈 디렉터리까지 빼지 않는다 (#878).
/// 워크스페이스 기본 Cargo 타깃은 루트 `target/` 이라 `RESULT_PATHS` 밖이고 검사 대상이 아니다.
/// `crates/target/` 은 `CARGO_TARGET_DIR` 을 그리로 둔 경우만을 위한 방어다.
fn is_build_output(rel: &str) -> bool {
    if rel.starts_with("crates/target/") || rel.starts_with("lean/.lake/") {
        return true;
    }
    rel.split('/')
        .any(|seg| matches!(seg, "__pycache__" | ".venv" | "node_modules" | ".lake"))
}

fn result_paths_changed_worktree(root: &Path, base: &str) -> Result<Vec<String>, String> {
    let mut set = std::collections::BTreeSet::new();
    let mut diff_args = vec!["diff", "--name-only", base, "--"];
    diff_args.extend_from_slice(RESULT_PATHS);
    let diff_out = git_cmd(root, &diff_args)?;
    for line in diff_out.lines().map(str::trim).filter(|s| !s.is_empty()) {
        set.insert(line.to_string());
    }
    let mut untracked_args = vec!["ls-files", "--others", "--exclude-standard", "--"];
    untracked_args.extend_from_slice(RESULT_PATHS);
    let untracked_out = git_cmd(root, &untracked_args)?;
    for line in untracked_out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        set.insert(line.to_string());
    }
    // .gitignore 로 둔 새 결과 경로 파일도 작업 트리 변경이다(빌드 산출물 디렉터리는 뺀다).
    let mut ignored_args = vec![
        "ls-files",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--",
    ];
    ignored_args.extend_from_slice(RESULT_PATHS);
    let ignored_out = git_cmd(root, &ignored_args)?;
    for line in ignored_out.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if is_build_output(line) {
            continue;
        }
        set.insert(line.to_string());
    }
    Ok(set.into_iter().collect())
}

fn is_valid_iso_date(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (
        s[0..4].parse::<u32>(),
        s[5..7].parse::<u32>(),
        s[8..10].parse::<u32>(),
    ) else {
        return false;
    };
    // 연도 0 은 다른 모듈이 거부하는 달력에 없는 해다(0000-02-29 가 윤년으로 통과했다, #929).
    if y < 1 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    let max_d = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    (1..=max_d).contains(&d)
}

fn is_hex64_lower(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 인용 접두(`>`, 중첩 포함)를 뗀 줄 내용과 인용 깊이.
/// 펜스는 연 줄의 인용 깊이를 함께 기록해야 최상위 펜스 안의 인용 펜스 닫기 줄이
/// 최상위 펜스를 조기 종료하지 않는다.
fn strip_blockquote_prefix_info(mut line: &str) -> (&str, usize) {
    let mut depth = 0usize;
    loop {
        let lead = line.bytes().take_while(|&b| b == b' ').count();
        if lead > 3 {
            break;
        }
        let rest = &line[lead..];
        if let Some(after) = rest.strip_prefix('>') {
            depth += 1;
            line = after.strip_prefix(' ').unwrap_or(after);
        } else {
            break;
        }
    }
    (line, depth)
}

fn fence_open_delim(line: &str) -> Option<(char, usize)> {
    let leading = line.bytes().take_while(|&b| b == b' ').count();
    if leading > 3 {
        return None;
    }
    let rest = &line[leading..];
    let ch = rest.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = rest.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    if ch == '`' && rest[count..].contains('`') {
        return None;
    }
    Some((ch, count))
}

fn is_fence_close(line: &str, fch: char, fcnt: usize) -> bool {
    let leading = line.bytes().take_while(|&b| b == b' ').count();
    if leading > 3 {
        return false;
    }
    let rest = &line[leading..];
    let count = rest.chars().take_while(|&c| c == fch).count();
    count >= fcnt
        && rest[count..]
            .trim_matches(|c| c == ' ' || c == '\t' || c == '\r')
            .is_empty()
}

/// 줄마다 원래 인덱스와 "펜스 코드 블록·HTML 주석 밖에서 보이는 글"을 돌려준다.
/// 보이지 않는 줄은 빈 문자열이다. 인라인 코드 안의 `<!--` 는 주석을 시작하지 않고,
/// 주석 안의 펜스 표시는 펜스를 열지 않는다.
fn visible_lines(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut fence: Option<(char, usize, usize)> = None;
    let mut in_comment = false;
    let mut inline_tick: Option<usize> = None;
    for (i, line) in text.lines().enumerate() {
        let (bq, depth) = strip_blockquote_prefix_info(line);
        if let Some((fch, fcnt, fdepth)) = fence {
            if fdepth > 0 && depth < fdepth {
                fence = None;
            } else {
                if depth == fdepth && is_fence_close(bq, fch, fcnt) {
                    fence = None;
                }
                out.push((i, String::new()));
                continue;
            }
        }
        if line.trim().is_empty() && !in_comment {
            // CommonMark 인라인 코드 쌍은 빈 줄(문단 경계)을 건너지 않는다.
            inline_tick = None;
            out.push((i, String::new()));
            continue;
        }
        let mut j = 0usize;
        if in_comment {
            match line.find("-->") {
                Some(p) => {
                    in_comment = false;
                    j = p + 3;
                }
                None => {
                    out.push((i, String::new()));
                    continue;
                }
            }
        } else if let Some((ch, cnt)) = fence_open_delim(bq) {
            // 펜스는 문단을 끊는 블록 경계다. 앞줄의 짝 없는 백틱이 남아 있어도
            // 이 줄의 펜스를 열어야 예시 절·빌드 커밋 줄이 본문으로 노출되지 않는다.
            fence = Some((ch, cnt, depth));
            inline_tick = None;
            out.push((i, String::new()));
            continue;
        }
        let bytes = line.as_bytes();
        let mut cleaned = String::with_capacity(line.len());
        while j < bytes.len() {
            if in_comment {
                match line[j..].find("-->") {
                    Some(p) => {
                        in_comment = false;
                        j += p + 3;
                    }
                    None => break,
                }
                continue;
            }
            if let Some(ticks) = inline_tick {
                if bytes[j] == b'`' {
                    let start = j;
                    while j < bytes.len() && bytes[j] == b'`' {
                        j += 1;
                    }
                    cleaned.push_str(&line[start..j]);
                    if j - start == ticks {
                        inline_tick = None;
                    }
                } else {
                    let ch = line[j..].chars().next().unwrap();
                    cleaned.push(ch);
                    j += ch.len_utf8();
                }
                continue;
            }
            if bytes[j] == b'`' {
                let start = j;
                while j < bytes.len() && bytes[j] == b'`' {
                    j += 1;
                }
                let ticks = j - start;
                let mut found = None;
                let mut k = j;
                while k < bytes.len() {
                    if bytes[k] == b'`' {
                        let run_start = k;
                        while k < bytes.len() && bytes[k] == b'`' {
                            k += 1;
                        }
                        if k - run_start == ticks {
                            found = Some(k);
                            break;
                        }
                    } else {
                        k += 1;
                    }
                }
                if let Some(end) = found {
                    cleaned.push_str(&line[start..end]);
                    j = end;
                } else {
                    inline_tick = Some(ticks);
                    cleaned.push_str(&line[start..]);
                    break;
                }
                continue;
            }
            if line[j..].starts_with("<!--") {
                in_comment = true;
                j += 4;
                continue;
            }
            let ch = line[j..].chars().next().unwrap();
            cleaned.push(ch);
            j += ch.len_utf8();
        }
        out.push((i, cleaned));
    }
    out
}

fn visible_text(text: &str) -> String {
    visible_lines(text)
        .into_iter()
        .map(|(_, s)| s)
        .collect::<Vec<_>>()
        .join("\n")
}

fn required_bump(prev: Option<Semver>, changed: &[String]) -> &'static str {
    if prev.is_none() {
        "first"
    } else if !changed.is_empty() {
        "minor"
    } else {
        "patch"
    }
}

fn next_version(prev: Semver, level: &str) -> Result<Semver, String> {
    if level == "minor" {
        let minor = prev
            .1
            .checked_add(1)
            .ok_or_else(|| format!("MINOR 를 더 올릴 수 없음(상한): v{}", fmt_ver(prev)))?;
        Ok((prev.0, minor, 0))
    } else {
        let patch = prev
            .2
            .checked_add(1)
            .ok_or_else(|| format!("PATCH 를 더 올릴 수 없음(상한): v{}", fmt_ver(prev)))?;
        Ok((prev.0, prev.1, patch))
    }
}

fn bump_ok(prev: Semver, new: Semver, level: &str, allow_major: bool) -> Option<String> {
    if new <= prev {
        return Some(format!(
            "VERSION {} 이 지난 태그 v{} 보다 크지 않음",
            fmt_ver(new),
            fmt_ver(prev)
        ));
    }
    if new.0 != prev.0 && !allow_major {
        return Some(format!(
            "MAJOR 가 바뀜({} → {}): 1.0.0 조건이 정해지기 전에는 --allow-major 가 필요",
            prev.0, new.0
        ));
    }
    if level == "minor" && new.0 == prev.0 && new.1 == prev.1 {
        return Some("결과 경로가 바뀌었으므로 MINOR 이상을 올려야 함".into());
    }
    None
}

fn changelog_sections(text: &str) -> Vec<Section> {
    let sec_re = Regex::new(
        r"^## \[([^\]]+)\](?: - (\d{4}-\d{2}-\d{2}))?(?: · 데이터 (\d{4}-\d{2}-\d{2}))?\s*$",
    )
    .unwrap();
    let build_re = Regex::new(r"^- 빌드 커밋: `([0-9a-f]{7,40})`\s*$").unwrap();

    let lines: Vec<&str> = text.lines().collect();
    let visible = visible_lines(text);
    let mut headers: Vec<(usize, String, Option<String>, Option<String>)> = Vec::new();
    for (i, line) in &visible {
        if let Some(c) = sec_re.captures(line) {
            headers.push((
                *i,
                c[1].to_string(),
                c.get(2).map(|m| m.as_str().to_string()),
                c.get(3).map(|m| m.as_str().to_string()),
            ));
        }
    }

    let mut out = Vec::new();
    for (k, (line, ver, date, data)) in headers.iter().enumerate() {
        let end = headers.get(k + 1).map(|h| h.0).unwrap_or(lines.len());
        let body = lines[*line + 1..end]
            .join("\n")
            .trim_matches('\n')
            .to_string();
        let body_visible = visible_text(&body);
        let mut builds = Vec::new();
        let mut raw_build_lines = 0usize;
        for ln in body_visible.lines() {
            let trimmed = ln.trim_start();
            if trimmed.starts_with("- 빌드 커밋:") {
                raw_build_lines += 1;
            }
            if let Some(c) = build_re.captures(ln) {
                builds.push(c[1].to_string());
            }
        }
        out.push(Section {
            ver: ver.clone(),
            date: date.clone(),
            data: data.clone(),
            line: *line,
            body,
            build: builds.first().cloned(),
            build_lines: raw_build_lines.max(builds.len()),
        });
    }
    out
}

fn find_section<'a>(secs: &'a [Section], ver: &str) -> Option<&'a Section> {
    secs.iter().find(|s| s.ver == ver)
}

fn duplicate_versions(secs: &[Section]) -> Vec<String> {
    let mut seen: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for s in secs {
        *seen.entry(s.ver.as_str()).or_insert(0) += 1;
    }
    seen.into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(v, _)| v.to_string())
        .collect()
}

/// 제목·주석·펜스 예시·빌드 커밋 줄만 있거나 표 머리글·구분선만 있는 절은
/// "변경 내용"이 아니다.
fn section_has_content(body: &str) -> bool {
    let visible = visible_text(body);
    let lines: Vec<&str> = visible.lines().map(str::trim).collect();
    let is_separator = |t: &str| {
        t.contains('|')
            && t.contains('-')
            && t.split('|')
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .count()
                >= 1
            && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
    };
    let mut i = 0usize;
    while i < lines.len() {
        let t = lines[i];
        if t.is_empty()
            || t.starts_with('#')
            || t.starts_with("- 빌드 커밋:")
            || t.starts_with("- 비교:")
        {
            i += 1;
            continue;
        }
        if is_separator(t) {
            i += 1;
            continue;
        }
        if t.contains('|') {
            // 표 머리글 바로 다음에 구분선이 오면 머리글이다(바깥 파이프가 없어도 같음). 본문 행이 뒤따를 때만 내용이다.
            let mut j = i + 1;
            while j < lines.len() && lines[j].is_empty() {
                j += 1;
            }
            if j < lines.len() && is_separator(lines[j]) {
                let mut k = j + 1;
                while k < lines.len() && lines[k].is_empty() {
                    k += 1;
                }
                if k < lines.len() && lines[k].contains('|') && !is_separator(lines[k]) {
                    return true;
                }
                i = k;
                continue;
            }
        }
        return true;
    }
    false
}

fn readme_snapshot(text: &str) -> Result<String, String> {
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    let mut fence: Option<(char, usize, usize)> = None;
    let mut in_indented = false;
    let mut prev_blank = true;
    let mut offset = 0usize;
    let mut inline_tick: Option<usize> = None;
    for raw in text.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let (bq, depth) = strip_blockquote_prefix_info(line);
        if let Some((fch, fcnt, fdepth)) = fence {
            if fdepth > 0 && depth < fdepth {
                fence = None;
            } else {
                if depth == fdepth && is_fence_close(bq, fch, fcnt) {
                    fence = None;
                }
                offset += raw.len();
                prev_blank = false;
                continue;
            }
        }
        if in_indented {
            if line.trim().is_empty() || line.starts_with("    ") || line.starts_with('\t') {
                if line.trim().is_empty() {
                    inline_tick = None;
                }
                offset += raw.len();
                prev_blank = line.trim().is_empty();
                continue;
            }
            in_indented = false;
        }
        if line.trim().is_empty() {
            inline_tick = None;
        }
        if let Some((ch, cnt)) = fence_open_delim(bq) {
            fence = Some((ch, cnt, depth));
            inline_tick = None;
            offset += raw.len();
            prev_blank = false;
            continue;
        }
        if prev_blank
            && !line.trim().is_empty()
            && (line.starts_with("    ") || line.starts_with('\t'))
        {
            in_indented = true;
            inline_tick = None;
            offset += raw.len();
            prev_blank = false;
            continue;
        }
        prev_blank = line.trim().is_empty();
        let masked = mask_inline_code_line(line, &mut inline_tick);
        let mut s = 0usize;
        while let Some(p) = masked[s..].find("<!-- AUTO_CORPUS_REPORT_START -->") {
            starts.push(offset + s + p + "<!-- AUTO_CORPUS_REPORT_START -->".len());
            s += p + "<!-- AUTO_CORPUS_REPORT_START -->".len();
        }
        let mut e = 0usize;
        while let Some(p) = masked[e..].find("<!-- AUTO_CORPUS_REPORT_END -->") {
            ends.push(offset + e + p);
            e += p + "<!-- AUTO_CORPUS_REPORT_END -->".len();
        }
        offset += raw.len();
    }
    if starts.is_empty() || ends.is_empty() {
        return Err("보고 블록이 없음".into());
    }
    if starts.len() > 1 || ends.len() > 1 {
        return Err(format!(
            "보고 블록이 {}개 (하나여야 함)",
            starts.len().max(ends.len())
        ));
    }
    if starts[0] > ends[0] {
        return Err("보고 블록 종료 표지가 시작 표지보다 앞에 있음".into());
    }
    let block = visible_text(&text[starts[0]..ends[0]]);
    let re = Regex::new(r"입력 스냅샷:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*").unwrap();
    let snaps: Vec<String> = re.captures_iter(&block).map(|c| c[1].to_string()).collect();
    if snaps.is_empty() {
        return Err("입력 스냅샷 줄이 보고 블록 안에 없음".into());
    }
    if snaps.len() > 1 {
        return Err(format!("입력 스냅샷 줄이 {}개 (하나여야 함)", snaps.len()));
    }
    if !is_valid_iso_date(&snaps[0]) {
        return Err(format!("입력 스냅샷 날짜가 올바르지 않음: {}", snaps[0]));
    }
    Ok(snaps[0].clone())
}

/// 인라인 코드 스팬을 같은 바이트 길이의 공백으로 가린다. 백틱 쌍은 문단 안에서
/// 다음 줄로 이어질 수 있으므로 `inline_tick` 상태를 줄 사이로 넘긴다.
fn mask_inline_code_line(line: &str, inline_tick: &mut Option<usize>) -> String {
    let bytes = line.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(ticks) = *inline_tick {
            if bytes[i] == b'`' {
                let start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                for b in &mut out[start..i] {
                    *b = b' ';
                }
                if i - start == ticks {
                    *inline_tick = None;
                }
            } else {
                out[i] = b' ';
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let ticks = i - start;
            let mut k = i;
            let mut close = None;
            while k < bytes.len() {
                if bytes[k] == b'`' {
                    let cs = k;
                    while k < bytes.len() && bytes[k] == b'`' {
                        k += 1;
                    }
                    if k - cs == ticks {
                        close = Some(k);
                        break;
                    }
                } else {
                    k += 1;
                }
            }
            if let Some(end) = close {
                for b in &mut out[start..end] {
                    *b = b' ';
                }
                i = end;
            } else {
                for b in &mut out[start..] {
                    *b = b' ';
                }
                *inline_tick = Some(ticks);
                break;
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| line.to_string())
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 스냅샷 목록의 적어 둔 값이 서로 맞는지, 루트 해시를 targets 로 다시 계산한 값과 같은지 본다.
/// 원문 파일이 없어도 루트 해시는 targets 항목만으로 다시 계산할 수 있다.
fn manifest_errors(v: &Value, data_date: &str) -> Vec<String> {
    let mut errs = Vec::new();
    if v.get("date").and_then(Value::as_str) != Some(data_date) {
        errs.push(format!(
            "date({:?})가 CHANGELOG 데이터 날짜({data_date})와 다름",
            v.get("date").and_then(Value::as_str).unwrap_or("없음")
        ));
    }
    let bodies_opt = v.get("bodies").and_then(Value::as_u64);
    match bodies_opt {
        Some(0) => errs.push("bodies 가 0".to_string()),
        Some(_) => {}
        None => errs.push("루트 bodies 필드가 없거나 0 이상의 정수가 아님".to_string()),
    }
    let bytes_opt = v.get("bytes").and_then(Value::as_u64);
    if bytes_opt.is_none() {
        errs.push("루트 bytes 필드가 없거나 0 이상의 정수가 아님".to_string());
    }
    if v.get("schema").and_then(Value::as_u64).is_none() {
        errs.push("루트 schema 필드가 없거나 정수가 아님".to_string());
    }
    let Some(targets) = v.get("targets").and_then(Value::as_object) else {
        errs.push("targets 가 객체가 아님".to_string());
        return errs;
    };
    if targets.is_empty() {
        errs.push("targets 가 비어 있음".to_string());
        return errs;
    }
    let mut sum_bodies = 0u64;
    let mut sum_bytes = 0u64;
    let mut hasher = Sha256::new();
    for (name, entry) in targets {
        let Some(entry) = entry.as_object() else {
            errs.push(format!("{name}: 항목이 객체가 아님"));
            continue;
        };
        let t_bodies = entry.get("bodies").and_then(Value::as_u64);
        let t_bytes = entry.get("bytes").and_then(Value::as_u64);
        let t_catalog = entry.get("catalog").and_then(Value::as_u64);
        let t_sha = entry
            .get("sha256")
            .and_then(Value::as_str)
            .filter(|s| is_hex64_lower(s));
        let t_catalog_sha = entry
            .get("catalog_sha256")
            .and_then(Value::as_str)
            .filter(|s| is_hex64_lower(s));
        let (Some(t_bodies), Some(t_bytes), Some(_t_catalog), Some(t_sha), Some(t_catalog_sha)) =
            (t_bodies, t_bytes, t_catalog, t_sha, t_catalog_sha)
        else {
            errs.push(format!(
                "{name}: bodies·bytes·catalog·catalog_sha256·sha256 필드가 없거나 형식이 올바르지 않음"
            ));
            continue;
        };
        if t_bodies == 0 {
            errs.push(format!("{name}: bodies 가 0"));
        }
        match sum_bodies.checked_add(t_bodies) {
            Some(s) => sum_bodies = s,
            None => errs.push(format!("{name}: bodies 합계가 u64 범위를 넘음")),
        }
        match sum_bytes.checked_add(t_bytes) {
            Some(s) => sum_bytes = s,
            None => errs.push(format!("{name}: bytes 합계가 u64 범위를 넘음")),
        }
        hasher.update(format!("{name}\t{t_bodies}\t{t_sha}\t{t_catalog_sha}\n").as_bytes());
    }
    if !errs.is_empty() {
        return errs;
    }
    if let Some(bodies) = bodies_opt {
        if bodies != sum_bodies {
            errs.push(format!(
                "bodies({bodies})가 targets 합({sum_bodies})과 다름"
            ));
        }
    }
    if let Some(bytes) = bytes_opt {
        if bytes != sum_bytes {
            errs.push(format!("bytes({bytes})가 targets 합({sum_bytes})과 다름"));
        }
    }
    let recomputed = hex_lower(&hasher.finalize());
    match v.get("sha256").and_then(Value::as_str) {
        Some(sha) if sha == recomputed => {}
        Some(_) => errs.push("루트 sha256 이 targets 로 다시 계산한 값과 다름".to_string()),
        None => errs.push("루트 sha256 이 없음".to_string()),
    }
    errs
}

fn run_check_impl(
    root: &Path,
    head: &str,
    allow_major: bool,
    worktree: bool,
) -> Vec<(bool, String)> {
    let rev = if worktree { None } else { Some(head) };
    let mut res = Vec::new();
    let (ver_text, new_ver) = match read_version(root, rev).and_then(|v| {
        let parsed = parse_version(&v)?;
        Ok((v, parsed))
    }) {
        Ok(pair) => {
            res.push((true, format!("VERSION = {}", pair.0)));
            pair
        }
        Err(e) => {
            return vec![(false, format!("VERSION 을 읽지 못함: {e}"))];
        }
    };

    let tag = format!("v{ver_text}");
    let (tags, bad_tags) = match release_tags(root) {
        Ok(tags) => tags,
        Err(e) => {
            res.push((false, format!("릴리스 태그 조회 실패: {e}")));
            return res;
        }
    };
    res.push((
        bad_tags.is_empty(),
        if bad_tags.is_empty() {
            "해석할 수 없는 릴리스 태그 없음".to_string()
        } else {
            format!("해석할 수 없는 릴리스 태그: {}", bad_tags.join(", "))
        },
    ));
    let exists = tags.iter().any(|(_, n)| n == &tag);
    res.push((
        !exists,
        if !exists {
            format!("태그 {tag} 가 아직 없음")
        } else {
            format!("태그 {tag} 가 이미 있음")
        },
    ));
    // 병합되지 않은 갈래에 더 높은 릴리스 태그가 있으면 그 태그보다 낮은 VERSION 은 통과하지 못한다.
    match tags.last() {
        Some((top, name)) => res.push((
            new_ver > *top,
            format!(
                "VERSION {} 가 병합 여부와 무관한 최고 릴리스 태그 {name} 보다 큼",
                fmt_ver(new_ver)
            ),
        )),
        None => res.push((true, "릴리스 태그 없음".into())),
    }

    match previous_tag(root, head) {
        Err(e) => res.push((false, format!("지난 릴리스 태그 확인 실패: {e}"))),
        Ok(None) => res.push((true, "지난 릴리스 태그 없음: 첫 릴리스".into())),
        Ok(Some((prev_v, prev_name))) => {
            let changed = match if worktree {
                result_paths_changed_worktree(root, &prev_name)
            } else {
                result_paths_changed(root, &prev_name, head)
            } {
                Ok(changed) => changed,
                Err(e) => {
                    res.push((false, format!("결과 경로 변경 조회 실패: {e}")));
                    return res;
                }
            };
            let level = required_bump(Some(prev_v), &changed);
            let why = bump_ok(prev_v, new_ver, level, allow_major);
            let suffix = why.as_ref().map(|w| format!(" — {w}")).unwrap_or_default();
            res.push((
                why.is_none(),
                format!(
                    "올림 폭: {prev_name} → v{ver_text}, 결과 경로 변경 {}개, 필요 {level}{suffix}",
                    changed.len()
                ),
            ));
        }
    }

    let Ok(log) = show_file(root, rev, "CHANGELOG.md") else {
        res.push((false, "CHANGELOG.md 없음".into()));
        return res;
    };
    let secs = changelog_sections(&log);
    let dups = duplicate_versions(&secs);
    res.push((
        dups.is_empty(),
        if dups.is_empty() {
            "CHANGELOG 절 버전이 중복되지 않음".to_string()
        } else {
            format!("CHANGELOG 에 같은 버전 절이 둘 이상임: {}", dups.join(", "))
        },
    ));
    let unreleased_at = secs.iter().position(|s| s.ver == "Unreleased");
    res.push((
        unreleased_at == Some(0),
        format!(
            "CHANGELOG 첫 절이 [Unreleased]: {}",
            match unreleased_at {
                Some(0) => "맞음".to_string(),
                Some(pos) => format!("아님({pos}번째)"),
                None => "없음".to_string(),
            }
        ),
    ));
    // 릴리스 절은 최신이 위로 내려온다.
    let ordered = secs
        .iter()
        .filter_map(|s| parse_version(&s.ver).ok().map(|v| (v, s.ver.clone())))
        .collect::<Vec<_>>();
    let descending = ordered.windows(2).all(|w| w[0].0 > w[1].0);
    res.push((
        descending,
        if descending {
            "CHANGELOG 릴리스 절이 최신부터 내려옴".to_string()
        } else {
            format!(
                "CHANGELOG 릴리스 절 순서가 최신부터가 아님: {}",
                ordered
                    .windows(2)
                    .filter(|w| w[0].0 <= w[1].0)
                    .map(|w| format!("{} 뒤에 {}", w[0].1, w[1].1))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        },
    ));
    // 대상 절이 CHANGELOG 의 첫 릴리스 절이어야 한다. 위에 더 높은 절이 있으면 내림차순이어도 통과하지 못한다.
    let first_release = ordered.first().map(|(_, n)| n.as_str());
    res.push((
        first_release == Some(ver_text.as_str()),
        format!(
            "[{ver_text}] 절이 CHANGELOG 의 첫 릴리스 절임 (첫 릴리스 절: {})",
            first_release.unwrap_or("없음")
        ),
    ));
    let Some(sec) = find_section(&secs, &ver_text) else {
        res.push((
            false,
            format!(
                "CHANGELOG 에 [{ver_text}] 절이 없음 (klaw-tools release-check prepare 로 만듦)"
            ),
        ));
        return res;
    };
    let date_ok = sec.date.as_deref().is_some_and(is_valid_iso_date);
    let data_ok = sec.data.as_deref().is_some_and(is_valid_iso_date);
    let today = today_iso();
    let not_future = sec.date.as_deref().is_none_or(|d| d <= today.as_str());
    let ordered_dates = match (sec.date.as_deref(), sec.data.as_deref()) {
        (Some(d), Some(dt)) if is_valid_iso_date(d) && is_valid_iso_date(dt) => dt <= d,
        _ => false,
    };
    res.push((
        date_ok && data_ok && not_future && ordered_dates,
        format!(
            "[{ver_text}] 절 제목 날짜: 릴리스 {} · 데이터 {} (달력 날짜·미래 아님·데이터가 릴리스보다 앞)",
            sec.date.as_deref().unwrap_or("None"),
            sec.data.as_deref().unwrap_or("None")
        ),
    ));
    res.push((
        section_has_content(&sec.body),
        format!("[{ver_text}] 절에 변경 내용이 있음"),
    ));

    let snap_res = show_file(root, rev, "README.md")
        .map_err(|e| format!("README.md 를 읽지 못함: {e}"))
        .and_then(|r| readme_snapshot(&r));
    match &snap_res {
        Ok(snap) => res.push((
            Some(snap.as_str()) == sec.data.as_deref(),
            format!(
                "README 코퍼스 보고의 입력 스냅샷({snap})과 CHANGELOG 데이터 날짜({})가 같음",
                sec.data.as_deref().unwrap_or("None")
            ),
        )),
        Err(e) => res.push((
            false,
            format!(
                "README 코퍼스 보고의 입력 스냅샷(None)과 CHANGELOG 데이터 날짜({})가 같음 — {e}",
                sec.data.as_deref().unwrap_or("None")
            ),
        )),
    }

    let data_date = sec.data.as_deref().unwrap_or("");
    let snap_rel = format!("data/snapshots/{data_date}.json");
    match show_file(root, rev, &snap_rel)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok().map(|v| (t, v)))
    {
        Some((raw_snap, v)) if v.is_object() && is_valid_iso_date(data_date) => {
            let mut errs = Vec::new();
            if let Some(dup) = crate::guide_check::duplicate_json_key(&raw_snap) {
                errs.push(format!("같은 키 '{dup}' 가 둘 이상 있음"));
            } else {
                errs.extend(manifest_errors(&v, data_date));
            }
            res.push((
                errs.is_empty(),
                if errs.is_empty() {
                    format!("스냅샷 목록 {snap_rel} 이 유효하고 날짜가 맞음")
                } else {
                    format!("스냅샷 목록 {snap_rel}: {}", errs.join("; "))
                },
            ));
        }
        _ => {
            res.push((
                false,
                format!("스냅샷 목록 {snap_rel} 이 없거나 올바르지 않음"),
            ));
        }
    }

    let Some(sha) = sec.build.as_deref() else {
        res.push((
            false,
            format!("[{ver_text}] 절에 '- 빌드 커밋: `<sha>`' 줄이 없음"),
        ));
        return res;
    };
    res.push((
        sec.build_lines == 1,
        format!(
            "[{ver_text}] 절의 빌드 커밋 줄이 하나: {}개",
            sec.build_lines
        ),
    ));
    if !git_ok(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{sha}^{{commit}}"),
        ],
    ) {
        res.push((
            false,
            format!("빌드 커밋 {sha} 를 저장소에서 찾지 못함 (fetch-depth: 0 인지 확인)"),
        ));
        return res;
    }
    let anc = git_ok(root, &["merge-base", "--is-ancestor", sha, head]);
    let short = &sha[..sha.len().min(12)];
    res.push((anc, format!("빌드 커밋 {short} 이 릴리스 머리의 조상")));
    let changed = match if worktree {
        result_paths_changed_worktree(root, sha)
    } else {
        result_paths_changed(root, sha, head)
    } {
        Ok(changed) => changed,
        Err(e) => {
            res.push((false, format!("결과 경로 변경 조회 실패: {e}")));
            return res;
        }
    };
    let suffix = if changed.is_empty() {
        String::new()
    } else {
        format!(
            " — {}개: {}",
            changed.len(),
            changed
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    res.push((
        changed.is_empty(),
        format!("빌드 커밋과 릴리스 머리 사이 결과 경로 변경 없음{suffix}"),
    ));
    res
}

fn prepare(root: &Path, ver: &str, data: &str, build: &str, date: &str) -> Result<(), String> {
    let new_ver = parse_version(ver)?;
    for d in [data, date] {
        if !is_valid_iso_date(d) {
            return Err(format!("유효한 YYYY-MM-DD 달력 날짜가 아님: {d:?}"));
        }
    }
    let today = today_iso();
    if date > today.as_str() {
        return Err(format!("릴리스 날짜 {date} 가 오늘({today})보다 뒤임"));
    }
    if data > date {
        return Err(format!(
            "데이터 날짜 {data} 가 릴리스 날짜 {date} 보다 뒤임"
        ));
    }
    let full = git_cmd(
        root,
        &["rev-parse", "--verify", &format!("{build}^{{commit}}")],
    )?
    .trim()
    .to_string();
    if !git_ok(root, &["merge-base", "--is-ancestor", &full, "HEAD"]) {
        return Err(format!(
            "빌드 커밋 {} 이 HEAD 의 조상이 아님",
            &full[..full.len().min(12)]
        ));
    }

    // 올림 폭 검사: 이미 있는 태그보다 큰 버전이어야 하고, 결과 경로가 바뀌었으면 MINOR 이상이다.
    let (tags, bad_tags) = release_tags(root)?;
    if !bad_tags.is_empty() {
        return Err(format!(
            "해석할 수 없는 릴리스 태그가 있어 버전 순서를 정할 수 없음: {}",
            bad_tags.join(", ")
        ));
    }
    if let Some((_, name)) = tags.iter().find(|(_, n)| n == &format!("v{ver}")) {
        return Err(format!("태그 {name} 가 이미 있음"));
    }
    let prev = previous_tag(root, "HEAD")?;
    let changed = match prev.as_ref() {
        Some((_, name)) => result_paths_changed(root, name, "HEAD")?,
        None => Vec::new(),
    };
    if let Some((prev_v, prev_name)) = prev.as_ref() {
        let level = required_bump(Some(*prev_v), &changed);
        if let Some(why) = bump_ok(*prev_v, new_ver, level, false) {
            return Err(format!(
                "올림 폭 검사 실패 ({prev_name} → v{ver}, 결과 경로 변경 {}개, 필요 {level}): {why}",
                changed.len()
            ));
        }
    }
    if let Some((top, name)) = tags.last() {
        if new_ver <= *top {
            return Err(format!(
                "VERSION {ver} 이 이미 있는 릴리스 태그 {name} 보다 크지 않음"
            ));
        }
    }

    let path = root.join("CHANGELOG.md");
    let raw = fs::read(&path).map_err(|e| format!("CHANGELOG.md 읽기 실패: {e}"))?;
    let text = String::from_utf8(raw).map_err(|e| format!("CHANGELOG.md 가 UTF-8 이 아님: {e}"))?;
    // 줄바꿈과 말미 빈 줄은 원본을 따른다.
    let crlf_count = text.matches("\r\n").count();
    let lf_count = text.matches('\n').count() - crlf_count;
    let use_crlf = crlf_count > lf_count;
    let normalized = text.replace("\r\n", "\n");
    let tail_newlines = normalized.len() - normalized.trim_end_matches('\n').len();
    let core = normalized.trim_end_matches('\n');
    let secs = changelog_sections(core);
    if find_section(&secs, ver).is_some() {
        return Err(format!("CHANGELOG 에 [{ver}] 절이 이미 있음"));
    }
    let dups = duplicate_versions(&secs);
    if !dups.is_empty() {
        return Err(format!(
            "CHANGELOG 에 같은 버전 절이 둘 이상이라 고칠 자리를 정할 수 없음: {}",
            dups.join(", ")
        ));
    }
    let Some(unrel) = find_section(&secs, "Unreleased") else {
        return Err("CHANGELOG 에 [Unreleased] 절이 없음".into());
    };
    if secs.first().map(|s| s.ver.as_str()) != Some("Unreleased") {
        return Err("CHANGELOG 첫 절이 [Unreleased] 가 아님: 릴리스 절을 만들지 않음".into());
    }
    let existing_releases: Vec<(Semver, &str)> = secs
        .iter()
        .filter(|s| s.ver != "Unreleased")
        .filter_map(|s| parse_version(&s.ver).ok().map(|v| (v, s.ver.as_str())))
        .collect();
    if !existing_releases.windows(2).all(|w| w[0].0 > w[1].0) {
        return Err(
            "CHANGELOG 기존 릴리스 절 순서가 최신부터가 아님: 릴리스 절을 만들지 않음".into(),
        );
    }
    if let Some((top_sec, top_str)) = existing_releases.first() {
        if new_ver <= *top_sec {
            return Err(format!(
                "VERSION {ver} 이 CHANGELOG 의 기존 첫 릴리스 절 [{top_str}] 보다 크지 않음"
            ));
        }
    }
    if unrel.body.trim().is_empty() {
        return Err("[Unreleased] 절이 비어 있음: 빈 릴리스는 만들지 않음".into());
    }
    if !section_has_content(&unrel.body) {
        return Err(
            "[Unreleased] 절에 변경 내용이 없음(주석·제목·표 머리글뿐): 릴리스 절을 만들지 않음"
                .into(),
        );
    }
    if visible_text(&unrel.body)
        .lines()
        .any(|ln| ln.trim().starts_with("- 빌드 커밋:"))
    {
        return Err("[Unreleased] 절에 이미 빌드 커밋 줄이 있음: 릴리스 절을 만들지 않음".into());
    }
    // prepare 가 만든 절은 check 가 바로 통과해야 한다: README 스냅샷과 스냅샷 목록을 먼저 검증한다.
    let readme_txt = fs::read_to_string(root.join("README.md"))
        .map_err(|e| format!("README.md 읽기 실패: {e}"))?;
    let snap = readme_snapshot(&readme_txt).map_err(|e| format!("README 스냅샷 확인 실패: {e}"))?;
    if snap != data {
        return Err(format!(
            "README 입력 스냅샷({snap})이 데이터 날짜({data})와 달라 릴리스 절을 만들지 않음"
        ));
    }
    let snap_path = format!("data/snapshots/{data}.json");
    let snap_raw = fs::read_to_string(root.join(&snap_path))
        .map_err(|e| format!("스냅샷 목록 {snap_path} 을 읽지 못함: {e}"))?;
    let snap_val: Value = serde_json::from_str(&snap_raw)
        .map_err(|e| format!("스냅샷 목록 {snap_path} JSON 구문 오류: {e}"))?;
    if !snap_val.is_object() {
        return Err(format!("스냅샷 목록 {snap_path} 최상위가 객체가 아님"));
    }
    if let Some(dup) = crate::guide_check::duplicate_json_key(&snap_raw) {
        return Err(format!(
            "스냅샷 목록 {snap_path} 에 같은 키 '{dup}' 가 둘 이상 있음"
        ));
    }
    let snap_errs = manifest_errors(&snap_val, data);
    if !snap_errs.is_empty() {
        return Err(format!(
            "스냅샷 목록 {snap_path} 이 올바르지 않아 릴리스 절을 만들지 않음: {}",
            snap_errs.join("; ")
        ));
    }
    // 빌드 커밋 뒤 결과 경로가 바뀌었으면(커밋된 변경 및 작업 트리 변경 포함) release-check 가 거부한다.
    let mut build_changed_set: std::collections::BTreeSet<String> =
        result_paths_changed(root, &full, "HEAD")?
            .into_iter()
            .collect();
    build_changed_set.extend(result_paths_changed_worktree(root, &full)?);
    let build_changed: Vec<String> = build_changed_set.into_iter().collect();
    if !build_changed.is_empty() {
        return Err(format!(
            "빌드 커밋 {} 뒤에 결과 경로가 {}개 바뀌어 릴리스 절을 만들지 않음: {}",
            &full[..full.len().min(12)],
            build_changed.len(),
            build_changed
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let compare = prev
        .as_ref()
        .map(|(_, name)| format!("`{name}...v{ver}`"))
        .unwrap_or_else(|| "첫 릴리스".into());
    let lines: Vec<&str> = core.lines().collect();
    let nxt = secs
        .iter()
        .find(|s| s.line > unrel.line)
        .map(|s| s.line)
        .unwrap_or(lines.len());

    let mut out: Vec<String> = lines[..unrel.line]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    out.push("## [Unreleased]".into());
    out.push(String::new());
    out.push(format!("## [{ver}] - {date} · 데이터 {data}"));
    out.push(String::new());
    out.push(format!("- 빌드 커밋: `{full}`"));
    out.push(format!("- 비교: {compare}"));
    out.push(String::new());
    out.push(unrel.body.trim_matches('\n').to_string());
    out.push(String::new());
    out.extend(lines[nxt..].iter().map(|s| (*s).to_string()));

    let mut joined = out.join("\n");
    joined.push_str(&"\n".repeat(tail_newlines.max(1)));
    if use_crlf {
        joined = joined.replace('\n', "\r\n");
    }
    let changelog_bytes = joined.into_bytes();
    let version_bytes = format!("{ver}\n").into_bytes();
    // CHANGELOG 와 VERSION 을 함께 교체한다. 한쪽 쓰기가 실패하면 둘 다 그대로 둔다.
    crate::filelock::write_files_atomically(&[
        (path.clone(), changelog_bytes),
        (root.join("VERSION"), version_bytes),
    ])
}

/// 릴리스 날짜의 "오늘"은 실행 환경 시간대와 무관하게 UTC 날짜로 정한다 (#878).
fn today_iso() -> String {
    crate::datetime::format_date(crate::datetime::today_utc())
}

fn usage() {
    eprintln!(
        "usage:\n\
         \x20 klaw-tools release-check check [--head REV] [--allow-major] [--worktree] [--root DIR]\n\
         \x20 klaw-tools release-check bump [--head REV] [--root DIR]\n\
         \x20 klaw-tools release-check prepare X.Y.Z --data D --build-commit S [--date D] [--root DIR]\n\
         \x20 klaw-tools release-check notes [X.Y.Z] [--root DIR]"
    );
}

pub fn run(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        usage();
        return 2;
    };
    let rest = &args[1..];
    match sub {
        "check" => cmd_check(rest),
        "bump" => cmd_bump(rest),
        "prepare" => cmd_prepare(rest),
        "notes" => cmd_notes(rest),
        "-h" | "--help" => {
            usage();
            0
        }
        other => {
            eprintln!("알 수 없는 하위 명령: {other}");
            usage();
            2
        }
    }
}

fn default_root() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// 값이 필요한 옵션 뒤에서 값을 읽는다. 값이 없거나 다음 옵션을 흡수하면 오류다.
fn take_value(args: &[String], i: &mut usize, name: &str) -> Result<String, String> {
    let Some(value) = args.get(*i + 1) else {
        return Err(format!("{name} 뒤에 값이 없습니다"));
    };
    if value.starts_with('-') {
        return Err(format!("{name} 뒤에 값이 없습니다 (다음 인자 {value:?})"));
    }
    *i += 1;
    Ok(value.clone())
}

fn cmd_check(args: &[String]) -> i32 {
    let mut head = "HEAD".to_string();
    let mut head_given = false;
    let mut allow_major = false;
    let mut worktree = false;
    let mut root = default_root();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--head" => match take_value(args, &mut i, "--head") {
                Ok(v) => {
                    head = v;
                    head_given = true;
                }
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--allow-major" => allow_major = true,
            "--worktree" => worktree = true,
            "--root" => match take_value(args, &mut i, "--root") {
                Ok(v) => root = PathBuf::from(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "-h" | "--help" => {
                usage();
                return 0;
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    if worktree && head_given && head != "HEAD" {
        eprintln!(
            "--worktree 는 작업 트리를 읽으므로 --head 와 함께 쓸 수 없습니다(판정 기준이 섞임)"
        );
        return 2;
    }
    let res = run_check_impl(&root, &head, allow_major, worktree);
    let mut bad = 0usize;
    for (ok, msg) in &res {
        println!("{}{}", if *ok { "ok   " } else { "FAIL " }, msg);
        if !*ok {
            bad += 1;
        }
    }
    if bad == 0 {
        println!("RELEASE CHECK OK");
        0
    } else {
        println!("RELEASE CHECK FAILED ({bad})");
        1
    }
}

fn cmd_bump(args: &[String]) -> i32 {
    let mut head = "HEAD".to_string();
    let mut root = default_root();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--head" => match take_value(args, &mut i, "--head") {
                Ok(v) => head = v,
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--root" => match take_value(args, &mut i, "--root") {
                Ok(v) => root = PathBuf::from(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "-h" | "--help" => {
                usage();
                return 0;
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let (all_tags, bad_tags) = match release_tags(&root) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("release-check bump 실패: 릴리스 태그 조회 실패: {e}");
            return 1;
        }
    };
    if !bad_tags.is_empty() {
        eprintln!(
            "release-check bump 실패: 해석할 수 없는 릴리스 태그가 있어 버전 순서를 정할 수 없음: {}",
            bad_tags.join(", ")
        );
        return 1;
    }
    let check_top = |next: Semver| -> Result<(), String> {
        if let Some((top, name)) = all_tags.last() {
            if next <= *top {
                return Err(format!(
                    "다음 버전 {} 이 이미 있는/더 높은 릴리스 태그 {name} 보다 크지 않음",
                    fmt_ver(next)
                ));
            }
        }
        Ok(())
    };
    match previous_tag(&root, &head) {
        Err(e) => {
            eprintln!("release-check bump 실패: {e}");
            1
        }
        Ok(None) => {
            let next = (0, 1, 0);
            if let Err(e) = check_top(next) {
                eprintln!("release-check bump 실패: {e}");
                return 1;
            }
            println!("first 0.1.0");
            0
        }
        Ok(Some((prev_v, prev_name))) => {
            let changed = match result_paths_changed(&root, &prev_name, &head) {
                Ok(changed) => changed,
                Err(e) => {
                    eprintln!("release-check bump 실패: 결과 경로 변경 조회 실패: {e}");
                    return 1;
                }
            };
            let level = required_bump(Some(prev_v), &changed);
            match next_version(prev_v, level) {
                Ok(next) => {
                    if let Err(e) = check_top(next) {
                        eprintln!("release-check bump 실패: {e}");
                        return 1;
                    }
                    println!("{level} {}", fmt_ver(next));
                    0
                }
                Err(e) => {
                    eprintln!("release-check bump 실패: {e}");
                    1
                }
            }
        }
    }
}

fn cmd_prepare(args: &[String]) -> i32 {
    let mut ver: Option<String> = None;
    let mut data: Option<String> = None;
    let mut build: Option<String> = None;
    let mut date = today_iso();
    let mut root = default_root();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--data" => match take_value(args, &mut i, "--data") {
                Ok(v) => data = Some(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--build-commit" => match take_value(args, &mut i, "--build-commit") {
                Ok(v) => build = Some(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--date" => match take_value(args, &mut i, "--date") {
                Ok(v) => date = v,
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--root" => match take_value(args, &mut i, "--root") {
                Ok(v) => root = PathBuf::from(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "-h" | "--help" => {
                usage();
                return 0;
            }
            s if !s.starts_with('-') && ver.is_none() => ver = Some(s.to_string()),
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let (Some(ver), Some(data), Some(build)) = (ver, data, build) else {
        usage();
        return 2;
    };
    match prepare(&root, &ver, &data, &build, &date) {
        Ok(()) => {
            println!("VERSION={ver}, CHANGELOG [{ver}] 절을 만듦");
            0
        }
        Err(e) => {
            eprintln!("prepare 실패: {e}");
            1
        }
    }
}

fn cmd_notes(args: &[String]) -> i32 {
    let mut ver: Option<String> = None;
    let mut root = default_root();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => match take_value(args, &mut i, "--root") {
                Ok(v) => root = PathBuf::from(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "-h" | "--help" => {
                usage();
                return 0;
            }
            s if !s.starts_with('-') && ver.is_none() => ver = Some(s.to_string()),
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let ver = match ver {
        Some(v) => v,
        None => match read_version(&root, None) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        },
    };
    if let Err(e) = parse_version(&ver) {
        eprintln!("릴리스 노트: {e}");
        return 2;
    }
    let text = match fs::read_to_string(root.join("CHANGELOG.md")) {
        Ok(t) => t.replace("\r\n", "\n"),
        Err(e) => {
            eprintln!("CHANGELOG.md 읽기 실패: {e}");
            return 1;
        }
    };
    let secs = changelog_sections(&text);
    let dups = duplicate_versions(&secs);
    if !dups.is_empty() {
        eprintln!(
            "CHANGELOG 에 같은 버전 절이 둘 이상이라 노트를 고를 수 없음: {}",
            dups.join(", ")
        );
        return 1;
    }
    let Some(sec) = find_section(&secs, &ver) else {
        eprintln!("CHANGELOG 에 [{ver}] 절이 없음");
        return 1;
    };
    if !section_has_content(&sec.body) {
        eprintln!("CHANGELOG 의 [{ver}] 절에 변경 내용이 없음");
        return 1;
    }
    println!("{}", sec.body);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn ok_git(root: &Path, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    }

    fn target_json(bodies: u64, bytes: u64, sha: &str, catalog_sha: &str) -> Value {
        serde_json::json!({
            "bodies": bodies,
            "bytes": bytes,
            "catalog": 1,
            "catalog_sha256": catalog_sha,
            "sha256": sha,
        })
    }

    /// targets 로 루트 해시를 다시 계산한 스냅샷 목록.
    fn manifest(date: &str, targets: &[(&str, Value)]) -> Value {
        let mut root_bodies = 0u64;
        let mut root_bytes = 0u64;
        let mut hasher = Sha256::new();
        let mut map = serde_json::Map::new();
        for (name, t) in targets {
            let bodies = t["bodies"].as_u64().unwrap();
            let bytes = t["bytes"].as_u64().unwrap();
            let sha = t["sha256"].as_str().unwrap();
            let catalog_sha = t["catalog_sha256"].as_str().unwrap();
            root_bodies += bodies;
            root_bytes += bytes;
            hasher.update(format!("{name}\t{bodies}\t{sha}\t{catalog_sha}\n").as_bytes());
            map.insert((*name).to_string(), t.clone());
        }
        serde_json::json!({
            "bodies": root_bodies,
            "bytes": root_bytes,
            "date": date,
            "schema": 1,
            "sha256": hex_lower(&hasher.finalize()),
            "targets": map,
        })
    }

    pub(super) struct Fixture {
        pub(super) root: PathBuf,
        pub(super) head: String,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// 릴리스 검사를 돌릴 수 있는 최소 저장소. 태그를 주면 그 태그를 단다.
    pub(super) fn fixture(tag: &str, tag_name: &str) -> Fixture {
        let root =
            std::env::temp_dir().join(format!("klaw_release_724_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("crates")).unwrap();
        fs::create_dir_all(root.join("data/snapshots")).unwrap();
        ok_git(&root, &["init", "-q"]);
        ok_git(&root, &["config", "user.email", "test@example.invalid"]);
        ok_git(&root, &["config", "user.name", "Test"]);
        fs::write(root.join("crates/lib.rs"), "pub fn a() {}\n").unwrap();
        fs::write(root.join("VERSION"), "0.1.1\n").unwrap();
        fs::write(
            root.join("README.md"),
            "<!-- AUTO_CORPUS_REPORT_START -->\n### 최신 전체 코퍼스 빌드\n\n입력 스냅샷: **2026-12-14** · 코퍼스 재분석 완료: **2026-12-15**\n<!-- AUTO_CORPUS_REPORT_END -->\n",
        )
        .unwrap();
        let sha = "a".repeat(64);
        fs::write(
            root.join("data/snapshots/2026-12-14.json"),
            manifest("2026-12-14", &[("law", target_json(10, 100, &sha, &sha))]).to_string(),
        )
        .unwrap();
        fs::write(
            root.join("CHANGELOG.md"),
            "# Changelog\n\n## [Unreleased]\n\n- 문서 수정\n\n## [0.1.0] - 2026-12-10 · 데이터 2026-12-09\n\n- 첫 릴리스\n",
        )
        .unwrap();
        ok_git(&root, &["add", "."]);
        ok_git(&root, &["commit", "-qm", "init"]);
        if !tag_name.is_empty() {
            ok_git(&root, &["tag", tag_name]);
        }
        let head = git_cmd(&root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        Fixture { root, head }
    }

    fn commit(root: &Path, msg: &str) {
        ok_git(root, &["add", "."]);
        ok_git(root, &["commit", "-qm", msg]);
    }

    #[test]
    fn semver_and_bump_rules() {
        assert_eq!(parse_version("0.1.0").unwrap(), (0, 1, 0));
        assert!(parse_version("01.0.0").is_err());
        assert!(bump_ok((0, 1, 0), (0, 1, 1), "minor", false).is_some());
        assert!(bump_ok((0, 1, 0), (0, 2, 0), "minor", false).is_none());
        assert!(bump_ok((0, 1, 0), (1, 0, 0), "minor", false).is_some());
        assert!(bump_ok((0, 1, 0), (1, 0, 0), "minor", true).is_none());
    }

    #[test]
    fn huge_version_is_an_error_not_a_panic() {
        assert!(parse_version("99999999999999999999.0.0").is_err());
        assert!(parse_version("0.0.18446744073709551616").is_err());
        // 상한에서는 다음 버전을 만들 수 없다.
        assert!(next_version((0, u64::MAX, 0), "minor").is_err());
        assert!(next_version((0, 0, u64::MAX), "patch").is_err());
        assert_eq!(next_version((0, 1, 2), "patch").unwrap(), (0, 1, 3));
    }

    #[test]
    fn unparseable_but_shaped_tag_fails_check_instead_of_passing() {
        let fx = fixture("bad-tag", "");
        ok_git(&fx.root, &["tag", "v99999999999999999999.0.0"]);
        ok_git(&fx.root, &["tag", "v0.1.0"]);
        let (tags, bad) = release_tags(&fx.root).unwrap();
        assert_eq!(bad, vec!["v99999999999999999999.0.0".to_string()]);
        assert_eq!(tags.len(), 1);
        let res = run_check_impl(&fx.root, &fx.head, false, false);
        assert!(
            res.iter()
                .any(|(ok, m)| !ok && m.contains("해석할 수 없는 릴리스 태그")),
            "{res:?}"
        );
        // 릴리스 태그가 아닌 이름(`v1.0.0-rc1`)은 판정에 쓰지 않는다.
        ok_git(&fx.root, &["tag", "v1.0.0-rc1"]);
        let (_, bad2) = release_tags(&fx.root).unwrap();
        assert!(
            bad2.iter().all(|n| n == "v99999999999999999999.0.0"),
            "{bad2:?}"
        );
    }

    #[test]
    fn parse_changelog_sections() {
        let md = "# Changelog\n\n## [Unreleased]\n\n- 신규 기능\n\n## [0.1.0] - 2026-12-10 · 데이터 2026-12-09\n\n- 빌드 커밋: `1234567890abcdef`\n- 첫 릴리스\n";
        let secs = changelog_sections(md);
        assert_eq!(secs.len(), 2);
        assert_eq!(secs[0].ver, "Unreleased");
        assert_eq!(secs[1].ver, "0.1.0");
        assert_eq!(secs[1].date.as_deref(), Some("2026-12-10"));
        assert_eq!(secs[1].data.as_deref(), Some("2026-12-09"));
        assert_eq!(secs[1].build.as_deref(), Some("1234567890abcdef"));
        assert_eq!(secs[1].build_lines, 1);
    }

    #[test]
    fn bump_rejects_invalid_head() {
        let root =
            std::env::temp_dir().join(format!("klaw_release_invalid_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let code = cmd_bump(&[
            "--root".into(),
            root.to_string_lossy().into_owned(),
            "--head".into(),
            "no-such-rev".into(),
        ]);
        assert_eq!(code, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn previous_tag_picks_highest_merged_semver_only() {
        let root = std::env::temp_dir().join(format!("klaw_release_merged_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        ok_git(&root, &["init", "-q"]);
        ok_git(&root, &["config", "user.email", "test@example.invalid"]);
        ok_git(&root, &["config", "user.name", "Test"]);
        fs::write(root.join("f.txt"), "1\n").unwrap();
        ok_git(&root, &["add", "."]);
        ok_git(&root, &["commit", "-qm", "c1"]);
        ok_git(&root, &["tag", "v0.1.0"]);
        fs::write(root.join("f.txt"), "2\n").unwrap();
        ok_git(&root, &["commit", "-am", "c2", "-q"]);
        ok_git(&root, &["tag", "v0.2.0"]);
        ok_git(&root, &["checkout", "-qb", "side", "v0.1.0"]);
        fs::write(root.join("side.txt"), "s\n").unwrap();
        ok_git(&root, &["add", "."]);
        ok_git(&root, &["commit", "-qm", "side"]);
        ok_git(&root, &["tag", "v0.9.0"]);

        // v0.2.0 에서는 다른 갈래의 v0.9.0 을 건너뛰고 조상 중 최고 버전인 v0.2.0 을 골라야 한다.
        assert_eq!(
            previous_tag(&root, "v0.2.0").unwrap(),
            Some(((0, 2, 0), "v0.2.0".into()))
        );
        // side 갈래에서는 v0.2.0 이 조상이 아니며 v0.9.0 이 선택된다.
        assert_eq!(
            previous_tag(&root, "side").unwrap(),
            Some(((0, 9, 0), "v0.9.0".into()))
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn check_rejects_unmerged_higher_tag() {
        let fx = fixture("unmerged", "v0.1.0");
        ok_git(&fx.root, &["checkout", "-qb", "side", "v0.1.0"]);
        fs::write(fx.root.join("side.txt"), "s\n").unwrap();
        commit(&fx.root, "side");
        ok_git(&fx.root, &["tag", "v0.9.0"]);
        let res = run_check_impl(&fx.root, &fx.head, false, false);
        assert!(
            res.iter()
                .any(|(ok, m)| !ok && m.contains("최고 릴리스 태그 v0.9.0")),
            "{res:?}"
        );
    }

    #[test]
    fn check_rejects_duplicate_out_of_order_and_bad_dates() {
        let fx = fixture("dup", "v0.1.0");
        // 같은 버전 절 두 개 + 최신이 아래로 간 순서 + 미래 날짜 + 데이터가 릴리스 뒤
        fs::write(
            fx.root.join("CHANGELOG.md"),
            "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.1.1] - 2999-01-01 · 데이터 2999-01-02\n\n- 빌드 커밋: `1111111`\n\n- 내용\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 중복 절\n",
        )
        .unwrap();
        commit(&fx.root, "changelog");
        let head = git_cmd(&fx.root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        let res = run_check_impl(&fx.root, &head, false, false);
        let msgs: Vec<&str> = res
            .iter()
            .filter(|(ok, _)| !ok)
            .map(|(_, m)| m.as_str())
            .collect();
        assert!(
            msgs.iter().any(|m| m.contains("같은 버전 절이 둘 이상")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter().any(|m| m.contains("순서가 최신부터가 아님")),
            "{msgs:?}"
        );
        assert!(msgs.iter().any(|m| m.contains("절 제목 날짜")), "{msgs:?}");
    }

    #[test]
    fn check_rejects_unreleased_not_first() {
        let fx = fixture("order", "v0.1.0");
        fs::write(
            fx.root.join("CHANGELOG.md"),
            "# Changelog\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 내용\n\n## [Unreleased]\n\n- x\n",
        )
        .unwrap();
        commit(&fx.root, "changelog");
        let head = git_cmd(&fx.root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        let res = run_check_impl(&fx.root, &head, false, false);
        assert!(
            res.iter()
                .any(|(ok, m)| !ok && m.contains("첫 절이 [Unreleased]")),
            "{res:?}"
        );
    }

    #[test]
    fn check_ignores_fenced_build_commit_and_empty_bodies() {
        let fx = fixture("fence", "v0.1.0");
        fs::write(
            fx.root.join("CHANGELOG.md"),
            "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n### 제목만\n\n<!-- 주석 -->\n\n```md\n- 빌드 커밋: `1111111`\n```\n",
        )
        .unwrap();
        commit(&fx.root, "changelog");
        let head = git_cmd(&fx.root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        let res = run_check_impl(&fx.root, &head, false, false);
        assert!(
            res.iter()
                .any(|(ok, m)| !ok && m.contains("절에 변경 내용이 있음")),
            "{res:?}"
        );
        assert!(
            res.iter()
                .any(|(ok, m)| !ok && m.contains("빌드 커밋: `<sha>`")),
            "{res:?}"
        );
    }

    #[test]
    fn check_reports_multiple_build_commit_lines() {
        let fx = fixture("multibuild", "v0.1.0");
        let head = fx.head.clone();
        let short = &head[..12];
        fs::write(
            fx.root.join("CHANGELOG.md"),
            format!(
                "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 빌드 커밋: `{short}`\n- 빌드 커밋: `{head}`\n- 내용\n"
            ),
        )
        .unwrap();
        commit(&fx.root, "changelog");
        let head = git_cmd(&fx.root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        let res = run_check_impl(&fx.root, &head, false, false);
        assert!(
            res.iter()
                .any(|(ok, m)| !ok && m.contains("빌드 커밋 줄이 하나")),
            "{res:?}"
        );
    }

    #[test]
    fn readme_snapshot_must_stay_inside_report_block() {
        let fx = fixture("snap-outside", "v0.1.0");
        fs::write(
            fx.root.join("README.md"),
            "<!-- AUTO_CORPUS_REPORT_START -->\n### 최신 전체 코퍼스 빌드\n<!-- AUTO_CORPUS_REPORT_END -->\n\n입력 스냅샷: **2026-12-14**\n",
        )
        .unwrap();
        let head = fx.head.clone();
        let short = &head[..12];
        fs::write(
            fx.root.join("CHANGELOG.md"),
            format!(
                "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 빌드 커밋: `{short}`\n- 내용\n"
            ),
        )
        .unwrap();
        commit(&fx.root, "changelog");
        let head = git_cmd(&fx.root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        let res = run_check_impl(&fx.root, &head, false, false);
        assert!(
            res.iter()
                .any(|(ok, m)| !ok && m.contains("입력 스냅샷(None)")),
            "{res:?}"
        );
    }

    #[test]
    fn manifest_must_be_internally_consistent() {
        let fx = fixture("manifest", "v0.1.0");
        let head = fx.head.clone();
        let short = &head[..12];
        fs::write(
            fx.root.join("CHANGELOG.md"),
            format!(
                "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 빌드 커밋: `{short}`\n- 내용\n"
            ),
        )
        .unwrap();
        let cases = [
            // targets 값이 전부 null 이고 해시가 aaaa… 인 목록
            serde_json::json!({"date":"2026-12-14","bodies":10,"bytes":10,"schema":1,"sha256":"a".repeat(64),"targets":{"law":null}}),
            // 해시만 바꿔 치기한 목록
            serde_json::json!({"date":"2026-12-14","bodies":10,"bytes":10,"schema":1,"sha256":"a".repeat(64),"targets":{"law":{"bodies":10,"bytes":10,"catalog_sha256":"b".repeat(64),"sha256":"b".repeat(64)}}}),
            // 본문 0건
            serde_json::json!({"date":"2026-12-14","bodies":0,"bytes":0,"schema":1,"sha256":"a".repeat(64),"targets":{"law":{"bodies":0,"bytes":0,"catalog_sha256":"b".repeat(64),"sha256":"b".repeat(64)}}}),
        ];
        for case in cases {
            fs::write(
                fx.root.join("data/snapshots/2026-12-14.json"),
                case.to_string(),
            )
            .unwrap();
            commit(&fx.root, "manifest");
            let head = git_cmd(&fx.root, &["rev-parse", "HEAD"])
                .unwrap()
                .trim()
                .to_string();
            let res = run_check_impl(&fx.root, &head, false, false);
            assert!(
                res.iter().any(|(ok, m)| !ok && m.contains("스냅샷 목록")),
                "case {case} => {res:?}"
            );
        }
    }

    #[test]
    fn worktree_code_diff_fenced_headers_empty_body_and_invalid_dates_fail() {
        let fx = fixture("worktree", "v0.1.0");
        // 1) 불가능한 날짜는 prepare 에서 거부돼야 한다.
        let head = fx.head.clone();
        assert!(prepare(&fx.root, "0.1.1", "2026-99-99", &head, "2026-12-15").is_err());
        assert!(prepare(&fx.root, "0.1.1", "2026-02-29", &head, "2026-12-15").is_err());
        // 연도 0 은 윤년이어도 거부한다(#929).
        assert!(!is_valid_iso_date("0000-02-29"));
        assert!(is_valid_iso_date("2000-02-29"));
        assert!(prepare(&fx.root, "0.1.1", "0000-02-29", &head, "2026-12-15").is_err());
        // 데이터 날짜가 릴리스 날짜보다 뒤, 릴리스 날짜가 미래, 빌드 커밋이 조상이 아님
        assert!(prepare(&fx.root, "0.1.1", "2026-12-16", &head, "2026-12-15").is_err());
        assert!(prepare(&fx.root, "0.1.1", "2026-12-14", &head, "2999-01-01").is_err());
        assert!(prepare(&fx.root, "0.1.1", "2026-12-14", "deadbeef", "2026-12-15").is_err());

        // 정상 prepare 후 --worktree 통과 확인
        prepare(&fx.root, "0.1.1", "2026-12-14", &head, "2026-12-15").unwrap();
        let ok_res = run_check_impl(&fx.root, "HEAD", false, true);
        assert!(ok_res.iter().all(|(ok, _)| *ok), "{ok_res:?}");

        // 2) 워킹트리에서 crates/lib.rs 수정 시 --worktree 가 변경을 탐지해 실패해야 한다.
        fs::write(fx.root.join("crates/lib.rs"), "pub fn a() { let _ = 1; }\n").unwrap();
        let wt_res = run_check_impl(&fx.root, "HEAD", false, true);
        assert!(
            wt_res.iter().any(|(ok, m)| !ok && m.contains("필요 minor")),
            "{wt_res:?}"
        );
        assert!(
            wt_res
                .iter()
                .any(|(ok, m)| !ok && m.contains("빌드 커밋과 릴리스 머리 사이")),
            "{wt_res:?}"
        );
        fs::write(fx.root.join("crates/lib.rs"), "pub fn a() {}\n").unwrap();

        // 3) 펜스 코드 블록 안의 ## [...] 헤더는 절 경계로 자르지 않는다.
        let fenced_md = "# Changelog\n\n## [Unreleased]\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n```md\n## [0.0.0] - 2020-01-01\n```\n\n- 유지될 본문\n";
        let secs = changelog_sections(fenced_md);
        assert_eq!(secs.len(), 2, "{secs:?}");
        assert!(secs[1].body.contains("유지될 본문"), "{:?}", secs[1].body);

        // 4) - 빌드 커밋 / - 비교 줄만 남은 빈 절과 0건·불량 해시 스냅샷 거부
        fs::write(
            fx.root.join("CHANGELOG.md"),
            format!(
                "# Changelog\n\n## [Unreleased]\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 빌드 커밋: `{head}`\n- 비교: `v0.1.0...v0.1.1`\n"
            ),
        )
        .unwrap();
        fs::write(
            fx.root.join("data/snapshots/2026-12-14.json"),
            r#"{"date":"2026-12-14","bodies":0,"sha256":"x"}"#,
        )
        .unwrap();
        let bad_res = run_check_impl(&fx.root, "HEAD", false, true);
        assert!(
            bad_res
                .iter()
                .any(|(ok, m)| !ok && m.contains("절에 변경 내용이 있음")),
            "{bad_res:?}"
        );
        assert!(
            bad_res
                .iter()
                .any(|(ok, m)| !ok && m.contains("스냅샷 목록")),
            "{bad_res:?}"
        );
    }

    #[test]
    fn worktree_detects_gitignored_result_file() {
        let fx = fixture("ignored", "v0.1.0");
        fs::write(
            fx.root.join(".gitignore"),
            "lean/KLawC/generated.lean\ncrates/target/\n",
        )
        .unwrap();
        commit(&fx.root, "gitignore");
        fs::create_dir_all(fx.root.join("lean/KLawC")).unwrap();
        fs::write(fx.root.join("lean/KLawC/generated.lean"), "-- 생성물\n").unwrap();
        fs::create_dir_all(fx.root.join("crates/target/debug")).unwrap();
        fs::write(fx.root.join("crates/target/debug/x"), "bin\n").unwrap();
        let changed = result_paths_changed_worktree(&fx.root, &fx.head).unwrap();
        assert!(
            changed.iter().any(|p| p == "lean/KLawC/generated.lean"),
            "{changed:?}"
        );
        // 빌드 산출물 디렉터리는 변경으로 세지 않는다(작업할 때마다 걸리면 쓸 수 없다).
        assert!(
            !changed.iter().any(|p| p.starts_with("crates/target/")),
            "{changed:?}"
        );
    }

    #[test]
    fn prepare_rejects_version_below_tag_and_major_jump() {
        let fx = fixture("prep-range", "v0.2.0");
        let head = fx.head.clone();
        // 지난 태그보다 낮은 버전
        let low = prepare(&fx.root, "0.1.9", "2026-12-14", &head, "2026-12-15");
        assert!(low.is_err(), "{low:?}");
        // 이미 태그가 있는 버전
        let same = prepare(&fx.root, "0.2.0", "2026-12-14", &head, "2026-12-15");
        assert!(same.is_err(), "{same:?}");
        // 결과 경로가 바뀌지 않았으므로 MAJOR 점프는 --allow-major 판단 없이 거부
        let major = prepare(&fx.root, "1.0.0", "2026-12-14", &head, "2026-12-15");
        assert!(major.is_err(), "{major:?}");
        // 결과 경로가 바뀌었는데 PATCH 만 올린 버전
        fs::write(fx.root.join("crates/lib.rs"), "pub fn b() {}\n").unwrap();
        commit(&fx.root, "code");
        let head = git_cmd(&fx.root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        let patch = prepare(&fx.root, "0.2.1", "2026-12-14", &head, "2026-12-15");
        assert!(patch.is_err(), "{patch:?}");
        // MINOR 를 올리면 통과하고, CHANGELOG 는 한 번만 바뀐다.
        let before = fs::read_to_string(fx.root.join("CHANGELOG.md")).unwrap();
        prepare(&fx.root, "0.3.0", "2026-12-14", &head, "2026-12-15").unwrap();
        let after = fs::read_to_string(fx.root.join("CHANGELOG.md")).unwrap();
        assert_ne!(before, after);
        assert!(after.contains("## [0.3.0] - 2026-12-15 · 데이터 2026-12-14"));
        assert_eq!(
            fs::read_to_string(fx.root.join("VERSION")).unwrap(),
            "0.3.0\n"
        );
    }

    #[test]
    fn prepare_keeps_crlf_and_trailing_blank_lines_and_is_atomic() {
        let fx = fixture("prep-crlf", "v0.1.0");
        let head = fx.head.clone();
        let original = "# Changelog\r\n\r\n## [Unreleased]\r\n\r\n- 새 기능\r\n\r\n\r\n";
        fs::write(fx.root.join("CHANGELOG.md"), original).unwrap();
        prepare(&fx.root, "0.2.0", "2026-12-14", &head, "2026-12-15").unwrap();
        let after = fs::read_to_string(fx.root.join("CHANGELOG.md")).unwrap();
        let lone_lf = after.matches('\n').count() - after.matches("\r\n").count();
        assert_eq!(lone_lf, 0, "CRLF 파일이 LF 로 바뀜: {after:?}");
        assert!(
            after.ends_with("\r\n\r\n\r\n"),
            "말미 빈 줄 소실: {after:?}"
        );

        // VERSION 을 디렉터리로 만들어 두 번째 쓰기를 실패시키면 CHANGELOG 도 그대로여야 한다.
        let fx2 = fixture("prep-atomic", "v0.1.0");
        let head2 = fx2.head.clone();
        let before = fs::read_to_string(fx2.root.join("CHANGELOG.md")).unwrap();
        fs::remove_file(fx2.root.join("VERSION")).unwrap();
        fs::create_dir_all(fx2.root.join("VERSION")).unwrap();
        assert!(prepare(&fx2.root, "0.2.0", "2026-12-14", &head2, "2026-12-15").is_err());
        assert_eq!(
            fs::read_to_string(fx2.root.join("CHANGELOG.md")).unwrap(),
            before
        );
    }

    #[test]
    fn notes_validate_version_order_and_empty_body() {
        let fx = fixture("notes", "v0.1.0");
        fs::write(
            fx.root.join("CHANGELOG.md"),
            "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 첫 기록\n\n## [0.1.1] - 2026-12-14 · 데이터 2026-12-13\n\n- 중복\n",
        )
        .unwrap();
        let root = fx.root.to_string_lossy().into_owned();
        // 중복 절
        assert_eq!(
            cmd_notes(&["0.1.1".into(), "--root".into(), root.clone()]),
            1
        );
        // 버전 형식 오류
        assert_eq!(
            cmd_notes(&["not-a-version".into(), "--root".into(), root.clone()]),
            2
        );
        fs::write(
            fx.root.join("CHANGELOG.md"),
            "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 빌드 커밋: `1111111`\n",
        )
        .unwrap();
        // 빈 절
        assert_eq!(cmd_notes(&["0.1.1".into(), "--root".into(), root]), 1);
    }

    #[test]
    fn options_require_values_and_worktree_head_combination_is_rejected() {
        assert_eq!(cmd_check(&["--head".into()]), 2);
        assert_eq!(cmd_check(&["--root".into()]), 2);
        assert_eq!(
            cmd_check(&[
                "--worktree".into(),
                "--head".into(),
                "origin/develop".into()
            ]),
            2
        );
        assert_eq!(cmd_bump(&["--head".into()]), 2);
        assert_eq!(cmd_prepare(&["0.1.0".into(), "--data".into()]), 2);
    }
}

// ---- #878 회귀 시험: release-check ----
#[cfg(test)]
mod tests_878 {
    use super::*;
    use crate::release_check::tests::{fixture, ok_git};

    fn target(bodies: u64, bytes: u64, sha: &str, cat_sha: &str) -> Value {
        serde_json::json!({
            "bodies": bodies,
            "bytes": bytes,
            "catalog": 1,
            "catalog_sha256": cat_sha,
            "sha256": sha,
        })
    }

    fn valid_manifest(bodies: u64, bytes: u64, targets: &[(&str, Value)]) -> Value {
        let mut hasher = Sha256::new();
        let mut map = serde_json::Map::new();
        for (name, t) in targets {
            let b = t["bodies"].as_u64().unwrap();
            let sha = t["sha256"].as_str().unwrap();
            let cat = t["catalog_sha256"].as_str().unwrap();
            hasher.update(format!("{name}\t{b}\t{sha}\t{cat}\n").as_bytes());
            map.insert((*name).to_string(), t.clone());
        }
        serde_json::json!({
            "date": "2026-12-14",
            "bodies": bodies,
            "bytes": bytes,
            "schema": 1,
            "sha256": hex_lower(&hasher.finalize()),
            "targets": map,
        })
    }

    #[test]
    fn bump_rejects_bad_tags_and_unmerged_higher_tag() {
        // 해석할 수 없는 태그
        let fx = fixture("878-bump-bad", "v0.1.0");
        ok_git(&fx.root, &["tag", "v99999999999999999999.0.0"]);
        let root = fx.root.to_string_lossy().into_owned();
        assert_eq!(
            cmd_bump(&[
                "--root".into(),
                root.clone(),
                "--head".into(),
                fx.head.clone()
            ]),
            1
        );

        // 미병합 갈래의 더 높은 태그
        let fx2 = fixture("878-bump-unmerged", "v0.1.0");
        ok_git(&fx2.root, &["checkout", "-qb", "side", "v0.1.0"]);
        fs::write(fx2.root.join("side.txt"), "s\n").unwrap();
        ok_git(&fx2.root, &["add", "."]);
        ok_git(&fx2.root, &["commit", "-qm", "side"]);
        ok_git(&fx2.root, &["tag", "v0.9.0"]);
        let root2 = fx2.root.to_string_lossy().into_owned();
        assert_eq!(
            cmd_bump(&["--root".into(), root2, "--head".into(), fx2.head.clone()]),
            1
        );
    }

    #[test]
    fn prepare_rejects_empty_comment_table_build_line_and_snapshot_mismatch() {
        let fx = fixture("878-prep", "v0.1.0");
        let head = fx.head.clone();
        let base = fs::read_to_string(fx.root.join("CHANGELOG.md")).unwrap();
        let bad_bodies = [
            "# Changelog\n\n## [Unreleased]\n\n<!-- 주석뿐 -->\n",
            "# Changelog\n\n## [Unreleased]\n\n| 항목 | 내용 |\n|---|---|\n",
            "# Changelog\n\n## [Unreleased]\n\n- 빌드 커밋: `1111111`\n- 비교: `x`\n",
        ];
        for body in bad_bodies {
            fs::write(fx.root.join("CHANGELOG.md"), body).unwrap();
            assert!(
                prepare(&fx.root, "0.1.1", "2026-12-14", &head, "2026-12-15").is_err(),
                "{body:?} 로 릴리스 절을 만듦"
            );
        }
        fs::write(fx.root.join("CHANGELOG.md"), &base).unwrap();
        // 스냅샷 목록이 맞지 않으면 거부
        fs::write(
            fx.root.join("data/snapshots/2026-12-14.json"),
            serde_json::json!({"date": "2026-12-14", "bodies": 1}).to_string(),
        )
        .unwrap();
        assert!(prepare(&fx.root, "0.1.1", "2026-12-14", &head, "2026-12-15").is_err());
        let _ = fs::remove_dir_all(&fx.root);
    }

    #[test]
    fn manifest_requires_fields_formats_sums_without_overflow() {
        let sha = "a".repeat(64);
        let cat = "b".repeat(64);
        let ok = valid_manifest(1, 10, &[("law", target(1, 10, &sha, &cat))]);
        assert!(
            manifest_errors(&ok, "2026-12-14").is_empty(),
            "{:?}",
            manifest_errors(&ok, "2026-12-14")
        );

        let mut no_bytes = ok.clone();
        no_bytes.as_object_mut().unwrap().remove("bytes");
        assert!(!manifest_errors(&no_bytes, "2026-12-14").is_empty());
        let mut no_schema = ok.clone();
        no_schema.as_object_mut().unwrap().remove("schema");
        assert!(!manifest_errors(&no_schema, "2026-12-14").is_empty());

        for field in ["bytes", "catalog", "catalog_sha256"] {
            let mut m = ok.clone();
            m["targets"]["law"].as_object_mut().unwrap().remove(field);
            let errs = manifest_errors(&m, "2026-12-14");
            assert!(
                errs.iter().any(|e| e.contains("필드가 없거나")),
                "{field} 누락이 통과함: {errs:?}"
            );
        }
        let bad_cat = valid_manifest(1, 10, &[("law", target(1, 10, &sha, "not-hex"))]);
        assert!(!manifest_errors(&bad_cat, "2026-12-14").is_empty());

        // 덧셈 넘침: 릴리스 빌드에서 wrap 되어 합계가 맞아 보이지 않아야 한다.
        let ov_bodies = valid_manifest(
            1,
            4,
            &[
                ("a", target(u64::MAX, 2, &sha, &cat)),
                ("b", target(2, 2, &sha, &cat)),
            ],
        );
        let errs = manifest_errors(&ov_bodies, "2026-12-14");
        assert!(errs.iter().any(|e| e.contains("u64")), "{errs:?}");
        let ov_bytes = valid_manifest(
            3,
            u64::MAX.wrapping_add(1),
            &[
                ("a", target(1, u64::MAX, &sha, &cat)),
                ("b", target(2, 2, &sha, &cat)),
            ],
        );
        let errs = manifest_errors(&ov_bytes, "2026-12-14");
        assert!(!errs.is_empty(), "bytes 합계 넘침이 통과함: {errs:?}");
    }

    #[test]
    fn visible_lines_inline_code_comment_does_not_hide_duplicate_section() {
        let text = "## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n`<!--`\n\n## [0.1.1] - 2026-12-14 · 데이터 2026-12-13\n";
        let secs = changelog_sections(text);
        assert_eq!(secs.len(), 2, "인라인 코드 안 <!-- 가 절을 가림: {secs:?}");
        assert_eq!(duplicate_versions(&secs), vec!["0.1.1"]);

        // 한 줄짜리 3백틱 인라인 코드나 HTML 주석 안 펜스 표시가 뒤의 중복 절을 가리면 안 된다.
        let inline_triple = "## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n```예시``` 본문\n\n## [0.1.1] - 2026-12-14 · 데이터 2026-12-13\n";
        assert_eq!(
            duplicate_versions(&changelog_sections(inline_triple)),
            vec!["0.1.1"]
        );
        let comment_fence = "## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n<!--\n```\n-->\n\n## [0.1.1] - 2026-12-14 · 데이터 2026-12-13\n";
        assert_eq!(
            duplicate_versions(&changelog_sections(comment_fence)),
            vec!["0.1.1"]
        );

        // 다줄 인라인 코드 안의 `<!--` 도 뒤의 중복 절을 가리면 안 된다.
        let multiline_inline = "## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n`첫줄\n<!-- 둘째줄`\n\n## [0.1.1] - 2026-12-14 · 데이터 2026-12-13\n";
        assert_eq!(
            duplicate_versions(&changelog_sections(multiline_inline)),
            vec!["0.1.1"]
        );

        // 표 머리글·구분선만 있는 절(바깥 파이프 없는 표 포함)은 내용이 아니다.
        assert!(!section_has_content("| 항목 | 내용 |\n|---|---|\n"));
        assert!(!section_has_content("항목 | 내용\n--- | ---\n"));
        assert!(section_has_content(
            "| 항목 | 내용 |\n|---|---|\n| a | b |\n"
        ));
        assert!(section_has_content("항목 | 내용\n--- | ---\na | b\n"));
        assert!(section_has_content("- 실제 변경\n"));
    }

    #[test]
    fn check_rejects_higher_release_section_above_target_and_second_build_sha() {
        let fx = fixture("878-order", "v0.1.0");
        let head = fx.head.clone();
        let short = &head[..12];
        fs::write(
            fx.root.join("CHANGELOG.md"),
            format!(
                "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.2.0] - 2026-12-15 · 데이터 2026-12-14\n\n- 빌드 커밋: `{short}`\n- 내용\n\n## [0.1.1] - 2026-12-14 · 데이터 2026-12-14\n\n- 빌드 커밋: `{short}`\n- 내용\n"
            ),
        )
        .unwrap();
        let res = run_check_impl(&fx.root, "HEAD", false, true);
        assert!(
            res.iter()
                .any(|(ok, m)| !ok && m.contains("첫 릴리스 절임")),
            "{res:?}"
        );

        let fx2 = fixture("878-two-sha", "v0.1.0");
        let head2 = fx2.head.clone();
        let short2 = &head2[..12];
        fs::write(
            fx2.root.join("CHANGELOG.md"),
            format!(
                "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 빌드 커밋: `{short2}` `{head2}`\n- 내용\n"
            ),
        )
        .unwrap();
        let fx2_owned = fx2;
        let res = run_check_impl(&fx2_owned.root, "HEAD", false, true);
        assert!(
            res.iter().any(|(ok, m)| !ok && m.contains("빌드 커밋")),
            "{res:?}"
        );

        // 유효한 빌드 커밋 줄 뒤에 잘못된 두 번째 `- 빌드 커밋:` 줄이 있어도 거부해야 한다.
        fs::write(
            fx2_owned.root.join("CHANGELOG.md"),
            format!(
                "# Changelog\n\n## [Unreleased]\n\n- x\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 빌드 커밋: `{short2}`\n- 빌드 커밋: `{short2}` `{head2}`\n- 내용\n"
            ),
        )
        .unwrap();
        let res2 = run_check_impl(&fx2_owned.root, "HEAD", false, true);
        assert!(
            res2.iter()
                .any(|(ok, m)| !ok && m.contains("빌드 커밋 줄이 하나")),
            "잘못된 두 번째 빌드 커밋 줄이 무시됨: {res2:?}"
        );
    }

    #[test]
    fn result_paths_include_root_build_config() {
        // 양성: 루트 매니페스트·잠금·툴체인 변경은 결과 경로로 세어 MINOR 판정에 닿아야 한다.
        for p in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"] {
            assert!(RESULT_PATHS.contains(&p), "{p} 가 RESULT_PATHS 에 없음");
        }
        // 음성: 문서·CI 경로는 결과 경로가 아니어서 PATCH 판정을 막지 않는다.
        for p in ["docs/RELEASING.md", ".github/workflows/ci.yml", "README.md"] {
            assert!(!RESULT_PATHS.contains(&p), "{p} 가 RESULT_PATHS 에 있음");
        }
    }

    #[test]
    fn build_output_exclusion_is_path_specific() {
        assert!(!is_build_output("pilot/build/mod.rs"));
        assert!(!is_build_output("pilot/dist/mod.rs"));
        assert!(!is_build_output("pilot/target/mod.rs"));
        assert!(is_build_output("crates/target/debug/x"));
        assert!(is_build_output("lean/.lake/x"));
        assert!(is_build_output("pilot/__pycache__/x.pyc"));

        let fx = fixture("878-build", "v0.1.0");
        fs::write(fx.root.join(".gitignore"), "pilot/build/\n").unwrap();
        ok_git(&fx.root, &["add", ".gitignore"]);
        ok_git(&fx.root, &["commit", "-qm", "ignore"]);
        fs::create_dir_all(fx.root.join("pilot/build")).unwrap();
        fs::write(fx.root.join("pilot/build/mod.py"), "x = 1\n").unwrap();
        let changed = result_paths_changed_worktree(&fx.root, &fx.head).unwrap();
        assert!(
            changed.iter().any(|p| p == "pilot/build/mod.py"),
            "build 이름 모듈 디렉터리를 빌드 산출물로 뺐다: {changed:?}"
        );
        let _ = fs::remove_dir_all(&fx.root);
    }

    #[test]
    fn readme_snapshot_rejects_multiple_blocks_or_lines_and_today_is_utc() {
        let ok = "<!-- AUTO_CORPUS_REPORT_START -->\n입력 스냅샷: **2026-12-14**\n<!-- AUTO_CORPUS_REPORT_END -->\n";
        assert_eq!(readme_snapshot(ok).unwrap(), "2026-12-14");
        let two_blocks = format!("{ok}\n{ok}");
        assert!(readme_snapshot(&two_blocks).is_err());
        let two_lines = "<!-- AUTO_CORPUS_REPORT_START -->\n입력 스냅샷: **2026-12-14**\n입력 스냅샷: **2026-12-13**\n<!-- AUTO_CORPUS_REPORT_END -->\n";
        assert!(readme_snapshot(two_lines).is_err());
        let in_fence = format!("```md\n{ok}```\n{ok}");
        assert_eq!(readme_snapshot(&in_fence).unwrap(), "2026-12-14");
        let only_fence = format!("```md\n{ok}```\n");
        assert!(readme_snapshot(&only_fence).is_err());
        let _ = ok;
        let today = today_iso();
        assert_eq!(today, crate::datetime::format_date(crate::datetime::today_utc()));
    }


    #[test]
    fn top_level_fence_is_not_closed_by_quoted_fence_line() {
        let text = "## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n```\n> ```\n## [0.1.1] - 2026-12-14 · 데이터 2026-12-13\n- 빌드 커밋: `abc`\n```\n\n- 실제 변경\n";
        let secs = changelog_sections(text);
        assert_eq!(secs.len(), 1, "펜스 안 절 제목이 노출됨: {secs:?}");

        let inside = "```\n> ```\n<!-- AUTO_CORPUS_REPORT_START -->\n입력 스냅샷: **2026-12-14**\n<!-- AUTO_CORPUS_REPORT_END -->\n```\n";
        assert!(
            readme_snapshot(inside).is_err(),
            "펜스 안 보고 블록 표지를 세었음"
        );
    }

    #[test]
    fn fence_opens_after_unmatched_backtick_line() {
        let text = "`짝 없는 백틱\n```\n## [0.1.1] - 2026-12-14 · 데이터 2026-12-13\n- 빌드 커밋: `abc`\n```\n\n- 실제 변경\n";
        let vis = visible_lines(text);
        assert_eq!(vis[1].1, "", "짝 없는 백틱 뒤 펜스가 열리지 않음");
        assert_eq!(vis[2].1, "");
        assert_eq!(vis[3].1, "");
        assert_eq!(vis[6].1, "- 실제 변경");

        let text2 = "## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n`짝\n```\n## [0.1.1] - 2026-12-14 · 데이터 2026-12-13\n```\n";
        let secs = changelog_sections(text2);
        assert_eq!(secs.len(), 1, "펜스 안 예시 절이 노출됨: {secs:?}");

        let example_body = "## 예시 `짝\n```\n- 펜스 안 줄\n```\n";
        assert!(
            !section_has_content(example_body),
            "펜스 안 예시가 실제 본문으로 노출됨"
        );
    }

    #[test]
    fn readme_snapshot_ignores_markers_inside_multiline_inline_code() {
        let text = "`코드 시작\n<!-- AUTO_CORPUS_REPORT_START -->\n입력 스냅샷: **2026-12-14**\n<!-- AUTO_CORPUS_REPORT_END -->\n코드 끝`\n\n<!-- AUTO_CORPUS_REPORT_START -->\n입력 스냅샷: **2026-12-14**\n<!-- AUTO_CORPUS_REPORT_END -->\n";
        assert_eq!(
            readme_snapshot(text).unwrap(),
            "2026-12-14",
            "다줄 인라인 코드 안 표지를 보고 블록으로 셈"
        );
    }
}

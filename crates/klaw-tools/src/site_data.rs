//! 프로젝트 사이트(site/) 생성 파일 추출기 (`scripts/site_data.py` Rust 포팅, #216, #366, #692).
//!
//! - `klaw-tools site-data [--root DIR] [--commit SHA] [--check]`

use regex::Regex;
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const REPO_URL: &str = "https://github.com/klaw-lean4/klaw-lean4";
const RAW_BASE_URL: &str = "https://raw.githubusercontent.com/klaw-lean4/klaw-lean4/main";
const SVG_ASSETS: [&str; 3] = ["logo.svg", "banner-light.svg", "banner-dark.svg"];

fn is_leap_year(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn is_valid_ymd(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    if !b[0..4].iter().all(u8::is_ascii_digit)
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let Ok(year) = s[0..4].parse::<u32>() else {
        return false;
    };
    let Ok(month) = s[5..7].parse::<u32>() else {
        return false;
    };
    let Ok(day) = s[8..10].parse::<u32>() else {
        return false;
    };
    year >= 1900 && (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month)
}

fn is_valid_commit_sha(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 엄격한 비음수 정수 파서: 순수 숫자 또는 올바른 3자리 천 단위 쉼표 표기만 허용한다 (#692).
fn parse_strict_u64(tok: &str) -> Result<u64, String> {
    if tok.is_empty() {
        return Err("빈 숫자 셀".into());
    }
    if tok.contains(',') {
        let parts: Vec<&str> = tok.split(',').collect();
        if parts.len() < 2
            || !(1..=3).contains(&parts[0].len())
            || !parts[0].bytes().all(|b| b.is_ascii_digit())
            || parts[1..]
                .iter()
                .any(|p| p.len() != 3 || !p.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(format!("잘못된 천 단위 쉼표 표기: {tok}"));
        }
        tok.replace(',', "")
            .parse::<u64>()
            .map_err(|_| format!("u64 범위를 초과한 정수: {tok}"))
    } else {
        if !tok.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("정수가 아닌 셀: {tok}"));
        }
        tok.parse::<u64>()
            .map_err(|_| format!("u64 범위를 초과한 정수: {tok}"))
    }
}

/// 표의 숫자 셀 파싱. 순수 정수 또는 `분자/분모` (선택적 `(비율%)`) 표기만 허용한다 (#692).
fn parse_num(cell: &str) -> Result<u64, String> {
    let s = cell.trim();
    if s.is_empty() {
        return Err("빈 셀".into());
    }
    if let Some((num_part, rest)) = s.split_once('/') {
        let num = parse_strict_u64(num_part.trim())?;
        let rest_t = rest.trim();
        let den_part = rest_t.split_whitespace().next().unwrap_or("");
        parse_strict_u64(den_part).map_err(|e| format!("분모 표기 오류 ({s}): {e}"))?;
        let tail = rest_t[den_part.len()..].trim();
        if !tail.is_empty()
            && !(tail.starts_with('(')
                && tail.ends_with(')')
                && !tail[1..tail.len() - 1].contains(['(', ')']))
        {
            return Err(format!("분수 뒤에 허용되지 않는 텍스트: {s}"));
        }
        Ok(num)
    } else {
        parse_strict_u64(s)
    }
}

fn fmt_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// GFM 표 한 행을 셀로 분할한다. 셀 안의 이스케이프된 파이프(`\|`)는 구분자로 나누지 않고 `|`로 복원한다 (#692).
fn split_table_row(line: &str) -> Result<Vec<String>, String> {
    let trimmed = line.trim();
    let Some(mut inner) = trimmed.strip_prefix('|') else {
        return Err(format!("표 행이 '|'로 시작하지 않음: {trimmed}"));
    };
    // 끝의 이스케이프되지 않은 '|' 를 벗긴다.
    if inner.ends_with('|') {
        let before = &inner[..inner.len() - 1];
        let backslashes = before.bytes().rev().take_while(|&b| b == b'\\').count();
        if backslashes % 2 == 0 {
            inner = before;
        }
    }
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&'|') = chars.peek() {
                chars.next();
                cur.push('|');
            } else {
                cur.push(ch);
            }
        } else if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_string());
    Ok(cells)
}

fn is_separator_cell(cell: &str) -> bool {
    let c = cell.trim();
    if c.is_empty() {
        return false;
    }
    let core = c.strip_prefix(':').unwrap_or(c);
    let core = core.strip_suffix(':').unwrap_or(core);
    !core.is_empty() && core.bytes().all(|b| b == b'-')
}

/// 블록의 첫 번째 마크다운 표를 파싱해 `(header, body, table_end_line_idx)` 를 반환한다.
fn parse_table(lines: &[&str]) -> Result<(Vec<String>, Vec<Vec<String>>, usize), String> {
    let mut rows: Vec<&str> = Vec::new();
    let mut end_idx = 0usize;
    for (idx, ln) in lines.iter().enumerate() {
        if ln.trim_start().starts_with('|') {
            rows.push(ln);
            end_idx = idx + 1;
        } else if !rows.is_empty() {
            break;
        }
    }
    if rows.len() < 3 {
        return Err("코퍼스 보고 블록에 표가 없음".into());
    }
    let header = split_table_row(rows[0])?;
    if header.is_empty() || header.iter().any(|h| h.is_empty()) {
        return Err("표 머리 행에 빈 열 이름이 있음".into());
    }
    let mut seen = HashSet::new();
    for h in &header {
        if !seen.insert(h.as_str()) {
            return Err(format!("표 머리 행에 중복된 열 이름이 있음: {h}"));
        }
    }
    let sep = split_table_row(rows[1])?;
    if sep.len() != header.len() || !sep.iter().all(|c| is_separator_cell(c)) {
        return Err(format!("표의 두 번째 행이 유효한 구분 행이 아님: {}", rows[1].trim()));
    }
    let mut body = Vec::new();
    for r in &rows[2..] {
        let cols = split_table_row(r)?;
        if cols.len() != header.len() {
            return Err(format!(
                "표의 열 수가 다름 ({} != {}): {}",
                cols.len(),
                header.len(),
                cols.first().cloned().unwrap_or_default()
            ));
        }
        body.push(cols);
    }
    Ok((header, body, end_idx))
}

fn has_uri_scheme(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// 저장소 루트 기준 상대 경로를 정규화한다.
/// 루트 밖으로 탈출하는 `..` 는 `None` 을 반환해 깨진 `blob/main/../...` URL 생성을 막는다 (#692).
fn normalize_repo_rel_path(raw: &str) -> Option<(String, bool)> {
    let had_trailing_slash = raw.ends_with('/');
    let stripped = raw.trim_start_matches('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop()?;
        } else {
            parts.push(seg);
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut norm = parts.join("/");
    if had_trailing_slash {
        norm.push('/');
    }
    Some((norm, had_trailing_slash))
}

fn encode_url_spaces(s: &str) -> String {
    s.replace(' ', "%20")
}

fn rewrite_link_target(is_image: bool, target: &str, root: Option<&Path>) -> Option<String> {
    let t = target.trim();
    if t.is_empty() || t.starts_with('#') || t.starts_with("//") || has_uri_scheme(t) {
        return None;
    }
    // 쿼리(?...) 또는 프래그먼트(#...)를 분리해 경로만 정규화한다.
    let split_pos = t.find(['?', '#']).unwrap_or(t.len());
    let (path_part, suffix) = t.split_at(split_pos);
    let (norm, had_trailing_slash) = normalize_repo_rel_path(path_part)?;
    let encoded_path = encode_url_spaces(&norm);
    let encoded_suffix = encode_url_spaces(suffix);
    if is_image {
        Some(format!("{RAW_BASE_URL}/{encoded_path}{encoded_suffix}"))
    } else {
        let probe = norm.trim_end_matches('/');
        let is_dir = had_trailing_slash
            || root.is_some_and(|r| !probe.is_empty() && r.join(probe).is_dir());
        let kind = if is_dir { "tree" } else { "blob" };
        Some(format!("{REPO_URL}/{kind}/main/{encoded_path}{encoded_suffix}"))
    }
}

/// `[label](target "title")` / `![alt](<target> 'title')` 링크를 선형 스캔한다.
/// 반환: `(끝 바이트 인덱스, label, target, title_with_leading_ws)`.
fn parse_inline_link(s: &str, bracket_open: usize) -> Option<(usize, &str, String, &str)> {
    let bytes = s.as_bytes();
    if bytes.get(bracket_open) != Some(&b'[') {
        return None;
    }
    // 대응하는 ']' 를 찾는다 (이스케이프·중첩 대괄호·인라인 코드 고려).
    let mut i = bracket_open + 1;
    let mut depth = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i = (i + 2).min(bytes.len());
            }
            b'`' => {
                let tick_start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                let tick_len = i - tick_start;
                if let Some(close) = find_closing_backticks(s, i, tick_len) {
                    i = close;
                }
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    if depth != 0 || i >= bytes.len() || bytes.get(i + 1) != Some(&b'(') {
        return None;
    }
    let label = &s[bracket_open + 1..i];
    let mut j = i + 2;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j >= bytes.len() {
        return None;
    }
    let target = if bytes[j] == b'<' {
        j += 1;
        let mut t = String::new();
        let mut closed = false;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' if j + 1 < bytes.len() => {
                    t.push(bytes[j + 1] as char);
                    j += 2;
                }
                b'>' => {
                    j += 1;
                    closed = true;
                    break;
                }
                b'\n' | b'\r' | b'<' => return None,
                _ => {
                    let ch = s[j..].chars().next()?;
                    t.push(ch);
                    j += ch.len_utf8();
                }
            }
        }
        if !closed {
            return None;
        }
        t
    } else {
        let start = j;
        let mut paren_depth = 0usize;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' if j + 1 < bytes.len() => j += 2,
                b'(' => {
                    paren_depth += 1;
                    j += 1;
                }
                b')' => {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth -= 1;
                    j += 1;
                }
                b if b.is_ascii_whitespace() => break,
                _ => j += 1,
            }
        }
        if j == start {
            return None;
        }
        s[start..j].to_string()
    };

    let title_start = j;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j >= bytes.len() {
        return None;
    }
    let title_end = if bytes[j] == b')' {
        title_start
    } else if matches!(bytes[j], b'"' | b'\'' | b'(') {
        let close_delim = if bytes[j] == b'(' { b')' } else { bytes[j] };
        j += 1;
        let mut closed = false;
        while j < bytes.len() {
            if bytes[j] == b'\\' && j + 1 < bytes.len() {
                j += 2;
            } else if bytes[j] == close_delim {
                j += 1;
                closed = true;
                break;
            } else if bytes[j] == b'\n' || bytes[j] == b'\r' {
                return None;
            } else {
                j += 1;
            }
        }
        if !closed {
            return None;
        }
        let te = j;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if bytes.get(j) != Some(&b')') {
            return None;
        }
        te
    } else {
        return None;
    };
    let title = &s[title_start..title_end];
    Some((j + 1, label, target, title))
}

fn find_closing_backticks(s: &str, mut i: usize, tick_len: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - start == tick_len {
                return Some(i);
            }
        } else {
            i += 1;
        }
    }
    None
}

/// 마크다운 상대 링크·이미지를 GitHub 절대 URL 로 변환한다.
/// 인라인 코드 조각(`` `...` ``) 안의 텍스트는 건드리지 않는다 (#692).
fn rel_to_github(md: &str, root: Option<&Path>) -> String {
    let bytes = md.as_bytes();
    let mut out = String::with_capacity(md.len());
    let mut i = 0usize;
    while i < bytes.len() {
        // 인라인 코드 조각은 그대로 보존한다.
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let tick_len = i - start;
            if let Some(close) = find_closing_backticks(md, i, tick_len) {
                out.push_str(&md[start..close]);
                i = close;
            } else {
                out.push_str(&md[start..i]);
            }
            continue;
        }
        let is_image = bytes[i] == b'!' && bytes.get(i + 1) == Some(&b'[');
        if is_image || bytes[i] == b'[' {
            let bracket_pos = if is_image { i + 1 } else { i };
            if let Some((end, label, target, title)) = parse_inline_link(md, bracket_pos) {
                let rewritten_label = rel_to_github(label, root);
                let prefix = if is_image { "!" } else { "" };
                if let Some(new_url) = rewrite_link_target(is_image, &target, root) {
                    out.push_str(&format!("{prefix}[{rewritten_label}]({new_url}{title})"));
                } else {
                    // 외부 링크·스킴·프로토콜 상대 URL·루트 이탈 상대 경로는 대상 원본을 유지한다.
                    let orig_tail = &md[bracket_pos + 1 + label.len()..end];
                    out.push_str(&format!("{prefix}[{rewritten_label}{orig_tail}"));
                }
                i = end;
                continue;
            }
        }
        let ch = md[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Liquid `{% raw %}` 블록으로 감싼다.
/// `{%endraw%}`, `{% endraw%}`, `{%- endraw -%}` 등 모든 변형의 앞 `{%` 를
/// `{% endraw %}{{ "{%" }}{% raw %}` 로 분리해 원문 문자열을 한 글자도 바꾸지 않고 Liquid 탈출을 차단한다 (#692).
fn wrap_raw(md: &str) -> String {
    let endraw_re = Regex::new(r"(?i)\{%-?\s*endraw\s*-?%\}").unwrap();
    let escaped = endraw_re.replace_all(md, |caps: &regex::Captures| {
        let matched = &caps[0];
        let rest = &matched[2..];
        format!("{{% endraw %}}{{{{ \"{{%\" }}}}{{% raw %}}{rest}")
    });
    format!("{{% raw %}}\n{escaped}\n{{% endraw %}}\n")
}

struct CorpusData {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    note: String,
    snapshot: String,
    reanalyzed: String,
    totals: [(&'static str, u64); 5],
}

fn find_exact_column(header: &[String], allowed_names: &[&str], field: &str) -> Result<usize, String> {
    let matches: Vec<usize> = header
        .iter()
        .enumerate()
        .filter(|(_, h)| allowed_names.iter().any(|&name| h.as_str() == name))
        .map(|(i, _)| i)
        .collect();
    match matches.as_slice() {
        [idx] => Ok(*idx),
        [] => Err(format!(
            "README.md AUTO_CORPUS_REPORT 표에 필수 집계 열이 없음 ({field}, 허용 머리: {})",
            allowed_names.join(" | ")
        )),
        _ => Err(format!(
            "README.md AUTO_CORPUS_REPORT 표에 {field} 후보 열이 2개 이상 겹침"
        )),
    }
}

fn sum_column(rows: &[Vec<String>], idx: usize, col_name: &str) -> Result<u64, String> {
    let mut sum = 0u64;
    for (row_idx, r) in rows.iter().enumerate() {
        let v = parse_num(&r[idx]).map_err(|e| {
            format!(
                "표 '{col_name}' 열 {}행('{}') 숫자 파싱 실패: {e}",
                row_idx + 1,
                r[idx]
            )
        })?;
        sum = sum
            .checked_add(v)
            .ok_or_else(|| format!("표 '{col_name}' 열 합계가 u64 범위를 초과함"))?;
    }
    Ok(sum)
}

fn parse_corpus(readme: &str, root: Option<&Path>) -> Result<CorpusData, String> {
    let block_re = Regex::new(
        r"(?s)<!-- AUTO_CORPUS_REPORT_START -->(.*?)<!-- AUTO_CORPUS_REPORT_END -->",
    )
    .unwrap();
    let Some(caps) = block_re.captures(readme) else {
        return Err("README.md 에 AUTO_CORPUS_REPORT 블록이 없음".into());
    };
    let block = caps[1].trim_matches('\n');
    let lines: Vec<&str> = block.lines().collect();
    let (header, rows, first_table_end) = parse_table(&lines)?;

    // 첫 번째 표 뒤의 모든 내용(두 번째 표·소제목·문단 구분 포함)을 원문 구조 그대로 노트에 보존한다 (#692).
    let raw_note = lines[first_table_end..]
        .iter()
        .map(|s| s.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    let note = rel_to_github(&raw_note, root);

    let snap_re = Regex::new(r"입력 스냅샷:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*").unwrap();
    let rean_re = Regex::new(r"코퍼스 재분석 완료:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*").unwrap();
    let snapshot = snap_re
        .captures(block)
        .map(|c| c[1].to_string())
        .ok_or_else(|| "README.md AUTO_CORPUS_REPORT 블록에 '입력 스냅샷' 날짜가 없음".to_string())?;
    if !is_valid_ymd(&snapshot) {
        return Err(format!("유효하지 않은 입력 스냅샷 날짜: {snapshot}"));
    }
    let reanalyzed = rean_re
        .captures(block)
        .map(|c| c[1].to_string())
        .ok_or_else(|| {
            "README.md AUTO_CORPUS_REPORT 블록에 '코퍼스 재분석 완료' 날짜가 없음".to_string()
        })?;
    if !is_valid_ymd(&reanalyzed) {
        return Err(format!("유효하지 않은 코퍼스 재분석 날짜: {reanalyzed}"));
    }

    let specs: [(&'static str, &[&str]); 5] = [
        ("laws", &["법령"]),
        ("valid_refs", &["유효 인용 / 전체", "유효 인용"]),
        ("roundtrip", &["원문 왕복"]),
        ("ir", &["IR 파싱"]),
        (
            "audited",
            &["Lean 감사 선언(실행 합계)", "Lean 감사 선언", "Lean 감사"],
        ),
    ];
    let mut totals_vec = Vec::with_capacity(5);
    for (field, allowed) in specs {
        let idx = find_exact_column(&header, allowed, field)?;
        let total = sum_column(&rows, idx, &header[idx])?;
        totals_vec.push((field, total));
    }
    let totals = [
        totals_vec[0],
        totals_vec[1],
        totals_vec[2],
        totals_vec[3],
        totals_vec[4],
    ];

    Ok(CorpusData {
        header,
        rows,
        note,
        snapshot,
        reanalyzed,
        totals,
    })
}

fn fence_open_delim(line: &str) -> Option<(char, usize)> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &line[leading_spaces..];
    let ch = rest.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = rest.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    // CommonMark: 백틱 코드 펜스의 info string 에는 백틱이 올 수 없다(예: ```code``` 는 인라인 코드).
    if ch == '`' && rest[count..].contains('`') {
        return None;
    }
    Some((ch, count))
}

fn is_fence_close(line: &str, fch: char, fcnt: usize) -> bool {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    let trimmed = line[leading_spaces..].trim_end();
    let count = trimmed.chars().take_while(|&c| c == fch).count();
    count >= fcnt && count == trimmed.len()
}

fn transform_changelog(text: &str, root: Option<&Path>) -> String {
    let heading_re = Regex::new(r"^(#{2,5}) ").unwrap();
    // 코드블록 외부의 첫 `## ` 절부터 추출한다.
    let lines: Vec<&str> = text.split('\n').collect();
    let mut start_idx = 0usize;
    let mut in_fence: Option<(char, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some((fch, fcnt)) = in_fence {
            if is_fence_close(line, fch, fcnt) {
                in_fence = None;
            }
            continue;
        }
        if let Some(d) = fence_open_delim(line) {
            in_fence = Some(d);
            continue;
        }
        if line.starts_with("## ") {
            start_idx = i;
            break;
        }
    }

    let mut out = Vec::with_capacity(lines.len().saturating_sub(start_idx));
    let mut fence: Option<(char, usize)> = None;
    for line in &lines[start_idx..] {
        if let Some((fch, fcnt)) = fence {
            if is_fence_close(line, fch, fcnt) {
                fence = None;
            }
            out.push((*line).to_string());
            continue;
        }
        if let Some(d) = fence_open_delim(line) {
            fence = Some(d);
            out.push((*line).to_string());
            continue;
        }
        if let Some(rest) = line.strip_prefix("###### ") {
            // Markdown 에는 7단계(# 7개) 제목이 없으므로 의미론적 7단계 제목으로 내린다 (#692).
            let body = rel_to_github(rest.trim(), root);
            out.push(format!(
                "<p class=\"heading-7\" role=\"heading\" aria-level=\"7\"><strong>{body}</strong></p>"
            ));
        } else {
            let shifted = heading_re.replace(line, "#$1 ");
            out.push(rel_to_github(&shifted, root));
        }
    }
    out.join("\n")
}

fn head_commit(root: &Path) -> String {
    Command::new("git")
        .args(["-C", &root.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// 모든 대상 파일을 임시 파일에 먼저 기록한 뒤 백업·롤백 보장을 두고 일괄 교체한다 (#692).
pub(crate) fn write_files_atomically(entries: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    let pid = std::process::id();
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(entries.len());

    // 1) 모든 임시 파일 준비 — 실패 시 기존 파일은 전혀 건드리지 않고 임시 파일만 정리.
    for (idx, (dest, bytes)) in entries.iter().enumerate() {
        if dest.is_dir() {
            for (_, tmp) in &staged {
                let _ = fs::remove_file(tmp);
            }
            return Err(format!("대상 경로가 디렉터리임: {}", dest.display()));
        }
        let parent = dest
            .parent()
            .ok_or_else(|| format!("상위 디렉터리가 없는 경로: {}", dest.display()))?;
        if let Err(e) = fs::create_dir_all(parent) {
            for (_, tmp) in &staged {
                let _ = fs::remove_file(tmp);
            }
            return Err(format!("디렉터리 생성 실패 ({}): {e}", parent.display()));
        }
        let file_name = dest
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("잘못된 파일 이름: {}", dest.display()))?;
        let tmp_path = parent.join(format!(".{file_name}.site_data_tmp.{pid}.{idx}"));
        if let Err(e) = fs::write(&tmp_path, bytes) {
            let _ = fs::remove_file(&tmp_path);
            for (_, prev_tmp) in &staged {
                let _ = fs::remove_file(prev_tmp);
            }
            return Err(format!("임시 파일 쓰기 실패 ({}): {e}", dest.display()));
        }
        staged.push((dest.clone(), tmp_path));
    }

    // 2) 백업 후 순차 교체 — 중간 실패 시 이미 교체한 파일을 백업에서 롤백.
    let mut backups: Vec<(PathBuf, Option<PathBuf>)> = Vec::with_capacity(staged.len());
    let mut commit_err: Option<String> = None;

    for (idx, (dest, tmp_path)) in staged.iter().enumerate() {
        let bak_path = if dest.exists() {
            let parent = dest.parent().unwrap();
            let file_name = dest.file_name().unwrap().to_string_lossy();
            let bak = parent.join(format!(".{file_name}.site_data_bak.{pid}.{idx}"));
            if let Err(e) = fs::rename(dest, &bak) {
                commit_err = Some(format!("기존 파일 백업 실패 ({}): {e}", dest.display()));
                break;
            }
            Some(bak)
        } else {
            None
        };
        if let Err(e) = fs::rename(tmp_path, dest) {
            // 방금 백업한 현재 항목 복구
            if let Some(ref bak) = bak_path {
                let _ = fs::rename(bak, dest);
            }
            commit_err = Some(format!("파일 교체 실패 ({}): {e}", dest.display()));
            break;
        }
        backups.push((dest.clone(), bak_path));
    }

    if let Some(err) = commit_err {
        for (dest, bak_opt) in backups.into_iter().rev() {
            let _ = fs::remove_file(&dest);
            if let Some(bak) = bak_opt {
                let _ = fs::rename(&bak, &dest);
            }
        }
        for (_, tmp_path) in &staged {
            let _ = fs::remove_file(tmp_path);
        }
        return Err(err);
    }

    for (_, bak_opt) in backups {
        if let Some(bak) = bak_opt {
            let _ = fs::remove_file(bak);
        }
    }
    Ok(())
}

fn require_option_value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    let Some(val) = args.get(*i) else {
        return Err(format!("{flag} 옵션에 값이 없습니다"));
    };
    if val.is_empty() || val.starts_with('-') {
        return Err(format!("{flag} 옵션 값이 비었거나 다른 옵션으로 보입니다: {val}"));
    }
    Ok(val.as_str())
}

pub fn run(args: &[String]) -> i32 {
    let mut root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut commit = String::new();
    let mut check_only = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => match require_option_value(args, &mut i, "--root") {
                Ok(s) => root = PathBuf::from(s),
                Err(e) => {
                    eprintln!("site-data 인자 오류: {e}");
                    return 2;
                }
            },
            "--commit" => match require_option_value(args, &mut i, "--commit") {
                Ok(s) => commit = s.to_string(),
                Err(e) => {
                    eprintln!("site-data 인자 오류: {e}");
                    return 2;
                }
            },
            "--check" => check_only = true,
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools site-data [--root DIR] [--commit SHA] [--check]");
                return 0;
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }

    let readme = match fs::read_to_string(root.join("README.md")) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("README.md 읽기 실패: {e}");
            return 1;
        }
    };
    let corpus = match parse_corpus(&readme, Some(&root)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("site-data 실패: {e}");
            return 1;
        }
    };
    let bd_re = Regex::new(r"<!-- AUTO_BUILD_DATE -->(.*?)<!-- /AUTO_BUILD_DATE -->").unwrap();
    let check_date = match bd_re.captures(&readme).map(|c| c[1].trim().to_string()) {
        Some(d) if is_valid_ymd(&d) => d,
        Some(d) => {
            eprintln!("유효하지 않은 AUTO_BUILD_DATE 날짜: {d}");
            return 1;
        }
        None => {
            eprintln!("README.md 에 AUTO_BUILD_DATE 표식이 없습니다");
            return 1;
        }
    };
    let version = match fs::read_to_string(root.join("VERSION")) {
        Ok(s) if !s.trim().is_empty() => s.trim().to_string(),
        Ok(_) => {
            eprintln!("VERSION 파일이 비어 있습니다");
            return 1;
        }
        Err(e) => {
            eprintln!("VERSION 읽기 실패: {e}");
            return 1;
        }
    };
    let commit_sha = if commit.is_empty() {
        head_commit(&root)
    } else {
        commit
    };
    if !is_valid_commit_sha(commit_sha.trim()) {
        eprintln!(
            "유효한 커밋 SHA 를 확인할 수 없습니다 (7~40자리 16진수 필요): '{commit_sha}'"
        );
        return 1;
    }
    let commit_sha = commit_sha.trim().to_string();

    let mut totals_map = serde_json::Map::new();
    let mut totals_fmt = serde_json::Map::new();
    for (k, n) in corpus.totals {
        totals_map.insert(k.into(), json!(n));
        totals_fmt.insert(k.into(), json!(fmt_commas(n)));
    }
    let meta = json!({
        "version": version,
        "snapshot": corpus.snapshot,
        "reanalyzed": corpus.reanalyzed,
        "check_date": check_date,
        "commit": commit_sha,
        "totals": totals_map,
        "totals_fmt": totals_fmt,
    });

    let changelog_src = match fs::read_to_string(root.join("CHANGELOG.md")) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("CHANGELOG.md 읽기 실패: {e}");
            return 1;
        }
    };
    let log = transform_changelog(&changelog_src, Some(&root));
    let corpus_json = json!({
        "header": corpus.header,
        "rows": corpus.rows,
        "note": corpus.note,
    });

    let meta_str = serde_json::to_string_pretty(&meta).unwrap();
    let corpus_str = serde_json::to_string_pretty(&corpus_json).unwrap();
    let note_str = wrap_raw(&corpus.note);
    let log_str = wrap_raw(&log);

    let site = root.join("site");
    let data = site.join("_data/generated");
    let inc = site.join("_includes/generated");
    let img = site.join("assets/img");

    let mut all_outputs: Vec<(PathBuf, Vec<u8>)> = vec![
        (data.join("meta.json"), meta_str.as_bytes().to_vec()),
        (data.join("corpus.json"), corpus_str.as_bytes().to_vec()),
        (inc.join("corpus-note.md"), note_str.as_bytes().to_vec()),
        (inc.join("changelog.md"), log_str.as_bytes().to_vec()),
    ];

    for svg in SVG_ASSETS {
        let src = root.join("assets").join(svg);
        let bytes = match fs::read(&src) {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => {
                eprintln!("필수 로고·배너 원본이 비어 있습니다: {}", src.display());
                return 1;
            }
            Err(e) => {
                eprintln!("필수 로고·배너 원본 읽기 실패 ({}): {e}", src.display());
                return 1;
            }
        };
        all_outputs.push((img.join(svg), bytes));
    }

    if check_only {
        let mut mismatches = Vec::new();
        for (path, expected) in &all_outputs {
            match fs::read(path) {
                Ok(actual) if actual == *expected => {}
                Ok(_) => mismatches.push(format!("불일치: {}", path.display())),
                Err(e) => mismatches.push(format!("누락/읽기 실패 ({}): {e}", path.display())),
            }
        }
        if !mismatches.is_empty() {
            for m in &mismatches {
                eprintln!("site-data --check 실패: {m}");
            }
            return 1;
        }
        println!("{meta_str}");
        return 0;
    }

    if let Err(e) = write_files_atomically(&all_outputs) {
        eprintln!("site-data 출력 실패: {e}");
        return 1;
    }

    let laws_str = fmt_commas(corpus.totals[0].1);
    println!(
        "site_data: 코드 v{}, 스냅샷 {}, 법령 {}",
        meta["version"].as_str().unwrap_or(""),
        meta["snapshot"].as_str().unwrap_or(""),
        laws_str
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_test_assets(dir: &Path) {
        let assets = dir.join("assets");
        fs::create_dir_all(&assets).unwrap();
        for svg in SVG_ASSETS {
            fs::write(assets.join(svg), format!("<svg>{svg}</svg>\n")).unwrap();
        }
    }

    fn base_readme() -> &'static str {
        "\
<!-- AUTO_BUILD_DATE -->2026-12-16<!-- /AUTO_BUILD_DATE -->
<!-- AUTO_CORPUS_REPORT_START -->
입력 스냅샷: **2026-12-14** · 코퍼스 재분석 완료: **2026-12-16**

| 구분 | 법령 | 유효 인용 | 원문 왕복 | IR 파싱 | Lean 감사 |
|---|---:|---:|---:|---:|---:|
| 법률 | 10 | 20 | 30 | 40 | 50 |
<!-- AUTO_CORPUS_REPORT_END -->
"
    }

    #[test]
    fn fmt_commas_and_rel_links() {
        assert_eq!(fmt_commas(1234567), "1,234,567");
        assert_eq!(
            rel_to_github(
                "보기 [문서](docs/RIGOR.md), [커널](lean/), ![배너](assets/banner-light.svg), [외부](https://example.com)",
                None,
            ),
            format!(
                "보기 [문서]({REPO_URL}/blob/main/docs/RIGOR.md), [커널]({REPO_URL}/tree/main/lean/), ![배너]({RAW_BASE_URL}/assets/banner-light.svg), [외부](https://example.com)"
            )
        );
    }

    #[test]
    fn rel_to_github_handles_titles_angles_schemes_parent_paths_and_inline_code() {
        // 제목 있는 링크와 꺾쇠 경로(#692)
        assert_eq!(
            rel_to_github("[x](docs/a.md \"제목\") [y](<docs/a b.md>)", None),
            format!(
                "[x]({REPO_URL}/blob/main/docs/a.md \"제목\") [y]({REPO_URL}/blob/main/docs/a%20b.md)"
            )
        );
        // 선두 '/' 이중 슬래시 제거, 내부 '..' 정규화, 루트 이탈 '..' 는 깨진 blob URL 미생성
        assert_eq!(
            rel_to_github("[a](/docs/a.md) [b](docs/../README.md) [c](../README.md)", None),
            format!(
                "[a]({REPO_URL}/blob/main/docs/a.md) [b]({REPO_URL}/blob/main/README.md) [c](../README.md)"
            )
        );
        // tel:, 프로토콜 상대 URL, 프래그먼트, 인라인 코드 조각 보호
        assert_eq!(
            rel_to_github(
                "[t](tel:123) [p](//example.com/a) [h](#sec) `[code](docs/a.md)` ``[c2](docs/b.md)``",
                None,
            ),
            "[t](tel:123) [p](//example.com/a) [h](#sec) `[code](docs/a.md)` ``[c2](docs/b.md)``"
        );
        // 이미지 꺾쇠 경로 + 제목
        assert_eq!(
            rel_to_github("![img](<assets/my logo.svg> \"로고\")", None),
            format!("![img]({RAW_BASE_URL}/assets/my%20logo.svg \"로고\")")
        );
    }

    #[test]
    fn wrap_raw_blocks_all_endraw_variants_without_erasing_text() {
        let src = "a {% endraw %} b {%endraw%} c {% endraw%} d {%- endraw -%} {{ 1 | plus: 1 }}";
        let wrapped = wrap_raw(src);
        assert!(wrapped.starts_with("{% raw %}\n"));
        assert!(wrapped.ends_with("\n{% endraw %}\n"));
        // Liquid 가 평가할 때 raw 블록 바깥에 원문 본문이 풀려나오면 안 된다.
        let inner = wrapped
            .strip_prefix("{% raw %}\n")
            .unwrap()
            .strip_suffix("\n{% endraw %}\n")
            .unwrap();
        // raw 를 닫은 직후에는 반드시 리터럴 `{{ "{%" }}` 와 다시 `{% raw %}` 만 와야 한다.
        let parts: Vec<&str> = inner.split("{% endraw %}{{ \"{%\" }}{% raw %}").collect();
        assert_eq!(parts.len(), 5, "endraw 변형 4개 모두 안전 분리되어야 함: {inner}");
        // Liquid 평가 결과를 시뮬레이션하면 원문과 바이트 단위로 동일해야 한다.
        let rendered = parts.join("{%");
        assert_eq!(rendered, src);
    }

    #[test]
    fn transform_changelog_preserves_fenced_code_comments_and_h6() {
        let md = "# Changelog\n\n```md\n## fenced intro heading\n```\n\n## [1.0.0] - 2026-01-01\n\n```sh\n## keep this comment\n###### keep h6 in fence\n```\n\n```inline_code```\n\n### 변경\n###### 세부 항목 [문서](docs/a.md)\n- [커널](lean/) ![로고](assets/logo.svg)\n";
        let out = transform_changelog(md, None);
        assert!(!out.contains("fenced intro heading"), "펜스 안 첫 ## 에서 잘리면 안 됨: {out}");
        assert!(out.contains("### [1.0.0] - 2026-01-01"), "{out}");
        assert!(out.contains("\n## keep this comment\n"), "{out}");
        assert!(out.contains("\n###### keep h6 in fence\n"), "{out}");
        assert!(out.contains("#### 변경"), "인라인 3연속 백틱 줄이 펜스로 오인되면 안 됨: {out}");
        assert!(
            out.contains(&format!(
                "<p class=\"heading-7\" role=\"heading\" aria-level=\"7\"><strong>세부 항목 [문서]({REPO_URL}/blob/main/docs/a.md)</strong></p>"
            )),
            "###### 제목은 7단계 의미론적 제목으로 내려가야 함: {out}"
        );
        assert!(out.contains(&format!("({REPO_URL}/tree/main/lean/)")), "{out}");
        assert!(out.contains(&format!("({RAW_BASE_URL}/assets/logo.svg)")), "{out}");
    }

    #[test]
    #[ignore = "monorepo-only test; feature moved to split repo"]
    fn parse_corpus_preserves_second_table_and_paragraphs_on_real_readme() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let readme = fs::read_to_string(repo_root.join("README.md")).unwrap();
        let corpus = parse_corpus(&readme, Some(&repo_root)).unwrap();
        assert!(corpus.note.contains("#### 전체 원문 분류 처리 현황"), "두 번째 표 제목 소실: {}", corpus.note);
        assert!(corpus.note.contains("| 행정심판례 |"), "두 번째 표 행 소실: {}", corpus.note);
        assert!(
            corpus.note.contains("분석을 하지 않습니다.\n\n위임 미이행과"),
            "설명 두 문단이 한 문단으로 합쳐짐: {}",
            corpus.note
        );
        assert_eq!(corpus.totals[0].1, 29_512 + 162_348);
    }

    #[test]
    fn parse_table_and_num_reject_malformed_cells_separators_and_ambiguous_headers() {
        // 잘못된 숫자 셀(-, 1.9, 12,34)은 합계에서 침묵 누락·절삭되지 않고 실패해야 한다 (#692).
        for bad_cell in ["-", "—", "1.9", "12,34", "", "-5", "99999999999999999999999"] {
            let md = base_readme().replace("| 법률 | 10 |", &format!("| 법률 | {bad_cell} |"));
            assert!(
                parse_corpus(&md, None).is_err(),
                "잘못된 셀 '{bad_cell}' 이 통과함"
            );
        }

        // 두 번째 행이 구분 행이 아니면 거부
        let bad_sep = base_readme().replace("|---|---:|---:|---:|---:|---:|", "| x | 1 | 2 | 3 | 4 | 5 |");
        assert!(parse_corpus(&bad_sep, None).is_err());

        // 이스케이프된 파이프(\|)는 열 구분자로 쪼개지지 않고 셀 값에 '|' 로 복원되어야 한다.
        let escaped_pipe = base_readme().replace("| 법률 |", "| 법률\\|규칙 |");
        let parsed = parse_corpus(&escaped_pipe, None).unwrap();
        assert_eq!(parsed.rows[0][0], "법률|규칙");

        // 중복 열 이름 거부
        let dup_header = base_readme()
            .replace("| 구분 | 법령 | 유효 인용 | 원문 왕복 | IR 파싱 | Lean 감사 |", "| 구분 | 법령 | 법령 | 원문 왕복 | IR 파싱 | Lean 감사 |");
        assert!(parse_corpus(&dup_header, None).is_err());

        // 접두어만 같은 모호한 열(정확 일치 없음) 거부
        let prefix_only = base_readme().replace("| 법령 |", "| 법령 수 |");
        assert!(parse_corpus(&prefix_only, None).is_err());

        // 유효하지 않은 달력 날짜(2026-99-99, 비윤년 2026-02-29) 거부
        assert!(parse_corpus(&base_readme().replace("2026-12-14", "2026-99-99"), None).is_err());
        assert!(parse_corpus(&base_readme().replace("2026-12-14", "2026-02-29"), None).is_err());
        assert!(parse_corpus(&base_readme().replace("2026-12-16**", "2026-04-31**"), None).is_err());
        // 스냅샷 누락 거부
        assert!(parse_corpus(&base_readme().replace("입력 스냅샷: **2026-12-14**", "입력 없음"), None).is_err());
    }

    #[test]
    fn cli_rejects_missing_or_flag_like_args_and_invalid_commit() {
        assert_eq!(run(&["--root".into()]), 2);
        assert_eq!(run(&["--commit".into()]), 2);
        assert_eq!(run(&["--root".into(), "--check".into()]), 2);
        assert_eq!(run(&["--commit".into(), "--check".into()]), 2);
    }

    #[test]
    fn check_mode_assets_validation_and_atomic_write_rollback() {
        let dir = std::env::temp_dir().join(format!("klaw_site_data_692_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("README.md"), base_readme()).unwrap();
        fs::write(dir.join("CHANGELOG.md"), "# Changelog\n\n## [1.0.0]\n- ok\n").unwrap();
        fs::write(dir.join("VERSION"), "1.0.0\n").unwrap();
        let root_s = dir.to_string_lossy().into_owned();

        // 필수 로고·배너 원본이 없으면 실패해야 한다 (#692).
        assert_eq!(
            run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into()]),
            1
        );

        write_test_assets(&dir);

        // 비 git 디렉터리 + --commit 누락, 잘못된 SHA 는 실패해야 한다.
        assert_eq!(run(&["--root".into(), root_s.clone(), "--check".into()]), 1);
        assert_eq!(
            run(&["--root".into(), root_s.clone(), "--commit".into(), "not-a-sha!".into()]),
            1
        );

        // 산출물이 디스크에 없으면 --check 실패
        assert_eq!(
            run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into(), "--check".into()]),
            1
        );

        // 생성 후 --check 통과
        assert_eq!(
            run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into()]),
            0
        );
        assert_eq!(
            run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into(), "--check".into()]),
            0
        );

        // 로고가 변조되면 --check 실패
        let logo_out = dir.join("site/assets/img/logo.svg");
        fs::write(&logo_out, "<svg>stale</svg>").unwrap();
        assert_eq!(
            run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into(), "--check".into()]),
            1
        );
        assert_eq!(
            run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into()]),
            0
        );

        // 중간 쓰기 실패 시 이전 생성 파일 묶음이 그대로 유지되는지 검증 (#692).
        let prev_meta = fs::read_to_string(dir.join("site/_data/generated/meta.json")).unwrap();
        let prev_corpus = fs::read_to_string(dir.join("site/_data/generated/corpus.json")).unwrap();
        let target_block = dir.join("site/_includes/generated/changelog.md");
        fs::remove_file(&target_block).unwrap();
        fs::create_dir(&target_block).unwrap(); // 4번째 파일 경로를 디렉터리로 막아 중간 실패 유도
        fs::write(dir.join("VERSION"), "2.0.0\n").unwrap();
        assert_eq!(
            run(&["--root".into(), root_s.clone(), "--commit".into(), "def5678".into()]),
            1
        );
        assert_eq!(
            fs::read_to_string(dir.join("site/_data/generated/meta.json")).unwrap(),
            prev_meta,
            "중간 실패 시 앞선 meta.json 이 새 값으로 덮이면 안 됨"
        );
        assert_eq!(
            fs::read_to_string(dir.join("site/_data/generated/corpus.json")).unwrap(),
            prev_corpus,
            "중간 실패 시 앞선 corpus.json 이 새 값으로 덮이면 안 됨"
        );
        fs::remove_dir(&target_block).unwrap();

        // 필수 표 열 누락 시 실패
        fs::write(dir.join("README.md"), base_readme().replace("Lean 감사", "기타")).unwrap();
        assert_eq!(
            run(&["--root".into(), root_s, "--commit".into(), "abc1234".into()]),
            1
        );

        let _ = fs::remove_dir_all(&dir);
    }
}

//! 실제 법령에 결함 하나를 결정적으로 심어 KLawC 검사기의 탐지율을 측정 (`scripts/mutation_survey.py` Rust 포팅, #366).
//!
//! 사용:
//!   klaw-tools mutation-survey --body <snap>/law/body --evidence <out> [--seed 20261211] [--per-kind 5] [--timeout SEC]

use regex::Regex;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub fn replace_once(text: &str, before: &str, after: &str) -> Result<String, String> {
    if before == after {
        return Err("same-value".into());
    }
    let count = text.matches(before).count();
    if count != 1 {
        return Err(format!("occurrence-{count}"));
    }
    Ok(text.replacen(before, after, 1))
}

/// `<조문단위>` 블록의 바이트 범위를 문서 순서대로 찾는다.
/// 자기종료(`<조문단위/>`)는 빈 블록으로, 닫히지 않은 단위는 다음 `<조문단위` 앞에서 끝내
/// 뒤의 정상 조문을 삼키지 않는다 (#870).
fn article_blocks(text: &str) -> Vec<(usize, usize)> {
    const OPEN: &str = "<조문단위";
    const CLOSE: &str = "</조문단위>";
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find(OPEN) {
        let start = pos + rel;
        let after = &text[start + OPEN.len()..];
        if !after.starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/') {
            pos = start + OPEN.len();
            continue;
        }
        let Some(gt_rel) = text[start..].find('>') else {
            break;
        };
        let gt = start + gt_rel;
        let open_tag = &text[start..=gt];
        if open_tag.trim_end().ends_with("/>") {
            out.push((start, gt + 1));
            pos = gt + 1;
            continue;
        }
        let body_start = gt + 1;
        let close_rel = text[body_start..].find(CLOSE);
        // `<조문단위목록>` 같은 접두 일치에서 블록을 자르지 않는다 (#990 리뷰).
        let mut next_open_rel = None;
        let mut scan = body_start;
        while let Some(rel) = text[scan..].find(OPEN) {
            let cand = scan + rel;
            let after = &text[cand + OPEN.len()..];
            if after.starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/') {
                next_open_rel = Some(cand - body_start);
                break;
            }
            scan = cand + OPEN.len();
        }
        match (close_rel, next_open_rel) {
            (Some(c), Some(n)) if n < c => {
                out.push((start, body_start + n));
                pos = body_start + n;
            }
            (Some(c), _) => {
                let end = body_start + c + CLOSE.len();
                out.push((start, end));
                pos = end;
            }
            (None, Some(n)) => {
                out.push((start, body_start + n));
                pos = body_start + n;
            }
            (None, None) => {
                out.push((start, text.len()));
                pos = text.len();
            }
        }
    }
    out
}

/// 조문 헤더: 블록의 첫 태그가 `<조문번호>` 여야 하고, `<조문여부>` 가 있으면 조문이어야 한다.
/// 본문 안에 우연히 들어 있는 `<조문번호>` 나 삭제·개정 표시용 단위를 조문으로 세지 않는다.
/// 태그 속성·공백 변형을 허용하고 가지번호 넘침은 0 이 아니라 실패로 본다 (#870).
pub fn article_header(block: &str) -> Option<(i64, i64)> {
    static HEAD_RX: OnceLock<Regex> = OnceLock::new();
    static YN_RX: OnceLock<Regex> = OnceLock::new();
    let head = HEAD_RX.get_or_init(|| {
        Regex::new(
            r"^<조문번호(?:\s[^>]*)?>\s*(\d+)\s*</조문번호>(?:\s*<조문가지번호(?:\s[^>]*)?>\s*(\d+)\s*</조문가지번호>)?",
        )
        .unwrap()
    });
    if block.trim_end().ends_with("/>") && !block.contains("</") {
        return None;
    }
    let gt = block.find('>')?;
    let after = block[gt + 1..].trim_start();
    let c = head.captures(after)?;
    let no: i64 = c[1].parse().ok()?;
    let branch: i64 = match c.get(2) {
        Some(m) => m.as_str().parse().ok()?,
        None => {
            // 가지번호 태그가 있는데 형식이 틀리면 제N조(가지 0)로 접지 않는다.
            let head_end = after
                .find("<조문여부")
                .or_else(|| after.find("<조문내용"))
                .unwrap_or(after.len());
            if after[..head_end].contains("<조문가지번호") {
                return None;
            }
            0
        }
    };
    if block.contains("<조문여부") {
        let yn_rx =
            YN_RX.get_or_init(|| Regex::new(r"<조문여부(\s[^>]*)?>([^<]*)</조문여부>").unwrap());
        // 속성에 삭제 표시(삭제="1" 등)가 있거나 내용이 조문·Y 가 아니면 조문이 아니다.
        let m = yn_rx.captures(block)?;
        let attrs = m.get(1).map(|a| a.as_str()).unwrap_or("");
        let yn = m.get(2).map(|a| a.as_str().trim()).unwrap_or("");
        let deleted_attr = attrs.contains("삭제") || attrs.contains("deleted");
        if deleted_attr || !(yn.is_empty() || yn == "조문" || yn == "Y") {
            return None;
        }
    }
    Some((no, branch))
}

pub fn delete_article(text: &str, number: i64, branch: i64) -> Result<(String, String), String> {
    let mut hits: Vec<(usize, usize)> = Vec::new();
    for (s, e) in article_blocks(text) {
        if article_header(&text[s..e]) == Some((number, branch)) {
            hits.push((s, e));
        }
    }
    if hits.len() != 1 {
        return Err(format!("article-occurrence-{}", hits.len()));
    }
    let (start, end) = hits[0];
    let mut out = String::with_capacity(text.len() - (end - start));
    out.push_str(&text[..start]);
    out.push_str(&text[end..]);
    Ok((out, text[start..end].to_string()))
}

fn is_self_citation_prefix(before: &str) -> bool {
    static SELF_RX: OnceLock<Regex> = OnceLock::new();
    let self_rx = SELF_RX
        .get_or_init(|| Regex::new(r#"(?:^|[\s,(·ㆍ“"「\[])이\s*(?:법|영|규칙|조례)$"#).unwrap());
    self_rx.is_match(before.trim_end())
}

fn is_chained_citation_gap(gap: &str) -> bool {
    static CHAIN_GAP_RX: OnceLock<Regex> = OnceLock::new();
    let rx = CHAIN_GAP_RX.get_or_init(|| {
        Regex::new(
            r"^(?:\s*(?:제\d+항|제\d+호(?:의\d+)?|[가-하거-허]목))*(?:\s*(?:및|또는|와|과|이나|나|부터|내지|에서|[~∼,·ㆍ]))+\s*$",
        )
        .unwrap()
    });
    // 인용 사이에 개정 주석(`<개정>`·`[...]`)이나 괄호 제목이 끼어도 연쇄로 본다 (#870).
    let strip = Regex::new(r"<[^>]*>|\[[^\]]*\]|\([^)]*\)").unwrap();
    let cleaned = strip.replace_all(gap, "");
    rx.is_match(&cleaned)
}

fn is_external_citation_prefix(before: &str) -> bool {
    static BRACKET_LAW_RX: OnceLock<Regex> = OnceLock::new();
    static BARE_LEVEL_RX: OnceLock<Regex> = OnceLock::new();
    static NAMED_LAW_RX: OnceLock<Regex> = OnceLock::new();
    let bracket_law_rx =
        BRACKET_LAW_RX.get_or_init(|| Regex::new(r"」\s*(?:시행령|시행규칙|규칙|조례)?$").unwrap());
    let bare_level_rx = BARE_LEVEL_RX.get_or_init(|| {
        Regex::new(r#"(?:^|[\s,(·ㆍ“"「\[])(?:같은\s*법|동법|법|영|시행령|시행규칙|규칙|조례)$"#)
            .unwrap()
    });
    let named_law_rx = NAMED_LAW_RX.get_or_init(|| {
        Regex::new(r"[가-힣]+(?:법률|법|시행령|시행규칙|규칙|조례|헌법|규정|기준|고시|훈령|예규)$")
            .unwrap()
    });

    let trimmed = before.trim_end();
    if trimmed.is_empty() || is_self_citation_prefix(trimmed) {
        return false;
    }
    bracket_law_rx.is_match(trimmed)
        || bare_level_rx.is_match(trimmed)
        || named_law_rx.is_match(trimmed)
}

/// 본문 태그(`<조문내용>`, `<항내용>`, `<호내용>`, `<목내용>`) 내부의 순수 자기 법령 인용 후보를
/// `(block 내 시작 바이트, block 내 끝 바이트, 조번호, 가지번호, 토큰)` 목록으로 반환한다.
fn self_citations_in_block(block: &str) -> Vec<(usize, usize, i64, i64, String)> {
    static BODY_TAG_RX: OnceLock<Regex> = OnceLock::new();
    static LEAD_HEADING_RX: OnceLock<Regex> = OnceLock::new();
    static NOTE_RX: OnceLock<Regex> = OnceLock::new();
    static CITE_RX: OnceLock<Regex> = OnceLock::new();
    let body_tag_rx = BODY_TAG_RX.get_or_init(|| {
        Regex::new(
            r"(?s)<조문내용(?:\s[^>]*)?>.*?</조문내용>|<항내용(?:\s[^>]*)?>.*?</항내용>|<호내용(?:\s[^>]*)?>.*?</호내용>|<목내용(?:\s[^>]*)?>.*?</목내용>",
        )
        .unwrap()
    });
    // 제목(`(...)`) 없는 `제2조에 따른다.` 는 조문 헤더가 아니라 인용이다 (#870).
    let lead_heading_rx =
        LEAD_HEADING_RX.get_or_init(|| Regex::new(r"^\s*제\d+조(?:의\d+)?\s*\([^)]*\)").unwrap());
    let note_rx = NOTE_RX.get_or_init(|| {
        Regex::new(
            r"<(?:개정|신설|전문개정|제목개정|타법개정|삭제|시행일)[^>]*>|\[(?:전문개정|본조신설|제목개정|타법개정|개정|신설|삭제)[^\]]*\]",
        )
        .unwrap()
    });
    let cite_rx = CITE_RX.get_or_init(|| Regex::new(r"제(\d+)조(?:의(\d+))?").unwrap());

    let mut out = Vec::new();
    for m in body_tag_rx.find_iter(block) {
        let tag_str = m.as_str();
        let is_jo_body = tag_str.starts_with("<조문내용");
        let Some(open_end) = tag_str.find('>') else {
            continue;
        };
        let Some(close_start) = tag_str.rfind("</") else {
            continue;
        };
        if open_end + 1 >= close_start {
            continue;
        }
        let mut inner_start = m.start() + open_end + 1;
        let mut inner_end = m.start() + close_start;
        let raw_inner = &block[inner_start..inner_end];
        if let Some(rest) = raw_inner.strip_prefix("<![CDATA[") {
            if rest.ends_with("]]>") {
                inner_start += 9;
                inner_end -= 3;
            }
        }
        let inner = &block[inner_start..inner_end];
        let heading_skip = if is_jo_body {
            lead_heading_rx.find(inner).map(|h| h.end()).unwrap_or(0)
        } else {
            0
        };
        let excluded: Vec<(usize, usize)> = note_rx
            .find_iter(inner)
            .map(|nm| (nm.start(), nm.end()))
            .collect();

        let mut prev_cite_end: Option<usize> = None;
        let mut prev_was_external = false;
        for cap in cite_rx.captures_iter(inner) {
            let Some(full) = cap.get(0) else { continue };
            if full.start() < heading_skip {
                continue;
            }
            if excluded
                .iter()
                .any(|&(s, e)| full.start() >= s && full.end() <= e)
            {
                continue;
            }
            let before = &inner[heading_skip..full.start()];
            let is_ext = if is_self_citation_prefix(before) {
                false
            } else if is_external_citation_prefix(before) {
                true
            } else if let Some(pe) = prev_cite_end {
                prev_was_external && is_chained_citation_gap(&inner[pe..full.start()])
            } else {
                false
            };
            prev_cite_end = Some(full.end());
            prev_was_external = is_ext;
            if is_ext {
                continue;
            }
            let Ok(rn) = cap[1].parse::<i64>() else {
                continue;
            };
            let rb: i64 = match cap.get(2) {
                Some(x) => match x.as_str().parse::<i64>() {
                    Ok(v) => v,
                    Err(_) => continue,
                },
                None => 0,
            };
            if rn > 0 {
                out.push((
                    inner_start + full.start(),
                    inner_start + full.end(),
                    rn,
                    rb,
                    full.as_str().to_string(),
                ));
            }
        }
    }
    out
}

/// 법 안에서 다른 조를 가리키는 인용을 문서 순서대로 모은다(자기 조문 인용 제외, 서로 다른 대상만).
/// 타법 인용(`「민법」 제2조 및 제3조`)과 `<개정>` 주석 안 인용은 자기 참조로 세지 않는다.
pub fn find_referenced_articles(text: &str) -> Vec<(i64, i64, String)> {
    let parsed: Vec<((i64, i64), &str)> = article_blocks(text)
        .into_iter()
        .filter_map(|(s, e)| {
            let b = &text[s..e];
            article_header(b).map(|h| (h, b))
        })
        .filter(|((n, _), _)| *n > 0)
        .collect();
    let existing: BTreeSet<(i64, i64)> = parsed.iter().map(|(h, _)| *h).collect();

    let mut out: Vec<(i64, i64, String)> = Vec::new();
    let mut seen: BTreeSet<(i64, i64)> = BTreeSet::new();
    for ((self_n, self_b), body) in &parsed {
        for (_, _, rn, rb, tok) in self_citations_in_block(body) {
            if (rn, rb) != (*self_n, *self_b)
                && existing.contains(&(rn, rb))
                && seen.insert((rn, rb))
            {
                out.push((rn, rb, tok));
            }
        }
    }
    out
}

/// 이 법에 없는 조 번호로 만든 인용. 재작성 변이가 실제로 없는 조를 가리키게 한다.
pub fn unused_citation(text: &str) -> String {
    let existing: BTreeSet<i64> = article_blocks(text)
        .into_iter()
        .filter_map(|(s, e)| article_header(&text[s..e]).map(|(n, _)| n))
        .collect();
    // 후보를 다 써도 존재하는 조를 돌려주지 않는다 (#870).
    let mut n: i64 = 99999;
    while n > 0 {
        if !existing.contains(&n) {
            return format!("제{n}조");
        }
        n -= 1;
    }
    let mut n: i64 = 100000;
    while existing.contains(&n) {
        n += 1;
    }
    format!("제{n}조")
}

pub fn replace_reference(
    text: &str,
    target_no: i64,
    target_br: i64,
    cite_token: &str,
    replacement: &str,
) -> Result<String, String> {
    if cite_token == replacement {
        return Err("same-value".into());
    }
    for (ms, me) in article_blocks(text) {
        let s = &text[ms..me];
        let Some((n, b)) = article_header(s) else {
            continue;
        };
        if n == target_no && b == target_br {
            continue;
        }
        // 타법 인용·개정 주석 안의 같은 토큰은 바꾸지 않는다.
        for (cs, ce, rn, rb, tok) in self_citations_in_block(s) {
            if rn == target_no && rb == target_br && tok == cite_token {
                let start = ms + cs;
                let end = ms + ce;
                let mut out = String::with_capacity(text.len() - (end - start) + replacement.len());
                out.push_str(&text[..start]);
                out.push_str(replacement);
                out.push_str(&text[end..]);
                return Ok(out);
            }
        }
    }
    Err("reference-not-found".into())
}

fn seed_key(seed: u64, name: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325 ^ seed;
    for b in name.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58476d1ce4e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d049bb133111eb);
    h ^ (h >> 31)
}

fn order_by_seed(xmls: &mut [PathBuf], seed: u64) {
    xmls.sort();
    xmls.sort_by_key(|p| {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        seed_key(seed, name)
    });
}

fn find_klaw_build() -> Option<PathBuf> {
    // 실행 파일 옆의 검사기만 쓴다. 현재 작업 디렉터리의 상대 경로 바이너리는 쓰지 않는다 (#870).
    let exe = std::env::current_exe().ok()?;
    let sib = exe.with_file_name("klaw-build");
    sib.is_file().then_some(sib)
}

/// 결함 줄의 신원. 줄 수가 아니라 어떤 결함이 생겼는지로 탐지를 판정한다.
fn fault_key(v: &serde_json::Value) -> String {
    let get = |k: &str| -> String {
        match v.get(k) {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(serde_json::Value::Number(n)) => n.to_string(),
            Some(other) => other.to_string(),
            None => String::new(),
        }
    };
    let law = {
        let ln = get("law_name");
        if ln.is_empty() {
            get("law")
        } else {
            ln
        }
    };
    format!(
        "{}|{}|{}|{}|{}|{}",
        get("kind"),
        law,
        get("art"),
        get("quote"),
        get("msg"),
        get("lean")
    )
}

pub fn fault_keys(path: &Path) -> Result<Vec<String>, String> {
    let txt = fs::read_to_string(path).map_err(|e| format!("{e}"))?;
    let mut out = Vec::new();
    for (idx, ln) in txt.lines().enumerate() {
        let t = ln.trim();
        if t.is_empty() {
            continue;
        }
        // 손상 행을 버리면 양쪽 손상 시에도 new_faults=0 으로 유효 표본이 된다 (#990 리뷰).
        let v: serde_json::Value = serde_json::from_str(t).map_err(|e| {
            format!(
                "{}:{}: 결함 행 JSON 해석 실패: {e}",
                path.display(),
                idx + 1
            )
        })?;
        let m = v
            .as_object()
            .ok_or_else(|| format!("{}:{}: 결함 행이 객체가 아님", path.display(), idx + 1))?;
            let known = ["kind", "law_name", "law", "art", "quote", "msg", "lean"];
        if !known.iter().any(|k| m.contains_key(*k)) {
            return Err(format!(
                "{}:{}: 결함 행에 아는 키가 없음",
                path.display(),
                idx + 1
            ));
        }
        out.push(fault_key(&v));
    }
    Ok(out)
}

/// 원본에 없던 결함 수(중복 포함). 하나를 없애고 하나를 만들어도 탐지로 센다.
pub fn new_faults(base: &[String], mutated: &[String]) -> usize {
    let mut left: BTreeMap<&str, usize> = BTreeMap::new();
    for k in base {
        *left.entry(k).or_insert(0) += 1;
    }
    let mut extra = 0usize;
    for k in mutated {
        match left.get_mut(k.as_str()) {
            Some(n) if *n > 0 => *n -= 1,
            _ => extra += 1,
        }
    }
    extra
}

#[cfg(unix)]
extern "C" {
    fn setpgid(pid: i32, pgid: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

fn run_with_timeout(bin: &Path, args: &[String], timeout: Duration) -> Result<ExitStatus, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args).stdout(Stdio::null()).stderr(Stdio::null());
    // 자식을 새 프로세스 그룹으로 띄워, 타임아웃 시 손자 프로세스까지 함께 보낸다 (#870).
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                setpgid(0, 0);
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn: {e}"))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Ok(st),
            Ok(None) => {}
            Err(e) => return Err(format!("wait: {e}")),
        }
        if started.elapsed() > timeout {
            #[cfg(unix)]
            unsafe {
                kill(-(child.id() as i32), 9);
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err("timeout".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn write_summary_atomic(path: &Path, body: &str) -> std::io::Result<()> {
    use std::io::Write;
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".summary.json.{}.{seq}.tmp", std::process::id()));
    let res = (|| -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

pub fn run(args: &[String]) -> i32 {
    let mut body_dir: Option<PathBuf> = None;
    let mut evidence_dir: Option<PathBuf> = None;
    let mut seed: u64 = 20261211;
    let mut per_kind: usize = 5;
    let mut timeout_s: u64 = 600;
    let mut i = 0;
    while i < args.len() {
        let need = |i: usize| -> Option<String> { args.get(i + 1).cloned() };
        match args[i].as_str() {
            "--body" => match need(i) {
                Some(v) => {
                    body_dir = Some(PathBuf::from(v));
                    i += 2;
                }
                None => {
                    eprintln!("mutation-survey: --body 값이 없습니다");
                    return 2;
                }
            },
            "--evidence" => match need(i) {
                Some(v) => {
                    evidence_dir = Some(PathBuf::from(v));
                    i += 2;
                }
                None => {
                    eprintln!("mutation-survey: --evidence 값이 없습니다");
                    return 2;
                }
            },
            "--seed" => match need(i).map(|v| v.parse::<u64>()) {
                Some(Ok(v)) => {
                    seed = v;
                    i += 2;
                }
                Some(Err(_)) => {
                    eprintln!("mutation-survey: --seed 는 정수여야 합니다");
                    return 2;
                }
                None => {
                    eprintln!("mutation-survey: --seed 값이 없습니다");
                    return 2;
                }
            },
            "--per-kind" => match need(i).map(|v| v.parse::<usize>()) {
                Some(Ok(v)) if v > 0 => {
                    per_kind = v;
                    i += 2;
                }
                Some(Ok(_)) => {
                    eprintln!("mutation-survey: --per-kind 는 1 이상이어야 합니다");
                    return 2;
                }
                Some(Err(_)) => {
                    eprintln!("mutation-survey: --per-kind 는 정수여야 합니다");
                    return 2;
                }
                None => {
                    eprintln!("mutation-survey: --per-kind 값이 없습니다");
                    return 2;
                }
            },
            "--timeout" => match need(i).map(|v| v.parse::<u64>()) {
                Some(Ok(v)) if v > 0 => {
                    timeout_s = v;
                    i += 2;
                }
                Some(Ok(_)) => {
                    eprintln!("mutation-survey: --timeout 은 1초 이상이어야 합니다");
                    return 2;
                }
                Some(Err(_)) => {
                    eprintln!("mutation-survey: --timeout 은 초 단위 정수여야 합니다");
                    return 2;
                }
                None => {
                    eprintln!("mutation-survey: --timeout 값이 없습니다");
                    return 2;
                }
            },
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools mutation-survey --body <xml-dir> --evidence <out-dir> [--seed 20261211] [--per-kind 5] [--timeout 600]");
                return if args.len() == 1 { 0 } else { 2 };
            }
            other => {
                eprintln!("mutation-survey: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    let (Some(body_dir), Some(evidence_dir)) = (body_dir, evidence_dir) else {
        eprintln!("--body 및 --evidence 가 필요합니다");
        return 2;
    };
    if !body_dir.is_dir() {
        eprintln!(
            "mutation-survey: --body 디렉터리가 없음: {}",
            body_dir.display()
        );
        return 2;
    }
    if let Err(e) = fs::create_dir_all(&evidence_dir) {
        eprintln!("{e}");
        return 1;
    }
    let summary_path = evidence_dir.join("summary.json");
    // 실패로 끝날 때 지난 실행의 summary.json 이 성공처럼 남지 않게 먼저 지운다 (#870).
    let _ = fs::remove_file(&summary_path);
    let Some(klaw_build) = find_klaw_build() else {
        eprintln!(
            "mutation-survey: 실행 파일 옆에서 klaw-build 를 찾지 못함 (릴리스 빌드가 필요합니다)"
        );
        return 1;
    };
    let mut xmls: Vec<PathBuf> = Vec::new();
    let mut errors: BTreeMap<String, usize> = BTreeMap::new();
    let mut skips: BTreeMap<String, usize> = BTreeMap::new();
    match fs::read_dir(&body_dir) {
        Ok(rd) => {
            for ent in rd {
                let ent = match ent {
                    Ok(e) => e,
                    Err(e) => {
                        *errors.entry("dir-entry-error".to_string()).or_insert(0) += 1;
                        let _ = e;
                        continue;
                    }
                };
                let p = ent.path();
                if p.is_dir() {
                    // 하위 폴더 XML 을 조용히 건너뛰고 부분 조사를 complete 로 보고하지 않는다 (#870).
                    *errors
                        .entry("subdirectory-present".to_string())
                        .or_insert(0) += 1;
                    continue;
                }
                if !p.is_file() {
                    *errors.entry("non-file-entry".to_string()).or_insert(0) += 1;
                    continue;
                }
                let is_xml = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|e| e.eq_ignore_ascii_case("xml"))
                    .unwrap_or(false);
                if is_xml {
                    xmls.push(p);
                }
            }
        }
        Err(e) => {
            eprintln!("mutation-survey: --body 를 읽지 못함: {e}");
            return 1;
        }
    }
    if xmls.is_empty() {
        eprintln!(
            "mutation-survey: --body 에 XML 파일이 없음: {}",
            body_dir.display()
        );
        return 1;
    }
    order_by_seed(&mut xmls, seed);

    let kinds = ["delete_referenced_article", "rewrite_reference_number"];
    let mut by_kind: BTreeMap<&'static str, (usize, usize)> =
        BTreeMap::from([(kinds[0], (0, 0)), (kinds[1], (0, 0))]);
    let mut records = Vec::new();
    // 이번 실행만의 작업 폴더. 미리 있던 _work 내용은 건드리지 않는다.
    let tmp_root = evidence_dir
        .join("_work")
        .join(format!("{}-{seed}", std::process::id()));
    if let Err(e) = fs::create_dir_all(&tmp_root) {
        eprintln!("mutation-survey: 작업 폴더를 만들지 못함: {e}");
        return 1;
    }
    let timeout = Duration::from_secs(timeout_s);
    let note = |errors: &mut BTreeMap<String, usize>, reason: &str| {
        *errors.entry(reason.to_string()).or_insert(0) += 1;
    };
    let exclusion = |skips: &mut BTreeMap<String, usize>, reason: &str| {
        *skips.entry(reason.to_string()).or_insert(0) += 1;
    };

    for (idx, p) in xmls.iter().enumerate() {
        let del_done = by_kind[kinds[0]].0 >= per_kind;
        let rew_done = by_kind[kinds[1]].0 >= per_kind;
        if del_done && rew_done {
            break;
        }
        let raw = match fs::read_to_string(p) {
            Ok(r) => r,
            Err(_) => {
                note(&mut errors, "unreadable-xml");
                continue;
            }
        };
        let refs = find_referenced_articles(&raw);
        if refs.is_empty() {
            exclusion(&mut skips, "no-cross-reference");
            continue;
        }
        // 삭제와 재작성은 서로 다른 참조를 대상으로 삼아 표본이 겹치지 않게 한다.
        let mut variants: Vec<(&'static str, String, (i64, i64))> = Vec::new();
        if !del_done {
            let (tn, tb, _) = refs[0];
            match delete_article(&raw, tn, tb) {
                Ok((mutated, _)) => variants.push((kinds[0], mutated, (tn, tb))),
                Err(_) => exclusion(&mut skips, "delete-not-applicable"),
            }
        }
        if !rew_done {
            let (tn, tb, token) = if refs.len() > 1 {
                refs[1].clone()
            } else {
                refs[0].clone()
            };
            let replacement = unused_citation(&raw);
            match replace_reference(&raw, tn, tb, &token, &replacement) {
                Ok(mutated) => variants.push((kinds[1], mutated, (tn, tb))),
                Err(_) => exclusion(&mut skips, "rewrite-not-applicable"),
            }
        }
        if variants.is_empty() {
            continue;
        }

        let case_dir = tmp_root.join(format!("case_{idx}"));
        let base_in = case_dir.join("base_in");
        let base_out = case_dir.join("base_out");
        if let Err(e) = fs::create_dir_all(&base_in) {
            note(&mut errors, "workdir-failed");
            let _ = e;
            continue;
        }
        let fname = p.file_name().unwrap().to_owned();
        if fs::write(base_in.join(&fname), &raw).is_err() {
            // 입력을 쓰지 못한 채 빌드를 돌리지 않는다.
            note(&mut errors, "input-write-failed");
            continue;
        }
        let b = run_with_timeout(
            &klaw_build,
            &[
                "all".into(),
                "--raw".into(),
                base_in.to_string_lossy().into_owned(),
                "--out".into(),
                base_out.to_string_lossy().into_owned(),
                "--no-sem".into(),
            ],
            timeout,
        );
        match b {
            Ok(st) if st.success() => {}
            Ok(_) => {
                note(&mut errors, "baseline-build-failed");
                continue;
            }
            Err(reason) => {
                note(
                    &mut errors,
                    if reason == "timeout" {
                        "baseline-build-timeout"
                    } else {
                        "baseline-build-failed"
                    },
                );
                continue;
            }
        }
        let base_keys = match fault_keys(&base_out.join("faults.jsonl")) {
            Ok(k) => k,
            Err(_) => {
                note(&mut errors, "baseline-faults-unreadable");
                continue;
            }
        };

        for (kind, mutated, target) in variants {
            let mut_in = case_dir.join(format!("mut_in_{kind}"));
            let mut_out = case_dir.join(format!("mut_out_{kind}"));
            if fs::create_dir_all(&mut_in).is_err()
                || fs::write(mut_in.join(&fname), &mutated).is_err()
            {
                note(&mut errors, "input-write-failed");
                continue;
            }
            let m = run_with_timeout(
                &klaw_build,
                &[
                    "all".into(),
                    "--raw".into(),
                    mut_in.to_string_lossy().into_owned(),
                    "--out".into(),
                    mut_out.to_string_lossy().into_owned(),
                    "--no-sem".into(),
                ],
                timeout,
            );
            match m {
                Ok(st) if st.success() => {}
                Ok(_) => {
                    note(&mut errors, "mutant-build-failed");
                    continue;
                }
                Err(reason) => {
                    note(
                        &mut errors,
                        if reason == "timeout" {
                            "mutant-build-timeout"
                        } else {
                            "mutant-build-failed"
                        },
                    );
                    continue;
                }
            }
            let mut_keys = match fault_keys(&mut_out.join("faults.jsonl")) {
                Ok(k) => k,
                Err(_) => {
                    note(&mut errors, "mutant-faults-unreadable");
                    continue;
                }
            };
            let new = new_faults(&base_keys, &mut_keys);
            let hit = new > 0;
            let entry = by_kind.entry(kind).or_insert((0, 0));
            entry.0 += 1;
            if hit {
                entry.1 += 1;
            }
            records.push(json!({
                "kind": kind,
                "file": fname.to_string_lossy(),
                "article_no": target.0,
                "article_branch": target.1,
                "base_faults": base_keys.len(),
                "mut_faults": mut_keys.len(),
                "new_faults": new,
                "detected": hit,
            }));
        }
    }
    let _ = fs::remove_dir_all(&tmp_root);

    let valid: usize = by_kind.values().map(|(v, _)| *v).sum();
    let detected: usize = by_kind.values().map(|(_, d)| *d).sum();
    let by_kind_json: BTreeMap<&str, serde_json::Value> = by_kind
        .iter()
        .map(|(&k, &(v, d))| (k, json!({"valid": v, "detected": d, "target": per_kind})))
        .collect();
    let short: Vec<&str> = kinds
        .iter()
        .copied()
        .filter(|k| by_kind[k].0 < per_kind)
        .collect();
    // 정상 제외 사유는 표본 목표 달성 여부를 좌우하지 않는다 (#870).
    let complete = short.is_empty() && errors.is_empty() && valid > 0;
    let summary = json!({
        "seed": seed,
        "per_kind": per_kind,
        "valid": valid,
        "detected": detected,
        "complete": complete,
        "short_kinds": short,
        "errors": errors,
        "skipped": skips,
        "by_kind": by_kind_json,
        "records": records,
    });
    if let Err(e) = write_summary_atomic(
        &summary_path,
        &(serde_json::to_string_pretty(&summary).unwrap_or_default() + "\n"),
    ) {
        eprintln!("mutation-survey: summary.json 쓰기 실패: {e}");
        return 1;
    }
    println!(
        "[mutation-survey] valid={valid} detected={detected} -> {}/summary.json",
        evidence_dir.display()
    );
    if !complete {
        let mut parts = Vec::new();
        if valid == 0 {
            parts.push("유효 표본 0건".to_string());
        }
        for k in &short {
            parts.push(format!("{k} 표본 {}/{}", by_kind[k].0, per_kind));
        }
        if !errors.is_empty() {
            let e: Vec<String> = errors.iter().map(|(k, v)| format!("{k} {v}")).collect();
            parts.push(format!("실패: {}", e.join(", ")));
        }
        eprintln!(
            "mutation-survey: 조사가 끝나지 않았습니다 — {}",
            parts.join(" / ")
        );
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_article_removes_exact_article() {
        let xml = "<법령><조문단위><조문번호>1</조문번호>가</조문단위><조문단위><조문번호>2</조문번호>나</조문단위></법령>";
        let (out, removed) = delete_article(xml, 1, 0).unwrap();
        assert!(removed.contains("<조문번호>1</조문번호>"));
        assert!(!out.contains("<조문번호>1</조문번호>"));
        assert!(out.contains("<조문번호>2</조문번호>"));
    }

    #[test]
    fn delete_article_requires_header_and_article_flag() {
        // 조문번호가 블록 첫 태그가 아니면(본문 안 인용) 조문으로 세지 않는다.
        let not_header = "<법령><조문단위><조문내용><조문번호>7</조문번호>를 인용한다</조문내용></조문단위></법령>";
        assert_eq!(
            article_header(
                "<조문단위><조문내용><조문번호>7</조문번호>를 인용한다</조문내용></조문단위>"
            ),
            None
        );
        assert!(delete_article(not_header, 7, 0).is_err());

        // 조문여부가 조문이 아니면(삭제 표시 단위) 변이 대상이 아니다.
        let marked = "<법령><조문단위><조문번호>1</조문번호><조문여부>삭제</조문여부><조문내용>제1조 삭제</조문내용></조문단위></법령>";
        assert!(delete_article(marked, 1, 0).is_err());

        // 가지번호가 있으면 다른 조로 보지 않는다.
        let branched = "<법령><조문단위><조문번호>3</조문번호><조문가지번호>2</조문가지번호><조문내용>제3조의2</조문내용></조문단위></법령>";
        assert!(delete_article(branched, 3, 0).is_err());
        assert_eq!(
            article_header(
                "<조문단위><조문번호>3</조문번호><조문가지번호>2</조문가지번호>x</조문단위>"
            ),
            Some((3, 2))
        );
    }

    #[test]
    fn replace_once_rejects_ambiguous() {
        assert_eq!(replace_once("a b c", "b", "x").unwrap(), "a x c");
        assert!(replace_once("a b b", "b", "x").is_err());
        assert!(replace_once("a b", "b", "b").is_err());
    }

    #[test]
    fn find_referenced_article_ignores_self_heading_and_picks_cross_ref() {
        let no_cross = "<법령><조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 목적이다.</조문내용></조문단위><조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위></법령>";
        assert!(find_referenced_articles(no_cross).is_empty());

        let with_cross = "<법령><조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 목적이다.</조문내용></조문단위><조문단위><조문번호>2</조문번호><조문내용>제2조(적용) 제3조의2에 따른다.</조문내용></조문단위><조문단위><조문번호>3</조문번호><조문가지번호>2</조문가지번호><조문내용>제3조의2(특례) 특례.</조문내용></조문단위></법령>";
        assert_eq!(
            find_referenced_articles(with_cross),
            vec![(3, 2, "제3조의2".to_string())]
        );
    }

    #[test]
    fn referenced_articles_are_distinct_and_ordered() {
        let xml = "<법령>\
<조문단위><조문번호>1</조문번호><조문내용>제1조 제2조와 제3조를 적용한다.</조문내용></조문단위>\
<조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 제1조에 따른다. 제9조는 없다.</조문내용></조문단위>\
<조문단위><조문번호>3</조문번호><조문내용>제3조.</조문내용></조문단위></법령>";
        assert_eq!(
            find_referenced_articles(xml),
            vec![
                (2, 0, "제2조".to_string()),
                (3, 0, "제3조".to_string()),
                (1, 0, "제1조".to_string())
            ]
        );
    }

    #[test]
    fn referenced_articles_exclude_external_and_note_citations() {
        // 「민법」 제2조 및 제3조는 타법 인용이라 자기 참조가 아니고,
        // <개정> 주석 안 제2조도 세지 않는다. 자기 인용 제4조만 남는다.
        let xml = "<법령>\
<조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 「민법」 제2조 및 제3조에 따른다. 제4조를 준용한다. <개정 제2조></조문내용></조문단위>\
<조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위>\
<조문단위><조문번호>3</조문번호><조문내용>제3조(적용) 적용한다.</조문내용></조문단위>\
<조문단위><조문번호>4</조문번호><조문내용>제4조(특례) 특례이다.</조문내용></조문단위></법령>";
        assert_eq!(
            find_referenced_articles(xml),
            vec![(4, 0, "제4조".to_string())]
        );
        // 타법 인용만 있는 토큰은 재작성 대상도 아니다.
        assert!(replace_reference(xml, 2, 0, "제2조", "제99999조").is_err());
    }

    #[test]
    fn unused_citation_skips_existing_numbers() {
        let xml = "<법령><조문단위><조문번호>99999</조문번호><조문내용>제99999조</조문내용></조문단위></법령>";
        assert_eq!(unused_citation(xml), "제99998조");
        let plain =
            "<법령><조문단위><조문번호>1</조문번호><조문내용>제1조</조문내용></조문단위></법령>";
        assert_eq!(unused_citation(plain), "제99999조");
    }

    #[test]
    fn replace_reference_rewrites_citing_article_without_touching_target_or_branch() {
        let xml = "<법령><조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 제2조의2 및 제2조에 따른다.</조문내용></조문단위><조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위><조문단위><조문번호>2</조문번호><조문가지번호>2</조문가지번호><조문내용>제2조의2(특례) 특례.</조문내용></조문단위></법령>";
        let mutated = replace_reference(xml, 2, 0, "제2조", "제99999조").unwrap();
        assert!(mutated.contains("제1조(목적) 제2조의2 및 제99999조에 따른다."));
        assert!(mutated.contains("제2조(정의) 정의이다."));
        assert!(replace_reference(xml, 2, 0, "제2조", "제2조").is_err());
        assert!(replace_reference(xml, 99, 0, "제99조", "제99999조").is_err());
    }

    #[test]
    fn order_by_seed_is_deterministic_and_seed_sensitive() {
        let base: Vec<PathBuf> = (0..10)
            .map(|i| PathBuf::from(format!("law_{i:02}.xml")))
            .collect();
        let mut a = base.clone();
        let mut b = base.clone();
        let mut c = base;
        order_by_seed(&mut a, 20261211);
        order_by_seed(&mut b, 20261211);
        order_by_seed(&mut c, 20261212);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn detection_counts_new_fault_even_when_line_count_is_unchanged() {
        let base = vec!["A|시험법|5|인용|없는 조|".to_string()];
        let mutated = vec!["A|시험법|6|다른 인용|없는 조|".to_string()];
        assert_eq!(new_faults(&base, &mutated), 1);
        assert_eq!(new_faults(&base, &base), 0);
        // 같은 결함이 하나 늘어난 경우도 새 결함으로 센다.
        let doubled = vec![base[0].clone(), base[0].clone()];
        assert_eq!(new_faults(&base, &doubled), 1);
    }

    #[test]
    fn fault_keys_reports_unreadable_file_instead_of_zero() {
        let dir = std::env::temp_dir().join(format!("klaw_mut_faults_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(fault_keys(&dir.join("faults.jsonl")).is_err());
        fs::write(dir.join("faults.jsonl"), "").unwrap();
        assert_eq!(
            fault_keys(&dir.join("faults.jsonl")).unwrap(),
            Vec::<String>::new()
        );
        fs::write(
            dir.join("faults.jsonl"),
            "{\"kind\":\"danglingArticle\",\"art\":7}\n",
        )
        .unwrap();
        assert_eq!(fault_keys(&dir.join("faults.jsonl")).unwrap().len(), 1);
        // 비 UTF-8 파일도 0건으로 세지 않는다.
        fs::write(dir.join("faults.jsonl"), [0xffu8, 0xfe, 0x00]).unwrap();
        assert!(fault_keys(&dir.join("faults.jsonl")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_rejects_bad_options_and_missing_body() {
        assert_eq!(run(&["--body".into()]), 2);
        assert_eq!(
            run(&[
                "--body".into(),
                "/nope".into(),
                "--evidence".into(),
                "/tmp/x".into()
            ]),
            2
        );
        assert_eq!(run(&["--per-kind".into(), "0".into()]), 2);
        assert_eq!(run(&["--seed".into(), "abc".into()]), 2);
        assert_eq!(run(&["--timeout".into(), "0".into()]), 2);
    }

    #[test]
    fn run_with_timeout_kills_long_build() {
        let bin = PathBuf::from("/bin/sleep");
        if !bin.is_file() {
            return;
        }
        let started = Instant::now();
        let r = run_with_timeout(&bin, &["30".to_string()], Duration::from_millis(200));
        assert_eq!(r, Err("timeout".to_string()));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn article_start_cross_citation_without_title_is_a_reference_870() {
        let xml = "<법령>\
<조문단위><조문번호>1</조문번호><조문내용>제1조 제2조에 따른다.</조문내용></조문단위>\
<조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위></법령>";
        assert_eq!(
            find_referenced_articles(xml),
            vec![(2, 0, "제2조".to_string())]
        );
    }

    #[test]
    fn branch_overflow_and_nonexistent_branch_not_counted_870() {
        let huge = "<조문단위><조문번호>1</조문번호><조문가지번호>99999999999999999999</조문가지번호><조문내용>제1조의99999999999999999999</조문내용></조문단위>";
        assert_eq!(article_header(huge), None);
        let xml = "<법령>\
<조문단위><조문번호>1</조문번호><조문내용>제1조 제1조의2 및 제1조의99999999999999999999 를 본다.</조문내용></조문단위>\
<조문단위><조문번호>1</조문번호><조문가지번호>2</조문가지번호><조문내용>제1조의2(특례) 특례.</조문내용></조문단위></법령>";
        assert_eq!(
            find_referenced_articles(xml),
            vec![(1, 2, "제1조의2".to_string())]
        );
    }

    #[test]
    fn tag_attributes_and_whitespace_variants_are_handled_870() {
        let deleted_attr = "<조문단위><조문번호> 1 </조문번호><조문여부 삭제=\"1\">조문</조문여부><조문내용>제1조</조문내용></조문단위>";
        assert_eq!(article_header(deleted_attr), None);
        let spaced = "<조문단위><조문번호> 1 </조문번호><조문여부>조문</조문여부><조문내용>제1조</조문내용></조문단위>";
        assert_eq!(article_header(spaced), Some((1, 0)));
        let xml = "<법령>\
<조문단위><조문번호> 1 </조문번호><조문내용>제1조 제2조에 따른다.</조문내용></조문단위>\
<조문단위><조문번호> 2 </조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위></법령>";
        assert_eq!(
            find_referenced_articles(xml),
            vec![(2, 0, "제2조".to_string())]
        );
    }

    #[test]
    fn self_closing_and_unclosed_units_do_not_swallow_next_article_870() {
        let xml = "<법령><조문단위/><조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위></법령>";
        assert_eq!(article_blocks(xml).len(), 2);
        assert_eq!(
            article_header(&xml[article_blocks(xml)[0].0..article_blocks(xml)[0].1]),
            None
        );
        let (out, _) = delete_article(xml, 2, 0).unwrap();
        assert!(!out.contains("제2조(정의)"));
        let unclosed = "<법령><조문단위><조문번호>1</조문번호><조문내용>제1조 제2조에 따른다.<조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위></법령>";
        let blocks = article_blocks(unclosed);
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert_eq!(
            article_header(&unclosed[blocks[1].0..blocks[1].1]),
            Some((2, 0))
        );
    }

    #[test]
    fn chained_external_citation_survives_note_and_title_gap_870() {
        let xml = "<법령>\
<조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 「민법」 제2조 <개정> 및 제3조(제목)에 따른다. 제4조를 준용한다.</조문내용></조문단위>\
<조문단위><조문번호>2</조문번호><조문내용>제2조(정의) 정의이다.</조문내용></조문단위>\
<조문단위><조문번호>3</조문번호><조문내용>제3조 제목</조문내용></조문단위>\
<조문단위><조문번호>4</조문번호><조문내용>제4조(특례) 특례이다.</조문내용></조문단위></법령>";
        assert_eq!(
            find_referenced_articles(xml),
            vec![(4, 0, "제4조".to_string())]
        );
    }

    #[test]
    fn corrupt_fault_rows_are_not_counted_as_faults_870() {
        assert_eq!(fault_keys(Path::new("/nonexistent")).is_err(), true);
        let dir = std::env::temp_dir().join(format!("klaw_mut_corrupt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let base = dir.join("base.jsonl");
        let mutp = dir.join("mut.jsonl");
        fs::write(&base, "123\n{}\n{\"unknown\":1}\n").unwrap();
        fs::write(&mutp, "[]\n\n\"text\"\n{\"other\":2}\n").unwrap();
        // 손상 행은 버려 유효 표본으로 만들지 않고 오류로 낸다 (#990 리뷰).
        assert!(fault_keys(&base).is_err());
        assert!(fault_keys(&mutp).is_err());
        // 양성: 정상 행만 있으면 읽힌다.
        fs::write(&base, "{\"kind\":\"danglingArticle\",\"art\":7}\n").unwrap();
        assert_eq!(fault_keys(&base).unwrap().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeout_kills_process_group_870() {
        if !Path::new("/bin/sh").is_file() {
            return;
        }
        let started = Instant::now();
        let r = run_with_timeout(
            Path::new("/bin/sh"),
            &["-c".to_string(), "sleep 30 & wait".to_string()],
            Duration::from_millis(200),
        );
        assert_eq!(r, Err("timeout".to_string()));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

#[cfg(test)]
mod review990_tests {
    use super::*;
    #[test]
    fn list_tag_and_bad_branch_not_folded_990() {
        let xml = "<법령><조문단위목록><조문단위><조문번호>1</조문번호><조문내용>제1조 가</조문내용></조문단위></조문단위목록></법령>";
        assert_eq!(article_blocks(xml).len(), 1);
        assert!(delete_article(xml, 1, 0).is_ok());
        // 가지번호 형식이 틀리면 제1조로 접지 않는다.
        assert_eq!(
            article_header(
                "<조문단위><조문번호>1</조문번호><조문가지번호>가</조문가지번호>x</조문단위>"
            ),
            None
        );
        assert_eq!(
            article_header(
                "<조문단위><조문번호>1</조문번호><조문가지번호>2</조문가지번호>x</조문단위>"
            ),
            Some((1, 2))
        );
    }
}

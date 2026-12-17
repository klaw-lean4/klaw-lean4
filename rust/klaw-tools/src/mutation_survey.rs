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

fn article_rx() -> &'static Regex {
    static ART_RX: OnceLock<Regex> = OnceLock::new();
    ART_RX.get_or_init(|| Regex::new(r"(?s)<조문단위(?:\s[^>]*)?>.*?</조문단위>").unwrap())
}

/// 조문 헤더: 블록의 첫 태그가 `<조문번호>` 여야 하고, `<조문여부>` 가 있으면 조문이어야 한다.
/// 본문 안에 우연히 들어 있는 `<조문번호>` 나 삭제·개정 표시용 단위를 조문으로 세지 않는다.
pub fn article_header(block: &str) -> Option<(i64, i64)> {
    static HEAD_RX: OnceLock<Regex> = OnceLock::new();
    let head = HEAD_RX.get_or_init(|| {
        Regex::new(r"^<조문번호>(\d+)</조문번호>(?:\s*<조문가지번호>(\d+)</조문가지번호>)?").unwrap()
    });
    let gt = block.find('>')?;
    let after = block[gt + 1..].trim_start();
    let c = head.captures(after)?;
    let no: i64 = c[1].parse().ok()?;
    let branch: i64 = c.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    if let Some(pos) = block.find("<조문여부>") {
        let rest = &block[pos + "<조문여부>".len()..];
        let end = rest.find("</조문여부>")?;
        let yn = rest[..end].trim();
        if !(yn.is_empty() || yn == "조문" || yn == "Y") {
            return None;
        }
    }
    Some((no, branch))
}

pub fn delete_article(text: &str, number: i64, branch: i64) -> Result<(String, String), String> {
    let mut hits = Vec::new();
    for m in article_rx().find_iter(text) {
        if article_header(m.as_str()) == Some((number, branch)) {
            hits.push(m);
        }
    }
    if hits.len() != 1 {
        return Err(format!("article-occurrence-{}", hits.len()));
    }
    let m = hits[0];
    let mut out = String::with_capacity(text.len() - m.as_str().len());
    out.push_str(&text[..m.start()]);
    out.push_str(&text[m.end()..]);
    Ok((out, m.as_str().to_string()))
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
    rx.is_match(gap)
}

fn is_external_citation_prefix(before: &str) -> bool {
    static BRACKET_LAW_RX: OnceLock<Regex> = OnceLock::new();
    static BARE_LEVEL_RX: OnceLock<Regex> = OnceLock::new();
    static NAMED_LAW_RX: OnceLock<Regex> = OnceLock::new();
    let bracket_law_rx = BRACKET_LAW_RX.get_or_init(|| {
        Regex::new(r"」\s*(?:시행령|시행규칙|규칙|조례)?$").unwrap()
    });
    let bare_level_rx = BARE_LEVEL_RX.get_or_init(|| {
        Regex::new(r#"(?:^|[\s,(·ㆍ“"「\[])(?:같은\s*법|동법|법|영|시행령|시행규칙|규칙|조례)$"#).unwrap()
    });
    let named_law_rx = NAMED_LAW_RX.get_or_init(|| {
        Regex::new(r"[가-힣]+(?:법률|법|시행령|시행규칙|규칙|조례|헌법|규정|기준|고시|훈령|예규)$").unwrap()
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
    let lead_heading_rx = LEAD_HEADING_RX
        .get_or_init(|| Regex::new(r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?").unwrap());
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
        let Some(open_end) = tag_str.find('>') else { continue };
        let Some(close_start) = tag_str.rfind("</") else { continue };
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
            let rn: i64 = cap[1].parse().unwrap_or(0);
            let rb: i64 = cap.get(2).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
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
    let parsed: Vec<((i64, i64), &str)> = article_rx()
        .find_iter(text)
        .filter_map(|m| article_header(m.as_str()).map(|h| (h, m.as_str())))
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
    let existing: BTreeSet<i64> = article_rx()
        .find_iter(text)
        .filter_map(|m| article_header(m.as_str()).map(|(n, _)| n))
        .collect();
    let mut n: i64 = 99999;
    for _ in 0..10000 {
        if !existing.contains(&n) {
            return format!("제{n}조");
        }
        n -= 1;
    }
    "제99999조".to_string()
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
    for m in article_rx().find_iter(text) {
        let s = m.as_str();
        let Some((n, b)) = article_header(s) else { continue };
        if n == target_no && b == target_br {
            continue;
        }
        // 타법 인용·개정 주석 안의 같은 토큰은 바꾸지 않는다.
        for (cs, ce, rn, rb, tok) in self_citations_in_block(s) {
            if rn == target_no && rb == target_br && tok == cite_token {
                let start = m.start() + cs;
                let end = m.start() + ce;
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

fn find_klaw_build() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let sib = exe.with_file_name("klaw-build");
        if sib.is_file() {
            return sib;
        }
    }
    PathBuf::from("rust/target/release/klaw-build")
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
        if ln.is_empty() { get("law") } else { ln }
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
    for ln in txt.lines() {
        let t = ln.trim();
        if t.is_empty() {
            continue;
        }
        match serde_json::from_str::<serde_json::Value>(t) {
            Ok(serde_json::Value::Object(_)) => out.push(fault_key(&serde_json::from_str(t).unwrap())),
            _ => out.push(format!("raw:{t}")),
        }
    }
    Ok(out)
}

/// 원본에 없던 결함 수(중복 포함). 하나를 없애고 하나를 만들어도 탐지로 센다.
pub fn new_faults(base: &[String], mutated: &[String]) -> usize {
    let mut left: BTreeMap<&str, usize> = BTreeMap::new();
    for k in base {
        *left.entry(k.as_str()).or_insert(0) += 1;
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

fn run_with_timeout(bin: &Path, args: &[String], timeout: Duration) -> Result<ExitStatus, String> {
    let mut child = Command::new(bin)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn: {e}"))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Ok(st),
            Ok(None) => {}
            Err(e) => return Err(format!("wait: {e}")),
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("timeout".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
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
                Some(v) => { body_dir = Some(PathBuf::from(v)); i += 2; }
                None => { eprintln!("mutation-survey: --body 값이 없습니다"); return 2; }
            },
            "--evidence" => match need(i) {
                Some(v) => { evidence_dir = Some(PathBuf::from(v)); i += 2; }
                None => { eprintln!("mutation-survey: --evidence 값이 없습니다"); return 2; }
            },
            "--seed" => match need(i).map(|v| v.parse::<u64>()) {
                Some(Ok(v)) => { seed = v; i += 2; }
                Some(Err(_)) => { eprintln!("mutation-survey: --seed 는 정수여야 합니다"); return 2; }
                None => { eprintln!("mutation-survey: --seed 값이 없습니다"); return 2; }
            },
            "--per-kind" => match need(i).map(|v| v.parse::<usize>()) {
                Some(Ok(v)) if v > 0 => { per_kind = v; i += 2; }
                Some(Ok(_)) => { eprintln!("mutation-survey: --per-kind 는 1 이상이어야 합니다"); return 2; }
                Some(Err(_)) => { eprintln!("mutation-survey: --per-kind 는 정수여야 합니다"); return 2; }
                None => { eprintln!("mutation-survey: --per-kind 값이 없습니다"); return 2; }
            },
            "--timeout" => match need(i).map(|v| v.parse::<u64>()) {
                Some(Ok(v)) if v > 0 => { timeout_s = v; i += 2; }
                Some(Ok(_)) => { eprintln!("mutation-survey: --timeout 은 1초 이상이어야 합니다"); return 2; }
                Some(Err(_)) => { eprintln!("mutation-survey: --timeout 은 초 단위 정수여야 합니다"); return 2; }
                None => { eprintln!("mutation-survey: --timeout 값이 없습니다"); return 2; }
            },
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools mutation-survey --body <xml-dir> --evidence <out-dir> [--seed 20261211] [--per-kind 5] [--timeout 600]");
                return 0;
            }
            other => { eprintln!("mutation-survey: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    let (Some(body_dir), Some(evidence_dir)) = (body_dir, evidence_dir) else {
        eprintln!("--body 및 --evidence 가 필요합니다");
        return 2;
    };
    if !body_dir.is_dir() {
        eprintln!("mutation-survey: --body 디렉터리가 없음: {}", body_dir.display());
        return 2;
    }
    if let Err(e) = fs::create_dir_all(&evidence_dir) {
        eprintln!("{e}");
        return 1;
    }
    let klaw_build = find_klaw_build();
    if !klaw_build.is_file() {
        eprintln!(
            "mutation-survey: klaw-build 를 찾지 못함: {} (릴리스 빌드가 필요합니다)",
            klaw_build.display()
        );
        return 1;
    }
    let mut xmls: Vec<PathBuf> = Vec::new();
    let mut errors: BTreeMap<String, usize> = BTreeMap::new();
    match fs::read_dir(&body_dir) {
        Ok(rd) => {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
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
        eprintln!("mutation-survey: --body 에 XML 파일이 없음: {}", body_dir.display());
        return 1;
    }
    order_by_seed(&mut xmls, seed);

    let kinds = ["delete_referenced_article", "rewrite_reference_number"];
    let mut by_kind: BTreeMap<&'static str, (usize, usize)> =
        BTreeMap::from([(kinds[0], (0, 0)), (kinds[1], (0, 0))]);
    let mut records = Vec::new();
    // 이번 실행만의 작업 폴더. 미리 있던 _work 내용은 건드리지 않는다.
    let tmp_root = evidence_dir.join("_work").join(format!("{}-{seed}", std::process::id()));
    if let Err(e) = fs::create_dir_all(&tmp_root) {
        eprintln!("mutation-survey: 작업 폴더를 만들지 못함: {e}");
        return 1;
    }
    let timeout = Duration::from_secs(timeout_s);
    let note = |errors: &mut BTreeMap<String, usize>, reason: &str| {
        *errors.entry(reason.to_string()).or_insert(0) += 1;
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
            note(&mut errors, "no-cross-reference");
            continue;
        }
        // 삭제와 재작성은 서로 다른 참조를 대상으로 삼아 표본이 겹치지 않게 한다.
        let mut variants: Vec<(&'static str, String, (i64, i64))> = Vec::new();
        if !del_done {
            let (tn, tb, _) = refs[0];
            match delete_article(&raw, tn, tb) {
                Ok((mutated, _)) => variants.push((kinds[0], mutated, (tn, tb))),
                Err(_) => note(&mut errors, "delete-not-applicable"),
            }
        }
        if !rew_done {
            let (tn, tb, token) = if refs.len() > 1 { refs[1].clone() } else { refs[0].clone() };
            let replacement = unused_citation(&raw);
            match replace_reference(&raw, tn, tb, &token, &replacement) {
                Ok(mutated) => variants.push((kinds[1], mutated, (tn, tb))),
                Err(_) => note(&mut errors, "rewrite-not-applicable"),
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
            Ok(_) => { note(&mut errors, "baseline-build-failed"); continue; }
            Err(reason) => {
                note(&mut errors, if reason == "timeout" { "baseline-build-timeout" } else { "baseline-build-failed" });
                continue;
            }
        }
        let base_keys = match fault_keys(&base_out.join("faults.jsonl")) {
            Ok(k) => k,
            Err(_) => { note(&mut errors, "baseline-faults-unreadable"); continue; }
        };

        for (kind, mutated, target) in variants {
            let mut_in = case_dir.join(format!("mut_in_{kind}"));
            let mut_out = case_dir.join(format!("mut_out_{kind}"));
            if fs::create_dir_all(&mut_in).is_err() || fs::write(mut_in.join(&fname), &mutated).is_err() {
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
                Ok(_) => { note(&mut errors, "mutant-build-failed"); continue; }
                Err(reason) => {
                    note(&mut errors, if reason == "timeout" { "mutant-build-timeout" } else { "mutant-build-failed" });
                    continue;
                }
            }
            let mut_keys = match fault_keys(&mut_out.join("faults.jsonl")) {
                Ok(k) => k,
                Err(_) => { note(&mut errors, "mutant-faults-unreadable"); continue; }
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
    let complete = short.is_empty() && errors.is_empty() && valid > 0;
    let summary = json!({
        "seed": seed,
        "per_kind": per_kind,
        "valid": valid,
        "detected": detected,
        "complete": complete,
        "short_kinds": short,
        "errors": errors,
        "by_kind": by_kind_json,
        "records": records,
    });
    if let Err(e) = fs::write(
        evidence_dir.join("summary.json"),
        serde_json::to_string_pretty(&summary).unwrap_or_default() + "\n",
    ) {
        eprintln!("mutation-survey: summary.json 쓰기 실패: {e}");
        return 1;
    }
    println!("[mutation-survey] valid={valid} detected={detected} -> {}/summary.json", evidence_dir.display());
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
        eprintln!("mutation-survey: 조사가 끝나지 않았습니다 — {}", parts.join(" / "));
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
        assert_eq!(article_header("<조문단위><조문내용><조문번호>7</조문번호>를 인용한다</조문내용></조문단위>"), None);
        assert!(delete_article(not_header, 7, 0).is_err());

        // 조문여부가 조문이 아니면(삭제 표시 단위) 변이 대상이 아니다.
        let marked = "<법령><조문단위><조문번호>1</조문번호><조문여부>삭제</조문여부><조문내용>제1조 삭제</조문내용></조문단위></법령>";
        assert!(delete_article(marked, 1, 0).is_err());

        // 가지번호가 있으면 다른 조로 보지 않는다.
        let branched = "<법령><조문단위><조문번호>3</조문번호><조문가지번호>2</조문가지번호><조문내용>제3조의2</조문내용></조문단위></법령>";
        assert!(delete_article(branched, 3, 0).is_err());
        assert_eq!(article_header("<조문단위><조문번호>3</조문번호><조문가지번호>2</조문가지번호>x</조문단위>"), Some((3, 2)));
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
        let plain = "<법령><조문단위><조문번호>1</조문번호><조문내용>제1조</조문내용></조문단위></법령>";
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
        let base: Vec<PathBuf> = (0..10).map(|i| PathBuf::from(format!("law_{i:02}.xml"))).collect();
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
        assert_eq!(fault_keys(&dir.join("faults.jsonl")).unwrap(), Vec::<String>::new());
        fs::write(dir.join("faults.jsonl"), "{\"kind\":\"danglingArticle\",\"art\":7}\n").unwrap();
        assert_eq!(fault_keys(&dir.join("faults.jsonl")).unwrap().len(), 1);
        // 비 UTF-8 파일도 0건으로 세지 않는다.
        fs::write(dir.join("faults.jsonl"), [0xffu8, 0xfe, 0x00]).unwrap();
        assert!(fault_keys(&dir.join("faults.jsonl")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_rejects_bad_options_and_missing_body() {
        assert_eq!(run(&["--body".into()]), 2);
        assert_eq!(run(&["--body".into(), "/nope".into(), "--evidence".into(), "/tmp/x".into()]), 2);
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
}

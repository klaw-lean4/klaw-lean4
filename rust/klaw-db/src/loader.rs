//! 법령 XML 스냅샷 → PostgreSQL 적재기 (`db/loader.py` Rust 포팅, #147, #366).

use anyhow::{bail, Result};
use chrono::{NaiveDate, Utc};
use klaw_xml::{parse_law_xml, Art};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::pg_client::{sql_array_text, sql_quote_bytes, sql_quote_str, PgClient};
use crate::ES_KEYWORD_MAX_BYTES;

pub fn parse_date(raw: &str) -> Option<NaiveDate> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"(\d{4})\D?(\d{2})\D?(\d{2})").unwrap());
    let c = rx.captures(raw.trim())?;
    let y: i32 = c[1].parse().ok()?;
    let m: u32 = c[2].parse().ok()?;
    let d: u32 = c[3].parse().ok()?;
    // 근대 법령 연혁에는 1900년 이전(예: 1899년) 시행일도 있다 (#637).
    if !(1800..=2200).contains(&y) {
        return None;
    }
    NaiveDate::from_ymd_opt(y, m, d)
}

pub fn canonical_db_kind(kind: &str) -> Result<&'static str> {
    match kind.trim() {
        "law" | "eflaw_history" | "eflaw_current" | "eflaw_upcoming" => Ok("law"),
        "admrul" => Ok("admrul"),
        "ordin" => Ok("ordin"),
        other => Err(anyhow::anyhow!(
            "지원하지 않는 kind: {other} (지원: law, admrul, ordin, eflaw_history, eflaw_current, eflaw_upcoming)"
        )),
    }
}

pub fn normalize_level(kind: &str, raw_kind: &str) -> String {
    let rk = raw_kind.trim();
    if kind == "admrul" {
        return "행정규칙".into();
    }
    if kind == "ordin" {
        return if rk.contains("규칙") { "규칙" } else { "조례" }.into();
    }
    for org_rule in [
        "대법원규칙",
        "국회규칙",
        "헌법재판소규칙",
        "중앙선거관리위원회규칙",
        "감사원규칙",
    ] {
        if rk.contains(org_rule) {
            return org_rule.into();
        }
    }
    if rk.contains("헌법") {
        "헌법".into()
    } else if rk.contains("법률") {
        "법률".into()
    } else if rk.contains("대통령령") || rk.contains("긴급명령") || rk.contains("긴급재정") {
        "대통령령".into()
    } else if rk.contains("총리령") || rk.contains("부령") {
        "총리령·부령".into()
    } else if !rk.is_empty() {
        rk.into()
    } else {
        "법률".into()
    }
}

fn int_to_i64(n: &klaw_xml::py::Int) -> i64 {
    match n {
        klaw_xml::py::Int::Small(v) => *v,
        klaw_xml::py::Int::Big(s) => s.parse().unwrap_or(0),
    }
}

pub fn article_plain_text(art: &Art) -> String {
    let mut parts = Vec::new();
    if !art.text.trim().is_empty() {
        parts.push(art.text.trim().to_string());
    }
    for p in &art.paras {
        if !p.text.trim().is_empty() {
            parts.push(p.text.trim().to_string());
        }
        for it in &p.items {
            if !it.text.trim().is_empty() {
                parts.push(it.text.trim().to_string());
            }
            for sub in &it.subs {
                if !sub.text.trim().is_empty() {
                    parts.push(sub.text.trim().to_string());
                }
            }
        }
    }
    parts.join("\n")
}

pub fn format_daterange(start: NaiveDate, end: Option<NaiveDate>) -> String {
    match end {
        None => format!("[{},)", start.format("%Y-%m-%d")),
        Some(e) => format!("[{},{})", start.format("%Y-%m-%d"), e.format("%Y-%m-%d")),
    }
}

/// Elasticsearch keyword 필드(mst·law_id·kind·level·part 등)의 UTF-8 바이트 상한.
/// 스키마의 CHECK, 적재기 검증, db/es_index_template.json 의 ignore_above 가 같은 값을 쓴다 (#695).
fn abbreviate(value: &str) -> String {
    let mut s: String = value.chars().take(40).collect();
    if s.len() < value.len() {
        s.push('…');
    }
    s
}

fn check_keyword_len(what: &str, value: &str) -> Result<()> {
    let bytes = value.len();
    if bytes == 0 || bytes > ES_KEYWORD_MAX_BYTES {
        bail!(
            "{what} 길이가 1..{ES_KEYWORD_MAX_BYTES}바이트를 벗어남({bytes}바이트): {:?}",
            abbreviate(value)
        );
    }
    Ok(())
}

/// 적재기가 만드는 유효 구간 문자열(`[하한,상한)` / `[하한,)`)만 받아들인다.
/// 하한이 비었거나 구간이 비면(상한 <= 하한) 저장 전에 거부한다 (#695).
fn parse_generated_valid_range(valid: &str) -> Option<(NaiveDate, Option<NaiveDate>)> {
    let v = valid.trim();
    let rest = v.strip_prefix('[')?.strip_suffix(')')?;
    let (lo, hi) = rest.split_once(',')?;
    let lo = NaiveDate::parse_from_str(lo.trim(), "%Y-%m-%d").ok()?;
    let hi_trim = hi.trim();
    let hi = if hi_trim.is_empty() {
        None
    } else {
        Some(NaiveDate::parse_from_str(hi_trim, "%Y-%m-%d").ok()?)
    };
    Some((lo, hi))
}

/// 적재 전에 스키마 계약(길이·구간·음수)을 먼저 검사한다.
/// DB CHECK 에 닿기 전에 어떤 판본·조문이 계약을 어겼는지 보고한다 (#695).
pub fn validate_version_records(records: &[VersionRecord]) -> Result<()> {
    for r in records {
        check_keyword_len("law_version.mst", &r.mst)?;
        check_keyword_len("law_version.law_id", &r.law_id)?;
        check_keyword_len("law_version.kind", &r.kind)?;
        check_keyword_len("law.level", &r.level)?;
        let Some((lo, hi)) = parse_generated_valid_range(&r.valid) else {
            bail!("판본 {} 의 유효 구간 형식이 잘못됨: {:?}", r.mst, r.valid);
        };
        if lo != r.effective {
            bail!(
                "판본 {} 의 유효 구간 하한({})이 시행일({})과 다름",
                r.mst,
                lo.format("%Y-%m-%d"),
                r.effective.format("%Y-%m-%d")
            );
        }
        if hi.is_some_and(|h| h <= lo) {
            bail!("판본 {} 의 유효 구간이 비어 있음: {:?}", r.mst, r.valid);
        }
        for a in &r.articles {
            check_keyword_len("article.part", &a.part)?;
            if a.jo < 0 || a.jo_br < 0 || a.ord < 0 {
                bail!(
                    "조문 {}/{}/{} (판본 {}) 의 jo·jo_br·ord 가 음수",
                    a.part, a.jo, a.jo_br, a.mst
                );
            }
            let Some((alo, ahi)) = parse_generated_valid_range(&a.valid) else {
                bail!("조문 {}/{} (판본 {}) 의 유효 구간 형식이 잘못됨: {:?}", a.part, a.jo, a.mst, a.valid);
            };
            if alo < r.effective {
                bail!(
                    "조문 {}/{} (판본 {}) 의 유효 구간 하한({})이 판 시행일({})보다 이름",
                    a.part,
                    a.jo,
                    a.mst,
                    alo.format("%Y-%m-%d"),
                    r.effective.format("%Y-%m-%d")
                );
            }
            if ahi.is_some_and(|h| h <= alo) {
                bail!("조문 {}/{} (판본 {}) 의 유효 구간이 비어 있음: {:?}", a.part, a.jo, a.mst, a.valid);
            }
        }
    }
    Ok(())
}

/// XML 주석을 제거한 사본을 만든다. CDATA 안의 `<!--`는 주석이 아니다 (#637).
fn strip_xml_comments(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut i = 0usize;
    while i < xml.len() {
        let rest = &xml[i..];
        if rest.starts_with("<![CDATA[") {
            if let Some(p) = rest[9..].find("]]>") {
                let end = i + 9 + p + 3;
                out.push_str(&xml[i..end]);
                i = end;
            } else {
                out.push_str(rest);
                break;
            }
        } else if rest.starts_with("<!--") {
            if let Some(p) = rest[4..].find("-->") {
                i += 4 + p + 3;
            } else {
                break;
            }
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn xml_first_tag(xml: &str, tags: &[&str]) -> String {
    for t in tags {
        let open = format!("<{t}>");
        let close = format!("</{t}>");
        if let Some(s) = xml.find(&open) {
            let rest = &xml[s + open.len()..];
            if let Some(e) = rest.find(&close) {
                let val = strip_cdata_and_entities(rest[..e].trim());
                if !val.is_empty() {
                    return val;
                }
            }
        }
    }
    String::new()
}

fn strip_cdata_and_entities(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if let Some(inner) = s.strip_prefix("<![CDATA[").and_then(|x| x.strip_suffix("]]>")) {
        s = inner.to_string();
    }
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

/// XML 문자열에서 `<tag ...>...</tag>` 블록의 내부 문자열을 모두 추출한다.
fn xml_tag_blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel_start) = xml[pos..].find(&open_prefix) {
        let start = pos + rel_start;
        let after_name = start + open_prefix.len();
        let next_ch = xml[after_name..].chars().next();
        if !matches!(next_ch, Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('/')) {
            pos = after_name;
            continue;
        }
        let Some(gt_rel) = xml[after_name..].find('>') else {
            break;
        };
        let content_start = after_name + gt_rel + 1;
        // 자가 종료 태그 `<tag .../>` 건너뜀
        if xml[after_name..after_name + gt_rel].trim_end().ends_with('/') {
            pos = content_start;
            continue;
        }
        let Some(end_rel) = xml[content_start..].find(&close_tag) else {
            break;
        };
        let content_end = content_start + end_rel;
        out.push(&xml[content_start..content_end]);
        pos = content_end + close_tag.len();
    }
    out
}

/// 부칙 본문 행이 인용·개정 지시문이 아닌 실제 부칙 조문 표제인지 판별한다 (#602).
fn starts_with_addendum_citation_token(rest_trim: &str) -> bool {
    static CITE_HEAD_RX: OnceLock<Regex> = OnceLock::new();
    let rx = CITE_HEAD_RX.get_or_init(|| {
        Regex::new(
            r"^(?:,|·|ㆍ|~|제\s*\d+\s*(?:항|호|목|조)|의\s*\d+|각\s*(?:호|항|목)|단서|본문|전단|후단|제목|표제|(?:중|및|또는|부터|까지|다음에|앞에|뒤에)(?:\s|$))",
        )
        .unwrap()
    });
    rx.is_match(rest_trim)
}

fn parse_addendum_article_header(
    trimmed: &str,
    chunks: &[(i64, i64, String, Vec<String>)],
) -> Option<(i64, i64, String)> {
    static ADD_HEAD_RX: OnceLock<Regex> = OnceLock::new();
    let rx = ADD_HEAD_RX.get_or_init(|| {
        Regex::new(r"^제\s*(\d+)\s*조(?:의\s*(\d+))?(.*)$").unwrap()
    });
    let c = rx.captures(trimmed)?;
    let jo: i64 = c[1].parse().ok()?;
    if jo <= 0 {
        return None;
    }
    let jo_br: i64 = c.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    let after_jo = &c[3];
    let after_jo_ltrim = after_jo.trim_start();

    let prev_ctx = chunks.last();
    let in_other_law_amend = prev_ctx.is_some_and(|(_, _, t, lines)| {
        t.contains("다른 법")
            || t.contains("타법")
            || lines.iter().any(|l| {
                l.contains("일부를 다음과 같이 개정한다") || l.contains("전부를 다음과 같이 개정한다")
            })
    });
    let prev_line_opens_quote = prev_ctx
        .and_then(|(_, _, _, lines)| lines.last())
        .is_some_and(|l| {
            let lt = l.trim_end();
            !lt.contains("일부를 다음과 같이 개정한다")
                && !lt.contains("전부를 다음과 같이 개정한다")
                && (lt.ends_with("다음과 같이 신설한다.")
                    || lt.ends_with("다음과 같이 한다.")
                    || lt.ends_with("다음과 같이 개정한다."))
        });

    if after_jo_ltrim.starts_with('(') {
        let close_idx = after_jo_ltrim.find(')')?;
        let title = after_jo_ltrim[1..close_idx].trim().to_string();
        let after_paren = &after_jo_ltrim[close_idx + 1..];
        if let Some(ch) = after_paren.chars().next() {
            if !ch.is_whitespace() && !('①'..='⑳').contains(&ch) && ch != '<' {
                return None;
            }
        }
        let rest_trim = after_paren.trim_start();
        if !rest_trim.is_empty() && starts_with_addendum_citation_token(rest_trim) {
            return None;
        }
        if prev_line_opens_quote {
            return None;
        }
        if let Some((prev_jo, prev_jo_br, _, _)) = prev_ctx {
            let is_seq = (jo == *prev_jo + 1 && jo_br == 0)
                || (jo == *prev_jo && jo_br > *prev_jo_br)
                || (jo > *prev_jo && jo <= *prev_jo + 2);
            if in_other_law_amend && !is_seq {
                return None;
            }
        }
        return Some((jo, jo_br, title));
    }

    if let Some(ch) = after_jo.chars().next() {
        if !ch.is_whitespace() && !('①'..='⑳').contains(&ch) {
            return None;
        }
    }
    let rest_trim = after_jo_ltrim;
    if rest_trim.is_empty() && prev_ctx.is_some() {
        return None;
    }
    if !rest_trim.is_empty() && starts_with_addendum_citation_token(rest_trim) {
        return None;
    }
    if prev_line_opens_quote {
        return None;
    }
    if let Some((prev_jo, prev_jo_br, _, prev_lines)) = prev_ctx {
        let has_titled = chunks.iter().any(|(_, _, t, _)| !t.is_empty());
        let is_del = rest_trim.starts_with("삭제");
        let is_amend_directive = rest_trim.ends_with("개정한다.")
            || rest_trim.ends_with("신설한다.")
            || rest_trim.ends_with("삭제한다.")
            || (rest_trim.contains("다음과 같이") && rest_trim.ends_with("한다."));
        if is_amend_directive {
            return None;
        }
        if in_other_law_amend {
            let jo_token = if jo_br > 0 {
                format!("제{jo}조의{jo_br}")
            } else {
                format!("제{jo}조")
            };
            let quoted_by_directive = prev_lines.iter().any(|l| {
                let lt = l.trim_end();
                (lt.ends_with("다음과 같이 신설한다.")
                    || lt.ends_with("다음과 같이 한다.")
                    || lt.ends_with("다음과 같이 개정한다."))
                    && lt.contains(&jo_token)
            });
            if quoted_by_directive || (has_titled && !is_del && !(jo == *prev_jo + 1 && jo_br == 0)) {
                return None;
            }
        }
        let is_seq = if has_titled && !is_del {
            (jo == *prev_jo + 1 && jo_br == 0)
                || (jo == *prev_jo && jo_br == *prev_jo_br + 1)
        } else {
            (jo == *prev_jo + 1 && jo_br == 0)
                || (jo == *prev_jo && jo_br > *prev_jo_br)
                || (jo > *prev_jo && jo <= *prev_jo + 2)
        };
        if !is_seq {
            return None;
        }
    }
    Some((jo, jo_br, String::new()))
}

/// `<부칙>` 섹션에서 부칙 조문을 추출해 `ArticleRow` 목록을 반환한다 (#536, #602).
fn extract_addenda_articles(
    raw_str: &str,
    mst: &str,
    law_id: &str,
    effective: NaiveDate,
    seen_counts: &mut HashMap<(String, i64, i64), i64>,
    dup_count: &mut usize,
) -> Vec<ArticleRow> {
    let mut out = Vec::new();
    let mut unit_blocks: Vec<&str> = Vec::new();
    for sec in xml_tag_blocks(raw_str, "부칙") {
        let units = xml_tag_blocks(sec, "부칙단위");
        if units.is_empty() {
            unit_blocks.push(sec);
        } else {
            unit_blocks.extend(units);
        }
    }

    for unit in unit_blocks {
        let p_date = xml_first_tag(unit, &["부칙공포일자", "부칙공포일", "부칙발령일자"]);
        let p_no = xml_first_tag(unit, &["부칙공포번호", "부칙발령번호"]);
        let part = match (p_date.is_empty(), p_no.is_empty()) {
            (false, false) => format!("부칙:{p_date}/{p_no}"),
            (false, true) => format!("부칙:{p_date}"),
            (true, false) => format!("부칙:{p_no}"),
            (true, true) => "부칙".to_string(),
        };
        let contents = xml_tag_blocks(unit, "부칙내용");
        let full_text = if contents.is_empty() {
            strip_cdata_and_entities(unit)
        } else {
            contents
                .into_iter()
                .map(strip_cdata_and_entities)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        };
        if full_text.is_empty() {
            continue;
        }

        // 부칙 본문을 `제N조(의M)` 단위로 분할; 조 표제가 없으면 jo=0 단일 행으로 적재
        let mut chunks: Vec<(i64, i64, String, Vec<String>)> = Vec::new();
        for line in full_text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((jo, jo_br, title)) = parse_addendum_article_header(trimmed, &chunks) {
                chunks.push((jo, jo_br, title, vec![trimmed.to_string()]));
            } else if let Some(last) = chunks.last_mut() {
                last.3.push(trimmed.to_string());
            } else {
                chunks.push((0, 0, String::new(), vec![trimmed.to_string()]));
            }
        }

        for (jo, jo_br, title, lines) in chunks {
            let text = lines.join("\n");
            if text.is_empty() {
                continue;
            }
            let key = (part.clone(), jo, jo_br);
            let ord_idx = *seen_counts.entry(key.clone()).or_insert(0);
            seen_counts.insert(key, ord_idx + 1);
            if ord_idx > 0 {
                *dup_count += 1;
            }
            let code = jo * 1000 + jo_br;
            let body = json!({
                "code": code,
                "title": title,
                "text": text,
                "deleted": false,
                "paras": [],
            });
            out.push(ArticleRow {
                mst: mst.to_string(),
                law_id: law_id.to_string(),
                part: part.clone(),
                jo,
                jo_br,
                ord: ord_idx,
                effective: None,
                valid: format_daterange(effective, None),
                title,
                body,
                text,
            });
        }
    }
    out
}

pub struct ArticleRow {
    pub mst: String,
    pub law_id: String,
    pub part: String,
    pub jo: i64,
    pub jo_br: i64,
    pub ord: i64,
    pub effective: Option<NaiveDate>,
    pub valid: String,
    pub title: String,
    pub body: Value,
    pub text: String,
}

pub struct VersionRecord {
    pub mst: String,
    pub law_id: String,
    pub kind: String,
    pub level: String,
    pub name: String,
    pub promulgated: Option<NaiveDate>,
    pub promul_no: String,
    pub effective: NaiveDate,
    pub valid: String,
    pub raw_hash: String,
    pub fetched_on: NaiveDate,
    pub raw_xml: Vec<u8>,
    pub articles: Vec<ArticleRow>,
    pub dup_articles: usize,
}

pub fn extract_version_record(xml_path: &Path, kind: &str, fetched_on: NaiveDate) -> Result<VersionRecord> {
    let raw_xml = fs::read(xml_path)?;
    let raw_hash = hex::encode(Sha256::digest(&raw_xml));
    let raw_str = String::from_utf8_lossy(&raw_xml);

    let parsed = parse_law_xml(&xml_path.to_string_lossy(), false, None, false)
        .map_err(|e| anyhow::anyhow!(e))?;
    // 원시 문자열을 훑는 아래 태그 추출이 주석 속 가짜 값을 채택하지 않도록 주석을 먼저 걷어낸다 (#637).
    // raw_xml 과 raw_hash 는 원문 그대로 보존한다.
    let scan_str = strip_xml_comments(&raw_str);
    let stem = xml_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let db_kind = canonical_db_kind(kind)?;
    let serial = {
        let s = xml_first_tag(&scan_str, &["법령일련번호", "행정규칙일련번호", "자치법규일련번호"]);
        if s.is_empty() { stem.clone() } else { s }
    };
    let promulgated = parse_date(&xml_first_tag(&scan_str, &["공포일자", "발령일자"]));
    let promul_no = xml_first_tag(&scan_str, &["공포번호", "발령번호"]);
    let stem_eff = stem
        .rsplit_once('_')
        .and_then(|(_, sfx)| (sfx.len() == 8 && sfx.chars().all(|c| c.is_ascii_digit())).then(|| parse_date(sfx)).flatten());
    let intrinsic_eff = parse_date(&parsed.effective)
        .or_else(|| parse_date(&xml_first_tag(&scan_str, &["시행일자", "발효일자"])))
        .or(stem_eff)
        .or(promulgated);
    let effective = intrinsic_eff.unwrap_or(fetched_on);
    let law_id = format!("{db_kind}:{}", parsed.id);
    let mst = if matches!(kind.trim(), "eflaw_history" | "eflaw_current" | "eflaw_upcoming") {
        let sfx = match intrinsic_eff {
            Some(d) => d.format("%Y%m%d").to_string(),
            None => raw_hash[..8].to_string(),
        };
        format!("{db_kind}:{serial}_{sfx}")
    } else {
        format!("{db_kind}:{serial}")
    };
    let level = normalize_level(db_kind, &parsed.kind);
    let name = if parsed.name.is_empty() { stem } else { parsed.name.clone() };

    let mut seen_counts: HashMap<(String, i64, i64), i64> = HashMap::new();
    let mut articles = Vec::new();
    let mut dup_count = 0usize;

    for art in &parsed.articles {
        let code = int_to_i64(&art.code);
        let (jo, jo_br) = (code / 1000, code % 1000);
        let part = "본칙".to_string();
        let key = (part.clone(), jo, jo_br);
        let ord_idx = *seen_counts.entry(key.clone()).or_insert(0);
        seen_counts.insert(key, ord_idx + 1);
        if ord_idx > 0 {
            dup_count += 1;
        }
        let art_eff = art.effective.as_deref().and_then(parse_date);
        let a_start = match art_eff {
            Some(ae) if ae >= effective => ae,
            _ => effective,
        };
        let paras_json: Vec<Value> = art
            .paras
            .iter()
            .map(|p| {
                let items: Vec<Value> = p
                    .items
                    .iter()
                    .map(|it| {
                        let subs: Vec<Value> = it
                            .subs
                            .iter()
                            .map(|s| json!({"no": int_to_i64(&s.no), "text": s.text}))
                            .collect();
                        json!({"no": int_to_i64(&it.no), "text": it.text, "subs": subs})
                    })
                    .collect();
                json!({"no": int_to_i64(&p.no), "text": p.text, "deleted": p.deleted, "items": items})
            })
            .collect();
        let body = json!({
            "code": code,
            "title": art.title,
            "text": art.text,
            "deleted": art.deleted,
            "paras": paras_json,
        });
        articles.push(ArticleRow {
            mst: mst.clone(),
            law_id: law_id.clone(),
            part,
            jo,
            jo_br,
            ord: ord_idx,
            effective: art_eff,
            valid: format_daterange(a_start, None),
            title: art.title.clone(),
            body,
            text: article_plain_text(art),
        });
    }

    // <부칙> 조문 추출 및 적재 (#536)
    articles.extend(extract_addenda_articles(
        &scan_str,
        &mst,
        &law_id,
        effective,
        &mut seen_counts,
        &mut dup_count,
    ));

    Ok(VersionRecord {
        mst,
        law_id,
        kind: db_kind.to_string(),
        level,
        name,
        promulgated,
        promul_no,
        effective,
        valid: format_daterange(effective, None),
        raw_hash,
        fetched_on,
        raw_xml,
        articles,
        dup_articles: dup_count,
    })
}

pub fn assign_valid_ranges(records: Vec<VersionRecord>) -> Result<Vec<VersionRecord>> {
    let mut by_law: BTreeMap<String, Vec<VersionRecord>> = BTreeMap::new();
    for r in records {
        by_law.entry(r.law_id.clone()).or_default().push(r);
    }
    let mut resolved = Vec::new();
    for (_law_id, mut vers) in by_law {
        vers.sort_by(|a, b| {
            a.effective
                .cmp(&b.effective)
                .then_with(|| a.promulgated.cmp(&b.promulgated))
                .then_with(|| {
                    a.promul_no
                        .trim()
                        .parse::<u64>()
                        .ok()
                        .cmp(&b.promul_no.trim().parse::<u64>().ok())
                })
                .then_with(|| a.promul_no.cmp(&b.promul_no))
        });
        let mut deduped: Vec<VersionRecord> = Vec::new();
        for v in vers {
            if let Some(last) = deduped.last_mut() {
                if last.effective == v.effective {
                    // 같은 시행일이면 늦게 공포된 판본이 이긴다. 공포 정보까지 같으면
                    // mst 문자열 크기로 조용히 고르지 않고 판본 충돌로 보고한다 (#637).
                    let same_prom = last.promulgated == v.promulgated
                        && last.promul_no.trim() == v.promul_no.trim();
                    if same_prom {
                        if last.mst != v.mst {
                            bail!(
                                "판본 충돌: law_id={} 시행일={} 에 같은 공포 정보({:?}, 공포번호 {:?})를 가진 mst {} 와 {} 가 겹침",
                                v.law_id,
                                v.effective.format("%Y-%m-%d"),
                                v.promulgated.map(|d| d.format("%Y-%m-%d").to_string()),
                                v.promul_no,
                                last.mst,
                                v.mst
                            );
                        }
                        if last.raw_hash != v.raw_hash {
                            bail!(
                                "판본 충돌: law_id={} 시행일={} mst {} 의 원문이 서로 다름",
                                v.law_id,
                                v.effective.format("%Y-%m-%d"),
                                v.mst
                            );
                        }
                        continue;
                    }
                    *last = v;
                    continue;
                }
            }
            deduped.push(v);
        }
        let mut mst_counts: HashMap<String, usize> = HashMap::new();
        for v in &deduped {
            *mst_counts.entry(v.mst.clone()).or_default() += 1;
        }
        let n = deduped.len();
        let next_effs: Vec<Option<NaiveDate>> = (0..n)
            .map(|i| if i + 1 < n { Some(deduped[i + 1].effective) } else { None })
            .collect();
        for (idx, mut v) in deduped.into_iter().enumerate() {
            if mst_counts.get(&v.mst).copied().unwrap_or(0) > 1 {
                let eff_tag = v.effective.format("%Y%m%d").to_string();
                let suffix = format!("_{eff_tag}");
                if !v.mst.ends_with(&suffix) {
                    v.mst = format!("{}{suffix}", v.mst);
                }
            }
            let next_eff = next_effs[idx];
            v.valid = format_daterange(v.effective, next_eff);
            for a in &mut v.articles {
                a.mst = v.mst.clone();
                let mut a_start = match a.effective {
                    Some(ae) if ae >= v.effective => ae,
                    _ => v.effective,
                };
                if let Some(ne) = next_eff {
                    if a_start >= ne {
                        a_start = v.effective;
                    }
                }
                a.valid = format_daterange(a_start, next_eff);
            }
            resolved.push(v);
        }
    }
    Ok(resolved)
}

pub fn discover_xml_files(raw_dir: &Path, kind: &str) -> Vec<PathBuf> {
    let candidates = [
        raw_dir.join(kind).join("body"),
        raw_dir.join(kind),
        raw_dir.to_path_buf(),
    ];
    for d in candidates {
        if d.is_dir() {
            if let Ok(rd) = fs::read_dir(&d) {
                let mut xmls: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("xml"))
                    .collect();
                xmls.sort();
                if !xmls.is_empty() {
                    return xmls;
                }
            }
        }
    }
    Vec::new()
}

fn next_effective_subquery(law_id: &str, mst: &str, after_date: &str) -> String {
    format!(
        "(SELECT effective FROM public.law_version WHERE law_id = {} AND mst <> {} AND effective > {}::date ORDER BY effective ASC LIMIT 1)",
        sql_quote_str(law_id),
        sql_quote_str(mst),
        sql_quote_str(after_date)
    )
}

fn valid_range_sql(valid: &str, law_id: &str, mst: &str) -> String {
    let v = valid.trim();
    if v.starts_with('[') && v.ends_with(",)") {
        let lower = v[1..v.len() - 2].trim();
        let next_eff = next_effective_subquery(law_id, mst, lower);
        format!("daterange({}::date, {next_eff}, '[)')", sql_quote_str(lower))
    } else {
        format!("{}::daterange", sql_quote_str(v))
    }
}

fn article_valid_range_sql(
    valid: &str,
    version_effective: NaiveDate,
    law_id: &str,
    mst: &str,
) -> String {
    let v = valid.trim();
    if v.starts_with('[') && v.ends_with(",)") {
        let a_lower = v[1..v.len() - 2].trim();
        let v_lower = version_effective.format("%Y-%m-%d").to_string();
        let next_eff = next_effective_subquery(law_id, mst, &v_lower);
        if a_lower == v_lower {
            format!("daterange({}::date, {next_eff}, '[)')", sql_quote_str(a_lower))
        } else {
            format!(
                "daterange(CASE WHEN {next_eff} IS NOT NULL AND {}::date >= {next_eff} THEN {}::date WHEN {}::date < {}::date THEN {}::date ELSE {}::date END, {next_eff}, '[)')",
                sql_quote_str(a_lower),
                sql_quote_str(&v_lower),
                sql_quote_str(a_lower),
                sql_quote_str(&v_lower),
                sql_quote_str(&v_lower),
                sql_quote_str(a_lower)
            )
        }
    } else {
        format!("{}::daterange", sql_quote_str(v))
    }
}

/// 1시간 넘게 `running` 인 적재 행을 중단된 적재로 닫는다.
/// 적재 프로세스가 죽으면 `failed` 를 쓸 주체가 없으므로, 다음 적재가 시작할 때 정리한다 (#695).
pub fn build_load_stale_log_sql() -> String {
    "UPDATE public.load_log SET status = 'failed', finished_at = now(), \
     note = left(note || ' / 중단된 적재(running 잔류)로 실패 처리', 4000) \
     WHERE status = 'running' AND started_at < now() - interval '1 hour';"
        .to_string()
}

/// 적재 시작 행. 적재 본문과 다른 트랜잭션에서 먼저 기록해, 본문이 되돌아가도 실행 사실과 경계가 남는다 (#695).
pub fn build_load_log_start_sql(fetched_on: NaiveDate, kinds: &[String], note: &str) -> String {
    format!(
        "INSERT INTO public.load_log (snap_date, kinds, status, note) VALUES ({}::date, {}, 'running', {}) RETURNING id;",
        sql_quote_str(&fetched_on.format("%Y-%m-%d").to_string()),
        sql_array_text(kinds),
        sql_quote_str(note)
    )
}

/// 실패한 적재를 닫는다. 본문 트랜잭션이 되돌아간 뒤 별도 트랜잭션(autocommit)에서 실행한다 (#695).
pub fn build_load_log_failed_sql(log_id: i64, message: &str) -> String {
    let brief: String = message
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(1000)
        .collect();
    format!(
        "UPDATE public.load_log SET finished_at = now(), status = 'failed', note = left(note || ' / 실패: ' || {}, 4000) WHERE id = {log_id};",
        sql_quote_str(&brief)
    )
}

pub fn build_load_sql(
    records: &[VersionRecord],
    fetched_on: NaiveDate,
    kinds: &[String],
    note: &str,
    log_id: Option<i64>,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    // SQL 파일(--sql-out)로 내보낼 때는 시작 행을 같은 세션의 별도 트랜잭션으로 먼저 남기고
    // 아래에서 currval 로 잇는다. 실행 경로는 호출자가 log_id 를 넘긴다 (#695).
    if log_id.is_none() {
        lines.push(build_load_stale_log_sql());
        lines.push("BEGIN;".into());
        lines.push(build_load_log_start_sql(fetched_on, kinds, note));
        lines.push("COMMIT;".into());
    }
    let log_ref = match log_id {
        Some(id) => id.to_string(),
        None => "currval(pg_get_serial_sequence('public.load_log', 'id'))".to_string(),
    };
    lines.push("BEGIN;".into());
    // outbox 의 seq 순서와 커밋 순서를 같게 만드는 쓰기 잠금을 먼저 잡는다 (#695).
    // 잠금은 이 트랜잭션이 끝날 때 풀리므로, 동시 적재는 여기서 줄을 서고 seq 도 커밋 순서로 배정된다.
    lines.push("SELECT public.klaw_outbox_write_lock();".into());
    let total_files = records.len();
    let total_laws: HashSet<&str> = records.iter().map(|r| r.law_id.as_str()).collect();
    let total_articles: usize = records.iter().map(|r| r.articles.len()).sum();
    let total_dups: usize = records.iter().map(|r| r.dup_articles).sum();

    // 원문 정체성은 (내용 해시, 적재 종류)다. 같은 바이트가 law·ordin 양쪽에 쓰여도 둘 다 남긴다 (#695).
    let mut seen_docs: HashSet<(&str, &str)> = HashSet::new();
    for r in records {
        if !seen_docs.insert((r.raw_hash.as_str(), r.kind.as_str())) {
            continue;
        }
        lines.push(format!(
            "INSERT INTO public.raw_doc (hash, kind, fetched_on, xml) VALUES ({}, {}, {}::date, {}) ON CONFLICT (hash, kind) DO NOTHING;",
            sql_quote_str(&r.raw_hash),
            sql_quote_str(&r.kind),
            sql_quote_str(&r.fetched_on.format("%Y-%m-%d").to_string()),
            sql_quote_bytes(&r.raw_xml)
        ));
    }

    // 한 law_id 에 판본이 여럿이면 가장 최신 판본(시행일 → 공포일 → 공포번호)의 위계를 쓴다 (#637).
    let mut latest_laws: BTreeMap<&str, &VersionRecord> = BTreeMap::new();
    for r in records {
        let replace = match latest_laws.get(r.law_id.as_str()) {
            None => true,
            Some(prev) => {
                r.effective
                    .cmp(&prev.effective)
                    .then_with(|| r.promulgated.cmp(&prev.promulgated))
                    .then_with(|| {
                        r.promul_no
                            .trim()
                            .parse::<u64>()
                            .ok()
                            .cmp(&prev.promul_no.trim().parse::<u64>().ok())
                    })
                    .then_with(|| r.promul_no.cmp(&prev.promul_no))
                    == std::cmp::Ordering::Greater
            }
        };
        if replace {
            latest_laws.insert(r.law_id.as_str(), r);
        }
    }
    for r in latest_laws.values() {
        lines.push(format!(
            "INSERT INTO public.law (law_id, kind, level) VALUES ({}, {}, {}) ON CONFLICT (law_id) DO UPDATE SET level = EXCLUDED.level;",
            sql_quote_str(&r.law_id),
            sql_quote_str(&r.kind),
            sql_quote_str(&r.level)
        ));
    }

    for r in records {
        let eff_sql = format!("{}::date", sql_quote_str(&r.effective.format("%Y-%m-%d").to_string()));
        let prom_sql = match r.promulgated {
            Some(d) => format!("{}::date", sql_quote_str(&d.format("%Y-%m-%d").to_string())),
            None => "NULL".into(),
        };
        let law_q = sql_quote_str(&r.law_id);
        let mst_q = sql_quote_str(&r.mst);
        lines.push(format!(
            "WITH _del_ver AS (DELETE FROM public.law_version WHERE law_id = {law_q} AND mst <> {mst_q} AND effective = {eff_sql} RETURNING mst) INSERT INTO public.es_outbox (mst, op) SELECT mst, 'delete' FROM _del_ver;"
        ));
        lines.push(format!(
            "WITH _upd_art AS (UPDATE public.article a SET valid = daterange(CASE WHEN lower(a.valid) < {eff_sql} THEN lower(a.valid) ELSE v.effective END, {eff_sql}, '[)') FROM public.law_version v WHERE a.mst = v.mst AND a.law_id = {law_q} AND a.mst <> {mst_q} AND v.effective < {eff_sql} AND (upper_inf(a.valid) OR upper(a.valid) > {eff_sql}) RETURNING a.mst), _upd_ver AS (UPDATE public.law_version SET valid = daterange(lower(valid), {eff_sql}, '[)') WHERE law_id = {law_q} AND mst <> {mst_q} AND effective < {eff_sql} AND (upper_inf(valid) OR upper(valid) > {eff_sql}) RETURNING mst) INSERT INTO public.es_outbox (mst, op) SELECT DISTINCT mst, 'upsert' FROM (SELECT mst FROM _upd_art UNION SELECT mst FROM _upd_ver) _closed;"
        ));
        lines.push(format!(
            "INSERT INTO public.law_version (mst, law_id, name, promulgated, promul_no, effective, valid, raw_hash, raw_kind) VALUES ({mst_q}, {law_q}, {}, {prom_sql}, {}, {eff_sql}, {}, {}, {}) ON CONFLICT (mst) DO UPDATE SET name = EXCLUDED.name, promulgated = EXCLUDED.promulgated, promul_no = EXCLUDED.promul_no, effective = EXCLUDED.effective, valid = EXCLUDED.valid, raw_hash = EXCLUDED.raw_hash, raw_kind = EXCLUDED.raw_kind;",
            sql_quote_str(&r.name),
            sql_quote_str(&r.promul_no),
            valid_range_sql(&r.valid, &r.law_id, &r.mst),
            sql_quote_str(&r.raw_hash),
            sql_quote_str(&r.kind)
        ));
        lines.push(format!("DELETE FROM public.article WHERE mst = {mst_q};"));
        for a in &r.articles {
            let body_json = serde_json::to_string(&a.body).unwrap_or_else(|_| "{}".into());
            lines.push(format!(
                "INSERT INTO public.article (mst, law_id, part, jo, jo_br, ord, valid, title, body, text) VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}::jsonb, {});",
                sql_quote_str(&a.mst),
                sql_quote_str(&a.law_id),
                sql_quote_str(&a.part),
                a.jo,
                a.jo_br,
                a.ord,
                article_valid_range_sql(&a.valid, r.effective, &a.law_id, &a.mst),
                sql_quote_str(&a.title),
                sql_quote_str(&body_json),
                sql_quote_str(&a.text)
            ));
        }
        lines.push(format!(
            "INSERT INTO public.es_outbox (mst, op) VALUES ({}, 'upsert');",
            sql_quote_str(&r.mst)
        ));
    }

    lines.push(format!(
        "UPDATE public.load_log SET finished_at = now(), files_loaded = {total_files}, laws_loaded = {}, articles_loaded = {total_articles}, dup_articles = {total_dups}, status = 'ok' WHERE id = {log_ref};",
        total_laws.len()
    ));
    lines.push("COMMIT;".into());
    lines.join("\n") + "\n"
}

pub fn run(args: &[String]) -> i32 {
    let mut raw: Option<PathBuf> = None;
    let mut kinds = "law".to_string();
    let mut date_str = String::new();
    let mut limit: usize = 0;
    let mut dsn = String::new();
    let mut psql_cmd = String::new();
    let mut sql_out = String::new();
    let mut note = String::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--raw" if i + 1 < args.len() => { raw = Some(PathBuf::from(&args[i + 1])); i += 2; }
            "--kinds" if i + 1 < args.len() => { kinds = args[i + 1].clone(); i += 2; }
            "--date" if i + 1 < args.len() => { date_str = args[i + 1].clone(); i += 2; }
            "--limit" if i + 1 < args.len() => {
                match super::parse_positive_usize("--limit", &args[i + 1]) {
                    Ok(v) => limit = v,
                    Err(e) => { eprintln!("load: {e}"); return 2; }
                }
                i += 2;
            }
            "--dsn" if i + 1 < args.len() => { dsn = args[i + 1].clone(); i += 2; }
            "--psql-cmd" if i + 1 < args.len() => { psql_cmd = args[i + 1].clone(); i += 2; }
            "--sql-out" if i + 1 < args.len() => { sql_out = args[i + 1].clone(); i += 2; }
            "--note" if i + 1 < args.len() => { note = args[i + 1].clone(); i += 2; }
            "-h" | "--help" => {
                eprintln!("usage: klaw-db load --raw DIR [--kinds law] [--date YYYY-MM-DD] [--limit N] [--dsn DSN] [--psql-cmd CMD] [--sql-out FILE] [--note TEXT]");
                return 0;
            }
            other => { eprintln!("load: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    let Some(raw) = raw else { eprintln!("--raw 필요"); return 2; };
    let kind_list: Vec<String> = kinds.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    if kind_list.is_empty() {
        eprintln!("--kinds 가 비어 있음");
        return 2;
    }
    let mut db_kinds: Vec<String> = Vec::new();
    for k in &kind_list {
        match canonical_db_kind(k) {
            Ok(dk) => {
                if !db_kinds.iter().any(|x| x == dk) {
                    db_kinds.push(dk.to_string());
                }
            }
            Err(e) => {
                eprintln!("load: {e}");
                return 2;
            }
        }
    }
    let explicit_date = if date_str.trim().is_empty() {
        None
    } else {
        match parse_date(&date_str) {
            Some(d) => Some(d),
            None => {
                eprintln!("load: --date 형식이 올바르지 않음: {date_str:?}");
                return 2;
            }
        }
    };
    if !raw.is_dir() {
        eprintln!("load: --raw 경로가 디렉터리가 아님: {}", raw.display());
        return 1;
    }
    let fetched_on = explicit_date
        .or_else(|| raw.file_name().and_then(|s| s.to_str()).and_then(parse_date))
        .unwrap_or_else(|| Utc::now().date_naive());
    let mut records = Vec::new();
    for k in &kind_list {
        let mut files = discover_xml_files(&raw, k);
        if files.is_empty() {
            eprintln!("load: {k} XML 파일을 찾지 못함: {}", raw.display());
            return 1;
        }
        if limit > 0 {
            files.truncate(limit);
        }
        for f in files {
            match extract_version_record(&f, k, fetched_on) {
                Ok(r) => records.push(r),
                Err(e) => { eprintln!("파싱 실패 {}: {e}", f.display()); return 1; }
            }
        }
    }
    let records = match assign_valid_ranges(records) {
        Ok(r) => r,
        Err(e) => { eprintln!("load: {e:#}"); return 1; }
    };
    if let Err(e) = validate_version_records(&records) {
        eprintln!("load: {e:#}");
        return 1;
    }
    let total_articles: usize = records.iter().map(|r| r.articles.len()).sum();
    let total_dups: usize = records.iter().map(|r| r.dup_articles).sum();
    if !sql_out.is_empty() {
        let sql = build_load_sql(&records, fetched_on, &db_kinds, &note, None);
        if let Err(e) = fs::write(&sql_out, &sql) {
            eprintln!("SQL 쓰기 실패: {e}");
            return 1;
        }
        println!("SQL 작성 완료: {sql_out} (files={}, articles={total_articles}, dups={total_dups})", records.len());
        return 0;
    }
    let pg = PgClient::new(&dsn, &psql_cmd);
    // 시작 행은 적재 본문과 다른 트랜잭션에 먼저 남긴다. 본문이 되돌아가도 이 줄은 남아,
    // 실패한 적재를 failed 로 닫을 수 있다 (#695).
    if let Err(e) = pg.execute_script(&build_load_stale_log_sql()) {
        eprintln!("적재 이력 정리 실패: {e}");
        return 1;
    }
    let log_id = match pg.execute_returning(&build_load_log_start_sql(fetched_on, &db_kinds, &note)) {
        Ok(s) => s.trim().parse::<i64>().ok(),
        Err(e) => { eprintln!("적재 이력 시작 행 기록 실패: {e}"); return 1; }
    };
    let Some(log_id) = log_id else {
        eprintln!("적재 이력 시작 행의 id 를 읽지 못했습니다");
        return 1;
    };
    let sql = build_load_sql(&records, fetched_on, &db_kinds, &note, Some(log_id));
    if let Err(e) = pg.execute_script(&sql) {
        let msg = format!("{e:#}");
        if let Err(mark) = pg.execute_script(&build_load_log_failed_sql(log_id, &msg)) {
            eprintln!("적재 실패 상태 기록 실패: {mark}");
        }
        eprintln!("적재 실패: {e}");
        return 1;
    }
    let laws: HashSet<&str> = records.iter().map(|r| r.law_id.as_str()).collect();
    println!("적재 완료: files={}, laws={}, articles={total_articles}, dups={total_dups}", records.len(), laws.len());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_level_and_daterange() {
        assert_eq!(normalize_level("law", "대통령령"), "대통령령");
        assert_eq!(normalize_level("ordin", "규칙"), "규칙");
        assert_eq!(normalize_level("admrul", "고시"), "행정규칙");
        let d1 = parse_date("20250101").unwrap();
        let d2 = parse_date("2026-01-01").unwrap();
        assert_eq!(format_daterange(d1, Some(d2)), "[2025-01-01,2026-01-01)");
        assert_eq!(format_daterange(d1, None), "[2025-01-01,)");
    }

    #[test]
    fn build_load_sql_updates_load_log_by_currval() {
        let sql = build_load_sql(
            &[],
            NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(),
            &["law".into()],
            "test",
            None,
        );
        assert!(sql.contains(
            "WHERE id = currval(pg_get_serial_sequence('public.load_log', 'id'));"
        ));
        assert!(!sql.contains("SELECT max(id) FROM public.load_log"));
    }

    #[test]
    fn load_log_start_and_failed_rows_are_written_outside_the_load_transaction() {
        // 시작 행은 본문 트랜잭션 앞에서 COMMIT 되고, 본문 실패는 별도 UPDATE 로 failed 가 된다 (#695).
        let sql = build_load_sql(
            &[],
            NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(),
            &["law".into()],
            "note",
            None,
        );
        let start = sql
            .find("INSERT INTO public.load_log (snap_date, kinds, status, note)")
            .expect("시작 행 INSERT 누락");
        let marker = sql
            .find("SELECT public.klaw_outbox_write_lock();")
            .expect("outbox 쓰기 잠금 누락");
        let commit = sql.find("COMMIT;").expect("COMMIT 누락");
        assert!(start < commit && commit < marker, "시작 행이 본문 트랜잭션과 분리되지 않음: {sql}");
        assert!(
            sql.starts_with("UPDATE public.load_log SET status = 'failed'"),
            "crash 로 남은 running 행을 정리하는 문장이 먼저 와야 함: {sql}"
        );

        let failed = build_load_log_failed_sql(7, "psql 실행 실패 (rc=Some(3)):\nERROR:  1\nERROR:  중복 키");
        assert!(failed.contains("status = 'failed'"));
        assert!(failed.contains("WHERE id = 7;"));
        assert!(!failed.contains('\n'), "실패 메시지 개행이 SQL 리터럴을 깨면 안 됨: {failed}");

        let with_id = build_load_sql(
            &[],
            NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(),
            &["law".into()],
            "note",
            Some(42),
        );
        assert!(with_id.contains("WHERE id = 42;"));
        assert!(!with_id.contains("currval("), "id 를 넘기면 currval 에 기대지 않아야 함: {with_id}");
        assert!(
            !with_id.contains("INSERT INTO public.load_log"),
            "id 를 넘기면 시작 행을 다시 넣으면 안 됨: {with_id}"
        );
    }

    #[test]
    fn build_load_sql_emits_outbox_for_superseded_versions_and_clamps_deferred_articles() {
        let eff = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let art_eff = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
        let rec = VersionRecord {
            mst: "law:200".into(),
            law_id: "law:001234".into(),
            kind: "law".into(),
            level: "법률".into(),
            name: "적재검증법".into(),
            promulgated: NaiveDate::from_ymd_opt(2026, 5, 1),
            promul_no: "20002".into(),
            effective: eff,
            valid: "[2026-06-01,)".into(),
            raw_hash: "deadbeef".into(),
            fetched_on: eff,
            raw_xml: b"<law/>".to_vec(),
            articles: vec![ArticleRow {
                mst: "law:200".into(),
                law_id: "law:001234".into(),
                part: "본칙".into(),
                jo: 1,
                jo_br: 0,
                ord: 0,
                effective: Some(art_eff),
                valid: "[2026-09-01,)".into(),
                title: "목적".into(),
                body: json!({"code": 1000}),
                text: "제1조(목적) 개정 조문이다.".into(),
            }],
            dup_articles: 0,
        };
        let sql = build_load_sql(&[rec], eff, &["law".into()], "unit-test", None);
        assert!(
            sql.contains("DELETE FROM public.law_version WHERE law_id = 'law:001234' AND mst <> 'law:200' AND effective = '2026-06-01'::date RETURNING mst) INSERT INTO public.es_outbox (mst, op) SELECT mst, 'delete' FROM _del_ver;"),
            "동일 시행일 구판 교체 및 delete outbox CTE 누락: {sql}"
        );
        assert!(
            sql.contains("RETURNING mst) INSERT INTO public.es_outbox (mst, op) SELECT DISTINCT mst, 'upsert' FROM (SELECT mst FROM _upd_art UNION SELECT mst FROM _upd_ver) _closed;"),
            "구판 valid 종료 시 구판 mst upsert outbox CTE 누락: {sql}"
        );
        assert!(
            sql.contains("INSERT INTO public.es_outbox (mst, op) VALUES ('law:200', 'upsert');"),
            "신판 mst upsert outbox 누락: {sql}"
        );
        assert!(
            sql.contains("CASE WHEN (SELECT effective FROM public.law_version WHERE law_id = 'law:001234' AND mst <> 'law:200' AND effective > '2026-06-01'::date ORDER BY effective ASC LIMIT 1) IS NOT NULL AND '2026-09-01'::date >="),
            "유예 조문 지연 적재 시 소속 판 시행일 기준 상한 조회 및 하한 클램핑 누락: {sql}"
        );
    }

    #[test]
    fn extract_addenda_articles_parses_buchi_sections() {
        let xml = r#"<법령>
          <부칙>
            <부칙단위>
              <부칙공포일자>20240101</부칙공포일자>
              <부칙공포번호>19999</부칙공포번호>
              <부칙내용>제1조(시행일) 이 법은 공포한 날부터 시행한다.
제2조(경과조치) 종전의 규정에 따른 처분은 이 법에 따른 것으로 본다.</부칙내용>
            </부칙단위>
          </부칙>
        </법령>"#;
        let eff = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let mut seen = HashMap::new();
        let mut dups = 0;
        let rows = extract_addenda_articles(xml, "law:1", "law:001", eff, &mut seen, &mut dups);
        assert_eq!(rows.len(), 2, "<부칙> 2개 조문이 모두 추출되어야 함 (#536)");
        assert_eq!(rows[0].part, "부칙:20240101/19999");
        assert_eq!(rows[0].jo, 1);
        assert_eq!(rows[0].title, "시행일");
        assert_eq!(rows[1].jo, 2);
        assert_eq!(rows[1].title, "경과조치");
    }

    #[test]
    fn constitutional_organ_rules_preserve_distinct_levels_and_history_editions_do_not_collide_mst() {
        for org in ["대법원규칙", "국회규칙", "헌법재판소규칙", "중앙선거관리위원회규칙", "감사원규칙"] {
            assert_eq!(normalize_level("law", org), org);
            assert_ne!(normalize_level("law", org), "총리령·부령");
            assert_ne!(normalize_level("law", org), "헌법");
        }
        assert_eq!(normalize_level("law", "헌법"), "헌법");
        assert_eq!(normalize_level("law", "총리령"), "총리령·부령");
        assert_eq!(normalize_level("law", "행정안전부령"), "총리령·부령");
        assert!(canonical_db_kind("prec").is_err());

        let tmp = std::env::temp_dir().join(format!("klaw_db_589_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let hist_dir = tmp.join("eflaw_history").join("body");
        fs::create_dir_all(&hist_dir).unwrap();
        fs::write(
            hist_dir.join("253527_20250101.xml"),
            r#"<법령><기본정보><법령일련번호>253527</법령일련번호><법령ID>001234</법령ID><법령명_한글>연혁시험법</법령명_한글><법종구분>대법원규칙</법종구분><시행일자>20250101</시행일자><공포일자>20241201</공포일자></기본정보><조문><조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 구판 본문이다.</조문내용></조문단위></조문></법령>"#,
        )
        .unwrap();
        fs::write(
            hist_dir.join("253527_20260101.xml"),
            r#"<법령><기본정보><법령일련번호>253527</법령일련번호><법령ID>001234</법령ID><법령명_한글>연혁시험법</법령명_한글><법종구분>대법원규칙</법종구분><시행일자>20260101</시행일자><공포일자>20251201</공포일자></기본정보><조문><조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 신판 본문이다.</조문내용></조문단위></조문></법령>"#,
        )
        .unwrap();
        let sql_out = tmp.join("out.sql");
        let rc = run(&[
            "--raw".into(),
            tmp.to_string_lossy().into_owned(),
            "--kinds".into(),
            "eflaw_history".into(),
            "--date".into(),
            "2026-12-17".into(),
            "--sql-out".into(),
            sql_out.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 0);
        let sql = fs::read_to_string(&sql_out).unwrap();
        assert!(sql.contains("'law', '대법원규칙'"), "헌법기관 규칙 level 유지 필요: {sql}");
        assert!(sql.contains("'law:253527_20250101'"), "2025 판본 고유 mst 보존 필요: {sql}");
        assert!(sql.contains("'law:253527_20260101'"), "2026 판본 고유 mst 보존 필요: {sql}");
        assert!(sql.contains("구판 본문이다."));
        assert!(sql.contains("신판 본문이다."));

        let bad_rc = run(&[
            "--raw".into(),
            tmp.to_string_lossy().into_owned(),
            "--kinds".into(),
            "prec".into(),
            "--sql-out".into(),
            sql_out.to_string_lossy().into_owned(),
        ]);
        assert_ne!(bad_rc, 0, "지원하지 않는 kind 는 nonzero 종료여야 함");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn extract_addenda_articles_keeps_wrapped_citations_and_amendment_directives_intact() {
        let xml = r#"<법령><부칙><부칙단위>
            <부칙공포일자>20251201</부칙공포일자><부칙공포번호>20500</부칙공포번호>
            <부칙내용><![CDATA[제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만,
제5조제2항의 개정규정은 2027년 1월 1일부터 시행한다.
제2조(다른 법률의 개정) 건축법 일부를 다음과 같이 개정한다.
제10조제1항 중 "시장"을 "특별시장"으로 한다.
제15조의2를 삭제한다.
제18조(보고)를 다음과 같이 신설한다.
제18조(보고) 시장은 매년 보고하여야 한다.
제3조(경과조치) 이 법 시행 당시 종전의 규정에 따른다.]]></부칙내용>
        </부칙단위>
        <부칙단위>
            <부칙공포일자>20200101</부칙공포일자><부칙공포번호>10000</부칙공포번호>
            <부칙내용><![CDATA[제1조 이 법은 공포한 날부터 시행한다.
제2조 이 법 시행 당시의 처분은 유효하다.]]></부칙내용>
        </부칙단위></부칙></법령>"#;
        let eff = NaiveDate::from_ymd_opt(2025, 12, 1).unwrap();
        let mut seen = HashMap::new();
        let mut dups = 0;
        let rows = extract_addenda_articles(xml, "law:1", "law:001", eff, &mut seen, &mut dups);
        assert_eq!(rows.len(), 5, "부칙단위 1의 3개 조문 + 무제목 부칙단위 2의 2개 조문만 생성되어야 함");
        assert_eq!(rows[0].jo, 1);
        assert!(rows[0].text.contains("제5조제2항의 개정규정은"));
        assert_eq!(rows[1].jo, 2);
        assert!(rows[1].text.contains("제10조제1항 중"));
        assert!(rows[1].text.contains("제15조의2를 삭제한다."));
        assert!(rows[1].text.contains("제18조(보고) 시장은 매년 보고하여야 한다."));
        assert_eq!(rows[2].jo, 3);
        assert_eq!(rows[2].title, "경과조치");
        assert_eq!(rows[3].jo, 1);
        assert_eq!(rows[3].title, "");
        assert_eq!(rows[4].jo, 2);
        assert_eq!(rows[4].title, "");

        // 제목 있는 제1조(시행일) 뒤에 제목 없는 제2조가 이어지는 혼합 부칙도 누락 없이 분리되어야 함 (#602)
        let mixed_xml = r#"<법령><부칙><부칙단위>
            <부칙공포일자>20260301</부칙공포일자><부칙공포번호>21000</부칙공포번호>
            <부칙내용><![CDATA[제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만,
제2조의 개정규정은 6개월이 경과한 날부터 시행한다.
제2조 이 법 시행 당시 종전의 규정에 따른 처분은 이 법에 따른 것으로 본다.]]></부칙내용>
        </부칙단위></부칙></법령>"#;
        let mut mixed_seen = HashMap::new();
        let mut mixed_dups = 0;
        let mixed_rows =
            extract_addenda_articles(mixed_xml, "law:2", "law:002", eff, &mut mixed_seen, &mut mixed_dups);
        assert_eq!(mixed_rows.len(), 2, "혼합 부칙의 제목 없는 제2조가 제1조에 흡수되면 안 됨");
        assert_eq!(mixed_rows[0].jo, 1);
        assert_eq!(mixed_rows[0].title, "시행일");
        assert!(mixed_rows[0].text.contains("제2조의 개정규정은"));
        assert_eq!(mixed_rows[1].jo, 2);
        assert_eq!(mixed_rows[1].title, "");
        assert!(mixed_rows[1].text.contains("종전의 규정에 따른 처분은"));
    }

    #[test]
    fn parse_date_preserves_pre_1900_effective_dates() {
        assert_eq!(parse_date("18990101"), NaiveDate::from_ymd_opt(1899, 1, 1));
        assert_eq!(parse_date("1899-01-01"), NaiveDate::from_ymd_opt(1899, 1, 1));
        assert_eq!(parse_date("18941201"), NaiveDate::from_ymd_opt(1894, 12, 1));
        assert_eq!(parse_date("00000101"), None);
    }

    #[test]
    fn extract_version_record_ignores_xml_comment_values_and_preserves_xml_dates() {
        let tmp = std::env::temp_dir().join(format!("klaw_db_637_comment_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let xml_path = tmp.join("sample.xml");
        // 주석 안에 가짜 일련번호·공포일·시행일·부칙을 실제 값보다 먼저 둔다.
        let xml = r#"<법령>
<!-- <법령일련번호>999999</법령일련번호><공포일자>20991231</공포일자><시행일자>20991231</시행일자>
<부칙><부칙단위><부칙공포일자>20991231</부칙공포일자><부칙공포번호>9</부칙공포번호><부칙내용><![CDATA[제1조(가짜) 주석 속 부칙이다.]]></부칙내용></부칙단위></부칙> -->
<기본정보><법령ID>001234</법령ID><법령일련번호>253527</법령일련번호><법령명_한글>주석시험법</법령명_한글><법종구분>법률</법종구분><시행일자>18990101</시행일자><공포일자>18981201</공포일자><공포번호>123</공포번호></기본정보>
<조문><조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문내용>제1조(목적) 본칙 조문이다.</조문내용></조문단위></조문>
</법령>"#;
        fs::write(&xml_path, xml).unwrap();

        let fetched_on = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let rec = extract_version_record(&xml_path, "law", fetched_on).unwrap();
        assert_eq!(rec.mst, "law:253527", "주석 속 가짜 일련번호가 실제 값을 덮으면 안 됨");
        assert_eq!(rec.law_id, "law:001234");
        assert_eq!(rec.promulgated, NaiveDate::from_ymd_opt(1898, 12, 1));
        assert_eq!(rec.promul_no, "123");
        assert_eq!(
            rec.effective,
            NaiveDate::from_ymd_opt(1899, 1, 1).unwrap(),
            "1899년 시행일이 수집일로 바뀌면 안 됨"
        );
        assert_eq!(rec.valid, "[1899-01-01,)");
        assert_eq!(rec.articles.len(), 1, "주석 속 부칙이 조문으로 채택되면 안 됨");
        assert!(rec.articles[0].text.contains("본칙 조문이다."));

        let out = tmp.join("out.sql");
        let rc = run(&[
            "--raw".into(), tmp.to_string_lossy().into_owned(),
            "--kinds".into(), "law".into(),
            "--date".into(), "2026-12-17".into(),
            "--sql-out".into(), out.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 0);
        let sql = fs::read_to_string(&out).unwrap();
        assert!(sql.contains("'law:253527'"), "SQL 에 실제 일련번호 판본이 들어가야 함: {sql}");
        assert!(!sql.contains("law:999999"), "주석 속 가짜 일련번호가 SQL 에 들어가면 안 됨");
        assert!(sql.contains("'1899-01-01'::date"), "1899년 시행일이 SQL 에 보존되어야 함: {sql}");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn run_rejects_missing_raw_path_empty_input_and_malformed_numeric_args() {
        let tmp = std::env::temp_dir().join(format!("klaw_db_637_missing_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let out = tmp.join("out.sql");
        let missing_raw = tmp.join("no_such_dir");

        let rc = run(&[
            "--raw".into(), missing_raw.to_string_lossy().into_owned(),
            "--kinds".into(), "law".into(),
            "--date".into(), "2026-12-17".into(),
            "--sql-out".into(), out.to_string_lossy().into_owned(),
        ]);
        assert_ne!(rc, 0, "없는 입력 경로는 오류로 보고해야 함");
        assert!(!out.exists(), "입력이 없으면 성공 SQL(load_log status='ok')을 쓰면 안 됨");

        let empty_raw = tmp.join("empty");
        fs::create_dir_all(empty_raw.join("law")).unwrap();
        let rc = run(&[
            "--raw".into(), empty_raw.to_string_lossy().into_owned(),
            "--kinds".into(), "law".into(),
            "--date".into(), "2026-12-17".into(),
            "--sql-out".into(), out.to_string_lossy().into_owned(),
        ]);
        assert_ne!(rc, 0, "XML이 하나도 없는 입력은 오류로 보고해야 함");
        assert!(!out.exists());

        let rc = run(&[
            "--raw".into(), empty_raw.to_string_lossy().into_owned(),
            "--kinds".into(), ",".into(),
            "--sql-out".into(), out.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 2, "빈 kind 목록은 사용 오류(2)여야 함");

        for bad in ["abc", "0", "-3", "1.5"] {
            let rc = run(&[
                "--raw".into(), empty_raw.to_string_lossy().into_owned(),
                "--kinds".into(), "law".into(),
                "--limit".into(), bad.into(),
                "--sql-out".into(), out.to_string_lossy().into_owned(),
            ]);
            assert_eq!(rc, 2, "--limit {bad} 손상값은 거부해야 함");
        }
        let rc = run(&[
            "--raw".into(), empty_raw.to_string_lossy().into_owned(),
            "--kinds".into(), "law".into(),
            "--date".into(), "not-a-date".into(),
            "--sql-out".into(), out.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 2, "손상된 --date 인자는 거부해야 함");
        let _ = fs::remove_dir_all(&tmp);
    }

    fn mk_version(mst: &str, effective: NaiveDate, promulgated: NaiveDate, promul_no: &str, level: &str, body: &str) -> VersionRecord {
        VersionRecord {
            mst: mst.into(),
            law_id: "law:001234".into(),
            kind: "law".into(),
            level: level.into(),
            name: "시험법".into(),
            promulgated: Some(promulgated),
            promul_no: promul_no.into(),
            effective,
            valid: format_daterange(effective, None),
            raw_hash: format!("hash-{mst}"),
            fetched_on: NaiveDate::from_ymd_opt(2026, 12, 17).unwrap(),
            raw_xml: b"<law/>".to_vec(),
            articles: vec![ArticleRow {
                mst: mst.into(),
                law_id: "law:001234".into(),
                part: "본칙".into(),
                jo: 1,
                jo_br: 0,
                ord: 0,
                effective: None,
                valid: format_daterange(effective, None),
                title: "목적".into(),
                body: json!({"code": 1000, "deleted": false, "paras": []}),
                text: body.into(),
            }],
            dup_articles: 0,
        }
    }

    #[test]
    fn build_load_sql_uses_newest_version_level_for_law_table() {
        let old = mk_version(
            "law:100",
            NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2023, 12, 1).unwrap(),
            "100",
            "총리령·부령",
            "구판 본문",
        );
        let new = mk_version(
            "law:200",
            NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2024, 12, 1).unwrap(),
            "200",
            "대통령령",
            "신판 본문",
        );
        let sql = build_load_sql(
            &[old, new],
            NaiveDate::from_ymd_opt(2026, 12, 17).unwrap(),
            &["law".into()],
            "test",
            None,
        );
        assert!(
            sql.contains("INSERT INTO public.law (law_id, kind, level) VALUES ('law:001234', 'law', '대통령령')"),
            "법령 위계는 오래된 판본이 아니라 최신 판본의 것을 써야 함: {sql}"
        );
        assert!(!sql.contains("'law', '총리령·부령'"));
    }

    #[test]
    fn assign_valid_ranges_rejects_unresolved_same_day_version_conflict() {
        let eff = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        let prom = NaiveDate::from_ymd_opt(2024, 12, 1).unwrap();
        let a = mk_version("law:100", eff, prom, "100", "법률", "갑 판본");
        let b = mk_version("law:200", eff, prom, "100", "법률", "을 판본");
        let err = match assign_valid_ranges(vec![a, b]) {
            Ok(_) => panic!("같은 시행일·공포 정보의 판본 충돌은 조용히 고르면 안 됨"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(msg.contains("law:100") && msg.contains("law:200"), "충돌한 mst를 보고해야 함: {msg}");
    }

    #[test]
    fn assign_valid_ranges_keeps_later_promulgation_for_same_effective_date() {
        let eff = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        let older_prom = mk_version("law:900", eff, NaiveDate::from_ymd_opt(2024, 11, 1).unwrap(), "90", "법률", "먼저 공포");
        let newer_prom = mk_version("law:100", eff, NaiveDate::from_ymd_opt(2024, 12, 1).unwrap(), "100", "법률", "나중 공포");
        let resolved = assign_valid_ranges(vec![older_prom, newer_prom]).unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].mst, "law:100", "같은 시행일이면 늦게 공포된 판본이 남아야 함");
    }

    #[test]
    fn run_reports_same_day_version_conflict_as_error() {
        let tmp = std::env::temp_dir().join(format!("klaw_db_637_conflict_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let body_dir = tmp.join("law").join("body");
        let xml = |serial: &str, body: &str| {
            format!(
                r#"<법령><기본정보><법령ID>001234</법령ID><법령일련번호>{serial}</법령일련번호><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><시행일자>20250101</시행일자><공포일자>20241201</공포일자><공포번호>100</공포번호></기본정보><조문><조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문내용>제1조(목적) {body}</조문내용></조문단위></조문></법령>"#
            )
        };
        fs::create_dir_all(&body_dir).unwrap();
        fs::write(body_dir.join("100.xml"), xml("100", "갑 판본")).unwrap();
        fs::write(body_dir.join("200.xml"), xml("200", "을 판본")).unwrap();
        let out = tmp.join("out.sql");
        let rc = run(&[
            "--raw".into(), tmp.to_string_lossy().into_owned(),
            "--kinds".into(), "law".into(),
            "--date".into(), "2026-12-17".into(),
            "--sql-out".into(), out.to_string_lossy().into_owned(),
        ]);
        assert_ne!(rc, 0, "같은 시행일 판본 충돌은 오류로 보고해야 함");
        assert!(!out.exists());
        let _ = fs::remove_dir_all(&tmp);
    }
}

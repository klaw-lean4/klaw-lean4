//! 국세법령정보시스템 판례 본문 수집기 + 일괄 수집기 (#349, #366).
//!
//! `scripts/fetch/nts_prec_scraper.py` 및 `scripts/fetch/nts_prec_batch.py`의 Rust 구현.
//!
//! 사용 예:
//!   klaw-fetch-nts batch --catalog snap/2026-12-09/prec/catalog.jsonl --staging snap/2026-12-09/prec/body
//!   klaw-fetch-nts scrape 613735

mod rate;

use anyhow::{Context, Result};
use chrono::Local;
use clap::{Parser, Subcommand};
use rate::RateLimiter;
use regex::Regex;
use reqwest::redirect::Policy;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";
const ACTION_URL: &str = "https://taxlaw.nts.go.kr/action.do";
const ACTION_ID: &str = "ASIQTB002PR01";
const SOURCE_NTS: &str = "국세법령정보시스템";
const RETRY_BACKOFF_SECS: [u64; 2] = [2, 5];

pub const STATUS_OK: &str = "OK";
pub const STATUS_EMPTY: &str = "EMPTY_CONTENT";
pub const STATUS_NO_DCM_ID: &str = "NO_DCM_ID";
pub const STATUS_API_FAIL: &str = "API_FAIL";

#[derive(Debug, Parser)]
#[command(name = "klaw-fetch-nts", about = "국세법령정보시스템 판례 본문 수집기 (Rust)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// prec/catalog.jsonl 에서 국세법령정보시스템 판례 본문을 일괄 수집
    Batch {
        #[arg(long)]
        catalog: PathBuf,
        #[arg(long)]
        staging: PathBuf,
        #[arg(long)]
        evt_map: Option<PathBuf>,
        #[arg(long, default_value_t = 3.0)]
        rps: f64,
        #[arg(long, default_value_t = 16)]
        workers: usize,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long, default_value_t = 30)]
        max_consecutive_fails: usize,
    },
    /// 단건 또는 지정 일련번호 시험 수집
    Scrape {
        serials: Vec<String>,
        #[arg(long, default_value_t = 1.0)]
        rps: f64,
    },
}

#[derive(Debug, Clone, Default)]
pub struct EvtInfo {
    pub kind_name: String,
    pub kind_code: String,
}

#[derive(Debug, Clone)]
pub struct PrecRecord {
    pub serial: String,
    pub status: String,
    pub msg: String,
    pub ntst_dcm_id: String,
    pub title: String,
    pub case_no: String,
    pub date: String,
    pub court: String,
    pub r#type: String,
    pub evt_kind: String,
    pub evt_kind_code: String,
    pub gist: String,
    pub refs: String,
    pub ref_precs: String,
    pub content: String,
    pub xml: String,
}

fn dcs_label(code: &str) -> &'static str {
    match code {
        "01" => "각하",
        "02" => "채택",
        "03" => "불채택",
        "04" => "일부채택",
        "05" => "기각",
        "06" => "경정",
        "07" => "인용",
        "08" => "일부인용",
        "09" => "재조사",
        "10" => "국승",
        "11" => "국패",
        "12" => "일부국패",
        "13" => "일부국승",
        "14" => "합헌",
        "15" => "위헌",
        "16" => "헌법불합치",
        "19" => "수범",
        "20" => "지적",
        "22" => "유죄",
        "23" => "일부유죄",
        "24" => "무죄",
        "99" => "기타",
        "ZZ" => "",
        _ => "판결",
    }
}

fn cl_cd_label(code: &str) -> Option<&'static str> {
    Some(match code {
        "01" => "사전답변",
        "02" => "질의회신",
        "03" => "과세기준자문",
        "04" => "고시서면질의",
        "05" => "과세적부",
        "06" => "이의신청",
        "07" => "심사청구",
        "08" => "심판청구",
        "09" => "판례",
        "10" => "헌재",
        "11" => "감사",
        "12" => "부실",
        "13" => "쟁점",
        "14" => "납세자보호위원회심의사례",
        "20" => "주요대법원판결",
        "21" => "주요세법해석사례",
        "31" => "해석정비",
        "32" => "해석유보",
        "41" => "법제처해석례",
        _ => return None,
    })
}

pub fn clean_xml_text(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            let n = c as u32;
            !(n <= 0x08 || n == 0x0b || n == 0x0c || (0x0e..=0x1f).contains(&n))
        })
        .collect()
}

pub fn cdata(s: &str) -> String {
    clean_xml_text(s).replace("]]>", "]]]]><![CDATA[>")
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in clean_xml_text(s).chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

fn unescape_html_entities(s: &str) -> String {
    static NUM_DEC: OnceLock<Regex> = OnceLock::new();
    static NUM_HEX: OnceLock<Regex> = OnceLock::new();
    let mut out = s
        .replace("&nbsp;", "\u{00a0}")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&middot;", "·");
    let dec = NUM_DEC.get_or_init(|| Regex::new(r"&#(\d+);").unwrap());
    out = dec
        .replace_all(&out, |caps: &regex::Captures| {
            caps[1]
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| caps[0].to_string())
        })
        .into_owned();
    let hex = NUM_HEX.get_or_init(|| Regex::new(r"(?i)&#x([0-9a-f]+);").unwrap());
    out = hex
        .replace_all(&out, |caps: &regex::Captures| {
            u32::from_str_radix(&caps[1], 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| caps[0].to_string())
        })
        .into_owned();
    out.replace("&amp;", "&")
}

pub fn html_to_text(html: &str) -> String {
    static RX_SCRIPT: OnceLock<Regex> = OnceLock::new();
    static RX_BR: OnceLock<Regex> = OnceLock::new();
    static RX_BLOCK: OnceLock<Regex> = OnceLock::new();
    static RX_TAG: OnceLock<Regex> = OnceLock::new();
    static RX_WS: OnceLock<Regex> = OnceLock::new();

    let rx_script =
        RX_SCRIPT.get_or_init(|| Regex::new(r"(?is)<(script|style)[^>]*>.*?</(script|style)>").unwrap());
    let rx_br = RX_BR.get_or_init(|| Regex::new(r"(?i)<br\s*/?>").unwrap());
    let rx_block = RX_BLOCK.get_or_init(|| Regex::new(r"(?i)</(p|div|tr|li|h\d)>").unwrap());
    let rx_tag = RX_TAG.get_or_init(|| Regex::new(r"<[^>]+>").unwrap());
    let rx_ws = RX_WS.get_or_init(|| Regex::new(r"[ \t\u{00a0}]+").unwrap());

    let s = rx_script.replace_all(html, " ");
    let s = rx_br.replace_all(&s, "\n");
    let s = rx_block.replace_all(&s, "\n");
    let s = rx_tag.replace_all(&s, " ");
    let s = unescape_html_entities(&s);
    s.split('\n')
        .map(|ln| rx_ws.replace_all(ln, " ").trim().to_string())
        .filter(|ln| !ln.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn build_xml(rec: &PrecRecord) -> String {
    let mut parts = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><PrecService>"#);
    let push_tag = |out: &mut String, name: &str, val: &str, is_cdata: bool| {
        if is_cdata {
            out.push_str(&format!("<{name}><![CDATA[{}]]></{name}>", cdata(val)));
        } else {
            out.push_str(&format!("<{name}>{}</{name}>", xml_escape(val)));
        }
    };
    push_tag(&mut parts, "판례정보일련번호", &rec.serial, false);
    push_tag(&mut parts, "사건명", &rec.title, true);
    push_tag(&mut parts, "사건번호", &rec.case_no, false);
    push_tag(&mut parts, "선고일자", &rec.date, false);
    push_tag(&mut parts, "선고", "선고", false);
    push_tag(&mut parts, "법원명", &rec.court, false);
    let court_code = if rec.court == "대법원" { "400201" } else { "400202" };
    push_tag(&mut parts, "법원종류코드", court_code, false);
    push_tag(&mut parts, "사건종류명", &rec.evt_kind, true);
    push_tag(&mut parts, "사건종류코드", &rec.evt_kind_code, false);
    push_tag(&mut parts, "판결유형", &rec.r#type, false);
    push_tag(&mut parts, "판시사항", &rec.gist, true);
    push_tag(&mut parts, "판결요지", &rec.gist, true);
    push_tag(&mut parts, "참조조문", &rec.refs, true);
    push_tag(&mut parts, "참조판례", &rec.ref_precs, true);
    push_tag(&mut parts, "판례내용", &rec.content, true);
    parts.push_str("</PrecService>");
    parts
}

pub fn write_xml_atomic(out_path: &Path, xml_text: &str) -> Result<()> {
    let mut part = out_path.as_os_str().to_os_string();
    part.push(".part");
    let tmp = PathBuf::from(part);
    fs::write(&tmp, xml_text.as_bytes())
        .with_context(|| format!("failed to write {}", tmp.display()))?;
    fs::rename(&tmp, out_path)
        .with_context(|| format!("failed to rename {} -> {}", tmp.display(), out_path.display()))?;
    Ok(())
}

pub fn extract_dcm_id(text: &str) -> Option<String> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"ntstDcmId=(\d+)").unwrap());
    rx.captures(text).map(|c| c[1].to_string())
}

async fn resolve_dcm_id(client: &Client, serial: &str, limiter: &RateLimiter) -> Result<Option<String>> {
    limiter.acquire().await;
    let url = format!("https://www.law.go.kr/LSW/precInfoP.do?precSeq={serial}&mode=0");
    let resp = client.get(&url).header("User-Agent", UA).send().await?;
    if resp.status().is_redirection() {
        if let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) {
            return Ok(extract_dcm_id(loc));
        }
        return Ok(None);
    }
    let final_url = resp.url().to_string();
    if let Some(id) = extract_dcm_id(&final_url) {
        return Ok(Some(id));
    }
    let body = resp.text().await?;
    Ok(extract_dcm_id(&body))
}

async fn fetch_detail(client: &Client, dcm_id: &str, limiter: &RateLimiter) -> Result<Value> {
    limiter.acquire().await;
    let param = json!({"dcmDVO": {"ntstDcmId": dcm_id, "mode": "0"}}).to_string();
    let form = [("actionId", ACTION_ID), ("paramData", param.as_str())];
    let resp = client
        .post(ACTION_URL)
        .header("User-Agent", UA)
        .form(&form)
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("HTTP {status}");
    }
    let text = resp.text().await?;
    let v: Value = serde_json::from_str(&text)?;
    Ok(v)
}

async fn scrape_one(
    client: &Client,
    serial: &str,
    evt: Option<&EvtInfo>,
    limiter: &RateLimiter,
) -> Result<PrecRecord> {
    let Some(dcm_id) = resolve_dcm_id(client, serial, limiter).await? else {
        return Ok(PrecRecord {
            serial: serial.to_string(),
            status: STATUS_NO_DCM_ID.to_string(),
            msg: String::new(),
            ntst_dcm_id: String::new(),
            title: String::new(),
            case_no: String::new(),
            date: String::new(),
            court: String::new(),
            r#type: String::new(),
            evt_kind: String::new(),
            evt_kind_code: String::new(),
            gist: String::new(),
            refs: String::new(),
            ref_precs: String::new(),
            content: String::new(),
            xml: String::new(),
        });
    };
    let data = fetch_detail(client, &dcm_id, limiter).await?;
    if data.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        let msg = data
            .get("message")
            .map(|v| v.to_string())
            .unwrap_or_default();
        return Ok(PrecRecord {
            serial: serial.to_string(),
            status: STATUS_API_FAIL.to_string(),
            msg: msg.chars().take(80).collect(),
            ntst_dcm_id: dcm_id,
            title: String::new(),
            case_no: String::new(),
            date: String::new(),
            court: String::new(),
            r#type: String::new(),
            evt_kind: String::new(),
            evt_kind_code: String::new(),
            gist: String::new(),
            refs: String::new(),
            ref_precs: String::new(),
            content: String::new(),
            xml: String::new(),
        });
    }
    let a = data
        .get("data")
        .and_then(|d| d.get(ACTION_ID))
        .unwrap_or(&Value::Null);
    let dvo = a.get("dcmDVO").unwrap_or(&Value::Null);
    let mut body_html = String::new();
    if let Some(arr) = a.get("dcmHwpEditorDVOList").and_then(Value::as_array) {
        for it in arr {
            if it.get("dcmFleTy").and_then(Value::as_str) == Some("html") {
                if let Some(b) = it.get("dcmFleByte").and_then(Value::as_str) {
                    if !b.is_empty() {
                        body_html = b.to_string();
                        break;
                    }
                }
            }
        }
    }
    let content = html_to_text(&body_html);
    let case_no = dvo
        .get("ntstDcmDscmCntn")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let court = case_no
        .split('-')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let cl_cd = dvo
        .get("ntstDcmClCd")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let dcs_cd = dvo
        .get("ntstDcmDcsClCd")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let doc_type = if cl_cd == "09" {
        dcs_label(dcs_cd).to_string()
    } else {
        cl_cd_label(cl_cd).unwrap_or(cl_cd).to_string()
    };
    let refs = a
        .get("dcmRltnStttList")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|it| it.get("ntstTextNm").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("<br/>")
        })
        .unwrap_or_default();
    let ref_precs = a
        .get("trilPsagList")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|it| it.get("ntstDcmDscmCntn").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != case_no)
                .collect::<Vec<_>>()
                .join("<br/>")
        })
        .unwrap_or_default();

    let mut rec = PrecRecord {
        serial: serial.to_string(),
        status: if content.is_empty() {
            STATUS_EMPTY.to_string()
        } else {
            STATUS_OK.to_string()
        },
        msg: String::new(),
        ntst_dcm_id: dcm_id,
        title: dvo
            .get("ntstDcmTtl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        case_no,
        date: dvo
            .get("ntstDcmRgtDt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        court,
        r#type: doc_type,
        evt_kind: evt.map(|e| e.kind_name.clone()).unwrap_or_default(),
        evt_kind_code: evt.map(|e| e.kind_code.clone()).unwrap_or_default(),
        gist: dvo
            .get("ntstDcmGistCntn")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        refs,
        ref_precs,
        content,
        xml: String::new(),
    };
    rec.xml = build_xml(&rec);
    Ok(rec)
}

fn log_line(msg: &str) {
    println!("{} {msg}", Local::now().format("%H:%M:%S"));
}

fn make_client() -> Result<Client> {
    let policy = Policy::custom(|attempt| {
        let url = attempt.url().as_str();
        if url.contains("ntstDcmId=") || url.contains("taxlaw.nts.go.kr") {
            attempt.stop()
        } else if attempt.previous().len() >= 5 {
            attempt.stop()
        } else {
            attempt.follow()
        }
    });
    Ok(Client::builder()
        .redirect(policy)
        .timeout(Duration::from_secs(30))
        .build()?)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let client = Arc::new(make_client()?);
    match cli.cmd {
        Cmd::Scrape { serials, rps } => {
            let list = if serials.is_empty() {
                vec!["613735".to_string()]
            } else {
                serials
            };
            let limiter = RateLimiter::new(rps);
            for s in list {
                match scrape_one(&client, &s, None, &limiter).await {
                    Ok(rec) => {
                        println!(
                            "== serial {} {} | content {} | gist {} | refs {}",
                            s,
                            rec.status,
                            rec.content.len(),
                            rec.gist.len(),
                            rec.refs.len()
                        );
                        let t: String = rec.title.chars().take(80).collect();
                        println!("   title: {t}");
                    }
                    Err(e) => println!("== serial {s} ERROR {e}"),
                }
            }
            Ok(())
        }
        Cmd::Batch {
            catalog,
            staging,
            evt_map,
            rps,
            workers,
            limit,
            max_consecutive_fails,
        } => {
            fs::create_dir_all(&staging)?;
            let done_path = staging.join("nts_batch.DONE");
            let _ = fs::remove_file(&done_path);

            let mut evt: HashMap<String, EvtInfo> = HashMap::new();
            if let Some(p) = evt_map {
                let f = fs::File::open(&p)?;
                for line in BufReader::new(f).lines() {
                    let ln = line?;
                    if ln.trim().is_empty() {
                        continue;
                    }
                    let d: Value = serde_json::from_str(&ln)?;
                    if let Some(s) = d.get("serial").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string()))) {
                        evt.insert(
                            s,
                            EvtInfo {
                                kind_name: d.get("kind_name").and_then(Value::as_str).unwrap_or("").to_string(),
                                kind_code: d.get("kind_code").and_then(Value::as_str).unwrap_or("").to_string(),
                            },
                        );
                    }
                }
            }

            let mut serials = Vec::new();
            {
                let f = fs::File::open(&catalog)?;
                for line in BufReader::new(f).lines() {
                    let ln = line?;
                    if ln.trim().is_empty() {
                        continue;
                    }
                    let d: Value = serde_json::from_str(&ln)?;
                    if d.get("source").and_then(Value::as_str) != Some(SOURCE_NTS) {
                        continue;
                    }
                    let Some(s) = d.get("serial").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string()))) else {
                        continue;
                    };
                    let out = staging.join(format!("{s}.xml"));
                    if let Ok(meta) = fs::metadata(&out) {
                        if meta.len() > 200 {
                            continue;
                        }
                    }
                    serials.push(s);
                }
            }
            if let Some(lim) = limit {
                serials.truncate(lim);
            }
            log_line(&format!("todo={} workers={} rps={}", serials.len(), workers, rps));
            if serials.is_empty() {
                fs::write(&done_path, b"")?;
                return Ok(());
            }

            let limiter = Arc::new(RateLimiter::new(rps));
            let evt = Arc::new(evt);
            let sem = Arc::new(Semaphore::new(workers.max(1)));
            let stop = Arc::new(AtomicBool::new(false));
            let ok_cnt = Arc::new(AtomicUsize::new(0));
            let fail_cnt = Arc::new(AtomicUsize::new(0));
            let empty_cnt = Arc::new(AtomicUsize::new(0));
            let done_cnt = Arc::new(AtomicUsize::new(0));
            let consec_fails = Arc::new(AtomicUsize::new(0));
            let prog_file = Arc::new(Mutex::new(
                OpenOptions::new().create(true).append(true).open(staging.join("nts_progress.jsonl"))?,
            ));
            let fail_file = Arc::new(Mutex::new(
                OpenOptions::new().create(true).append(true).open(staging.join("nts_failed.jsonl"))?,
            ));
            let total = serials.len();
            let t0 = Instant::now();

            let mut handles = Vec::with_capacity(total);
            for s in serials {
                let permit = sem.clone().acquire_owned().await?;
                if stop.load(Ordering::Relaxed) {
                    drop(permit);
                    break;
                }
                let client = client.clone();
                let limiter = limiter.clone();
                let evt = evt.clone();
                let staging = staging.clone();
                let stop = stop.clone();
                let ok_cnt = ok_cnt.clone();
                let fail_cnt = fail_cnt.clone();
                let empty_cnt = empty_cnt.clone();
                let done_cnt = done_cnt.clone();
                let consec_fails = consec_fails.clone();
                let prog_file = prog_file.clone();
                let fail_file = fail_file.clone();

                handles.push(tokio::spawn(async move {
                    let _permit = permit;
                    let (kind, detail) = run_one_with_retry(&client, &s, evt.get(&s), &limiter, &staging, &stop).await;
                    if kind == "SKIPPED" {
                        return;
                    }
                    let d = done_cnt.fetch_add(1, Ordering::Relaxed) + 1;
                    match kind.as_str() {
                        "OK" => {
                            ok_cnt.fetch_add(1, Ordering::Relaxed);
                            consec_fails.store(0, Ordering::Relaxed);
                        }
                        "EMPTY" => {
                            fail_cnt.fetch_add(1, Ordering::Relaxed);
                            empty_cnt.fetch_add(1, Ordering::Relaxed);
                            consec_fails.store(0, Ordering::Relaxed);
                            if let Ok(mut f) = fail_file.lock() {
                                let _ = writeln!(f, "{}", json!({"serial": s, "kind": kind, "detail": detail}));
                                let _ = f.flush();
                            }
                        }
                        "NO_DCM_ID" => {
                            fail_cnt.fetch_add(1, Ordering::Relaxed);
                            if let Ok(mut f) = fail_file.lock() {
                                let _ = writeln!(f, "{}", json!({"serial": s, "kind": kind, "detail": detail}));
                                let _ = f.flush();
                            }
                        }
                        _ => {
                            fail_cnt.fetch_add(1, Ordering::Relaxed);
                            let cf = consec_fails.fetch_add(1, Ordering::Relaxed) + 1;
                            if let Ok(mut f) = fail_file.lock() {
                                let _ = writeln!(f, "{}", json!({"serial": s, "kind": kind, "detail": detail}));
                                let _ = f.flush();
                            }
                            if max_consecutive_fails > 0 && cf >= max_consecutive_fails && !stop.swap(true, Ordering::Relaxed) {
                                log_line(&format!("CIRCUIT BREAKER: consecutive_fails={cf}; stopping early"));
                            }
                        }
                    }
                    if let Ok(mut p) = prog_file.lock() {
                        let _ = writeln!(p, "{}", json!({"serial": s, "kind": kind}));
                        if d % 100 == 0 {
                            let _ = p.flush();
                            let rate = d as f64 / t0.elapsed().as_secs_f64().max(1.0);
                            log_line(&format!(
                                "{d}/{total} ok={} fail={} ({rate:.2}/s)",
                                ok_cnt.load(Ordering::Relaxed),
                                fail_cnt.load(Ordering::Relaxed)
                            ));
                        }
                    }
                }));
            }
            for h in handles {
                let _ = h.await;
            }
            let stopped = stop.load(Ordering::Relaxed);
            log_line(&format!(
                "DONE ok={} fail={} empty={} elapsed={:.0}s stopped={stopped}",
                ok_cnt.load(Ordering::Relaxed),
                fail_cnt.load(Ordering::Relaxed),
                empty_cnt.load(Ordering::Relaxed),
                t0.elapsed().as_secs_f64()
            ));
            if stopped {
                std::process::exit(2);
            }
            fs::write(&done_path, b"")?;
            Ok(())
        }
    }
}

async fn run_one_with_retry(
    client: &Client,
    serial: &str,
    evt: Option<&EvtInfo>,
    limiter: &RateLimiter,
    staging: &Path,
    stop: &AtomicBool,
) -> (String, String) {
    let mut last_kind = "EXC".to_string();
    let mut last_detail = String::new();
    let backoffs = [0u64, RETRY_BACKOFF_SECS[0], RETRY_BACKOFF_SECS[1]];
    for (attempt, &secs) in backoffs.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return ("SKIPPED".into(), "circuit_breaker".into());
        }
        if secs > 0 {
            tokio::time::sleep(Duration::from_secs(secs)).await;
        }
        if stop.load(Ordering::Relaxed) {
            return ("SKIPPED".into(), "circuit_breaker".into());
        }
        match scrape_one(client, serial, evt, limiter).await {
            Err(e) => {
                last_kind = "EXC".into();
                last_detail = e.to_string().chars().take(200).collect();
                if attempt + 1 < backoffs.len() {
                    continue;
                }
                return (last_kind, last_detail);
            }
            Ok(rec) => match rec.status.as_str() {
                STATUS_OK => {
                    if rec.xml.is_empty() {
                        return ("EMPTY".into(), "missing xml".into());
                    }
                    let out_path = staging.join(format!("{serial}.xml"));
                    if let Err(e) = write_xml_atomic(&out_path, &rec.xml) {
                        return ("WRITE_ERR".into(), e.to_string().chars().take(200).collect());
                    }
                    return ("OK".into(), String::new());
                }
                STATUS_EMPTY => return ("EMPTY".into(), String::new()),
                STATUS_NO_DCM_ID => return ("NO_DCM_ID".into(), String::new()),
                other => {
                    last_kind = other.to_string();
                    last_detail = rec.msg.chars().take(200).collect();
                    if attempt + 1 < backoffs.len() {
                        continue;
                    }
                }
            },
        }
    }
    (last_kind, last_detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_text_strips_tags_and_entities() {
        let html = "<style>.a{color:red}</style><p>제1조 &amp; 제2조<br/>판결&nbsp;요지</p><div>&#65;&#x42;</div>";
        assert_eq!(html_to_text(html), "제1조 & 제2조\n판결 요지\nAB");
    }

    #[test]
    fn build_xml_escapes_cdata_and_ctrl_chars() {
        let rec = PrecRecord {
            serial: "613735".into(),
            status: STATUS_OK.into(),
            msg: String::new(),
            ntst_dcm_id: "12345".into(),
            title: "법인세 부과처분 취소 ]]> 테스트".into(),
            case_no: "대법원-2023-두-1234".into(),
            date: "20240101".into(),
            court: "대법원".into(),
            r#type: "기각".into(),
            evt_kind: "세무".into(),
            evt_kind_code: "01".into(),
            gist: "요지\x07내용".into(),
            refs: "법인세법 제1조".into(),
            ref_precs: String::new(),
            content: "본문".into(),
            xml: String::new(),
        };
        let xml = build_xml(&rec);
        assert!(xml.contains("<법원종류코드>400201</법원종류코드>"));
        assert!(xml.contains("]]]]><![CDATA[>"));
        assert!(!xml.contains('\x07'));
        assert!(xml.ends_with("</PrecService>"));
    }

    #[test]
    fn extract_dcm_id_parses_location() {
        assert_eq!(
            extract_dcm_id("https://taxlaw.nts.go.kr/pd/USEPDA002P.do?ntstDcmId=2000000000012345&mode=0"),
            Some("2000000000012345".into())
        );
        assert_eq!(extract_dcm_id("https://www.law.go.kr/"), None);
    }

    #[test]
    fn write_xml_atomic_replaces_file() {
        let dir = std::env::temp_dir().join(format!("klaw_nts_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("123.xml");
        write_xml_atomic(&p, "<PrecService/>").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "<PrecService/>");
        assert!(!dir.join("123.xml.part").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}

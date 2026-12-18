//! 국가법령정보센터(open.law.go.kr) 법령정보 지식베이스 Open API 클라이언트 (#368).
//!
//! - 인증키(`OC`)는 환경변수 또는 CLI 인자로만 받으며 모든 오류/로그 문자열에서 `<REDACTED>`로 마스킹한다.
//! - 기본 속도 제한(`rps`)과 429/5xx 지수 백오프 재시도를 지원한다.
//! - JSON 응답의 단일 객체/배열 혼재 특성 및 XML 응답 폴백을 모두 처리한다.
//! - 페이지 응답은 항목 목록과 함께 **원본 행 수**·**제외 사유별 건수**·**총건수**를 돌려준다.
//!   페이지 종료 판정은 파싱된 항목 수가 아니라 원본 행 수로 하므로, 이름이 빈 행 등으로
//!   항목이 줄어도 마지막 페이지를 조기 종료하지 않는다 (#756).
use crate::model::{ArticleRelation, DailyTerm, LegalTerm, TermRelation};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const DEFAULT_BASE_URL: &str = "https://www.law.go.kr/DRF";
/// 기본 초당 요청 수.
pub const DEFAULT_RPS: f64 = 4.0;
/// 허용하는 초당 요청 수 하한(구간 100초).
pub const MIN_RPS: f64 = 0.01;
/// 허용하는 초당 요청 수 상한(구간 1ms).
pub const MAX_RPS: f64 = 1000.0;
/// 수집 페이지 크기(`display`).
pub const PAGE_DISPLAY: u32 = 50;
/// 한 질의에서 받을 수 있는 최대 페이지 수(총건수가 없거나 0인 응답의 무한 루프 방지).
pub const MAX_PAGES: u32 = 10_000;

/// 한 페이지 응답의 파싱 결과.
#[derive(Debug, Clone, PartialEq)]
pub struct PageOutcome<T> {
    /// 파싱된 항목.
    pub items: Vec<T>,
    /// 응답이 보고한 총건수(없으면 0).
    pub total: u64,
    /// 항목 태그(또는 배열 원소)로 본 원본 행 수. 파싱·검증에서 빠진 행도 센다.
    pub raw_rows: u64,
    /// 행을 버린 사유별 건수.
    pub skipped: BTreeMap<String, u64>,
}

impl<T> Default for PageOutcome<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            total: 0,
            raw_rows: 0,
            skipped: BTreeMap::new(),
        }
    }
}

impl<T> PageOutcome<T> {
    /// 버린 행을 사유별로 센다.
    pub fn skip(&mut self, why: &str) {
        *self.skipped.entry(why.to_string()).or_insert(0) += 1;
    }
}

/// RFC 3986 percent-encoding (UTF-8 한글 질의어 안전 인코딩).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

/// `application/x-www-form-urlencoded` 방식(공백은 `+`) 인코딩.
fn url_encode_form(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

/// `--rps` 값을 검증한다. 유한하지 않거나 허용 구간을 벗어나면 오류다.
pub fn validate_rps(rps: f64) -> Result<f64, String> {
    if !rps.is_finite() {
        return Err(format!("--rps 는 유한한 수여야 합니다: {rps:e}"));
    }
    if !(MIN_RPS..=MAX_RPS).contains(&rps) {
        return Err(format!(
            "--rps 는 {MIN_RPS} 이상 {MAX_RPS} 이하여야 합니다: {rps:e}"
        ));
    }
    Ok(rps)
}

/// `--base-url` 값을 검증한다. 평문 HTTP 는 로컬 목 서버(루프백)에만 허용한다.
pub fn validate_base_url(url: &str) -> Result<(), String> {
    let t = url.trim();
    if t.is_empty() {
        return Err("--base-url 이 비어 있습니다".to_string());
    }
    if t.contains('?') || t.contains('#') {
        return Err(format!(
            "--base-url 에 질의 문자열이나 프래그먼트가 들어 있습니다: {t}"
        ));
    }
    let Some((scheme, rest)) = t.split_once("://") else {
        return Err(format!(
            "--base-url 은 http:// 또는 https:// 로 시작해야 합니다: {t}"
        ));
    };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!(
            "--base-url 은 http:// 또는 https:// 로 시작해야 합니다: {t}"
        ));
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err(format!("--base-url 에 호스트가 없습니다: {t}"));
    }
    if scheme == "http" {
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        let host = if let Some(v6) = host_port.strip_prefix('[') {
            v6.split(']').next().unwrap_or(v6)
        } else {
            host_port.split(':').next().unwrap_or(host_port)
        };
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if !loopback {
            return Err(format!(
                "--base-url 의 http:// 는 인증키가 평문으로 나가지 않도록 루프백 호스트에만 허용합니다: {t}"
            ));
        }
    }
    Ok(())
}

/// 법령정보 지식베이스 동기 HTTP 클라이언트.
pub struct KbClient {
    base_url: String,
    oc: String,
    min_interval: Duration,
    last_req: Option<Instant>,
    max_retries: u32,
    agent: ureq::Agent,
}

impl KbClient {
    /// 클라이언트를 만든다. `rps`·`base_url` 이 허용 범위를 벗어나면 조용히 기본값으로
    /// 대체하지 않고 오류를 돌려준다 (#756).
    pub fn new(base_url: &str, oc: String, rps: f64, timeout_sec: u64) -> Result<Self, String> {
        validate_base_url(base_url)?;
        let rps = validate_rps(rps)?;
        let min_interval = Duration::try_from_secs_f64(1.0 / rps)
            .map_err(|_| format!("--rps 로 요청 구간을 계산할 수 없습니다: {rps}"))?;
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(timeout_sec.max(5)))
            .user_agent("klaw-kb/0.1 (+https://github.com/klaw-lean4/klaw-lean4)")
            .build();
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            oc,
            min_interval,
            last_req: None,
            max_retries: 3,
            agent,
        })
    }

    /// 오류/로그 문자열에서 인증키(`OC`)를 `<REDACTED>`로 가린다.
    ///
    /// 원문뿐 아니라 대문자·소문자 percent-encoding 과 `+` 인코딩으로 되돌아온 값도 가린다 (#756).
    pub fn redact(&self, s: &str) -> String {
        if self.oc.is_empty() {
            return s.to_string();
        }
        let encoded = url_encode(&self.oc);
        let mut variants = vec![
            self.oc.clone(),
            encoded.clone(),
            encoded.to_ascii_lowercase(),
            url_encode_form(&self.oc),
            url_encode_form(&self.oc).to_ascii_lowercase(),
        ];
        variants.retain(|v| !v.is_empty());
        variants.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        variants.dedup();
        let mut out = s.to_string();
        for v in variants {
            if out.contains(&v) {
                out = out.replace(&v, "<REDACTED>");
            }
        }
        out
    }

    fn wait_rate_limit(&mut self) {
        if let Some(last) = self.last_req {
            let elapsed = last.elapsed();
            if elapsed < self.min_interval {
                std::thread::sleep(self.min_interval - elapsed);
            }
        }
        self.last_req = Some(Instant::now());
    }

    fn get_text(&mut self, url: &str) -> Result<String, String> {
        let mut last_err = String::new();
        for attempt in 0..=self.max_retries {
            self.wait_rate_limit();
            match self.agent.get(url).call() {
                Ok(resp) => {
                    return resp
                        .into_string()
                        .map_err(|e| self.redact(&format!("응답 본문 읽기 실패: {e}")));
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let body = resp.into_string().unwrap_or_default();
                    let snippet: String = body.chars().take(160).collect();
                    last_err = self.redact(&format!("HTTP {code}: {snippet}"));
                    if (code == 429 || (500..=599).contains(&code)) && attempt < self.max_retries {
                        let backoff_ms = 300u64 * (1u64 << attempt);
                        std::thread::sleep(Duration::from_millis(backoff_ms));
                        continue;
                    }
                    return Err(last_err);
                }
                Err(ureq::Error::Transport(t)) => {
                    last_err = self.redact(&format!("네트워크 오류: {t}"));
                    if attempt < self.max_retries {
                        let backoff_ms = 300u64 * (1u64 << attempt);
                        std::thread::sleep(Duration::from_millis(backoff_ms));
                        continue;
                    }
                    return Err(last_err);
                }
            }
        }
        Err(last_err)
    }

    fn build_url(&self, endpoint: &str, params: &[(&str, &str)]) -> String {
        let mut q = format!("OC={}", url_encode(&self.oc));
        for (k, v) in params {
            q.push('&');
            q.push_str(k);
            q.push('=');
            q.push_str(&url_encode(v));
        }
        format!("{}/{endpoint}?{q}", self.base_url)
    }

    /// `target=lstrmAI` (법령용어 조회) 호출.
    pub fn fetch_lstrm_ai(
        &mut self,
        query: &str,
        page: u32,
        display: u32,
    ) -> Result<PageOutcome<LegalTerm>, String> {
        let p = page.to_string();
        let d = display.to_string();
        let url = self.build_url(
            "lawSearch.do",
            &[
                ("target", "lstrmAI"),
                ("type", "JSON"),
                ("query", query),
                ("page", &p),
                ("display", &d),
            ],
        );
        let body = self.get_text(&url)?;
        parse_lstrm_ai(&body).map_err(|e| self.redact(&e))
    }

    /// `target=dlytrm` (일상용어 조회) 호출.
    pub fn fetch_dlytrm(
        &mut self,
        query: &str,
        page: u32,
        display: u32,
    ) -> Result<PageOutcome<DailyTerm>, String> {
        let p = page.to_string();
        let d = display.to_string();
        let url = self.build_url(
            "lawSearch.do",
            &[
                ("target", "dlytrm"),
                ("type", "JSON"),
                ("query", query),
                ("page", &p),
                ("display", &d),
            ],
        );
        let body = self.get_text(&url)?;
        parse_dlytrm(&body).map_err(|e| self.redact(&e))
    }

    /// `target=dlytrmRlt` (일상용어→법령용어 연계 조회) 호출.
    pub fn fetch_dlytrm_rlt(&mut self, query: &str) -> Result<PageOutcome<TermRelation>, String> {
        let url = self.build_url(
            "lawService.do",
            &[("target", "dlytrmRlt"), ("type", "JSON"), ("query", query)],
        );
        let body = self.get_text(&url)?;
        parse_term_relations(&body, "dlytrmRlt", query).map_err(|e| self.redact(&e))
    }

    /// `target=lstrmRlt` (법령용어→일상용어 연계 조회) 호출.
    pub fn fetch_lstrm_rlt(&mut self, query: &str) -> Result<PageOutcome<TermRelation>, String> {
        let url = self.build_url(
            "lawService.do",
            &[("target", "lstrmRlt"), ("type", "JSON"), ("query", query)],
        );
        let body = self.get_text(&url)?;
        parse_term_relations(&body, "lstrmRlt", query).map_err(|e| self.redact(&e))
    }

    /// `target=lstrmRltJo` (법령용어→조문 연계 조회) 호출.
    pub fn fetch_lstrm_rlt_jo(
        &mut self,
        query: &str,
    ) -> Result<PageOutcome<ArticleRelation>, String> {
        let url = self.build_url(
            "lawService.do",
            &[("target", "lstrmRltJo"), ("type", "JSON"), ("query", query)],
        );
        let body = self.get_text(&url)?;
        parse_article_relations(&body, "lstrmRltJo", query).map_err(|e| self.redact(&e))
    }

    /// `target=joRltLstrm` (조문→법령용어 연계 조회) 호출.
    pub fn fetch_jo_rlt_lstrm(
        &mut self,
        query: &str,
    ) -> Result<PageOutcome<ArticleRelation>, String> {
        let url = self.build_url(
            "lawService.do",
            &[("target", "joRltLstrm"), ("type", "JSON"), ("query", query)],
        );
        let body = self.get_text(&url)?;
        parse_article_relations(&body, "joRltLstrm", query).map_err(|e| self.redact(&e))
    }
}

// ---------------------------------------------------------------------------
// 공통 값 해석
// ---------------------------------------------------------------------------

/// 원본 행 수(배열 원소 수, 객체 하나는 1행).
fn row_count(v: &Value) -> u64 {
    match v {
        Value::Array(arr) => arr.len() as u64,
        Value::Object(_) => 1,
        _ => 1,
    }
}

fn get_str_any(map: &serde_json::Map<String, Value>, keys: &[&str]) -> String {
    for k in keys {
        if let Some(v) = map.get(*k) {
            match v {
                Value::String(s) => {
                    let t = s.trim();
                    if !t.is_empty() {
                        return t.to_string();
                    }
                }
                Value::Number(n) => return n.to_string(),
                _ => {}
            }
        }
    }
    String::new()
}

/// `is_error` 류 플래그 값을 참으로 보는지 판정한다.
fn value_is_true(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64() == Some(1),
        Value::String(s) => is_homonym_flag(s),
        _ => false,
    }
}

/// 동음이의어 표시 값(`True`·`TRUE`·`1`·JSON `true`·`Y`)을 참으로 해석한다 (#756).
fn is_homonym_flag(val: &str) -> bool {
    let t = val.trim();
    ["y", "yes", "true", "t", "1", "있음", "예", "유", "o"]
        .iter()
        .any(|x| t.eq_ignore_ascii_case(x))
}

/// 비고 문자열이 동음이의어를 뜻하는지 판정한다. `동음이의어 아님`·`비동음` 은 거짓이다.
fn note_is_homonym(note: &str) -> bool {
    let n = note.trim();
    if !n.contains("동음이의") {
        return false;
    }
    !(n.contains("아님")
        || n.contains("아니")
        || n.contains("없음")
        || n.contains("없다")
        || n.contains("비동음"))
}

fn map_str(map: &BTreeMap<String, String>, keys: &[&str]) -> String {
    for k in keys {
        if let Some(v) = map.get(*k) {
            let t = v.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    String::new()
}

/// id 문자열의 선행 0 을 지워 같은 id 를 같게 만든다 (`00123` == `123`).
fn normalize_id(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let t = trimmed.trim_start_matches('0');
    if t.is_empty() {
        "0".to_string()
    } else {
        t.to_string()
    }
}

/// 링크 질의 문자열에서 `mst`(대소문자 무시, 이름이 정확히 `mst`) 파라미터의 첫 숫자 값을 뽑는다.
///
/// - `?MST=&MST=456` → `456` (빈 값은 건너뛴다)
/// - `?mst=123` → `123`
/// - `?XMST=123` → 빈 값 (다른 파라미터 이름)
fn extract_mst_id(link: &str) -> String {
    for part in link.split(|c: char| matches!(c, '?' | '&' | '#' | ';')) {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        if !k.eq_ignore_ascii_case("mst") {
            continue;
        }
        let digits: String = v.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return normalize_id(&digits);
        }
    }
    String::new()
}

/// 반환 URL 문자열 내의 모든 `OC=...`/`oc=...`/`OC%3D...` 파라미터를 `<REDACTED>`로 가린다.
///
/// 경계 문자(`? & ; # ( ) [ ] { } : / , 공백 따옴표`)에 관계없이 이름이 `OC` 인 파라미터를
/// 모두 가린다 (#541, #756).
fn redact_oc_param(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let at_boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let plain = i + 3 <= bytes.len()
            && bytes[i].eq_ignore_ascii_case(&b'o')
            && bytes[i + 1].eq_ignore_ascii_case(&b'c')
            && bytes[i + 2] == b'=';
        let encoded = i + 5 <= bytes.len()
            && bytes[i].eq_ignore_ascii_case(&b'o')
            && bytes[i + 1].eq_ignore_ascii_case(&b'c')
            && bytes[i + 2] == b'%'
            && bytes[i + 3] == b'3'
            && bytes[i + 4].eq_ignore_ascii_case(&b'd');
        if at_boundary && (plain || encoded) {
            let key_len = if plain { 3 } else { 5 };
            out.push_str(&s[i..i + key_len]);
            out.push_str("<REDACTED>");
            i += key_len;
            while i < bytes.len()
                && !matches!(
                    bytes[i],
                    b'&' | b'#'
                        | b';'
                        | b' '
                        | b'\t'
                        | b'\r'
                        | b'\n'
                        | b'"'
                        | b'\''
                        | b')'
                        | b']'
                        | b'}'
                        | b'<'
                        | b'>'
                        | b','
                        | b'/'
                )
            {
                i += 1;
            }
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ---------------------------------------------------------------------------
// JSON 봉투
// ---------------------------------------------------------------------------

const OK_CODES: &[&str] = &[
    "0",
    "00",
    "000",
    "200",
    "ok",
    "success",
    "true",
    "normal_service",
    "normal",
];
const ERROR_FLAG_KEYS: &[&str] = &["error", "Error", "err", "isError"];
const STATUS_CODE_KEYS: &[&str] = &["result", "resultCode", "returnCode"];
const STATUS_MSG_KEYS: &[&str] = &[
    "msg",
    "message",
    "메시지",
    "resultMsg",
    "returnAuthMsg",
    "authMsg",
    "오류메시지",
    "errMsg",
    "errorMsg",
    "errorMessage",
    "errorCode",
    "errCd",
    "errCode",
    "returnReasonCode",
];
const TOTAL_KEYS: &[&str] = &["검색결과개수", "totalCnt", "totalCount"];

/// 봉투로 인정하는 최상위 키. 값이 객체·배열일 때만 봉투로 본다.
const ENVELOPE_KEYS: &[&str] = &[
    "LsTrmSearch",
    "LsTrmAIService",
    "LsTrmService",
    "DlytrmSearch",
    "DlytrmService",
    "DlytrmRltService",
    "LstrmRltService",
    "LstrmRltJoService",
    "JoRltLstrmService",
    "LawSearch",
    "LawService",
];

/// 인증키·권한·한도 등 API 오류를 뜻하는 강한 표현만 오류로 본다.
/// 정상 메시지 `오류 관련 용어 검색 결과` 처럼 `오류` 부분 문자열만 있는 문장은 통과시킨다 (#756).
fn looks_like_api_error(s: &str) -> bool {
    const STRONG: &[&str] = &[
        "사용자 정보 검증",
        "인증",
        "권한",
        "등록되지 않은",
        "허용되지 않",
        "호출 한도",
        "트래픽",
        "잘못된",
    ];
    let low = s.to_ascii_lowercase();
    STRONG.iter().any(|t| s.contains(t))
        || ["invalid", "denied", "unauthorized", "forbidden", "error"]
            .iter()
            .any(|t| low.contains(t))
}

/// 봉투 범위에서 항목 키(`excluded`)의 하위 트리를 건너뛰고 값을 찾는다.
fn find_value_excluding<'a>(
    v: &'a Value,
    target_key: &str,
    excluded: &[&str],
) -> Option<&'a Value> {
    match v {
        Value::Object(map) => {
            if let Some(found) = map.get(target_key) {
                return Some(found);
            }
            for (k, child) in map {
                if excluded.contains(&k.as_str()) {
                    continue;
                }
                if let Some(found) = find_value_excluding(child, target_key, excluded) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for child in arr {
                if let Some(found) = find_value_excluding(child, target_key, excluded) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

/// 봉투 범위의 1단계 키 하나를 읽는다(배열 봉투면 각 원소의 1단계 키).
fn scope_direct<'a>(scope: &'a Value, key: &str) -> Option<&'a Value> {
    match scope {
        Value::Object(map) => map.get(key),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|x| x.as_object())
            .find_map(|m| m.get(key)),
        _ => None,
    }
}

fn total_from_value(key: &str, v: &Value) -> Result<u64, String> {
    match v {
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Ok(u)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= u64::MAX as f64 {
                    Ok(f as u64)
                } else {
                    Err(format!("유효하지 않은 {key} 숫자 값: {n}"))
                }
            } else {
                Err(format!("유효하지 않은 {key} 숫자 값: {n}"))
            }
        }
        Value::String(s) => s
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("유효하지 않은 {key} 문자열 값: {s}")),
        other => Err(format!("유효하지 않은 {key} 값: {other}")),
    }
}

/// 봉투 범위에서 총건수를 찾는다. 항목 키 하위(개별 항목의 같은 이름 필드)는 보지 않는다.
fn find_total(scope: &Value, item_keys: &[&str]) -> Result<(u64, bool), String> {
    for key in TOTAL_KEYS {
        if let Some(v) = find_value_excluding(scope, key, item_keys) {
            return total_from_value(key, v).map(|n| (n, true));
        }
    }
    Ok((0, false))
}

/// 봉투 범위의 상태 키를 검사한다. 개별 항목 안의 `resultCode` 같은 필드는 보지 않는다 (#756).
fn check_status(scope: &Value) -> Result<(), String> {
    for key in ERROR_FLAG_KEYS {
        let Some(v) = scope_direct(scope, key) else {
            continue;
        };
        match v {
            Value::Bool(b) => {
                if *b {
                    return Err(format!("API 오류 응답 ({key}): true"));
                }
            }
            Value::String(s) => {
                let t = s.trim();
                let low = t.to_ascii_lowercase();
                if !t.is_empty()
                    && !OK_CODES.contains(&low.as_str())
                    && !matches!(low.as_str(), "false" | "null")
                {
                    return Err(format!("API 오류 응답 ({key}): {t}"));
                }
            }
            Value::Number(n) => {
                if n.as_i64() != Some(0) {
                    return Err(format!("API 오류 응답 ({key}): {n}"));
                }
            }
            _ => {}
        }
    }
    for key in STATUS_CODE_KEYS {
        let Some(v) = scope_direct(scope, key) else {
            continue;
        };
        match v {
            Value::String(s) => {
                let t = s.trim();
                let low = t.to_ascii_lowercase();
                if !t.is_empty() && !OK_CODES.contains(&low.as_str()) {
                    return Err(format!("API 실패 상태 ({key}): {t}"));
                }
            }
            Value::Number(n) => {
                let t = n.to_string();
                if !OK_CODES.contains(&t.as_str()) {
                    return Err(format!("API 실패 상태 ({key}): {t}"));
                }
            }
            // `result: []`, `resultCode: null` 처럼 코드가 아닌 모양은 상태가 아니다.
            _ => {}
        }
    }
    for key in STATUS_MSG_KEYS {
        if let Some(Value::String(s)) = scope_direct(scope, key) {
            let t = s.trim();
            if !t.is_empty() && looks_like_api_error(t) {
                return Err(format!("API 오류 메시지 ({key}): {t}"));
            }
        }
    }
    Ok(())
}

/// JSON 응답의 봉투 범위를 정하고, 인식할 수 없는 스키마면 오류를 돌려준다.
fn json_scope<'a>(root: &'a Value, item_keys: &[&str]) -> Result<&'a Value, String> {
    let Some(obj) = root.as_object() else {
        return Err("JSON 최상위 구조가 객체가 아닙니다".to_string());
    };
    if obj.is_empty() {
        return Err("빈 JSON 객체 응답".to_string());
    }
    // 1) 알려진 봉투 이름이 1단계에 있고 값이 객체·배열이면 그 값이 봉투 범위다.
    for key in ENVELOPE_KEYS {
        if let Some(v) = obj.get(*key) {
            if v.is_object() || v.is_array() {
                return Ok(v);
            }
        }
    }
    // 2) 루트 자체가 봉투인 경우: 1단계에 항목 키나 총건수 키가 있어야 한다.
    let has_item = item_keys.iter().any(|k| obj.contains_key(*k));
    let has_total = TOTAL_KEYS.iter().any(|k| obj.contains_key(*k));
    if has_item || has_total {
        return Ok(root);
    }
    Err("인식할 수 없는 API JSON 응답 스키마".to_string())
}

/// 봉투 범위에서 항목 값을 찾는다(1단계 우선, 배열 봉투면 각 원소의 1단계).
/// 봉투에 항목 키가 없을 때, 상태·총건수·기본 필드가 아닌 배열·객체 필드가 있으면
/// 항목 키 이름이 다른 응답이므로 0건 성공으로 확정하지 않는다 (#756).
fn unknown_structural_key(scope: &Value, extra_allowed: &[&str]) -> Option<String> {
    let check = |k: &str, v: &Value| -> bool {
        if TOTAL_KEYS.contains(&k)
            || STATUS_CODE_KEYS.contains(&k)
            || STATUS_MSG_KEYS.contains(&k)
            || ERROR_FLAG_KEYS.contains(&k)
            || ENVELOPE_KEYS.contains(&k)
            || extra_allowed.contains(&k)
        {
            return false;
        }
        v.is_array() || v.is_object()
    };
    match scope {
        Value::Object(map) => map
            .iter()
            .find(|(k, v)| check(k, v))
            .map(|(k, _)| k.clone()),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|x| x.as_object())
            .find_map(|m| m.iter().find(|(k, v)| check(k, v)).map(|(k, _)| k.clone())),
        _ => None,
    }
}

fn scope_items<'a>(scope: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    for key in keys {
        if let Some(v) = scope_direct(scope, key) {
            return Some(v);
        }
    }
    None
}

fn collect_attrs(e: &BytesStart, rec: &mut BTreeMap<String, String>) {
    for a in e.attributes().flatten() {
        let name = local_name(a.key.as_ref());
        if name == "xmlns" || name.starts_with("xmlns:") || name.starts_with("xml") {
            continue;
        }
        let value = a
            .unescape_value()
            .map(|v| v.trim().to_string())
            .unwrap_or_default();
        if !value.is_empty() {
            insert_field(rec, &name, &value);
        }
    }
}

/// 같은 필드 태그가 반복되면 문서 순서대로 이어 붙인다(뒤 값이 앞 값을 지우지 않는다).
fn insert_field(rec: &mut BTreeMap<String, String>, name: &str, value: &str) {
    match rec.get_mut(name) {
        Some(cur) if !value.is_empty() => {
            if cur != value {
                cur.push(' ');
                cur.push_str(value);
            }
        }
        Some(_) => {}
        None => {
            rec.insert(name.to_string(), value.to_string());
        }
    }
}

// ---------------------------------------------------------------------------
// XML
// ---------------------------------------------------------------------------

/// 이름공간 접두어를 떼어 낸 태그·속성 이름.
fn local_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    match s.rsplit_once(':') {
        Some((_, local)) => local.to_string(),
        None => s.to_string(),
    }
}

/// 알려진 XML 루트 이름(정확히 일치). 부분 문자열로 넓히지 않는다 (#756).
const XML_ROOTS: &[&str] = &[
    "LsTrmSearch",
    "LsTrmAIService",
    "LsTrmService",
    "DlytrmSearch",
    "DlytrmService",
    "DlytrmRltService",
    "LstrmRltService",
    "LstrmRltJoService",
    "JoRltLstrmService",
    "LawSearch",
    "LawService",
    "response",
];

fn is_known_xml_root(root: &str) -> bool {
    let low = root.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "html" | "error" | "errors" | "exception" | "fault"
    ) {
        return false;
    }
    // 스냅샷 파일의 루트는 대소문자가 API 응답과 다를 수 있어 대소문자를 가리지 않는다.
    XML_ROOTS.iter().any(|r| r.eq_ignore_ascii_case(root))
        || matches!(
            low.as_str(),
            "lstrmaisearch" | "dlytrmsearch" | "lstrmrltsearch" | "lstrmrltjosearch"
        )
}

/// XML 응답의 반복 엔트리 태그를 `BTreeMap<String, String>` 목록으로 추출한다 (#613, #756).
///
/// - CDATA와 내부 자식 태그 뒤의 텍스트를 모두 보존한다.
/// - 이름공간 접두어(`<ns:법령용어>`)는 떼어 내 같은 태그로 본다.
/// - 루트가 닫힌 뒤 두 번째 루트가 오면 오류다.
/// - 속성만 준 필드도 값으로 남기고, 같은 태그가 반복되면 순서대로 이어 붙인다.
/// - 빈 항목·중첩 항목처럼 버린 행은 원본 행 수와 사유로 남긴다.
fn parse_xml_records(
    xml: &str,
    item_tags: &[&str],
) -> Result<PageOutcome<BTreeMap<String, String>>, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut out: PageOutcome<BTreeMap<String, String>> = PageOutcome::default();
    let mut depth = 0usize;
    let mut root_tag = String::new();
    let mut root_closed = false;
    let mut item_depth: Option<usize> = None;
    let mut cur_record: Option<BTreeMap<String, String>> = None;
    let mut field_tag: Option<(usize, String)> = None;
    let mut field_buf = String::new();
    let mut top_tag: Option<(usize, String)> = None;
    let mut top_buf = String::new();
    let mut root_text = String::new();
    let mut top_fields: BTreeMap<String, String> = BTreeMap::new();
    let mut top_total: Option<u64> = None;
    // 항목 안에 중첩된 항목의 하위는 읽지 않고 버린 행으로 센다(필드가 섞이지 않게).
    let mut nested_skip: Option<usize> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_name(e.name().as_ref());
                if root_closed {
                    return Err(format!(
                        "XML 루트 <{root_tag}> 가 닫힌 뒤 추가 요소 <{name}> 가 왔습니다"
                    ));
                }
                if depth == 0 {
                    root_tag = name.clone();
                }
                depth += 1;
                if nested_skip.is_some() {
                    // 중첩 항목 내부는 무시한다.
                } else if item_depth.is_none() && item_tags.contains(&name.as_str()) {
                    out.raw_rows += 1;
                    item_depth = Some(depth);
                    let mut rec = BTreeMap::new();
                    collect_attrs(&e, &mut rec);
                    cur_record = Some(rec);
                    field_tag = None;
                    field_buf.clear();
                    top_tag = None;
                } else if let Some(id) = item_depth {
                    if depth > id && item_tags.contains(&name.as_str()) {
                        // 항목 안에 중첩된 항목은 한 문자열로 접거나 바깥 항목에 섞지 않고 버린다.
                        out.skip("항목 안 중첩 항목");
                        nested_skip = Some(depth);
                        field_tag = None;
                        field_buf.clear();
                    } else if depth == id + 1 {
                        field_tag = Some((depth, name.clone()));
                        field_buf.clear();
                        if let Some(rec) = cur_record.as_mut() {
                            collect_attrs(&e, rec);
                        }
                    }
                } else if depth >= 2 {
                    top_tag = Some((depth, name.clone()));
                    top_buf.clear();
                }
            }
            Ok(Event::Empty(e)) => {
                let name = local_name(e.name().as_ref());
                if root_closed {
                    return Err(format!(
                        "XML 루트 <{root_tag}> 가 닫힌 뒤 추가 요소 <{name}> 가 왔습니다"
                    ));
                }
                if nested_skip.is_some() {
                    // 중첩 항목 내부는 무시한다.
                } else if depth == 0 {
                    // 자기 닫힘 루트(`<response/>`).
                    root_tag = name;
                    root_closed = true;
                } else if item_depth.is_none() && item_tags.contains(&name.as_str()) {
                    out.raw_rows += 1;
                    let mut rec = BTreeMap::new();
                    collect_attrs(&e, &mut rec);
                    if rec.is_empty() {
                        out.skip("빈 항목");
                    } else {
                        out.items.push(rec);
                    }
                } else if let Some(id) = item_depth {
                    // Event::Empty 는 depth 를 올리지 않으므로 항목 직속 자식의 depth 는 id 이다.
                    // 또한 대응하는 Event::End 가 없으므로 nested_skip 을 설정하지 않는다.
                    if item_tags.contains(&name.as_str()) {
                        out.skip("항목 안 중첩 항목");
                    } else if depth == id {
                        let mut vals = BTreeMap::new();
                        collect_attrs(&e, &mut vals);
                        if let Some(rec) = cur_record.as_mut() {
                            for (k, v) in vals {
                                insert_field(rec, &k, &v);
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                let text = e
                    .unescape()
                    .map_err(|er| format!("XML 엔티티 디코딩 실패: {er}"))?;
                if nested_skip.is_some() {
                    // 중첩 항목 내부 텍스트는 버린다.
                } else if field_tag.is_some() {
                    field_buf.push_str(&text);
                } else if top_tag.is_some() {
                    top_buf.push_str(&text);
                } else if depth == 1 {
                    root_text.push_str(&text);
                } else if depth == 0 && root_closed && !text.trim().is_empty() {
                    return Err("XML 루트 뒤에 본문 텍스트가 있습니다".to_string());
                }
            }
            Ok(Event::CData(e)) => {
                let text = std::str::from_utf8(e.as_ref())
                    .map_err(|er| format!("XML CDATA UTF-8 오류: {er}"))?;
                if nested_skip.is_some() {
                    // 중첩 항목 내부 텍스트는 버린다.
                } else if field_tag.is_some() {
                    field_buf.push_str(text);
                } else if top_tag.is_some() {
                    top_buf.push_str(text);
                } else if depth == 1 {
                    root_text.push_str(text);
                }
            }
            Ok(Event::End(e)) => {
                if depth == 0 {
                    return Err("XML 닫는 태그 불균형".to_string());
                }
                let name = local_name(e.name().as_ref());
                let closing_nested = nested_skip == Some(depth);
                if closing_nested {
                    nested_skip = None;
                }
                if !closing_nested {
                    if let Some((fd, fname)) = &field_tag {
                        if *fd == depth && *fname == name {
                            let val = field_buf.trim().to_string();
                            if let Some(rec) = cur_record.as_mut() {
                                insert_field(rec, fname, &val);
                            }
                            field_tag = None;
                            field_buf.clear();
                        }
                    }
                    if let Some((td, tname)) = &top_tag {
                        if *td == depth && *tname == name {
                            let val = top_buf.trim().to_string();
                            if TOTAL_KEYS.contains(&tname.as_str()) {
                                top_total =
                                    Some(total_from_value(tname, &Value::String(val.clone()))?);
                            }
                            if !val.is_empty() {
                                top_fields.insert(tname.clone(), val);
                            }
                            top_tag = None;
                            top_buf.clear();
                        }
                    }
                    if item_depth == Some(depth) && item_tags.contains(&name.as_str()) {
                        if let Some(rec) = cur_record.take() {
                            if rec.is_empty() {
                                out.skip("빈 항목");
                            } else {
                                out.items.push(rec);
                            }
                        }
                        item_depth = None;
                    }
                }
                depth -= 1;
                if depth == 0 {
                    if name != root_tag {
                        return Err(format!(
                            "XML 루트 태그 이름 불일치: <{root_tag}> / </{name}>"
                        ));
                    }
                    root_closed = true;
                }
            }
            Ok(Event::Eof) => break,
            Err(er) => return Err(format!("절단되었거나 잘못된 XML 응답: {er}")),
            _ => {}
        }
        buf.clear();
    }
    if root_tag.is_empty() || depth != 0 || !root_closed {
        return Err("절단되었거나 루트 요소가 닫히지 않은 XML 응답".to_string());
    }
    if !is_known_xml_root(&root_tag) {
        return Err(format!(
            "인식할 수 없거나 오류인 XML 루트 태그: <{root_tag}>"
        ));
    }
    for (k, v) in &top_fields {
        let kl = k.to_ascii_lowercase();
        let vl = v.to_ascii_lowercase();
        if (kl.contains("error") || kl.contains("err") || k.contains("오류"))
            && !v.is_empty()
            && v != "0"
            && v != "00"
            && vl != "null"
            && vl != "false"
        {
            return Err(format!("API XML 오류 응답 ({k}): {v}"));
        }
        if matches!(
            kl.as_str(),
            "result" | "resultcode" | "returncode" | "returnreasoncode"
        ) && !matches!(
            vl.as_str(),
            "0" | "00" | "200" | "ok" | "success" | "true" | "normal_service"
        ) {
            return Err(format!("API XML 실패 상태 ({k}): {v}"));
        }
        if (matches!(
            kl.as_str(),
            "msg" | "message" | "resultmsg" | "returnauthmsg" | "authmsg"
        ) || k == "메시지"
            || out.items.is_empty())
            && looks_like_api_error(v)
        {
            return Err(format!("API XML 오류 메시지 ({k}): {v}"));
        }
    }
    let rt = root_text.trim();
    if !rt.is_empty() && out.items.is_empty() && looks_like_api_error(rt) {
        return Err(format!("API XML 오류 본문: {rt}"));
    }
    out.total = top_total.unwrap_or(0);
    Ok(out)
}

// ---------------------------------------------------------------------------
// 응답 파서
// ---------------------------------------------------------------------------

pub fn parse_lstrm_ai(body: &str) -> Result<PageOutcome<LegalTerm>, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("lstrmAI 빈 응답 본문".to_string());
    }
    if trimmed.starts_with('<') {
        let page = parse_xml_records(trimmed, &["법령용어", "lstrm", "item"])?;
        let mut out: PageOutcome<LegalTerm> = PageOutcome {
            total: page.total,
            raw_rows: page.raw_rows,
            skipped: page.skipped,
            items: Vec::new(),
        };
        for r in page.items {
            let name = map_str(&r, &["법령용어명", "lstrmNm"]);
            if name.is_empty() {
                out.skip("이름 없음");
                continue;
            }
            let raw_rel_link = map_str(&r, &["용어간관계링크", "용어간관계상세링크"]);
            let raw_art_link = map_str(&r, &["조문간관계링크", "조문간관계상세링크"]);
            let explicit = map_str(
                &r,
                &[
                    "법령용어id",
                    "법령용어ID",
                    "법령용어일련번호",
                    "lstrmId",
                    "id",
                ],
            );
            let term_id = if !explicit.is_empty() {
                normalize_id(&explicit)
            } else {
                extract_mst_id(&raw_rel_link)
            };
            let note = map_str(&r, &["비고", "note"]);
            let homonym = is_homonym_flag(&map_str(&r, &["동음이의어존재여부", "동음이의어여부"]))
                || note_is_homonym(&note);
            out.items.push(LegalTerm {
                term_id,
                name,
                homonym,
                note,
                term_rel_link: redact_oc_param(&raw_rel_link),
                article_rel_link: redact_oc_param(&raw_art_link),
            });
        }
        if out.total > 0 && out.items.is_empty() {
            return Err(format!(
                "lstrmAI XML 건수 불일치: total={}, 파싱=0",
                out.total
            ));
        }
        return Ok(out);
    }

    let root: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("lstrmAI JSON 파싱 실패: {e}"))?;
    let item_keys: &[&str] = &["법령용어", "lstrm", "lstrmAI", "item"];
    let scope = json_scope(&root, item_keys)?;
    check_status(scope)?;
    let (total, total_present) = find_total(scope, item_keys)?;
    let mut out: PageOutcome<LegalTerm> = PageOutcome {
        total,
        ..Default::default()
    };
    let Some(items_v) = scope_items(scope, item_keys) else {
        if let Some(k) = unknown_structural_key(scope, &[]) {
            return Err(format!(
                "lstrmAI 응답에 항목 키가 없고 알 수 없는 필드가 있습니다: {k}"
            ));
        }
        if total_present {
            return Ok(out);
        }
        return Err("lstrmAI 응답에 항목 키가 없습니다".to_string());
    };
    out.raw_rows = row_count(items_v);
    for v in match items_v {
        Value::Array(arr) => arr.iter().collect::<Vec<_>>(),
        other => vec![other],
    } {
        let Some(map) = v.as_object() else {
            out.skip("객체 아님");
            continue;
        };
        let name = get_str_any(map, &["법령용어명", "lstrmNm"]);
        if name.is_empty() {
            out.skip("이름 없음");
            continue;
        }
        let raw_rel_link = get_str_any(map, &["용어간관계 링크", "용어간관계링크"]);
        let raw_art_link = get_str_any(map, &["조문간관계 링크", "조문간관계링크"]);
        let explicit = get_str_any(
            map,
            &[
                "법령용어 id",
                "법령용어ID",
                "법령용어id",
                "법령용어일련번호",
                "lstrmId",
                "id",
            ],
        );
        // 명시 id 가 있으면 링크에서 뽑은 값보다 우선한다 (#756).
        let term_id = if !explicit.is_empty() {
            normalize_id(&explicit)
        } else {
            extract_mst_id(&raw_rel_link)
        };
        let note = get_str_any(map, &["비고", "note"]);
        let homonym = map
            .get("동음이의어 존재여부")
            .or_else(|| map.get("동음이의어존재여부"))
            .or_else(|| map.get("동음이의어여부"))
            .map(value_is_true)
            .unwrap_or(false)
            || note_is_homonym(&note);
        out.items.push(LegalTerm {
            term_id,
            name,
            homonym,
            note,
            term_rel_link: redact_oc_param(&raw_rel_link),
            article_rel_link: redact_oc_param(&raw_art_link),
        });
    }
    if out.total > 0 && out.items.is_empty() {
        return Err(format!(
            "lstrmAI JSON 건수 불일치: total={}, 파싱=0",
            out.total
        ));
    }
    Ok(out)
}

pub fn parse_dlytrm(body: &str) -> Result<PageOutcome<DailyTerm>, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("dlytrm 빈 응답 본문".to_string());
    }
    if trimmed.starts_with('<') {
        let page = parse_xml_records(trimmed, &["일상용어", "dlytrm", "item"])?;
        let mut out: PageOutcome<DailyTerm> = PageOutcome {
            total: page.total,
            raw_rows: page.raw_rows,
            skipped: page.skipped,
            items: Vec::new(),
        };
        for r in page.items {
            let name = map_str(&r, &["일상용어명", "dlytrmNm"]);
            if name.is_empty() {
                out.skip("이름 없음");
                continue;
            }
            out.items.push(DailyTerm {
                name,
                source: map_str(&r, &["출처", "source"]),
                term_rel_link: redact_oc_param(&map_str(
                    &r,
                    &["용어간관계링크", "용어간관계상세링크"],
                )),
            });
        }
        if out.total > 0 && out.items.is_empty() {
            return Err(format!(
                "dlytrm XML 건수 불일치: total={}, 파싱=0",
                out.total
            ));
        }
        return Ok(out);
    }

    let root: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("dlytrm JSON 파싱 실패: {e}"))?;
    let item_keys: &[&str] = &["일상용어", "dlytrm", "item"];
    let scope = json_scope(&root, item_keys)?;
    check_status(scope)?;
    let (total, total_present) = find_total(scope, item_keys)?;
    let mut out: PageOutcome<DailyTerm> = PageOutcome {
        total,
        ..Default::default()
    };
    let Some(items_v) = scope_items(scope, item_keys) else {
        if let Some(k) = unknown_structural_key(scope, &["일상용어명"]) {
            return Err(format!(
                "dlytrm 응답에 항목 키가 없고 알 수 없는 필드가 있습니다: {k}"
            ));
        }
        if total_present {
            return Ok(out);
        }
        return Err("dlytrm 응답에 항목 키가 없습니다".to_string());
    };
    out.raw_rows = row_count(items_v);
    for v in match items_v {
        Value::Array(arr) => arr.iter().collect::<Vec<_>>(),
        other => vec![other],
    } {
        let Some(map) = v.as_object() else {
            out.skip("객체 아님");
            continue;
        };
        let name = get_str_any(map, &["일상용어명", "dlytrmNm"]);
        if name.is_empty() {
            out.skip("이름 없음");
            continue;
        }
        out.items.push(DailyTerm {
            name,
            source: get_str_any(map, &["출처", "source"]),
            term_rel_link: redact_oc_param(&get_str_any(
                map,
                &["용어간관계 링크", "용어간관계링크"],
            )),
        });
    }
    if out.total > 0 && out.items.is_empty() {
        return Err(format!(
            "dlytrm JSON 건수 불일치: total={}, 파싱=0",
            out.total
        ));
    }
    Ok(out)
}

fn relation_from_map(
    map: &serde_json::Map<String, Value>,
    source: &str,
    default_daily: &str,
    default_legal: &str,
    out: &mut PageOutcome<TermRelation>,
) {
    let d_raw = get_str_any(map, &["일상용어명", "dlytrmNm"]);
    let l_raw = get_str_any(map, &["법령용어명", "lstrmNm"]);
    let daily_term = if !d_raw.is_empty() {
        d_raw
    } else {
        default_daily.to_string()
    };
    let legal_term = if !l_raw.is_empty() {
        l_raw
    } else {
        default_legal.to_string()
    };
    if daily_term.is_empty() || legal_term.is_empty() {
        out.skip("용어명 없음");
        return;
    }
    let note = get_str_any(map, &["비고", "note"]);
    let homonym = map
        .get("동음이의어 존재여부")
        .or_else(|| map.get("동음이의어존재여부"))
        .or_else(|| map.get("동음이의어여부"))
        .map(value_is_true)
        .unwrap_or(false)
        || note_is_homonym(&note);
    let rel_mst = extract_mst_id(&get_str_any(map, &["용어간관계 링크", "용어간관계링크"]));
    let explicit = get_str_any(
        map,
        &["연계용어 id", "연계용어ID", "연계용어id", "relId", "id"],
    );
    let rel_id = if !explicit.is_empty() {
        normalize_id(&explicit)
    } else {
        rel_mst
    };
    out.items.push(TermRelation {
        source: source.to_string(),
        daily_term,
        legal_term,
        rel_id,
        rel_cd: get_str_any(map, &["용어관계코드", "trmRltCd"]),
        rel_name: get_str_any(map, &["용어관계", "용어관계명", "trmRltNm"]),
        homonym,
        note,
    });
}

/// `lstrm/body/*.xml` (`<LsTrmService>`) 단건 본문에서 법령용어 사전 항목을 추출한다.
pub fn parse_lstrm_dict_body(body: &str) -> Option<LegalTerm> {
    let trimmed = body.trim();
    if !trimmed.starts_with('<') {
        return None;
    }
    let page = parse_xml_records(trimmed, &["LsTrmService", "lstrm", "법령용어"]).ok()?;
    let r = page.items.first()?;
    let name = map_str(r, &["법령용어명_한글", "법령용어명", "lstrmNm"]);
    if name.is_empty() || !name.chars().any(|c| ('가'..='힣').contains(&c)) {
        return None;
    }
    let term_id = map_str(r, &["법령용어일련번호", "법령용어ID", "법령용어id", "id"]);
    let note = map_str(r, &["법령용어코드명", "사전구분명"]);
    Some(LegalTerm {
        term_id,
        name,
        homonym: false,
        note,
        term_rel_link: String::new(),
        article_rel_link: String::new(),
    })
}

fn parse_nested_xml_children(
    xml: &str,
    parent_tags: &[&str],
    child_tags: &[&str],
) -> Vec<(BTreeMap<String, String>, BTreeMap<String, String>)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut parent_rec: Option<BTreeMap<String, String>> = None;
    let mut child_rec: Option<BTreeMap<String, String>> = None;
    let mut cur_tag = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if child_tags.contains(&name.as_str()) {
                    child_rec = Some(BTreeMap::new());
                    cur_tag.clear();
                } else if parent_tags.contains(&name.as_str()) && child_rec.is_none() {
                    parent_rec = Some(BTreeMap::new());
                    cur_tag.clear();
                } else {
                    cur_tag = name;
                }
            }
            Ok(Event::Text(e)) => {
                let text = e.unescape().unwrap_or_default().trim().to_string();
                if !text.is_empty() && !cur_tag.is_empty() {
                    if let Some(ch) = &mut child_rec {
                        ch.insert(cur_tag.clone(), text);
                    } else if let Some(pr) = &mut parent_rec {
                        pr.insert(cur_tag.clone(), text);
                    }
                }
            }
            Ok(Event::CData(e)) => {
                let text = String::from_utf8_lossy(e.as_ref()).trim().to_string();
                if !text.is_empty() && !cur_tag.is_empty() {
                    if let Some(ch) = &mut child_rec {
                        ch.insert(cur_tag.clone(), text);
                    } else if let Some(pr) = &mut parent_rec {
                        pr.insert(cur_tag.clone(), text);
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if child_tags.contains(&name.as_str()) {
                    if let Some(ch) = child_rec.take() {
                        if !ch.is_empty() {
                            out.push((parent_rec.clone().unwrap_or_default(), ch));
                        }
                    }
                } else if parent_tags.contains(&name.as_str()) && child_rec.is_none() {
                    parent_rec = None;
                }
                cur_tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

pub fn parse_term_relations(
    body: &str,
    source: &str,
    query: &str,
) -> Result<PageOutcome<TermRelation>, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(format!("{source} 빈 응답 본문"));
    }
    if trimmed.starts_with('<') {
        // 부모(법령용어·일상용어) 안에 연계용어가 중첩된 꼴은 부모 필드를 폴백으로 쓴다.
        // 그래도 총건수·원본 행·버린 행 집계와 XML 검증(알 수 없는 루트·API 오류·절단)은
        // develop 의 parse_xml_records 를 거쳐 남긴다: 중첩 꼴에서는 자식 태그만 항목으로 센다.
        let nested = parse_nested_xml_children(
            trimmed,
            &["법령용어", "일상용어"],
            &["연계용어", "연계용어정보", "dlytrmRlt", "lstrmRlt", "item"],
        );
        let (pairs, mut out): (
            Vec<(BTreeMap<String, String>, BTreeMap<String, String>)>,
            PageOutcome<TermRelation>,
        ) = if !nested.is_empty() {
            let page = parse_xml_records(
                trimmed,
                &["연계용어", "연계용어정보", "dlytrmRlt", "lstrmRlt", "item"],
            )?;
            let out = PageOutcome {
                total: page.total,
                raw_rows: page.raw_rows.max(nested.len() as u64),
                skipped: page.skipped,
                items: Vec::new(),
            };
            (nested, out)
        } else {
            let page = parse_xml_records(
                trimmed,
                &[
                    "연계용어",
                    "일상용어",
                    "법령용어",
                    "dlytrmRlt",
                    "lstrmRlt",
                    "item",
                ],
            )?;
            let out = PageOutcome {
                total: page.total,
                raw_rows: page.raw_rows,
                skipped: page.skipped,
                items: Vec::new(),
            };
            (
                page.items
                    .into_iter()
                    .map(|r| (BTreeMap::new(), r))
                    .collect(),
                out,
            )
        };
        for (pr, r) in pairs {
            let mut daily = map_str(&r, &["일상용어명", "dlytrmNm"]);
            if daily.is_empty() {
                daily = map_str(&pr, &["일상용어명", "dlytrmNm"]);
            }
            let mut legal = map_str(&r, &["법령용어명", "lstrmNm"]);
            if legal.is_empty() {
                legal = map_str(&pr, &["법령용어명", "lstrmNm"]);
            }
            let (daily_term, legal_term) = match source {
                "dlytrmRlt" => (
                    if daily.is_empty() {
                        query.to_string()
                    } else {
                        daily
                    },
                    legal,
                ),
                _ => (
                    daily,
                    if legal.is_empty() {
                        query.to_string()
                    } else {
                        legal
                    },
                ),
            };
            if daily_term.is_empty() || legal_term.is_empty() {
                out.skip("용어명 없음");
                continue;
            }
            let mut note = map_str(&r, &["비고", "note"]);
            if note.is_empty() {
                note = map_str(&pr, &["비고", "note"]);
            }
            // 비고 판정은 develop 의 부정형 인식(`동음이의어 아님` 은 거짓)을 쓴다.
            let homonym = is_homonym_flag(&map_str(&r, &["동음이의어존재여부", "동음이의어여부"]))
                || is_homonym_flag(&map_str(&pr, &["동음이의어존재여부", "동음이의어여부"]))
                || note_is_homonym(&note);
            let explicit = map_str(&r, &["연계용어id", "연계용어ID", "relId", "id"]);
            let rel_id = if !explicit.is_empty() {
                normalize_id(&explicit)
            } else {
                extract_mst_id(&map_str(&r, &["용어간관계링크", "용어간관계상세링크"]))
            };
            out.items.push(TermRelation {
                source: source.to_string(),
                daily_term,
                legal_term,
                rel_id,
                rel_cd: map_str(&r, &["용어관계코드", "trmRltCd"]),
                rel_name: map_str(&r, &["용어관계", "용어관계명", "trmRltNm"]),
                homonym,
                note,
            });
        }
        if out.total > 0 && (out.items.len() as u64) < out.total {
            return Err(format!(
                "{source} XML 건수 불일치: total={}, 파싱={}",
                out.total,
                out.items.len()
            ));
        }
        return Ok(out);
    }

    let root: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("{source} JSON 파싱 실패: {e}"))?;
    let item_keys: &[&str] = &["연계용어", "연계용어정보", "dlytrmRlt", "lstrmRlt", "item"];
    let scope = json_scope(&root, item_keys)?;
    check_status(scope)?;
    let (total, total_present) = find_total(scope, item_keys)?;
    let mut out: PageOutcome<TermRelation> = PageOutcome {
        total,
        ..Default::default()
    };
    let default_daily = scope_direct(scope, "일상용어명")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| {
            if source == "dlytrmRlt" {
                query.to_string()
            } else {
                String::new()
            }
        });
    let default_legal = scope_direct(scope, "법령용어명")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| {
            if source == "lstrmRlt" {
                query.to_string()
            } else {
                String::new()
            }
        });
    let Some(items_v) = scope_items(scope, item_keys) else {
        // 항목 키가 다른 이름으로 왔거나 항목이 모두 비면 0건 성공으로 확정하지 않는다.
        if let Some(k) = unknown_structural_key(scope, &["일상용어명", "법령용어명"]) {
            return Err(format!(
                "{source} 응답에 항목 키가 없고 알 수 없는 필드가 있습니다: {k}"
            ));
        }
        if total_present && total == 0 {
            return Ok(out);
        }
        return Err(format!("{source} 응답에 항목 키가 없습니다"));
    };
    out.raw_rows = row_count(items_v);
    for v in match items_v {
        Value::Array(arr) => arr.iter().collect::<Vec<_>>(),
        other => vec![other],
    } {
        let Some(map) = v.as_object() else {
            out.skip("객체 아님");
            continue;
        };
        relation_from_map(map, source, &default_daily, &default_legal, &mut out);
    }
    if out.total > 0 && (out.items.len() as u64) < out.total {
        return Err(format!(
            "{source} JSON 건수 불일치: total={}, 파싱={}",
            out.total,
            out.items.len()
        ));
    }
    Ok(out)
}

fn article_from_map(
    map: &serde_json::Map<String, Value>,
    source: &str,
    query: &str,
    out: &mut PageOutcome<ArticleRelation>,
) {
    let law_name = get_str_any(map, &["법령명", "lawNm"]);
    let article_no = get_str_any(map, &["조문번호", "조번호", "joNo"]);
    if law_name.is_empty() && article_no.is_empty() {
        out.skip("조문 정보 없음");
        return;
    }
    let term = {
        let t = get_str_any(map, &["법령용어명", "lstrmNm"]);
        if t.is_empty() {
            query.to_string()
        } else {
            t
        }
    };
    out.items.push(ArticleRelation {
        source: source.to_string(),
        term,
        law_name,
        law_id: get_str_any(map, &["법령ID", "lawId"]),
        article_no,
        content: get_str_any(map, &["조문내용", "joCts"]),
    });
}

pub fn parse_article_relations(
    body: &str,
    source: &str,
    query: &str,
) -> Result<PageOutcome<ArticleRelation>, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(format!("{source} 빈 응답 본문"));
    }
    if trimmed.starts_with('<') {
        // 용어 관계와 같은 방식: 중첩 꼴은 부모 폴백을 살리고, 집계·검증은 parse_xml_records 를 거친다.
        let nested = parse_nested_xml_children(
            trimmed,
            &["법령용어", "일상용어"],
            &[
                "연계법령",
                "조문",
                "연계조문",
                "lstrmRltJo",
                "joRltLstrm",
                "item",
            ],
        );
        let (pairs, mut out): (
            Vec<(BTreeMap<String, String>, BTreeMap<String, String>)>,
            PageOutcome<ArticleRelation>,
        ) = if !nested.is_empty() {
            let page = parse_xml_records(
                trimmed,
                &[
                    "연계법령",
                    "조문",
                    "연계조문",
                    "lstrmRltJo",
                    "joRltLstrm",
                    "item",
                ],
            )?;
            let out = PageOutcome {
                total: page.total,
                raw_rows: page.raw_rows.max(nested.len() as u64),
                skipped: page.skipped,
                items: Vec::new(),
            };
            (nested, out)
        } else {
            let page = parse_xml_records(
                trimmed,
                &[
                    "연계법령",
                    "조문",
                    "법령용어",
                    "lstrmRltJo",
                    "joRltLstrm",
                    "item",
                ],
            )?;
            let out = PageOutcome {
                total: page.total,
                raw_rows: page.raw_rows,
                skipped: page.skipped,
                items: Vec::new(),
            };
            (
                page.items
                    .into_iter()
                    .map(|r| (BTreeMap::new(), r))
                    .collect(),
                out,
            )
        };
        for (pr, r) in pairs {
            let mut t = map_str(&r, &["법령용어명", "lstrmNm"]);
            if t.is_empty() {
                t = map_str(&pr, &["법령용어명", "lstrmNm"]);
            }
            let term = if t.is_empty() { query.to_string() } else { t };
            let law_name = map_str(&r, &["법령명", "lawNm"]);
            let base_jo = map_str(&r, &["조문번호", "조번호", "joNo"]);
            let br_jo = map_str(&r, &["조가지번호", "조문가지번호", "joBrNo"]);
            let article_no =
                if !base_jo.is_empty() && !br_jo.is_empty() && br_jo.chars().any(|c| c != '0') {
                    format!("{base_jo}-{br_jo}")
                } else {
                    base_jo
                };
            if law_name.is_empty() && article_no.is_empty() {
                out.skip("조문 정보 없음");
                continue;
            }
            out.items.push(ArticleRelation {
                source: source.to_string(),
                term,
                law_name,
                law_id: map_str(&r, &["법령ID", "lawId"]),
                article_no,
                content: map_str(&r, &["조문내용", "joCts"]),
            });
        }
        if out.total > 0 && (out.items.len() as u64) < out.total {
            return Err(format!(
                "{source} XML 건수 불일치: total={}, 파싱={}",
                out.total,
                out.items.len()
            ));
        }
        return Ok(out);
    }

    let root: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("{source} JSON 파싱 실패: {e}"))?;
    let item_keys: &[&str] = &["조문", "연계조문", "lstrmRltJo", "joRltLstrm", "item"];
    let scope = json_scope(&root, item_keys)?;
    check_status(scope)?;
    let (total, total_present) = find_total(scope, item_keys)?;
    let mut out: PageOutcome<ArticleRelation> = PageOutcome {
        total,
        ..Default::default()
    };
    let Some(items_v) = scope_items(scope, item_keys) else {
        if let Some(k) = unknown_structural_key(scope, &[]) {
            return Err(format!(
                "{source} 응답에 항목 키가 없고 알 수 없는 필드가 있습니다: {k}"
            ));
        }
        if total_present && total == 0 {
            return Ok(out);
        }
        return Err(format!("{source} 응답에 항목 키가 없습니다"));
    };
    out.raw_rows = row_count(items_v);
    for v in match items_v {
        Value::Array(arr) => arr.iter().collect::<Vec<_>>(),
        other => vec![other],
    } {
        let Some(map) = v.as_object() else {
            out.skip("객체 아님");
            continue;
        };
        article_from_map(map, source, query, &mut out);
    }
    if out.total > 0 && (out.items.len() as u64) < out.total {
        return Err(format!(
            "{source} JSON 건수 불일치: total={}, 파싱={}",
            out.total,
            out.items.len()
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_oc_param_masks_all_occurrences_case_insensitively() {
        let raw = "https://example.invalid/?OC=k1&next=https://x/?oc=k2&OC=k3#frag";
        let red = redact_oc_param(raw);
        assert!(!red.contains("k1"));
        assert!(!red.contains("k2"));
        assert!(!red.contains("k3"));
        assert_eq!(red, "https://example.invalid/?OC=<REDACTED>&next=https://x/?oc=<REDACTED>&OC=<REDACTED>#frag");
    }

    #[test]
    fn redact_oc_param_covers_bracket_and_encoded_forms() {
        for raw in [
            "https://x/(OC=secret1)",
            "https://x/path/OC=secret2",
            "https://x/a#OC=secret3",
            "https://x/a[OC=secret4]",
            "https://x/a:OC=secret5",
            "https://x/a?OC%3Dsecret6",
        ] {
            let red = redact_oc_param(raw);
            assert!(!red.contains("secret"), "가려지지 않음: {raw} -> {red}");
        }
    }

    #[test]
    fn redact_masks_lowercase_percent_and_plus_encodings() {
        let client = KbClient::new(
            "http://127.0.0.1:1/DRF",
            "ab cd/ef".to_string(),
            DEFAULT_RPS,
            5,
        )
        .unwrap();
        let enc_upper = url_encode("ab cd/ef");
        let enc_lower = enc_upper.to_ascii_lowercase();
        let enc_form = url_encode_form("ab cd/ef");
        assert_eq!(enc_form, "ab+cd%2Fef");
        for v in [enc_upper, enc_lower, enc_form, "ab+cd%2fef".to_string()] {
            assert!(
                !client.redact(&format!("x={v}")).contains(&v),
                "인코딩 변형이 남음: {v}"
            );
        }
    }

    #[test]
    fn rps_and_base_url_validation_rejects_unusable_values() {
        assert!(validate_rps(0.0).is_err());
        assert!(validate_rps(-1.0).is_err());
        assert!(validate_rps(f64::NAN).is_err());
        assert!(validate_rps(f64::INFINITY).is_err());
        assert!(validate_rps(1e-300).is_err());
        assert!(validate_rps(DEFAULT_RPS).is_ok());
        assert!(validate_base_url("https://www.law.go.kr/DRF").is_ok());
        assert!(validate_base_url("http://127.0.0.1:8080/DRF").is_ok());
        assert!(validate_base_url("http://localhost:8080/DRF").is_ok());
        assert!(validate_base_url("http://[::1]:8080/DRF").is_ok());
        assert!(validate_base_url("http://127.evil.com/DRF").is_err());
        assert!(validate_base_url("http://example.com/DRF").is_err());
        assert!(validate_base_url("https://x/DRF?OC=1").is_err());
        assert!(KbClient::new("https://x/DRF", "k".into(), 1e-300, 5).is_err());
    }

    #[test]
    fn mst_id_reads_every_param_and_requires_exact_name() {
        assert_eq!(extract_mst_id("https://x/?MST=&MST=456"), "456");
        assert_eq!(extract_mst_id("https://x/?mst=123"), "123");
        assert_eq!(extract_mst_id("https://x/?XMST=123"), "");
        assert_eq!(extract_mst_id("https://x/?mst=00123"), "123");
        assert_eq!(normalize_id("0"), "0");
        assert_eq!(normalize_id("000"), "0");
        assert_eq!(normalize_id("   "), "");
    }

    #[test]
    fn xml_self_closing_nested_item_does_not_corrupt_outer_item_and_error_false_is_ok() {
        let xml = r#"<LsTrmSearch>
            <error>false</error>
            <검색결과개수>1</검색결과개수>
            <법령용어>
                <법령용어명>주식분할</법령용어명>
                <법령용어/>
                <비고>유지</비고>
            </법령용어>
        </LsTrmSearch>"#;
        let page = parse_lstrm_ai(xml).unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].name, "주식분할");
        assert_eq!(page.items[0].note, "유지");
        assert_eq!(page.skipped.get("항목 안 중첩 항목"), Some(&1));
    }
}

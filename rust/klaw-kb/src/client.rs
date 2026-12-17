//! 국가법령정보센터(open.law.go.kr) 법령정보 지식베이스 Open API 클라이언트 (#368).
//!
//! - 인증키(`OC`)는 환경변수 또는 CLI 인자로만 받으며 모든 오류/로그 문자열에서 `<REDACTED>`로 마스킹한다.
//! - 기본 속도 제한(`rps`)과 429/5xx 지수 백오프 재시도를 지원한다.
//! - JSON 응답의 단일 객체/배열 혼재 특성 및 XML 응답 폴백을 모두 처리한다.
use crate::model::{ArticleRelation, DailyTerm, LegalTerm, TermRelation};
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const DEFAULT_BASE_URL: &str = "https://www.law.go.kr/DRF";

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
    pub fn new(base_url: &str, oc: String, rps: f64, timeout_sec: u64) -> Self {
        let clamped_rps = if rps.is_finite() && rps > 0.0 {
            rps
        } else {
            4.0
        };
        let min_interval = Duration::from_secs_f64(1.0 / clamped_rps);
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(timeout_sec.max(5)))
            .user_agent("klaw-kb/0.1 (+https://github.com/klaw-lean4/klaw-lean4)")
            .build();
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            oc,
            min_interval,
            last_req: None,
            max_retries: 3,
            agent,
        }
    }

    /// 오류/로그 문자열에서 인증키(`OC`)를 `<REDACTED>`로 가린다.
    pub fn redact(&self, s: &str) -> String {
        if self.oc.is_empty() {
            return s.to_string();
        }
        let encoded = url_encode(&self.oc);
        s.replace(&self.oc, "<REDACTED>")
            .replace(&encoded, "<REDACTED>")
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
    ) -> Result<(Vec<LegalTerm>, u64), String> {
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
    ) -> Result<(Vec<DailyTerm>, u64), String> {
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
    pub fn fetch_dlytrm_rlt(&mut self, query: &str) -> Result<Vec<TermRelation>, String> {
        let url = self.build_url(
            "lawService.do",
            &[("target", "dlytrmRlt"), ("type", "JSON"), ("query", query)],
        );
        let body = self.get_text(&url)?;
        parse_term_relations(&body, "dlytrmRlt", query).map_err(|e| self.redact(&e))
    }

    /// `target=lstrmRlt` (법령용어→일상용어 연계 조회) 호출.
    pub fn fetch_lstrm_rlt(&mut self, query: &str) -> Result<Vec<TermRelation>, String> {
        let url = self.build_url(
            "lawService.do",
            &[("target", "lstrmRlt"), ("type", "JSON"), ("query", query)],
        );
        let body = self.get_text(&url)?;
        parse_term_relations(&body, "lstrmRlt", query).map_err(|e| self.redact(&e))
    }

    /// `target=lstrmRltJo` (법령용어→조문 연계 조회) 호출.
    pub fn fetch_lstrm_rlt_jo(&mut self, query: &str) -> Result<Vec<ArticleRelation>, String> {
        let url = self.build_url(
            "lawService.do",
            &[("target", "lstrmRltJo"), ("type", "JSON"), ("query", query)],
        );
        let body = self.get_text(&url)?;
        parse_article_relations(&body, "lstrmRltJo", query).map_err(|e| self.redact(&e))
    }

    /// `target=joRltLstrm` (조문→법령용어 연계 조회) 호출.
    pub fn fetch_jo_rlt_lstrm(&mut self, query: &str) -> Result<Vec<ArticleRelation>, String> {
        let url = self.build_url(
            "lawService.do",
            &[("target", "joRltLstrm"), ("type", "JSON"), ("query", query)],
        );
        let body = self.get_text(&url)?;
        parse_article_relations(&body, "joRltLstrm", query).map_err(|e| self.redact(&e))
    }
}

/// law.go.kr JSON 응답에서 단일 객체 `{...}` 또는 배열 `[...]`을 모두 리스트로 평탄화한다.
fn as_object_list(v: &Value) -> Vec<&serde_json::Map<String, Value>> {
    match v {
        Value::Array(arr) => arr.iter().filter_map(|x| x.as_object()).collect(),
        Value::Object(map) => vec![map],
        _ => Vec::new(),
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

fn parse_total_cnt(root: &Value) -> Result<u64, String> {
    for key in ["검색결과개수", "totalCnt", "totalCount"] {
        if let Some(v) = find_first_value(root, key) {
            return match v {
                Value::Number(n) => n
                    .as_u64()
                    .ok_or_else(|| format!("유효하지 않은 {key} 숫자 값: {n}")),
                Value::String(s) => s
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| format!("유효하지 않은 {key} 문자열 값: {s}")),
                other => Err(format!("유효하지 않은 {key} 값: {other}")),
            };
        }
    }
    Ok(0)
}

fn contains_api_error_text(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    s.contains("사용자 정보 검증")
        || s.contains("인증")
        || s.contains("권한")
        || s.contains("등록되지 않은")
        || s.contains("허용되지 않")
        || s.contains("호출 한도")
        || s.contains("트래픽")
        || s.contains("실패")
        || s.contains("오류")
        || s.contains("잘못된")
        || low.contains("auth")
        || low.contains("invalid")
        || low.contains("denied")
        || low.contains("error")
}

fn find_first_value<'a>(v: &'a Value, target_key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(map) => {
            if let Some(found) = map.get(target_key) {
                return Some(found);
            }
            for child in map.values() {
                if let Some(found) = find_first_value(child, target_key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn is_homonym_flag(val: &str) -> bool {
    let t = val.trim();
    t.eq_ignore_ascii_case("Y") || t == "true" || t == "있음" || t == "예"
}

fn is_known_xml_root(root: &str) -> bool {
    let low = root.to_ascii_lowercase();
    if matches!(low.as_str(), "html" | "error" | "errors" | "exception" | "fault") {
        return false;
    }
    matches!(
        root,
        "LsTrmSearch"
            | "LsTrmAIService"
            | "LsTrmService"
            | "DlytrmSearch"
            | "DlytrmService"
            | "DlytrmRltService"
            | "LstrmRltService"
            | "LstrmRltJoService"
            | "JoRltLstrmService"
            | "LawSearch"
            | "LawService"
            | "response"
    ) || low.contains("lstrm")
        || low.contains("dlytrm")
        || low.contains("jorlt")
}

/// XML 응답의 반복 엔트리 태그를 `BTreeMap<String, String>` 목록으로 추출한다 (#613).
/// CDATA와 내부 자식 태그 뒤의 텍스트를 모두 보존하고, 절단·비정상·오류 XML 응답은 `Err`로 전파한다.
fn parse_xml_records(xml: &str, item_tags: &[&str]) -> Result<(Vec<BTreeMap<String, String>>, u64), String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut total: Option<u64> = None;
    let mut records = Vec::new();
    let mut depth = 0usize;
    let mut root_tag = String::new();
    let mut item_depth: Option<usize> = None;
    let mut cur_record: Option<BTreeMap<String, String>> = None;
    let mut field_tag: Option<(usize, String)> = None;
    let mut field_buf = String::new();
    let mut top_tag: Option<(usize, String)> = None;
    let mut top_buf = String::new();
    let mut root_text = String::new();
    let mut top_fields: BTreeMap<String, String> = BTreeMap::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if depth == 0 {
                    root_tag = name.clone();
                }
                depth += 1;
                if item_depth.is_none() && item_tags.contains(&name.as_str()) {
                    item_depth = Some(depth);
                    cur_record = Some(BTreeMap::new());
                    field_tag = None;
                    field_buf.clear();
                    top_tag = None;
                } else if let Some(id) = item_depth {
                    if depth == id + 1 {
                        field_tag = Some((depth, name));
                        field_buf.clear();
                    }
                } else if depth == 2 {
                    top_tag = Some((depth, name));
                    top_buf.clear();
                }
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if depth == 0 {
                    root_tag = name;
                }
            }
            Ok(Event::Text(e)) => {
                let text = e.unescape().map_err(|er| format!("XML 엔티티 디코딩 실패: {er}"))?;
                if field_tag.is_some() {
                    field_buf.push_str(&text);
                } else if top_tag.is_some() {
                    top_buf.push_str(&text);
                } else if depth == 1 {
                    root_text.push_str(&text);
                }
            }
            Ok(Event::CData(e)) => {
                let text = std::str::from_utf8(e.as_ref())
                    .map_err(|er| format!("XML CDATA UTF-8 오류: {er}"))?;
                if field_tag.is_some() {
                    field_buf.push_str(text);
                } else if top_tag.is_some() {
                    top_buf.push_str(text);
                } else if depth == 1 {
                    root_text.push_str(text);
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if let Some((fd, fname)) = &field_tag {
                    if *fd == depth && *fname == name {
                        let val = field_buf.trim().to_string();
                        if !val.is_empty() {
                            if let Some(rec) = &mut cur_record {
                                rec.insert(fname.clone(), val);
                            }
                        }
                        field_tag = None;
                        field_buf.clear();
                    }
                }
                if let Some((td, tname)) = &top_tag {
                    if *td == depth && *tname == name {
                        let val = top_buf.trim().to_string();
                        if matches!(tname.as_str(), "검색결과개수" | "totalCnt" | "totalCount") {
                            let n = val
                                .parse::<u64>()
                                .map_err(|_| format!("유효하지 않은 XML 검색결과개수({tname}): {val}"))?;
                            total = Some(n);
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
                        if !rec.is_empty() {
                            records.push(rec);
                        }
                    }
                    item_depth = None;
                }
                if depth == 0 {
                    return Err("XML 닫는 태그 불균형".to_string());
                }
                depth -= 1;
            }
            Ok(Event::Eof) => break,
            Err(er) => return Err(format!("절단되었거나 잘못된 XML 응답: {er}")),
            _ => {}
        }
        buf.clear();
    }
    if root_tag.is_empty() || depth != 0 {
        return Err("절단되었거나 루트 요소가 닫히지 않은 XML 응답".to_string());
    }
    if !is_known_xml_root(&root_tag) {
        return Err(format!("인식할 수 없거나 오류인 XML 루트 태그: <{root_tag}>"));
    }
    for (k, v) in &top_fields {
        let kl = k.to_ascii_lowercase();
        let vl = v.to_ascii_lowercase();
        if (kl.contains("error") || kl.contains("err") || k.contains("오류"))
            && !v.is_empty()
            && v != "0"
            && v != "00"
            && vl != "null"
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
            || records.is_empty())
            && contains_api_error_text(v)
        {
            return Err(format!("API XML 오류 메시지 ({k}): {v}"));
        }
    }
    let rt = root_text.trim();
    if !rt.is_empty() && records.is_empty() && contains_api_error_text(rt) {
        return Err(format!("API XML 오류 본문: {rt}"));
    }
    Ok((records, total.unwrap_or(0)))
}

fn validate_json_envelope(root: &Value, allowed_keys: &[&str]) -> Result<(), String> {
    let Some(obj) = root.as_object() else {
        return Err("JSON 최상위 구조가 객체가 아닙니다".to_string());
    };
    if obj.is_empty() {
        return Err("빈 JSON 객체 응답".to_string());
    }
    for err_k in [
        "error",
        "Error",
        "errMsg",
        "errorMsg",
        "errorMessage",
        "errorCode",
        "errCd",
        "errCode",
        "returnReasonCode",
    ] {
        if let Some(v) = find_first_value(root, err_k) {
            let s = match v {
                Value::String(s) => s.trim().to_string(),
                other => other.to_string(),
            };
            let sl = s.to_ascii_lowercase();
            if !s.is_empty()
                && !matches!(
                    sl.as_str(),
                    "0" | "\"0\"" | "00" | "\"00\"" | "200" | "\"200\"" | "null" | "normal_service"
                )
            {
                return Err(format!("API 오류 응답 ({err_k}): {s}"));
            }
        }
    }
    for code_k in ["result", "resultCode", "returnCode"] {
        if let Some(v) = find_first_value(root, code_k) {
            let s = match v {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => String::new(),
            };
            let low = s.to_ascii_lowercase();
            if !low.is_empty()
                && !matches!(
                    low.as_str(),
                    "0" | "00" | "200" | "ok" | "success" | "true" | "normal_service"
                )
            {
                return Err(format!("API 실패 상태 ({code_k}): {s}"));
            }
        }
    }
    for msg_k in [
        "msg",
        "message",
        "메시지",
        "resultMsg",
        "returnAuthMsg",
        "authMsg",
        "오류메시지",
    ] {
        if let Some(Value::String(s)) = find_first_value(root, msg_k) {
            let t = s.trim();
            if !t.is_empty() && contains_api_error_text(t) {
                return Err(format!("API 오류 메시지 ({msg_k}): {t}"));
            }
        }
    }
    let _ = parse_total_cnt(root)?;
    const ENVELOPES: &[&str] = &[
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
        "검색결과개수",
        "totalCnt",
        "totalCount",
    ];
    let recognized = ENVELOPES
        .iter()
        .chain(allowed_keys.iter())
        .any(|k| find_first_value(root, k).is_some());
    if !recognized {
        return Err("인식할 수 없는 API JSON 응답 스키마".to_string());
    }
    Ok(())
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

fn extract_mst_id(link: &str) -> String {
    if let Some(pos) = link.find("MST=") {
        let rest = &link[pos + 4..];
        let id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !id.is_empty() {
            return id;
        }
    }
    String::new()
}

/// 반환 URL 문자열 내의 모든 `OC=...`/`oc=...` 파라미터를 `<REDACTED>`로 가린다 (#541).
fn redact_oc_param(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 3 <= bytes.len()
            && bytes[i].eq_ignore_ascii_case(&b'o')
            && bytes[i + 1].eq_ignore_ascii_case(&b'c')
            && bytes[i + 2] == b'='
        {
            let at_boundary = i == 0 || matches!(bytes[i - 1], b'?' | b'&' | b';' | b' ' | b'\t' | b'\n' | b'"' | b'\'');
            if at_boundary {
                out.push_str(&s[i..i + 3]);
                out.push_str("<REDACTED>");
                i += 3;
                while i < bytes.len()
                    && !matches!(bytes[i], b'&' | b'#' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'')
                {
                    i += 1;
                }
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn parse_lstrm_ai(body: &str) -> Result<(Vec<LegalTerm>, u64), String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("lstrmAI 빈 응답 본문".to_string());
    }
    if trimmed.starts_with('<') {
        let (recs, total) = parse_xml_records(trimmed, &["법령용어", "lstrm", "item"])?;
        let mut out = Vec::new();
        for r in recs {
            let name = map_str(&r, &["법령용어명", "lstrmNm"]);
            if name.is_empty() {
                continue;
            }
            let raw_rel_link = map_str(&r, &["용어간관계링크", "용어간관계상세링크"]);
            let raw_art_link = map_str(&r, &["조문간관계링크", "조문간관계상세링크"]);
            let mst = extract_mst_id(&raw_rel_link);
            let term_id = if !mst.is_empty() {
                mst
            } else {
                map_str(&r, &["법령용어id", "법령용어ID", "법령용어일련번호", "lstrmId", "id"])
            };
            let note = map_str(&r, &["비고", "note"]);
            let homonym = is_homonym_flag(&map_str(&r, &["동음이의어존재여부", "동음이의어여부"]))
                || note.contains("동음이의");
            out.push(LegalTerm {
                term_id,
                name,
                homonym,
                note,
                term_rel_link: redact_oc_param(&raw_rel_link),
                article_rel_link: redact_oc_param(&raw_art_link),
            });
        }
        if total > 0 && out.is_empty() {
            return Err(format!("lstrmAI XML 건수 불일치: total={total}, 파싱=0"));
        }
        let cnt = if total > 0 { total } else { out.len() as u64 };
        return Ok((out, cnt));
    }

    let root: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("lstrmAI JSON 파싱 실패: {e}"))?;
    validate_json_envelope(&root, &["법령용어", "lstrm", "lstrmAI", "item"])?;
    let total = parse_total_cnt(&root)?;
    let mut out = Vec::new();
    for key in ["법령용어", "lstrm", "lstrmAI", "item"] {
        if let Some(items_v) = find_first_value(&root, key) {
            for map in as_object_list(items_v) {
                let name = get_str_any(map, &["법령용어명", "lstrmNm"]);
                if name.is_empty() {
                    continue;
                }
                let raw_rel_link = get_str_any(map, &["용어간관계 링크", "용어간관계링크"]);
                let raw_art_link = get_str_any(map, &["조문간관계 링크", "조문간관계링크"]);
                let mst = extract_mst_id(&raw_rel_link);
                let term_id = if !mst.is_empty() {
                    mst
                } else {
                    get_str_any(
                        map,
                        &["법령용어 id", "법령용어ID", "법령용어id", "법령용어일련번호", "lstrmId", "id"],
                    )
                };
                let note = get_str_any(map, &["비고", "note"]);
                let homonym = is_homonym_flag(&get_str_any(
                    map,
                    &["동음이의어 존재여부", "동음이의어존재여부", "동음이의어여부"],
                )) || note.contains("동음이의");
                out.push(LegalTerm {
                    term_id,
                    name,
                    homonym,
                    note,
                    term_rel_link: redact_oc_param(&raw_rel_link),
                    article_rel_link: redact_oc_param(&raw_art_link),
                });
            }
            if !out.is_empty() {
                break;
            }
        }
    }
    if total > 0 && out.is_empty() {
        return Err(format!("lstrmAI JSON 건수 불일치: total={total}, 파싱=0"));
    }
    let cnt = if total > 0 { total } else { out.len() as u64 };
    Ok((out, cnt))
}

pub fn parse_dlytrm(body: &str) -> Result<(Vec<DailyTerm>, u64), String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("dlytrm 빈 응답 본문".to_string());
    }
    if trimmed.starts_with('<') {
        let (recs, total) = parse_xml_records(trimmed, &["일상용어", "dlytrm", "item"])?;
        let mut out = Vec::new();
        for r in recs {
            let name = map_str(&r, &["일상용어명", "dlytrmNm"]);
            if name.is_empty() {
                continue;
            }
            out.push(DailyTerm {
                name,
                source: map_str(&r, &["출처", "source"]),
                term_rel_link: redact_oc_param(&map_str(&r, &["용어간관계링크", "용어간관계상세링크"])),
            });
        }
        if total > 0 && out.is_empty() {
            return Err(format!("dlytrm XML 건수 불일치: total={total}, 파싱=0"));
        }
        let cnt = if total > 0 { total } else { out.len() as u64 };
        return Ok((out, cnt));
    }

    let root: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("dlytrm JSON 파싱 실패: {e}"))?;
    validate_json_envelope(&root, &["일상용어", "dlytrm", "item"])?;
    let total = parse_total_cnt(&root)?;
    let mut out = Vec::new();
    for key in ["일상용어", "dlytrm", "item"] {
        if let Some(items_v) = find_first_value(&root, key) {
            for map in as_object_list(items_v) {
                let name = get_str_any(map, &["일상용어명", "dlytrmNm"]);
                if name.is_empty() {
                    continue;
                }
                out.push(DailyTerm {
                    name,
                    source: get_str_any(map, &["출처", "source"]),
                    term_rel_link: redact_oc_param(&get_str_any(map, &["용어간관계 링크", "용어간관계링크"])),
                });
            }
            if !out.is_empty() {
                break;
            }
        }
    }
    if total > 0 && out.is_empty() {
        return Err(format!("dlytrm JSON 건수 불일치: total={total}, 파싱=0"));
    }
    let cnt = if total > 0 { total } else { out.len() as u64 };
    Ok((out, cnt))
}

/// `lstrm/body/*.xml` (`<LsTrmService>`) 단건 본문에서 법령용어 사전 항목을 추출한다.
pub fn parse_lstrm_dict_body(body: &str) -> Option<LegalTerm> {
    let trimmed = body.trim();
    if !trimmed.starts_with('<') {
        return None;
    }
    let (recs, _) = parse_xml_records(trimmed, &["LsTrmService", "lstrm", "법령용어"]).ok()?;
    let r = recs.first()?;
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
) -> Result<Vec<TermRelation>, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(format!("{source} 빈 응답 본문"));
    }
    if trimmed.starts_with('<') {
        let nested = parse_nested_xml_children(
            trimmed,
            &["법령용어", "일상용어"],
            &["연계용어", "연계용어정보", "dlytrmRlt", "lstrmRlt", "item"],
        );
        let pairs: Vec<(BTreeMap<String, String>, BTreeMap<String, String>)> =
            if !nested.is_empty() {
                nested
            } else {
                let (flat, _) = parse_xml_records(
                    trimmed,
                    &["연계용어", "일상용어", "법령용어", "dlytrmRlt", "lstrmRlt", "item"],
                )?;
                flat.into_iter().map(|r| (BTreeMap::new(), r)).collect()
            };
        let mut out = Vec::new();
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
                    if daily.is_empty() { query.to_string() } else { daily },
                    legal,
                ),
                _ => (
                    daily,
                    if legal.is_empty() { query.to_string() } else { legal },
                ),
            };
            if daily_term.is_empty() || legal_term.is_empty() {
                continue;
            }
            let mut note = map_str(&r, &["비고", "note"]);
            if note.is_empty() {
                note = map_str(&pr, &["비고", "note"]);
            }
            let homonym = is_homonym_flag(&map_str(&r, &["동음이의어존재여부", "동음이의어여부"]))
                || is_homonym_flag(&map_str(&pr, &["동음이의어존재여부", "동음이의어여부"]))
                || note.contains("동음이의");
            let rel_mst = extract_mst_id(&map_str(&r, &["용어간관계링크", "용어간관계상세링크"]));
            let rel_id = if !rel_mst.is_empty() {
                rel_mst
            } else {
                map_str(&r, &["연계용어id", "연계용어ID", "relId", "id"])
            };
            out.push(TermRelation {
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
        return Ok(out);
    }

    let root: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("{source} JSON 파싱 실패: {e}"))?;
    validate_json_envelope(
        &root,
        &["연계용어", "연계용어정보", "일상용어명", "법령용어명", "dlytrmRlt", "lstrmRlt", "item"],
    )?;
    let mut out = Vec::new();
    let default_daily = find_first_value(&root, "일상용어명")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| if source == "dlytrmRlt" { query.to_string() } else { String::new() });
    let default_legal = find_first_value(&root, "법령용어명")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| if source == "lstrmRlt" { query.to_string() } else { String::new() });

    for key in ["연계용어", "연계용어정보", "dlytrmRlt", "lstrmRlt", "item"] {
        if let Some(items_v) = find_first_value(&root, key) {
            for map in as_object_list(items_v) {
                let d_raw = get_str_any(map, &["일상용어명", "dlytrmNm"]);
                let l_raw = get_str_any(map, &["법령용어명", "lstrmNm"]);
                let daily_term = if !d_raw.is_empty() {
                    d_raw
                } else {
                    default_daily.clone()
                };
                let legal_term = if !l_raw.is_empty() {
                    l_raw
                } else {
                    default_legal.clone()
                };
                if daily_term.is_empty() || legal_term.is_empty() {
                    continue;
                }
                let note = get_str_any(map, &["비고", "note"]);
                let homonym = is_homonym_flag(&get_str_any(
                    map,
                    &["동음이의어 존재여부", "동음이의어존재여부", "동음이의어여부"],
                )) || note.contains("동음이의");
                let rel_mst = extract_mst_id(&get_str_any(map, &["용어간관계 링크", "용어간관계링크"]));
                let rel_id = if !rel_mst.is_empty() {
                    rel_mst
                } else {
                    get_str_any(map, &["연계용어 id", "연계용어ID", "연계용어id", "relId", "id"])
                };
                out.push(TermRelation {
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
            if !out.is_empty() {
                break;
            }
        }
    }
    Ok(out)
}

pub fn parse_article_relations(
    body: &str,
    source: &str,
    query: &str,
) -> Result<Vec<ArticleRelation>, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(format!("{source} 빈 응답 본문"));
    }
    if trimmed.starts_with('<') {
        let nested = parse_nested_xml_children(
            trimmed,
            &["법령용어", "일상용어"],
            &["연계법령", "조문", "연계조문", "lstrmRltJo", "joRltLstrm", "item"],
        );
        let pairs: Vec<(BTreeMap<String, String>, BTreeMap<String, String>)> =
            if !nested.is_empty() {
                nested
            } else {
                let (flat, _) = parse_xml_records(
                    trimmed,
                    &["연계법령", "조문", "법령용어", "lstrmRltJo", "joRltLstrm", "item"],
                )?;
                flat.into_iter().map(|r| (BTreeMap::new(), r)).collect()
            };
        let mut out = Vec::new();
        for (pr, r) in pairs {
            let mut t = map_str(&r, &["법령용어명", "lstrmNm"]);
            if t.is_empty() {
                t = map_str(&pr, &["법령용어명", "lstrmNm"]);
            }
            let term = if t.is_empty() { query.to_string() } else { t };
            let law_name = map_str(&r, &["법령명", "lawNm"]);
            let base_jo = map_str(&r, &["조문번호", "조번호", "joNo"]);
            let br_jo = map_str(&r, &["조가지번호", "조문가지번호", "joBrNo"]);
            let article_no = if !base_jo.is_empty()
                && !br_jo.is_empty()
                && br_jo.chars().any(|c| c != '0')
            {
                format!("{base_jo}-{br_jo}")
            } else {
                base_jo
            };
            if law_name.is_empty() && article_no.is_empty() {
                continue;
            }
            out.push(ArticleRelation {
                source: source.to_string(),
                term,
                law_name,
                law_id: map_str(&r, &["법령ID", "lawId"]),
                article_no,
                content: map_str(&r, &["조문내용", "joCts"]),
            });
        }
        return Ok(out);
    }

    let root: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("{source} JSON 파싱 실패: {e}"))?;
    validate_json_envelope(&root, &["조문", "연계조문", "lstrmRltJo", "joRltLstrm", "item"])?;
    let mut out = Vec::new();
    for key in ["조문", "연계조문", "lstrmRltJo", "joRltLstrm", "item"] {
        if let Some(items_v) = find_first_value(&root, key) {
            for map in as_object_list(items_v) {
                let law_name = get_str_any(map, &["법령명", "lawNm"]);
                let article_no = get_str_any(map, &["조문번호", "조번호", "joNo"]);
                if law_name.is_empty() && article_no.is_empty() {
                    continue;
                }
                let term = {
                    let t = get_str_any(map, &["법령용어명", "lstrmNm"]);
                    if t.is_empty() { query.to_string() } else { t }
                };
                out.push(ArticleRelation {
                    source: source.to_string(),
                    term,
                    law_name,
                    law_id: get_str_any(map, &["법령ID", "lawId"]),
                    article_no,
                    content: get_str_any(map, &["조문내용", "joCts"]),
                });
            }
            if !out.is_empty() {
                break;
            }
        }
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
}

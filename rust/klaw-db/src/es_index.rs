//! Elasticsearch 색인 생성·문서 변환·별칭 무중단 갈아타기 (`db/es_index.py` Rust 포팅, #147, #366).

use anyhow::{bail, Result};
use regex::Regex;
use reqwest::{Client, Method};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use crate::ES_KEYWORD_MAX_BYTES;

const GANADA: &[char] = &[
    '가', '나', '다', '라', '마', '바', '사', '아', '자', '차', '카', '타', '파', '하',
    '거', '너', '더', '러', '머', '버', '서', '어', '저', '처', '커', '터', '퍼', '허',
];
const DEFAULT_TEMPLATE: &str = include_str!("../../../db/es_index_template.json");

pub fn load_index_template(
    user_dictionary: Option<&str>,
    refresh_interval: &str,
    template_path: Option<&Path>,
) -> Result<Value> {
    let raw = match template_path {
        Some(p) => fs::read_to_string(p)?,
        None => DEFAULT_TEMPLATE.to_string(),
    };
    let mut body: Value = serde_json::from_str(&raw)?;
    if let Some(idx) = body
        .get_mut("settings")
        .and_then(|s| s.get_mut("index"))
        .and_then(Value::as_object_mut)
    {
        idx.insert("refresh_interval".into(), json!(refresh_interval));
    }
    if let Some(tok) = body
        .get_mut("settings")
        .and_then(|s| s.get_mut("analysis"))
        .and_then(|a| a.get_mut("tokenizer"))
        .and_then(|t| t.get_mut("ko_tok"))
        .and_then(Value::as_object_mut)
    {
        match user_dictionary {
            None => {}
            Some("") => {
                tok.remove("user_dictionary");
            }
            Some(ud) => {
                tok.insert("user_dictionary".into(), json!(ud));
            }
        }
    }
    Ok(body)
}

/// 색인 문서의 keyword 필드가 상한 안에 있는지 본다.
fn check_keyword_field(field: &str, value: &str) -> Result<()> {
    let bytes = value.len();
    if bytes == 0 || bytes > ES_KEYWORD_MAX_BYTES {
        let mut shown: String = value.chars().take(40).collect();
        if shown.len() < value.len() {
            shown.push('…');
        }
        bail!(
            "ES keyword 필드 {field} 값이 1..{ES_KEYWORD_MAX_BYTES}바이트를 벗어남({bytes}바이트): {shown:?} (상한 초과 값은 색인되지 않아 문서 식별이 깨진다)"
        );
    }
    Ok(())
}

pub fn pg_daterange_to_es(pg_range: &str) -> Result<Value> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let trimmed = pg_range.trim();
    // 빈 구간과 하한 없는 구간은 스키마가 막지만, 동기화기에서도 조용한 다른 뜻으로 바꾸지 않고 거부한다 (#695).
    if trimmed == "empty" {
        bail!("빈 유효 구간(empty)은 ES date_range 로 바꿀 수 없습니다: {pg_range:?}");
    }
    let rx = RX.get_or_init(|| Regex::new(r"^([\[\(])([^,]*),([^\]\)]*)([\]\)])$").unwrap());
    let Some(c) = rx.captures(trimmed) else {
        bail!("유효하지 않은 daterange 형식: {pg_range:?}");
    };
    let mut map = serde_json::Map::new();
    let (lo_inc, lo, hi, hi_inc) = (&c[1], &c[2], &c[3], &c[4]);
    if lo.is_empty() {
        bail!("하한이 없는 유효 구간은 ES date_range 로 바꿀 수 없습니다: {pg_range:?}");
    }
    map.insert(if lo_inc == "[" { "gte" } else { "gt" }.into(), json!(lo));
    if !hi.is_empty() {
        map.insert(if hi_inc == "]" { "lte" } else { "lt" }.into(), json!(hi));
    }
    Ok(Value::Object(map))
}

pub fn make_doc_id(mst: &str, part: &str, jo: i64, jo_br: i64, ord_idx: i64) -> String {
    format!("{mst}:{part}:{jo}:{jo_br}:{ord_idx}")
}

/// 항·호·목 본문이 삭제 표시만 남긴 것인지 판별한다 (#637).
/// klaw-xml 의 deleted 판정에 호·목 번호 접두어(`2.`, `가.`, `제2호`)를 허용한다.
fn is_deleted_component_text(text: &str) -> bool {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| {
        Regex::new(
            r"^\s*(?:제\s*\d+\s*(?:조|항|호|목)(?:\s*의\s*\d+)?\s*)?(?:[①-⑳]\s*)?(?:\d+(?:\s*의\s*\d+)?\s*\.\s*|[가-힣]\s*\.\s*|제\s*\d+\s*호\s*)?삭제\s*(?:<|〈|\[|$)",
        )
        .unwrap()
    });
    rx.is_match(text.trim())
}

fn value_is_deleted(v: &Value) -> bool {
    v.get("deleted").and_then(Value::as_bool).unwrap_or(false)
        || is_deleted_component_text(v.get("text").and_then(Value::as_str).unwrap_or(""))
}

pub fn extract_paras_and_items(body: &Value) -> (Vec<i64>, Vec<String>) {
    let mut paras = Vec::new();
    let mut items = Vec::new();
    // 삭제된 조문은 속한 항·호·목도 살아 있는 것으로 색인하지 않는다.
    if body.get("deleted").and_then(Value::as_bool).unwrap_or(false) {
        return (paras, items);
    }
    if let Some(arr) = body.get("paras").and_then(Value::as_array) {
        for p in arr {
            if value_is_deleted(p) {
                continue;
            }
            let pno = p.get("no").and_then(Value::as_i64).unwrap_or(0);
            if pno > 0 {
                paras.push(pno);
            }
            if let Some(its) = p.get("items").and_then(Value::as_array) {
                for it in its {
                    if value_is_deleted(it) {
                        continue;
                    }
                    let code = it.get("no").and_then(Value::as_i64).unwrap_or(0);
                    let (in_n, in_b) = (code / 1000, code % 1000);
                    let i_str = if in_b != 0 {
                        format!("{in_n}의{in_b}")
                    } else {
                        in_n.to_string()
                    };
                    let path = if pno > 0 {
                        format!("{pno}.{i_str}")
                    } else {
                        i_str
                    };
                    items.push(path.clone());
                    if let Some(subs) = it.get("subs").and_then(Value::as_array) {
                        for sub in subs {
                            if value_is_deleted(sub) {
                                continue;
                            }
                            let sno = sub.get("no").and_then(Value::as_i64).unwrap_or(0);
                            if sno <= 0 {
                                continue;
                            }
                            if (sno as usize) <= GANADA.len() {
                                items.push(format!("{path}.{}", GANADA[(sno - 1) as usize]));
                            } else {
                                items.push(format!("{path}.{sno}"));
                            }
                        }
                    }
                }
            }
        }
    }
    (paras, items)
}

pub fn article_row_to_es_doc(row: &Value, sync_seq: i64) -> Result<(String, Value)> {
    let jo = row.get("jo").and_then(Value::as_i64).unwrap_or(0);
    let jo_br = row.get("jo_br").and_then(Value::as_i64).unwrap_or(0);
    let ord_idx = row.get("ord").and_then(Value::as_i64).unwrap_or(0);
    let jo_label = if jo_br != 0 {
        format!("제{jo}조의{jo_br}")
    } else {
        format!("제{jo}조")
    };
    let body = match row.get("body") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({})),
        Some(v) => v.clone(),
        None => json!({}),
    };
    let (paras, items) = extract_paras_and_items(&body);
    let mst = row.get("mst").and_then(Value::as_str).unwrap_or("");
    let part = row.get("part").and_then(Value::as_str).unwrap_or("");
    // keyword 필드 상한을 색인 전에 강제한다 (#695).
    check_keyword_field("mst", mst)?;
    check_keyword_field("law_id", row.get("law_id").and_then(Value::as_str).unwrap_or(""))?;
    check_keyword_field("kind", row.get("kind").and_then(Value::as_str).unwrap_or(""))?;
    check_keyword_field("level", row.get("level").and_then(Value::as_str).unwrap_or(""))?;
    check_keyword_field("part", part)?;
    check_keyword_field("jo_label", &jo_label)?;
    for item in &items {
        check_keyword_field("items", item)?;
    }
    let doc_id = make_doc_id(mst, part, jo, jo_br, ord_idx);
    let valid_str = row.get("valid").and_then(Value::as_str).unwrap_or("");
    let mut doc = serde_json::Map::new();
    doc.insert("mst".into(), json!(mst));
    doc.insert("law_id".into(), row.get("law_id").cloned().unwrap_or(json!("")));
    doc.insert("kind".into(), row.get("kind").cloned().unwrap_or(json!("")));
    doc.insert("level".into(), row.get("level").cloned().unwrap_or(json!("")));
    doc.insert("law_name".into(), row.get("law_name").cloned().unwrap_or(json!("")));
    doc.insert("part".into(), json!(part));
    doc.insert("jo".into(), json!(jo));
    doc.insert("jo_br".into(), json!(jo_br));
    doc.insert("ord".into(), json!(ord_idx));
    doc.insert("jo_label".into(), json!(jo_label));
    doc.insert("paras".into(), json!(paras));
    doc.insert("items".into(), json!(items));
    doc.insert("effective".into(), row.get("effective").cloned().unwrap_or(json!("")));
    doc.insert("valid".into(), pg_daterange_to_es(valid_str)?);
    doc.insert("title".into(), json!(row.get("title").and_then(Value::as_str).unwrap_or("")));
    doc.insert("text".into(), json!(row.get("text").and_then(Value::as_str).unwrap_or("")));
    doc.insert("sync_seq".into(), json!(sync_seq));
    if let Some(prom) = row.get("promulgated").filter(|v| !v.is_null()) {
        doc.insert("promulgated".into(), prom.clone());
    }
    Ok((doc_id, Value::Object(doc)))
}

pub struct EsClient {
    base_url: String,
    client: Client,
    rt: tokio::runtime::Runtime,
}

impl EsClient {
    pub fn new(base_url: &str, timeout_secs: u64) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()?;
        let rt = tokio::runtime::Runtime::new()?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            client,
            rt,
        })
    }

    pub fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<String>,
        content_type: &str,
    ) -> Result<(u16, Value)> {
        let url = format!("{}/{}", self.base_url, path.trim_start_matches('/'));
        let client = self.client.clone();
        let ct = content_type.to_string();
        self.rt.block_on(async move {
            let mut req = client.request(method, &url);
            if let Some(b) = body {
                req = req.header("Content-Type", ct).body(b);
            }
            let resp = req.send().await?;
            let status = resp.status().as_u16();
            let text = resp.text().await?;
            let val = if text.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&text).unwrap_or_else(|_| json!({"error": text}))
            };
            Ok((status, val))
        })
    }

    pub fn index_exists(&self, index: &str) -> Result<bool> {
        let (code, _) = self.request(Method::HEAD, &format!("/{index}"), None, "application/json")?;
        Ok(code == 200)
    }

    pub fn delete_index(&self, index: &str) -> Result<()> {
        let (code, res) = self.request(Method::DELETE, &format!("/{index}"), None, "application/json")?;
        if code != 200 && code != 404 {
            bail!("색인 삭제 실패 ({index}, HTTP {code}): {res}");
        }
        Ok(())
    }

    pub fn create_index(
        &self,
        index: &str,
        user_dictionary: Option<&str>,
        refresh_interval: &str,
    ) -> Result<Value> {
        let tpl = load_index_template(user_dictionary, refresh_interval, None)?;
        let (code, res) = self.request(
            Method::PUT,
            &format!("/{index}"),
            Some(tpl.to_string()),
            "application/json",
        )?;
        if code != 200 && code != 201 {
            bail!("색인 생성 실패 ({index}, HTTP {code}): {res}");
        }
        Ok(res)
    }

    pub fn set_refresh_interval(&self, index: &str, interval: &str) -> Result<Value> {
        let (code, res) = self.request(
            Method::PUT,
            &format!("/{index}/_settings"),
            Some(json!({"index": {"refresh_interval": interval}}).to_string()),
            "application/json",
        )?;
        if code != 200 {
            bail!("refresh_interval 변경 실패 ({index}, HTTP {code}): {res}");
        }
        Ok(res)
    }

    pub fn refresh(&self, index: &str) -> Result<Value> {
        let (code, res) = self.request(Method::POST, &format!("/{index}/_refresh"), None, "application/json")?;
        if code != 200 {
            bail!("refresh 실패 ({index}, HTTP {code}): {res}");
        }
        Ok(res)
    }

    pub fn count(&self, index: &str) -> Result<i64> {
        let (code, res) = self.request(Method::GET, &format!("/{index}/_count"), None, "application/json")?;
        if code != 200 {
            bail!("count 조회 실패 ({index}, HTTP {code}): {res}");
        }
        Ok(res.get("count").and_then(Value::as_i64).unwrap_or(0))
    }

    pub fn bulk_upsert(&self, index: &str, docs: &[(String, Value)]) -> Result<usize> {
        if docs.is_empty() {
            return Ok(0);
        }
        let mut payload = String::new();
        for (doc_id, doc) in docs {
            payload.push_str(&json!({"index": {"_index": index, "_id": doc_id}}).to_string());
            payload.push('\n');
            payload.push_str(&doc.to_string());
            payload.push('\n');
        }
        let (code, res) = self.request(Method::POST, "/_bulk", Some(payload), "application/x-ndjson")?;
        if code != 200 || res.get("errors").and_then(Value::as_bool) == Some(true) {
            let s = res.to_string();
            let snippet = truncate_chars(&s, 500);
            bail!("bulk 색인 실패 (HTTP {code}): {snippet}");
        }
        Ok(docs.len())
    }

    pub fn delete_by_mst(&self, index: &str, mst: &str) -> Result<usize> {
        let (code, res) = self.request(
            Method::POST,
            &format!("/{index}/_delete_by_query?conflicts=proceed"),
            Some(json!({"query": {"term": {"mst": mst}}}).to_string()),
            "application/json",
        )?;
        let has_failures = res
            .get("failures")
            .and_then(Value::as_array)
            .is_some_and(|f| !f.is_empty());
        // conflicts=proceed 로 보냈으므로 버전 충돌 문서는 실패 목록이 아니라 version_conflicts 로 온다.
        // 이를 보지 않으면 문서가 남은 채로 last_seq 만 전진해 유령 문서가 된다 (#620).
        let version_conflicts = res.get("version_conflicts").and_then(Value::as_u64).unwrap_or(0);
        let timed_out = res.get("timed_out").and_then(Value::as_bool).unwrap_or(false);
        if code != 200 || has_failures || version_conflicts > 0 || timed_out {
            bail!(
                "delete_by_query 실패 ({mst}, HTTP {code}, version_conflicts {version_conflicts}, timed_out {timed_out}): {res}"
            );
        }
        Ok(res.get("deleted").and_then(Value::as_u64).unwrap_or(0) as usize)
    }

    pub fn get_alias_targets(&self, alias: &str) -> Result<Vec<String>> {
        let (code, res) = self.request(Method::GET, &format!("/_alias/{alias}"), None, "application/json")?;
        if code == 404 {
            return Ok(Vec::new());
        }
        if code != 200 {
            bail!("별칭 조회 실패 ({alias}, HTTP {code}): {res}");
        }
        let mut keys: Vec<String> = res
            .as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        Ok(keys)
    }

    pub fn switch_alias(&self, alias: &str, new_index: &str, drop_old: bool) -> Result<Value> {
        // 색인·별칭 이름 하나만 받는다. 목록·와일드카드가 들어오면 엉뚱한 색인을 지울 수 있다 (#620).
        crate::es_sync::check_index_name("--alias", alias)?;
        crate::es_sync::check_index_name("--index", new_index)?;
        let old_targets: Vec<String> = self
            .get_alias_targets(alias)?
            .into_iter()
            .filter(|idx| idx != new_index)
            .collect();
        let mut actions: Vec<Value> = old_targets
            .iter()
            .map(|old| json!({"remove": {"index": old, "alias": alias}}))
            .collect();
        actions.push(json!({"add": {"index": new_index, "alias": alias}}));
        let (code, res) = self.request(
            Method::POST,
            "/_aliases",
            Some(json!({"actions": actions}).to_string()),
            "application/json",
        )?;
        if code != 200 {
            bail!("별칭 전환 실패 ({alias} -> {new_index}, HTTP {code}): {res}");
        }
        if drop_old {
            for old in &old_targets {
                self.delete_index(old)?;
            }
        }
        Ok(json!({"alias": alias, "removed": old_targets, "added": new_index, "response": res}))
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut es_url = "http://127.0.0.1:9200".to_string();
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--es-url" && i + 1 < args.len() {
            es_url = args[i + 1].clone();
            i += 2;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    let Some(cmd) = rest.first().map(String::as_str) else {
        eprintln!("usage: klaw-db es-index [--es-url URL] <create|switch-alias> [options]");
        return 2;
    };
    let es = match EsClient::new(&es_url, 60) {
        Ok(c) => c,
        Err(e) => { eprintln!("{e}"); return 1; }
    };
    match cmd {
        "create" => {
            let mut index = String::new();
            let mut userdict: Option<String> = None;
            let mut refresh_interval = "30s".to_string();
            let mut j = 1;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--index" if j + 1 < rest.len() => { index = rest[j + 1].clone(); j += 2; }
                    "--userdict" if j + 1 < rest.len() => { userdict = Some(rest[j + 1].clone()); j += 2; }
                    "--refresh-interval" if j + 1 < rest.len() => { refresh_interval = rest[j + 1].clone(); j += 2; }
                    other => { eprintln!("es-index create: 알 수 없는 인자: {other}"); return 2; }
                }
            }
            if index.is_empty() { eprintln!("--index 필요"); return 2; }
            match es.create_index(&index, userdict.as_deref(), &refresh_interval) {
                Ok(res) => { println!("{res}"); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "switch-alias" => {
            let mut alias = "articles".to_string();
            let mut index = String::new();
            let mut drop_old = false;
            let mut j = 1;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--alias" if j + 1 < rest.len() => { alias = rest[j + 1].clone(); j += 2; }
                    "--index" if j + 1 < rest.len() => { index = rest[j + 1].clone(); j += 2; }
                    "--drop-old" => { drop_old = true; j += 1; }
                    other => { eprintln!("es-index switch-alias: 알 수 없는 인자: {other}"); return 2; }
                }
            }
            if index.is_empty() { eprintln!("--index 필요"); return 2; }
            match es.switch_alias(&alias, &index, drop_old) {
                Ok(res) => { println!("{res}"); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        other => { eprintln!("es-index: 알 수 없는 명령: {other}"); 2 }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_fields_over_the_template_limit_are_rejected_before_indexing() {
        let long = "가".repeat(ES_KEYWORD_MAX_BYTES / 3 + 1);
        assert!(long.len() > ES_KEYWORD_MAX_BYTES);
        let base = json!({
            "mst": "law:1", "law_id": "law:001", "kind": "law", "level": "법률",
            "law_name": "민법", "part": "본칙", "jo": 1, "jo_br": 0, "ord": 0,
            "effective": "2025-01-01", "valid": "[2025-01-01,)",
            "title": "제목", "text": "본문", "body": {"paras": []}
        });
        article_row_to_es_doc(&base, 1).expect("정상 문서를 거부함");
        for field in ["mst", "law_id", "kind", "level", "part"] {
            let mut row = base.clone();
            row[field] = json!(long);
            let err = article_row_to_es_doc(&row, 1)
                .expect_err(&format!("keyword 상한 초과 {field} 를 통과시킴"));
            assert!(
                format!("{err:#}").contains(field),
                "어느 필드가 상한을 넘었는지 보고하지 않음: {err:#}"
            );
        }
    }

    #[test]
    fn truncate_chars_is_utf8_safe_for_korean_bulk_errors() {
        let s = "한글오류".repeat(200);
        let t = truncate_chars(&s, 500);
        assert_eq!(t.chars().count(), 500);
        assert!(t.is_char_boundary(t.len()));
    }

    #[test]
    fn daterange_and_doc_transform() {
        assert_eq!(
            pg_daterange_to_es("[2025-01-01,2026-01-01)").unwrap(),
            json!({"gte": "2025-01-01", "lt": "2026-01-01"})
        );
        assert_eq!(
            pg_daterange_to_es("[2025-01-01,)").unwrap(),
            json!({"gte": "2025-01-01"})
        );
        let row = json!({
            "mst": "law:1", "law_id": "law:001", "kind": "law", "level": "법률",
            "law_name": "민법", "part": "본칙", "jo": 1, "jo_br": 2, "ord": 0,
            "effective": "2025-01-01", "valid": "[2025-01-01,)",
            "title": "제목", "text": "본문",
            "body": {"paras": [{"no": 1, "items": [{"no": 2001, "subs": [{"no": 1}, {"no": 15}, {"no": 28}]}]}]}
        });
        let (id, doc) = article_row_to_es_doc(&row, 42).unwrap();
        assert_eq!(id, "law:1:본칙:1:2:0");
        assert_eq!(doc["jo_label"], "제1조의2");
        assert_eq!(doc["items"], json!(["1.2의1", "1.2의1.가", "1.2의1.거", "1.2의1.허"]));
    }

    #[test]
    fn deleted_paras_items_and_subs_are_not_indexed() {
        let body = json!({
            "code": 1000,
            "title": "목적",
            "text": "제1조(목적) 본문",
            "deleted": false,
            "paras": [
                {
                    "no": 1, "text": "① 살아있는 항", "deleted": false,
                    "items": [
                        {
                            "no": 1000, "text": "1. 살아있는 호",
                            "subs": [
                                {"no": 1, "text": "가. 살아있는 목"},
                                {"no": 2, "text": "나. 삭제 <2020. 1. 1.>"}
                            ]
                        },
                        {
                            "no": 2000, "text": "2. 삭제 <2020. 1. 1.>",
                            "subs": [{"no": 1, "text": "가. 삭제된 호에 딸린 목"}]
                        }
                    ]
                },
                {
                    "no": 2, "text": "② 삭제 <2020. 1. 1.>", "deleted": true,
                    "items": [
                        {
                            "no": 1000, "text": "1. 삭제된 항의 호",
                            "subs": [{"no": 1, "text": "가. 삭제된 항의 목"}]
                        }
                    ]
                },
                {"no": 3, "text": "③ 살아있는 항", "deleted": false, "items": []}
            ]
        });
        let row = json!({
            "mst": "law:1", "law_id": "law:001", "kind": "law", "level": "법률",
            "law_name": "민법", "part": "본칙", "jo": 1, "jo_br": 0, "ord": 0,
            "effective": "2025-01-01", "valid": "[2025-01-01,)",
            "title": "목적", "text": "본문", "body": body
        });
        let (_id, doc) = article_row_to_es_doc(&row, 1).unwrap();
        assert_eq!(doc["paras"], json!([1, 3]), "삭제된 항은 paras에 들어가면 안 됨");
        assert_eq!(
            doc["items"],
            json!(["1.1", "1.1.가"]),
            "삭제된 호·목은 items에 들어가면 안 됨"
        );
    }

    #[test]
    fn deleted_article_does_not_index_paras_or_items() {
        let body = json!({
            "code": 1000, "title": "", "text": "제5조 삭제", "deleted": true,
            "paras": [
                {"no": 1, "text": "① 남아 있는 것처럼 보이는 항", "deleted": false,
                 "items": [{"no": 1000, "text": "1. 호", "subs": []}]}
            ]
        });
        let row = json!({
            "mst": "law:1", "law_id": "law:001", "kind": "law", "level": "법률",
            "law_name": "민법", "part": "본칙", "jo": 5, "jo_br": 0, "ord": 0,
            "effective": "2025-01-01", "valid": "[2025-01-01,)",
            "title": "", "text": "제5조 삭제", "body": body
        });
        let (_id, doc) = article_row_to_es_doc(&row, 1).unwrap();
        assert_eq!(doc["paras"], json!([]));
        assert_eq!(doc["items"], json!([]));
    }
}

//! `db/` 계약 파일 자체를 검사하는 회귀 시험 (#695).
//!
//! PostgreSQL·Elasticsearch 없이도 돌도록 파일을 정적으로 읽어, 계약이 문서·스키마·템플릿에서
//! 서로 어긋나거나 README 가 없는 파일을 가리키는 상태를 잡는다.
//! (#879) 부분 문자열 존재만 보지 않고 주석·달러 인용 본문을 걷어낸 실제 DDL 문장,
//! 제약 본문, 중첩 매핑까지 확인한다.

use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::ES_KEYWORD_MAX_BYTES;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("저장소 루트를 찾지 못함")
}

fn schema_sql() -> String {
    std::fs::read_to_string(repo_root().join("db/schema.sql")).expect("db/schema.sql 읽기 실패")
}

fn template_json() -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(repo_root().join("db/es_index_template.json"))
            .expect("db/es_index_template.json 읽기 실패"),
    )
    .expect("db/es_index_template.json 파싱 실패")
}

/// SQL 주석(`-- ...`, `/* ... */`)을 뺀 SQL. 문자열 리터럴 안의 주석 기호는 건드리지 않는다.
fn strip_sql_comments(sql: &str) -> String {
    let b = sql.as_bytes();
    let len = b.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < len {
        match b[i] {
            b'-' if i + 1 < len && b[i + 1] == b'-' => {
                i += 2;
                while i < len && b[i] != b'\n' {
                    i += 1;
                }
                out.push('\n');
            }
            b'/' if i + 1 < len && b[i + 1] == b'*' => {
                i += 2;
                let mut depth = 1usize;
                while i < len && depth > 0 {
                    if i + 1 < len && b[i] == b'/' && b[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if i + 1 < len && b[i] == b'*' && b[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                out.push(' ');
            }
            b'\'' => {
                out.push('\'');
                i += 1;
                while i < len {
                    if b[i] == b'\\' && i + 1 < len {
                        out.push('\\');
                        let ch_len = sql[i + 1..].chars().next().map_or(1, char::len_utf8);
                        out.push_str(&sql[i + 1..i + 1 + ch_len]);
                        i += 1 + ch_len;
                    } else if b[i] == b'\'' {
                        out.push('\'');
                        i += 1;
                        if i < len && b[i] == b'\'' {
                            out.push('\'');
                            i += 1;
                        } else {
                            break;
                        }
                    } else {
                        let ch_len = sql[i..].chars().next().map_or(1, char::len_utf8);
                        out.push_str(&sql[i..i + ch_len]);
                        i += ch_len;
                    }
                }
            }
            b'"' => {
                out.push('"');
                i += 1;
                while i < len {
                    if b[i] == b'"' {
                        out.push('"');
                        i += 1;
                        if i < len && b[i] == b'"' {
                            out.push('"');
                            i += 1;
                        } else {
                            break;
                        }
                    } else {
                        let ch_len = sql[i..].chars().next().map_or(1, char::len_utf8);
                        out.push_str(&sql[i..i + ch_len]);
                        i += ch_len;
                    }
                }
            }
            b'$' => {
                // 달러 인용 태그 찾기
                let mut j = i + 1;
                let mut ok = false;
                if j < len && b[j] == b'$' {
                    ok = true;
                    j += 1;
                } else {
                    while j < len && ((b[j] as char).is_ascii_alphanumeric() || b[j] == b'_') {
                        j += 1;
                    }
                    if j < len && b[j] == b'$' && j > i + 1 {
                        ok = true;
                        j += 1;
                    }
                }
                if ok {
                    let tag = &b[i..j];
                    out.push_str(&sql[i..j]);
                    i = j;
                    while i < len {
                        if i + tag.len() <= len && &b[i..i + tag.len()] == tag {
                            out.push_str(&sql[i..i + tag.len()]);
                            i += tag.len();
                            break;
                        }
                        let ch_len = sql[i..].chars().next().map_or(1, char::len_utf8);
                        out.push_str(&sql[i..i + ch_len]);
                        i += ch_len;
                    }
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            _ => {
                let ch_len = sql[i..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&sql[i..i + ch_len]);
                i += ch_len;
            }
        }
    }
    out
}

/// 주석을 뺀 뒤 달러 인용 본문(함수·DO 블록)을 공백으로 바꾼 SQL.
/// 표·제약·색인 같은 최상위 DDL 만 검사할 때 쓴다.
fn strip_dollar_quoted_bodies(sql: &str) -> String {
    let b = sql.as_bytes();
    let len = b.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < len {
        if b[i] == b'$' {
            let mut j = i + 1;
            let mut ok = false;
            if j < len && b[j] == b'$' {
                ok = true;
                j += 1;
            } else {
                while j < len && ((b[j] as char).is_ascii_alphanumeric() || b[j] == b'_') {
                    j += 1;
                }
                if j < len && b[j] == b'$' && j > i + 1 {
                    ok = true;
                    j += 1;
                }
            }
            if ok {
                let tag = &b[i..j];
                out.push_str(&sql[i..j]);
                out.push(' ');
                i = j;
                while i < len {
                    if i + tag.len() <= len && &b[i..i + tag.len()] == tag {
                        out.push(' ');
                        out.push_str(&sql[i..i + tag.len()]);
                        i += tag.len();
                        break;
                    }
                    i += 1;
                }
                continue;
            }
        }
        let ch_len = sql[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&sql[i..i + ch_len]);
        i += ch_len;
    }
    out
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `CREATE TABLE ... public.name ( ... );` 본문을 추출한다.
fn table_definition(sql: &str, table: &str) -> Option<String> {
    let re = Regex::new(&format!(
        r"(?is)create\s+table\s+(?:if\s+not\s+exists\s+)?public\.{}\s*\(",
        regex::escape(table)
    ))
    .unwrap();
    let m = re.find(sql)?;
    let rest = &sql[m.end()..];
    // 괄호 짇 맞추기
    let mut depth = 1usize;
    let mut end = None;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }
    let end = end?;
    Some(rest[..end].to_string())
}

fn constraint_clause<'a>(top_level: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("CONSTRAINT {name}");
    let mut start_search = 0usize;
    while let Some(rel) = top_level[start_search..].find(&needle) {
        let idx = start_search + rel;
        let after = idx + needle.len();
        // 이름이 접두어로만 겹치는 경우(예: foo 와 foo_bar)를 거른다.
        let next_ok = top_level[after..]
            .chars()
            .next()
            .map_or(true, |c| c.is_whitespace() || c == '(');
        if !next_ok {
            start_search = after;
            continue;
        }
        let rest = &top_level[after..];
        let end = rest
            .find(", CONSTRAINT ")
            .into_iter()
            .chain(rest.find("\n);"))
            .chain(rest.find(");"))
            .min()
            .unwrap_or(rest.len().min(2000))
            .min(rest.len());
        return Some(&rest[..end]);
    }
    None
}

fn readme_paths(readme: &str) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    for token in readme.split(|c: char| {
        c.is_whitespace() || matches!(c, '`' | '|' | ',' | ';' | '"' | '\'' | '<' | '>')
    }) {
        let idx = [token.find("db/"), token.find("rust/")]
            .into_iter()
            .flatten()
            .min();
        let Some(idx) = idx else { continue };
        let p = token[idx..].trim_end_matches(|c: char| {
            matches!(
                c,
                ')' | ']' | '}' | '.' | ':' | ',' | ';' | '`' | '"' | '\''
            )
        });
        if !p.is_empty() {
            paths.insert(p.to_string());
        }
    }
    paths
}

#[test]
fn readme_only_points_at_files_that_exist() {
    let root = repo_root();
    let readme =
        std::fs::read_to_string(root.join("db/README.md")).expect("db/README.md 읽기 실패");
    // 링크 문법(`[문서](db/...)`)·`./db/...`·디렉터리(`db/.../`) 표기도 경로로 읽고,
    // 같은 경로를 반복해 검사 수를 채울 수 없도록 고유 경로 집합으로 센다 (#879).
    let paths = readme_paths(&readme);
    for path in &paths {
        assert!(
            root.join(path).exists(),
            "db/README.md 가 없는 경로를 가리킴: {path}"
        );
    }
    assert!(
        paths.len() >= 4,
        "README 에서 검사한 고유 경로가 너무 적음({})",
        paths.len()
    );
    // 없어진 파이썬 구현을 실행 예로 남기지 않는다.
    for gone in [
        "pg_client.py",
        "loader.py",
        "backup_verify.py",
        "es_userdict.py",
        "es_index.py",
        "es_sync.py",
    ] {
        assert!(
            !readme.contains(&format!("db/{gone}")),
            "db/README.md 가 없는 파이썬 파일을 가리킴: db/{gone}"
        );
    }
    // 사용자 사전 설치 단계(nori user_dictionary 경로)가 README 에 있어야 한다.
    assert!(
        readme.contains("klaw/userdict_ko.txt"),
        "db/README.md 에 nori 사용자 사전 설치 경로가 없음"
    );
}

#[test]
fn schema_is_versioned_and_apply_is_not_silently_idempotent() {
    let sql = strip_sql_comments(&schema_sql());
    let top = strip_dollar_quoted_bodies(&sql);
    assert!(
        sql.contains("CREATE TABLE IF NOT EXISTS public.schema_meta"),
        "스키마 버전 표가 없음"
    );
    assert!(
        sql.contains("RAISE EXCEPTION '스키마 구조가 버전 2 와 다릅니다"),
        "적용 후 구조 대조 실패를 오류로 내지 않음"
    );
    assert!(
        sql.contains("버전 표가 없는 기존 DB 입니다"),
        "버전 표 없는 옛 DB 재적용을 거부하지 않음"
    );
    assert!(
        sql.contains("cur_ver > 2") && sql.contains("cur_ver < 2"),
        "더 새/더 오래된 스키마 버전을 구분해 거부하지 않음"
    );
    // 표·색인 이름은 모두 스키마로 한정하고 IF NOT EXISTS 로 재적용 가능해야 한다.
    // 대소문자와 UNIQUE INDEX, IF NOT EXISTS 없는 CREATE 도 빠짐없이 잡는다 (#879).
    let re_table = Regex::new(r"(?i)\bcreate\s+table\s+(if\s+not\s+exists\s+)?([^\s(]+)").unwrap();
    let mut table_count = 0usize;
    for cap in re_table.captures_iter(&top) {
        table_count += 1;
        let name = cap.get(2).unwrap().as_str();
        assert!(
            cap.get(1).is_some(),
            "CREATE TABLE 에 IF NOT EXISTS 가 없음: {name}"
        );
        assert!(
            name.starts_with("public."),
            "스키마로 한정되지 않은 CREATE TABLE: {name}"
        );
    }
    assert!(table_count >= 7, "CREATE TABLE 이 너무 적음: {table_count}");

    let re_idx = Regex::new(
        r"(?i)\bcreate\s+(unique\s+)?index\s+(if\s+not\s+exists\s+)?([^\s(]+)\s+on\s+([^\s(]+)",
    )
    .unwrap();
    let mut index_count = 0usize;
    for cap in re_idx.captures_iter(&top) {
        index_count += 1;
        let name = cap.get(3).unwrap().as_str();
        let target = cap.get(4).unwrap().as_str();
        assert!(
            cap.get(2).is_some(),
            "CREATE INDEX 에 IF NOT EXISTS 가 없음: {name}"
        );
        assert!(
            target.starts_with("public."),
            "스키마로 한정되지 않은 CREATE INDEX: {name} ON {target}"
        );
    }
    assert!(index_count >= 4, "CREATE INDEX 가 너무 적음: {index_count}");
}

#[test]
fn schema_rejects_empty_ranges_negative_numbers_and_unlogged_failures() {
    let sql = strip_sql_comments(&schema_sql());
    let top = strip_dollar_quoted_bodies(&sql);
    let collapsed = collapse_ws(&top);
    // 제약 이름만 있고 본문이 `CHECK (true)` 인 경우를 잡도록 실제 제약 절 안의
    // 조건까지 확인한다 (#879).
    let expectations: &[(&str, &[&str])] = &[
        (
            "law_version_valid_bounded",
            &["CHECK (NOT isempty(valid)", "NOT lower_inf(valid)"],
        ),
        (
            "article_valid_bounded",
            &["CHECK (NOT isempty(valid)", "NOT lower_inf(valid)"],
        ),
        (
            "law_version_valid_matches_effective",
            &["CHECK (lower(valid) = effective)"],
        ),
        ("article_jo_nonneg", &["CHECK (jo >= 0)"]),
        ("article_jo_br_nonneg", &["CHECK (jo_br >= 0)"]),
        ("article_ord_nonneg", &["CHECK (ord >= 0)"]),
        ("sync_state_last_seq_nonneg", &["CHECK (last_seq >= 0)"]),
        (
            "load_log_status_matches_finish",
            &[
                "status = 'running'",
                "finished_at IS NULL",
                "finished_at IS NOT NULL",
            ],
        ),
        (
            "load_log_finished_after_started",
            &["finished_at IS NULL OR finished_at >= started_at"],
        ),
        ("load_log_kinds_nonempty", &["cardinality(kinds) >= 1"]),
        (
            "load_log_counts_nonneg",
            &[
                "files_loaded >= 0",
                "laws_loaded >= 0",
                "articles_loaded >= 0",
                "dup_articles >= 0",
            ],
        ),
        ("raw_doc_hash_sha256", &["CHECK (hash ~ '^[0-9a-f]{64}$')"]),
    ];
    for (name, needles) in expectations {
        let clause = constraint_clause(&collapsed, name)
            .unwrap_or_else(|| panic!("스키마 계약 누락: CONSTRAINT {name}"));
        assert!(
            clause.contains("CHECK"),
            "제약 {name} 에 CHECK 가 없음: {clause}"
        );
        for needle in *needles {
            assert!(
                clause.contains(needle),
                "제약 {name} 의 CHECK 본문에 {needle:?} 가 없음: {clause}"
            );
        }
    }
}

#[test]
fn outbox_contract_is_serialized_monotonic_and_prunable() {
    let sql = strip_sql_comments(&schema_sql());
    assert!(
        sql.contains("CREATE OR REPLACE FUNCTION public.klaw_outbox_write_lock()"),
        "outbox 쓰기 직렬화 잠금 함수가 없음"
    );
    assert!(
        sql.contains("CREATE OR REPLACE FUNCTION public.klaw_outbox_start_seq()"),
        "재색인 시작 워터마크 함수가 없음"
    );
    // 함수 이름이 아니라 실제 본문에 계약 문장이 있어야 한다.
    let start_pos = sql
        .find("CREATE OR REPLACE FUNCTION public.klaw_outbox_prune")
        .expect("klaw_outbox_prune 함수가 없음");
    let after_start = start_pos + 1;
    let end_pos = sql[after_start..]
        .find("CREATE OR REPLACE FUNCTION")
        .map(|rel| after_start + rel)
        .unwrap_or(sql.len());
    let prune_body = &sql[start_pos..end_pos];
    assert!(
        prune_body.contains("DELETE FROM public.es_outbox WHERE seq <= v_up_to;"),
        "처리된 outbox 정리 경로가 함수 본문에 없음"
    );
    assert!(
        prune_body.contains("SELECT min(last_seq) INTO v_up_to FROM public.sync_state;"),
        "여러 consumer 를 고려한 정리 지점 계산이 함수 본문에 없음"
    );
}

#[test]
fn raw_doc_identity_includes_kind_and_mst_owner_is_guarded() {
    let sql = strip_sql_comments(&schema_sql());
    let top = strip_dollar_quoted_bodies(&sql);
    let raw_doc = collapse_ws(&table_definition(&top, "raw_doc").expect("raw_doc 표가 없음"));
    assert!(
        raw_doc.contains("PRIMARY KEY (hash, kind)"),
        "raw_doc 키가 내용 해시 하나뿐임(#695 재발)"
    );
    let law_version =
        collapse_ws(&table_definition(&top, "law_version").expect("law_version 표가 없음"));
    assert!(
        law_version.contains("CONSTRAINT law_version_law_kind_fkey FOREIGN KEY (law_id, raw_kind)"),
        "판본의 law_id 와 원문 kind 정합 외래 키가 없음"
    );
    let trigger_re = Regex::new(
        r"(?is)create\s+trigger\s+law_version_mst_guard\s+.*?\bon\s+public\.law_version\b",
    )
    .unwrap();
    assert!(
        trigger_re.is_match(&top),
        "판본 소속 변경(mst 충돌) 가드 트리거가 없음"
    );
}

fn collect_keyword_paths<'a>(path: &str, v: &'a Value, out: &mut Vec<(String, &'a Value)>) {
    match v {
        Value::Object(obj) => {
            if obj.get("type").and_then(Value::as_str) == Some("keyword") {
                out.push((path.to_string(), v));
            }
            for (k, child) in obj {
                let child_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                collect_keyword_paths(&child_path, child, out);
            }
        }
        Value::Array(arr) => {
            for (i, child) in arr.iter().enumerate() {
                collect_keyword_paths(&format!("{path}[{i}]"), child, out);
            }
        }
        _ => {}
    }
}

#[test]
fn template_keyword_limit_matches_schema_and_loader_constant() {
    let tpl = template_json();
    let mappings = &tpl["mappings"];
    let mut keyword_nodes = Vec::new();
    collect_keyword_paths("mappings", mappings, &mut keyword_nodes);
    assert!(
        keyword_nodes.len() >= 6,
        "keyword 필드가 너무 적음: {keyword_nodes:?}"
    );
    for (path, node) in &keyword_nodes {
        assert_eq!(
            node["ignore_above"].as_u64(),
            Some(ES_KEYWORD_MAX_BYTES as u64),
            "keyword 필드 {path} 의 ignore_above 가 적재기 상한({ES_KEYWORD_MAX_BYTES})과 다름"
        );
    }
    // 스키마도 같은 상한으로 길이를 막아야 한다(넘는 값은 색인되지 않아 식별이 깨진다).
    // 문자열 존재만 보지 않고 실제 octet_length CHECK 제약의 상한 값을 확인한다 (#879).
    let sql = strip_sql_comments(&schema_sql());
    let top = strip_dollar_quoted_bodies(&sql);
    let resolved = collapse_ws(&top);
    let re =
        Regex::new(r"(?i)octet_length\(([a-z_][a-z_0-9]*)\)\s+BETWEEN\s+1\s+AND\s+(\d+)").unwrap();
    let mut upper_by_col: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for cap in re.captures_iter(&resolved) {
        let col = cap.get(1).unwrap().as_str().to_ascii_lowercase();
        let upper: u64 = cap.get(2).unwrap().as_str().parse().unwrap();
        upper_by_col.entry(col).or_default().push(upper);
    }
    assert!(
        !upper_by_col.is_empty(),
        "스키마에 octet_length 길이 CHECK 가 없음"
    );
    for (col, uppers) in &upper_by_col {
        for upper in uppers {
            assert_eq!(
                *upper, ES_KEYWORD_MAX_BYTES as u64,
                "스키마 {col} 길이 상한이 적재기 상한({ES_KEYWORD_MAX_BYTES})과 다름"
            );
        }
    }
    for required in ["law_id", "level", "mst", "part"] {
        assert!(
            upper_by_col.contains_key(required),
            "keyword 열 {required} 의 octet_length CHECK 가 없음"
        );
    }
}

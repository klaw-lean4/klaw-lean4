//! `db/` 계약 파일 자체를 검사하는 회귀 시험 (#695).
//!
//! PostgreSQL·Elasticsearch 없이도 돌도록 파일을 정적으로 읽어, 계약이 문서·스키마·템플릿에서
//! 서로 어긋나거나 README 가 없는 파일을 가리키는 상태를 잡는다.

use serde_json::Value;
use std::collections::BTreeSet;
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

#[test]
fn readme_only_points_at_files_that_exist() {
    let root = repo_root();
    let readme = std::fs::read_to_string(root.join("db/README.md")).expect("db/README.md 읽기 실패");
    // README 의 코드 블록·구성 표에 나오는 db/ 경로와 rust/ 하위 경로가 실제로 있어야 한다.
    let mut checked = 0usize;
    for token in readme.split(|c: char| c.is_whitespace() || c == '`' || c == '|' || c == ',') {
        let t = token.trim();
        if !(t.starts_with("db/") || t.starts_with("rust/")) {
            continue;
        }
        let path = t.trim_end_matches(['.', ')', ':']);
        if path.is_empty() || path.ends_with('/') {
            continue;
        }
        assert!(
            root.join(path).exists(),
            "db/README.md 가 없는 경로를 가리킴: {path}"
        );
        checked += 1;
    }
    assert!(checked >= 4, "README 에서 검사한 경로가 너무 적음({checked})");
    // 없어진 파이썬 구현을 실행 예로 남기지 않는다.
    for gone in ["pg_client.py", "loader.py", "backup_verify.py", "es_userdict.py", "es_index.py", "es_sync.py"] {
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
    let sql = schema_sql();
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
    // 표 이름은 모두 스키마로 한정한다(적용 세션의 search_path 에 좌우되지 않게).
    for (idx, _) in sql.match_indices("CREATE TABLE IF NOT EXISTS ") {
        let rest = &sql[idx + "CREATE TABLE IF NOT EXISTS ".len()..];
        assert!(
            rest.starts_with("public."),
            "스키마로 한정되지 않은 CREATE TABLE: {}",
            &rest[..rest.len().min(40)]
        );
    }
    for (idx, _) in sql.match_indices("CREATE INDEX IF NOT EXISTS idx_") {
        let rest = &sql[idx + "CREATE INDEX IF NOT EXISTS ".len()..];
        let after_name = rest.split_once(' ').map(|(_, r)| r).unwrap_or("");
        assert!(
            after_name.trim_start().starts_with("ON public."),
            "스키마로 한정되지 않은 CREATE INDEX: {rest}"
        );
    }
}

#[test]
fn schema_rejects_empty_ranges_negative_numbers_and_unlogged_failures() {
    let sql = schema_sql();
    for needle in [
        "CONSTRAINT law_version_valid_bounded CHECK (NOT isempty(valid) AND NOT lower_inf(valid))",
        "CONSTRAINT article_valid_bounded CHECK (NOT isempty(valid) AND NOT lower_inf(valid))",
        "CONSTRAINT law_version_valid_matches_effective CHECK (lower(valid) = effective)",
        "CONSTRAINT article_jo_nonneg CHECK (jo >= 0)",
        "CONSTRAINT article_jo_br_nonneg CHECK (jo_br >= 0)",
        "CONSTRAINT article_ord_nonneg CHECK (ord >= 0)",
        "CONSTRAINT sync_state_last_seq_nonneg CHECK (last_seq >= 0)",
        "CONSTRAINT load_log_status_matches_finish",
        "CONSTRAINT load_log_finished_after_started",
        "CONSTRAINT load_log_kinds_nonempty CHECK (cardinality(kinds) >= 1)",
        "CONSTRAINT load_log_counts_nonneg",
        "CONSTRAINT raw_doc_hash_sha256 CHECK (hash ~ '^[0-9a-f]{64}$')",
    ] {
        assert!(sql.contains(needle), "스키마 계약 누락: {needle}");
    }
}

#[test]
fn outbox_contract_is_serialized_monotonic_and_prunable() {
    let sql = schema_sql();
    assert!(
        sql.contains("CREATE OR REPLACE FUNCTION public.klaw_outbox_write_lock()"),
        "outbox 쓰기 직렬화 잠금 함수가 없음"
    );
    assert!(
        sql.contains("CREATE OR REPLACE FUNCTION public.klaw_outbox_start_seq()"),
        "재색인 시작 워터마크 함수가 없음"
    );
    assert!(
        sql.contains("DELETE FROM public.es_outbox WHERE seq <= v_up_to;"),
        "처리된 outbox 정리 경로가 없음"
    );
    assert!(
        sql.contains("SELECT min(last_seq) INTO v_up_to FROM public.sync_state;"),
        "여러 consumer 를 고려한 정리 지점 계산이 없음"
    );
}

#[test]
fn raw_doc_identity_includes_kind_and_mst_owner_is_guarded() {
    let sql = schema_sql();
    assert!(
        sql.contains("PRIMARY KEY (hash, kind)"),
        "raw_doc 키가 내용 해시 하나뿐임(#695 재발)"
    );
    assert!(
        sql.contains("CONSTRAINT law_version_law_kind_fkey FOREIGN KEY (law_id, raw_kind)"),
        "판본의 law_id 와 원문 kind 정합 외래 키가 없음"
    );
    assert!(
        sql.contains("CREATE TRIGGER law_version_mst_guard"),
        "판본 소속 변경(mst 충돌) 가드 트리거가 없음"
    );
}

#[test]
fn template_keyword_limit_matches_schema_and_loader_constant() {
    let tpl = template_json();
    let props = &tpl["mappings"]["properties"];
    let keyword_fields: BTreeSet<&str> = props
        .as_object()
        .expect("mappings.properties 없음")
        .iter()
        .filter(|(_, v)| v["type"] == "keyword")
        .map(|(k, _)| k.as_str())
        .collect();
    assert!(keyword_fields.len() >= 6, "keyword 필드가 너무 적음: {keyword_fields:?}");
    for field in keyword_fields {
        assert_eq!(
            props[field]["ignore_above"].as_u64(),
            Some(ES_KEYWORD_MAX_BYTES as u64),
            "keyword 필드 {field} 의 ignore_above 가 적재기 상한({ES_KEYWORD_MAX_BYTES})과 다름"
        );
    }
    // 스키마도 같은 상한으로 길이를 막아야 한다(넘는 값은 색인되지 않아 식별이 깨진다).
    let sql = schema_sql();
    assert!(
        sql.contains(&format!("BETWEEN 1 AND {ES_KEYWORD_MAX_BYTES}")),
        "스키마에 keyword 길이 상한({ES_KEYWORD_MAX_BYTES}) CHECK 가 없음"
    );
}

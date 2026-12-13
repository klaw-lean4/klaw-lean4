//! `klaw-kb` 통합 테스트: 목 HTTP 서버 + 저장/이어받기 + 결정적 게이트 + `ksem-front` 연동 (#368).
use klaw_kb::client::{
    parse_dlytrm, parse_lstrm_ai, parse_term_relations, KbClient,
};
use klaw_kb::gate::run_gate;
use klaw_kb::model::{
    FailureRecord, LegalTerm, TermRelation, REL_ANTONYM, REL_HYPERNYM, REL_HYPONYM, REL_RELATED,
    REL_SYNONYM,
};
use klaw_kb::store::KbStore;
use ksem_front::kterm::TermTable;
use ksem_front::{analyze_item_with_table, analyze_text_with_table};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

fn spawn_mock_server(max_requests: usize) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("목 서버 바인드 실패");
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/DRF");
    let dly_calls = Arc::new(AtomicUsize::new(0));
    let dly_calls_c = Arc::clone(&dly_calls);

    let handle = thread::spawn(move || {
        for _ in 0..max_requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("");

            let (status, content_type, body) = if path.contains("target=lstrmAI") {
                // 단일 객체 JSON 응답(law.go.kr 특유 형식)
                (
                    "200 OK",
                    "application/json; charset=utf-8",
                    r#"{"LsTrmSearch":{"검색결과개수":"1","법령용어":{"법령용어 id":"1001","법령용어명":"분할","동음이의어 존재여부":"N","비고":""}}}"#.to_string(),
                )
            } else if path.contains("target=dlytrmRlt") {
                let c = dly_calls_c.fetch_add(1, Ordering::SeqCst);
                if c == 0 {
                    // 1회차 429 응답으로 백오프 재시도 경로 검증
                    ("429 Too Many Requests", "text/plain", "rate limited OC=SECRET_TEST_KEY".to_string())
                } else {
                    (
                        "200 OK",
                        "application/json; charset=utf-8",
                        r#"{"DlytrmRltService":{"일상용어명":"쪼개어","연계용어":[{"연계용어 id":"2001","법령용어명":"분할","용어관계코드":"140301","용어관계":"동의어","비고":""},{"연계용어 id":"2002","법령용어명":"합병","용어관계코드":"140302","용어관계":"반의어","비고":""}]}}"#.to_string(),
                    )
                }
            } else if path.contains("target=dlytrm") {
                // XML 폴백 검증
                (
                    "200 OK",
                    "application/xml; charset=utf-8",
                    r#"<?xml version="1.0" encoding="UTF-8"?><DlytrmSearch><검색결과개수>1</검색결과개수><일상용어><일상용어명>쪼개어</일상용어명><출처>국립국어원</출처></일상용어></DlytrmSearch>"#.to_string(),
                )
            } else if path.contains("target=lstrmRlt") {
                (
                    "200 OK",
                    "application/json; charset=utf-8",
                    r#"{"LstrmRltService":{"법령용어명":"분할","연계용어":{"연계용어 id":"3001","일상용어명":"쪼개어","용어관계코드":"140301","용어관계":"동의어","비고":""}}}"#.to_string(),
                )
            } else {
                ("404 Not Found", "text/plain", "not found".to_string())
            };

            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    (base_url, handle)
}

#[test]
fn client_parses_single_object_array_and_xml_with_retry_and_redaction() {
    // lstrmAI(1) + dlytrm(1) + dlytrmRlt(429 + 200 = 2) + lstrmRlt(1) = 5 요청
    let (base_url, handle) = spawn_mock_server(5);
    let mut client = KbClient::new(&base_url, "SECRET_TEST_KEY".to_string(), 100.0, 5);

    assert_eq!(
        client.redact("err OC=SECRET_TEST_KEY failed"),
        "err OC=<REDACTED> failed"
    );

    let (terms, total) = client.fetch_lstrm_ai("분할", 1, 10).expect("lstrmAI 실패");
    assert_eq!(total, 1);
    assert_eq!(terms.len(), 1);
    assert_eq!(terms[0].name, "분할");
    assert!(!terms[0].homonym);

    let (dailies, dtotal) = client.fetch_dlytrm("쪼개어", 1, 10).expect("dlytrm XML 실패");
    assert_eq!(dtotal, 1);
    assert_eq!(dailies[0].name, "쪼개어");

    // 1회 429 후 자동 재시도 성공
    let drels = client.fetch_dlytrm_rlt("쪼개어").expect("dlytrmRlt 재시도 실패");
    assert_eq!(drels.len(), 2);
    assert_eq!(drels[0].rel_cd, REL_SYNONYM);
    assert_eq!(drels[1].rel_cd, REL_ANTONYM);

    let lrels = client.fetch_lstrm_rlt("분할").expect("lstrmRlt 실패");
    assert_eq!(lrels.len(), 1);
    assert_eq!(lrels[0].daily_term, "쪼개어");

    handle.join().unwrap();
}

#[test]
fn gate_accepts_safe_rules_and_rejects_unsafe_relations() {
    let legal_terms = vec![
        LegalTerm {
            term_id: "1".into(),
            name: "분할".into(),
            homonym: false,
            note: String::new(),
            term_rel_link: String::new(),
            article_rel_link: String::new(),
        },
        LegalTerm {
            term_id: "2".into(),
            name: "상호".into(),
            homonym: true, // 동음이의어 -> 자동 채택 금지
            note: "동음이의어".into(),
            term_rel_link: String::new(),
            article_rel_link: String::new(),
        },
    ];

    let relations = vec![
        // 안전한 동의어 1:1 매핑 -> 채택 기대
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "쪼개거나".into(),
            legal_term: "분할".into(),
            rel_id: "s1".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: false,
            note: String::new(),
        },
        // 반의어/상위어/하위어/연관어 -> 모두 거부 기대
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "합치거나".into(),
            legal_term: "분할".into(),
            rel_id: "a1".into(),
            rel_cd: REL_ANTONYM.into(),
            rel_name: "반의어".into(),
            homonym: false,
            note: String::new(),
        },
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "상위어하거나".into(),
            legal_term: "분할".into(),
            rel_id: "h1".into(),
            rel_cd: REL_HYPERNYM.into(),
            rel_name: "상위어".into(),
            homonym: false,
            note: String::new(),
        },
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "하위어하거나".into(),
            legal_term: "분할".into(),
            rel_id: "h2".into(),
            rel_cd: REL_HYPONYM.into(),
            rel_name: "하위어".into(),
            homonym: false,
            note: String::new(),
        },
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "연관어하거나".into(),
            legal_term: "분할".into(),
            rel_id: "r1".into(),
            rel_cd: REL_RELATED.into(),
            rel_name: "연관어".into(),
            homonym: false,
            note: String::new(),
        },
        // 1:N 모호한 동의어 매핑 -> 둘 다 거부 기대
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "애매하거나".into(),
            legal_term: "분할".into(),
            rel_id: "m1".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: false,
            note: String::new(),
        },
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "애매하거나".into(),
            legal_term: "합병".into(),
            rel_id: "m2".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: false,
            note: String::new(),
        },
        // 부정 포함 치환 -> 거부 기대
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "아니하거나".into(),
            legal_term: "분할".into(),
            rel_id: "n1".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: false,
            note: String::new(),
        },
    ];

    let failures = vec![
        FailureRecord {
            text: "주식의 분할 또는 병합".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "분할".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 1000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "상호 또는 대표자의 변경".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "상호".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 2000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "주식의 쪼개거나 또는 병합".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "쪼개거나".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 3000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "주식의 합치거나 또는 병합".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "합치거나".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 4000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "상위어하거나 또는 병합".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "상위어하거나".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 5000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "하위어하거나 또는 병합".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "하위어하거나".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 6000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "연관어하거나 또는 병합".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "연관어하거나".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 7000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "애매하거나 또는 병합".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "애매하거나".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 8000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "아니하거나 또는 병합".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "아니하거나".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 9000,
            unit: "item".into(),
        },
    ];

    let (table, verdicts) = run_gate(&legal_terms, &relations, &failures, 2);

    assert_eq!(table.nouns.len(), 1);
    assert_eq!(table.nouns[0].noun, "분할");
    assert_eq!(table.substitutions.len(), 1, "verdicts: {verdicts:?}");
    assert_eq!(table.substitutions[0].find, "쪼개거나");
    assert_eq!(table.substitutions[0].to, "분할");

    // 동음이의어, 비동의어, 1:N, 부정 포함은 모두 거부되었는지 확인
    for denied in [
        "N:상호",
        "S:합치거나->분할",
        "S:상위어하거나->분할",
        "S:하위어하거나->분할",
        "S:연관어하거나->분할",
        "S:애매하거나->분할",
        "S:애매하거나->합병",
        "S:아니하거나->분할",
    ] {
        let v = verdicts.iter().find(|v| v.rule == denied).expect(denied);
        assert!(!v.ok, "거부되어야 하는 규칙이 통과함: {denied}");
    }

    // 생성된 JSON을 `ksem_front::kterm::TermTable`로 로드해 실제 파싱 복구 및 불변성 확인
    let json = serde_json::to_string_pretty(&table).unwrap();
    let loaded = TermTable::from_json(&json).unwrap();
    let empty = TermTable::empty();

    assert!(!analyze_item_with_table("주식의 쪼개거나 또는 병합", &empty).0);
    assert!(analyze_item_with_table("주식의 쪼개거나 또는 병합", &loaded).0);

    let ok_before = analyze_text_with_table("사업자는 신고하여야 한다.", false, &empty);
    let ok_after = analyze_text_with_table("사업자는 신고하여야 한다.", false, &loaded);
    let mut sb1 = String::new();
    let mut sb2 = String::new();
    ok_before[0].dumps(&mut sb1);
    ok_after[0].dumps(&mut sb2);
    assert_eq!(sb1, sb2, "이미 파싱되던 문장은 불변이어야 함");
}

#[test]
fn store_persists_and_resumes_sorted() {
    let dir = std::env::temp_dir().join(format!("klaw-kb-store-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = KbStore::open(&dir).unwrap();
    let (terms, _) = parse_lstrm_ai(
        r#"{"검색결과개수":2,"법령용어":[{"법령용어 id":"2","법령용어명":"상호","동음이의어 존재여부":"N"},{"법령용어 id":"1","법령용어명":"분할","동음이의어 존재여부":"N"}]}"#,
    )
    .unwrap();
    store.append_jsonl("lstrm_ai.jsonl", &terms).unwrap();
    store.mark_done("lstrmAI", "분할", 2).unwrap();
    store.write_manifest().unwrap();

    let done = store.load_done();
    assert!(done.contains(&("lstrmAI".into(), "분할".into())));
    let loaded = store.read_lstrm_ai();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].term_id, "1");
    assert_eq!(loaded[1].term_id, "2");

    let (d, _) = parse_dlytrm(r#"{"일상용어":{"일상용어명":"민원","출처":"표준국어대사전"}}"#).unwrap();
    assert_eq!(d[0].name, "민원");
    let r = parse_term_relations(
        r#"{"일상용어명":"민원","연계용어":{"연계용어 id":"10","법령용어명":"민원사무","용어관계코드":"140301","용어관계":"동의어"}}"#,
        "dlytrmRlt",
        "민원",
    )
    .unwrap();
    assert_eq!(r[0].legal_term, "민원사무");

    let _ = std::fs::remove_dir_all(&dir);
}

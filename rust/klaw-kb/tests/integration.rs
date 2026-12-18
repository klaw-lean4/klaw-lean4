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
    let mut client =
        KbClient::new(&base_url, "SECRET_TEST_KEY".to_string(), 100.0, 5).unwrap();

    assert_eq!(
        client.redact("err OC=SECRET_TEST_KEY failed"),
        "err OC=<REDACTED> failed"
    );

    let page = client.fetch_lstrm_ai("분할", 1, 10).expect("lstrmAI 실패");
    assert_eq!(page.total, 1);
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].name, "분할");
    assert!(!page.items[0].homonym);

    let dpage = client.fetch_dlytrm("쪼개어", 1, 10).expect("dlytrm XML 실패");
    assert_eq!(dpage.total, 1);
    assert_eq!(dpage.items[0].name, "쪼개어");

    // 1회 429 후 자동 재시도 성공
    let drels = client.fetch_dlytrm_rlt("쪼개어").expect("dlytrmRlt 재시도 실패");
    assert_eq!(drels.items.len(), 2);
    assert_eq!(drels.items[0].rel_cd, REL_SYNONYM);
    assert_eq!(drels.items[1].rel_cd, REL_ANTONYM);

    let lrels = client.fetch_lstrm_rlt("분할").expect("lstrmRlt 실패");
    assert_eq!(lrels.items.len(), 1);
    assert_eq!(lrels.items[0].daily_term, "쪼개어");

    handle.join().unwrap();
}

#[test]
fn gate_accepts_safe_rules_and_rejects_unsafe_relations() {
    let legal_terms = vec![
        LegalTerm {
            term_id: "1".into(),
            name: "적극".into(),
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
            text: "적극 또는 소극의 요건".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "적극".into(),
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
    assert_eq!(table.nouns[0].noun, "적극");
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
    let terms_page = parse_lstrm_ai(
        r#"{"검색결과개수":2,"법령용어":[{"법령용어 id":"2","법령용어명":"상호","동음이의어 존재여부":"N"},{"법령용어 id":"1","법령용어명":"분할","동음이의어 존재여부":"N"}]}"#,
    )
    .unwrap();
    store
        .append_jsonl("lstrm_ai.jsonl", &terms_page.items)
        .unwrap();
    store.mark_done("lstrmAI", "분할", 2).unwrap();
    store.write_manifest().unwrap();

    let done = store.load_done();
    assert!(done.contains(&("lstrmAI".into(), "분할".into())));
    let loaded = store.read_lstrm_ai().unwrap();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].term_id, "1");
    assert_eq!(loaded[1].term_id, "2");

    let d = parse_dlytrm(r#"{"일상용어":{"일상용어명":"민원","출처":"표준국어대사전"}}"#).unwrap();
    assert_eq!(d.items[0].name, "민원");
    let r = parse_term_relations(
        r#"{"일상용어명":"민원","연계용어":{"연계용어 id":"10","법령용어명":"민원사무","용어관계코드":"140301","용어관계":"동의어"}}"#,
        "dlytrmRlt",
        "민원",
    )
    .unwrap();
    assert_eq!(r.items[0].legal_term, "민원사무");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn homonym_order_independence_jejo_term_source_binding_and_cache_isolation() {
    use klaw_kb::extract::{extract_failures, load_or_extract_failures};
    use klaw_kb::gate::validate_sub;

    // 1) '제조'·'조제'·'규제사항'·'공제사항'·'국제사절'·'제사장' 등 정상 용어가 조문 인용으로 오판되지 않아야 함 (#612)
    assert_eq!(validate_sub("만들어", "제조", REL_SYNONYM, false, 1), None);
    assert_eq!(validate_sub("배합해", "조제", REL_SYNONYM, false, 1), None);
    assert_eq!(validate_sub("단속사항", "규제사항", REL_SYNONYM, false, 1), None);
    assert_eq!(validate_sub("차감사항", "공제사항", REL_SYNONYM, false, 1), None);
    assert_eq!(validate_sub("외교사절", "국제사절", REL_SYNONYM, false, 1), None);
    assert_eq!(validate_sub("사제", "제사장", REL_SYNONYM, false, 1), None);
    assert!(validate_sub("제일조에", "규정에", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("제일조제이항", "규정", REL_SYNONYM, false, 1).is_some());

    // 2) 동음이의어 중복 레코드 순서 역전 시에도 동일하게 거부되어야 함 (#612)
    let terms_fwd = vec![
        LegalTerm {
            term_id: "10".into(),
            name: "적극".into(),
            homonym: false,
            note: String::new(),
            term_rel_link: String::new(),
            article_rel_link: String::new(),
        },
        LegalTerm {
            term_id: "11".into(),
            name: "적극".into(),
            homonym: true,
            note: "동음이의어".into(),
            term_rel_link: String::new(),
            article_rel_link: String::new(),
        },
    ];
    let mut terms_rev = terms_fwd.clone();
    terms_rev.reverse();

    let rels_fwd = vec![
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "쪼개거나".into(),
            legal_term: "분할".into(),
            rel_id: "1".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: false,
            note: String::new(),
        },
        TermRelation {
            source: "lstrmRlt".into(),
            daily_term: "쪼개거나".into(),
            legal_term: "분할".into(),
            rel_id: "2".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: true,
            note: String::new(),
        },
        // 실제 구제되는 치환 규칙 (부분 문자열 첫 매칭 출처 오인 방지 확인용)
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "나누거나".into(),
            legal_term: "분할".into(),
            rel_id: "3".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: false,
            note: String::new(),
        },
    ];
    let mut rels_rev = rels_fwd.clone();
    rels_rev.reverse();

    let fails = vec![
        // 첫 항목은 부분 문자열('나누거나' 아닌 미구제 문장 또는 다른 단어)이라도 출처로 오인되면 안 됨
        FailureRecord {
            text: "통나누거나이 불가능한 어절연쇄미해석문장".into(),
            count: 10,
            reason: "itemGrammar".into(),
            at: "통나누거나이".into(),
            tail: String::new(),
            law: "WRONG_LAW".into(),
            art: 9999,
            unit: "item".into(),
        },
        FailureRecord {
            text: "적극 또는 소극의 요건".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "적극".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 1000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "주식의 쪼개거나 또는 병합".into(),
            count: 3,
            reason: "itemGrammar".into(),
            at: "쪼개거나".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 2000,
            unit: "item".into(),
        },
        FailureRecord {
            text: "주식의 나누거나 또는 병합".into(),
            count: 2,
            reason: "itemGrammar".into(),
            at: "나누거나".into(),
            tail: String::new(),
            law: "RIGHT_LAW".into(),
            art: 3000,
            unit: "item".into(),
        },
    ];

    let (t1, _) = run_gate(&terms_fwd, &rels_fwd, &fails, 2);
    let (t2, _) = run_gate(&terms_rev, &rels_rev, &fails, 2);
    assert_eq!(t1, t2, "입력 순서에 무관하게 동일한 규칙 표가 나와야 함");
    assert!(t1.nouns.is_empty(), "동음이의어 중복 명사는 순서와 무관하게 거부되어야 함");
    assert_eq!(t1.substitutions.len(), 1);
    assert_eq!(t1.substitutions[0].find, "나누거나");
    assert_eq!(t1.substitutions[0].src.law, "RIGHT_LAW", "실제 구제된 문장이 출처로 인용되어야 함");

    // 3) 하위 */sem/*.jsonl 추출, 동일 텍스트 다른 출처·단위 보존, 공백 있는 "ok" : false, 손상 UTF-8 줄 내성, 빌드별 캐시 격리 (#612, #613)
    let root = std::env::temp_dir().join(format!("klaw-kb-612-613-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let build_a = root.join("build_a");
    let build_b = root.join("build_b");
    let empty_sem = root.join("empty_build");
    std::fs::create_dir_all(empty_sem.join("sem")).unwrap();
    assert!(extract_failures(&empty_sem).is_err(), "빈 sem 디렉터리는 panic 없이 Err 여야 함");

    std::fs::create_dir_all(build_a.join("law/sem")).unwrap();
    std::fs::create_dir_all(build_a.join("ordin/p00/sem")).unwrap();
    let mut shard_bytes = Vec::new();
    shard_bytes.extend_from_slice(
        r#"{"ok" : false, "text": "주식의 쪼개거나 또는 병합", "law": "LAW_A", "art": 1000, "unit": "item"}"#
            .as_bytes(),
    );
    shard_bytes.push(b'\n');
    shard_bytes.extend_from_slice(&[0xff, 0xfe, b'\n']); // 손상 UTF-8 한 줄
    shard_bytes.extend_from_slice(
        r#"{"ok":false,"text":"주식의 쪼개거나 또는 병합","law":"LAW_B","art":2000,"unit":"sent"}"#
            .as_bytes(),
    );
    shard_bytes.push(b'\n');
    std::fs::write(build_a.join("law/sem/s1.jsonl"), &shard_bytes).unwrap();
    std::fs::write(
        build_a.join("ordin/p00/sem/s2.jsonl"),
        "{\"ok\":false,\"text\":\"적극 또는 소극의 요건\",\"law\":\"ORD_1\",\"art\":5000,\"unit\":\"item\"}\n",
    )
    .unwrap();

    let cache_f = root.join("cache/failures.jsonl");
    let fa = load_or_extract_failures(&build_a, &cache_f).unwrap();
    assert_eq!(fa.len(), 3, "하위 */sem 및 */p00/sem 과 출처·단위별 분리 보존 필요: {fa:?}");

    std::fs::create_dir_all(build_b.join("sem")).unwrap();
    std::fs::write(
        build_b.join("sem/only.jsonl"),
        "{\"ok\":false,\"text\":\"별도 빌드 문장\",\"law\":\"LAW_Z\",\"art\":7000,\"unit\":\"sent\"}\n",
    )
    .unwrap();
    let fb = load_or_extract_failures(&build_b, &cache_f).unwrap();
    assert_eq!(fb.len(), 1, "다른 빌드 디렉터리에서는 이전 빌드 캐시를 재사용하면 안 됨");
    assert_eq!(fb[0].law, "LAW_Z");
    assert!(! fb.is_empty());
    // 동일 크기·동일 mtime 으로 sem 파일 내용이 바뀌어도 failures 캐시가 재추출되어야 함
    let sem_f = build_b.join("sem/only.jsonl");
    let fixed_t = std::fs::FileTimes::new()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
    std::fs::File::options().write(true).open(&sem_f).unwrap().set_times(fixed_t).unwrap();
    let _ = load_or_extract_failures(&build_b, &cache_f).unwrap();
    std::fs::write(
        &sem_f,
        "{\"ok\":false,\"text\":\"별도 빌드 문장\",\"law\":\"LAW_W\",\"art\":7000,\"unit\":\"sent\"}\n",
    )
    .unwrap();
    std::fs::File::options().write(true).open(&sem_f).unwrap().set_times(fixed_t).unwrap();
    let fb2 = load_or_extract_failures(&build_b, &cache_f).unwrap();
    assert_eq!(fb2[0].law, "LAW_W", "동일 크기·동일 mtime 내용 교체 시에도 캐시가 갱신되어야 함");
    assert!(
        load_or_extract_failures(&root.join("nonexistent_build"), &cache_f).is_err(),
        "없는 빌드 디렉터리에서 캐시가 재사용되면 안 됨"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn xml_cdata_nested_tags_truncated_errors_and_corrupt_store_lines_regressions() {
    // 1) CDATA + 내부 태그 뒤 텍스트 보존 + 비고 동음이의어 반영 (#613)
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <LsTrmSearch>
      <검색결과개수>1</검색결과개수>
      <법령용어>
        <법령용어ID>777</법령용어ID>
        <법령용어명><![CDATA[선의]]></법령용어명>
        <동음이의어존재여부>N</동음이의어존재여부>
        <비고>법률 <span>동음이의어</span> 주의</비고>
      </법령용어>
    </LsTrmSearch>"#;
    let xml_page = parse_lstrm_ai(xml).unwrap();
    assert_eq!(xml_page.total, 1);
    assert_eq!(xml_page.items.len(), 1);
    assert_eq!(xml_page.items[0].name, "선의");
    assert_eq!(xml_page.items[0].note, "법률 동음이의어 주의");
    assert!(
        xml_page.items[0].homonym,
        "비고의 동음이의어 표시가 반영되어야 함"
    );

    // 2) 절단 XML / 오류 응답 / 미인식 응답은 Err 반환 (#613)
    let truncated = "<LsTrmSearch><검색결과개수>2</검색결과개수><법령용어><법령용어명>선의</법령용어명></법령용어><법령용어><법령용어명>악";
    assert!(parse_lstrm_ai(truncated).is_err(), "절단 XML 은 부분 성공이면 안 됨");
    assert!(parse_lstrm_ai("").is_err(), "빈 응답은 오류여야 함");
    assert!(parse_lstrm_ai("<Error><errMsg>인증키 오류</errMsg></Error>").is_err());
    // totalCnt=0 과 함께 오는 XML/JSON 오류 응답 및 비숫자 totalCnt 도 반드시 Err 여야 함 (#613)
    assert!(
        parse_lstrm_ai("<LsTrmSearch><totalCnt>0</totalCnt><error>인증 실패</error></LsTrmSearch>").is_err(),
        "totalCnt=0 이 동반된 XML 오류 응답이 성공으로 오판되면 안 됨"
    );
    assert!(
        parse_lstrm_ai("<LsTrmSearch><totalCnt>0</totalCnt><msg>사용자 정보 검증에 실패하였습니다.</msg></LsTrmSearch>").is_err(),
        "totalCnt=0 과 인증 실패 msg 가 함께 온 XML 응답은 Err 여야 함"
    );
    assert!(
        parse_lstrm_ai("<LsTrmSearch><totalCnt>NaN</totalCnt></LsTrmSearch>").is_err(),
        "비숫자 XML totalCnt 는 Err 여야 함"
    );
    assert!(
        parse_lstrm_ai(r#"{"LsTrmSearch":{"totalCnt":0,"msg":"사용자 인증 실패"}}"#).is_err(),
        "totalCnt=0 과 오류 msg 가 함께 온 JSON 응답은 Err 여야 함"
    );
    assert!(
        parse_lstrm_ai(r#"{"LsTrmSearch":{"totalCnt":0,"resultCode":"99"}}"#).is_err(),
        "실패 resultCode 가 포함된 JSON 응답은 Err 여야 함"
    );
    assert!(
        parse_lstrm_ai(r#"{"LsTrmSearch":{"totalCnt":"invalid"}}"#).is_err(),
        "비숫자 JSON totalCnt 는 Err 여야 함"
    );
    assert!(parse_lstrm_ai(r#"{"unexpected":"schema"}"#).is_err());
    assert!(parse_lstrm_ai(r#"{"error":"invalid key"}"#).is_err());

    // 3) 저장소 JSONL 중간의 잘못된 UTF-8 한 줄이 이후 레코드를 절단하지 않아야 함 (#613)
    let dir = std::env::temp_dir().join(format!("klaw-kb-utf8-613-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = KbStore::open(&dir).unwrap();
    let t_a = LegalTerm {
        term_id: "1".into(),
        name: "가압류".into(),
        homonym: false,
        note: String::new(),
        term_rel_link: String::new(),
        article_rel_link: String::new(),
    };
    let t_b = LegalTerm {
        term_id: "2".into(),
        name: "가처분".into(),
        homonym: false,
        note: String::new(),
        term_rel_link: String::new(),
        article_rel_link: String::new(),
    };
    let mut raw = serde_json::to_vec(&t_a).unwrap();
    raw.push(b'\n');
    raw.extend_from_slice(&[0x80, 0xff, b'\n']);
    raw.extend_from_slice(&serde_json::to_vec(&t_b).unwrap());
    raw.push(b'\n');
    std::fs::write(store.path("lstrm_ai.jsonl"), &raw).unwrap();
    let loaded = store.read_lstrm_ai().unwrap();
    assert_eq!(loaded.len(), 2, "손상 줄 뒤의 레코드가 절단되면 안 됨");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn synonym_antonym_conflict_rejects_regardless_of_rel_id_order() {
    let dir = std::env::temp_dir().join(format!("klaw-kb-conflict-635-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = KbStore::open(&dir).unwrap();
    let fails = vec![FailureRecord {
        text: "주식의 쪼개거나 또는 병합".into(),
        count: 3,
        reason: "itemGrammar".into(),
        at: "쪼개거나".into(),
        tail: String::new(),
        law: "000001".into(),
        art: 1000,
        unit: "item".into(),
    }];

    // case 1: 동의어 rel_id 가 사전순으로 먼저 오는 경우 ("001" < "999")
    let rels_syn_first = vec![
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "쪼개거나".into(),
            legal_term: "분할".into(),
            rel_id: "001".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: false,
            note: String::new(),
        },
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "쪼개거나".into(),
            legal_term: "분할".into(),
            rel_id: "999".into(),
            rel_cd: REL_ANTONYM.into(),
            rel_name: "반의어".into(),
            homonym: false,
            note: String::new(),
        },
    ];
    store.append_jsonl("dlytrm_rlt.jsonl", &rels_syn_first).unwrap();
    let loaded1 = store.read_dlytrm_rlt().unwrap();
    let (t1, v1) = run_gate(&[], &loaded1, &fails, 2);
    assert!(
        t1.substitutions.is_empty(),
        "동의어 rel_id 가 앞서더라도 반의어 충돌은 거부되어야 함: {v1:?}"
    );

    // case 2: 반의어 rel_id 가 사전순으로 먼저 오는 경우 ("001" < "999") 및 rel_name 충돌
    let _ = std::fs::remove_file(store.path("dlytrm_rlt.jsonl"));
    let rels_ant_first = vec![
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "쪼개거나".into(),
            legal_term: "분할".into(),
            rel_id: "001".into(),
            rel_cd: REL_ANTONYM.into(),
            rel_name: "반의어".into(),
            homonym: false,
            note: String::new(),
        },
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "쪼개거나".into(),
            legal_term: "분할".into(),
            rel_id: "999".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: false,
            note: String::new(),
        },
    ];
    store.append_jsonl("dlytrm_rlt.jsonl", &rels_ant_first).unwrap();
    let loaded2 = store.read_dlytrm_rlt().unwrap();
    let (t2, _) = run_gate(&[], &loaded2, &fails, 2);
    assert_eq!(t1, t2, "rel_id 사전순과 무관하게 동일한 판정이어야 함");

    // case 3: rel_cd 가 동의어 코드여도 rel_name 이 반의어로 상충하면 거부
    let mismatch_name = vec![TermRelation {
        source: "dlytrmRlt".into(),
        daily_term: "쪼개거나".into(),
        legal_term: "분할".into(),
        rel_id: "500".into(),
        rel_cd: REL_SYNONYM.into(),
        rel_name: "반의어".into(),
        homonym: false,
        note: String::new(),
    }];
    let (t3, _) = run_gate(&[], &mismatch_name, &fails, 2);
    assert!(t3.substitutions.is_empty(), "rel_name 이 반의어면 채택되면 안 됨");

    let _ = std::fs::remove_dir_all(&dir);
}

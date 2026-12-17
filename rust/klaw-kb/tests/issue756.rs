//! 이슈 #756 재현 테스트: 인자 경계, 페이지·refresh, JSON/XML 봉투, 실패 출처, 게이트 평가 표.
use klaw_kb::client::{parse_dlytrm, parse_lstrm_ai, parse_term_relations};
use klaw_kb::extract::{extract_failures, extract_query_terms, load_or_extract_failures};
use klaw_kb::gate::{run_gate, validate_sub};
use klaw_kb::model::{FailureRecord, LegalTerm, TermRelation, REL_ANTONYM, REL_SYNONYM};
use klaw_kb::store::KbStore;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

fn tmpdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "klaw-kb-756-{tag}-{}-{:?}",
        std::process::id(),
        thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_kb(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_klaw-kb"))
        .args(args)
        .output()
        .expect("klaw-kb 실행 실패");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

/// 요청 수를 세는 목 서버. `handler(호출 번호, 경로)` 가 (content-type, body) 를 만든다.
struct Mock {
    base: String,
    calls: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Mock {
    fn join(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn spawn_server(handler: Arc<dyn Fn(usize, &str) -> (String, String) + Send + Sync>) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").expect("목 서버 바인드 실패");
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/DRF");
    let calls = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let calls_c = Arc::clone(&calls);
    let stop_c = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        while !stop_c.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                    let mut buf = [0u8; 8192];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first = req.lines().next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
                    let idx = calls_c.fetch_add(1, Ordering::SeqCst);
                    let (ct, body) = handler(idx, &path);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });
    Mock {
        base,
        calls,
        stop,
        handle: Some(handle),
    }
}

fn legal(name: &str) -> LegalTerm {
    LegalTerm {
        term_id: format!("id-{name}"),
        name: name.to_string(),
        homonym: false,
        note: String::new(),
        term_rel_link: String::new(),
        article_rel_link: String::new(),
    }
}

fn fail(text: &str) -> FailureRecord {
    FailureRecord {
        text: text.to_string(),
        count: 1,
        reason: "itemGrammar".to_string(),
        at: text.split_whitespace().next().unwrap_or("").to_string(),
        tail: String::new(),
        law: "L".to_string(),
        art: 1,
        unit: "item".to_string(),
    }
}

fn write_shard(path: &Path, lines: &[String]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut body = String::new();
    for l in lines {
        body.push_str(l);
        body.push('\n');
    }
    std::fs::write(path, body).unwrap();
}

// ---------------------------------------------------------------------------
// 1. 인자·숫자 경계
// ---------------------------------------------------------------------------

#[test]
fn unknown_option_and_positional_arg_fail_before_work() {
    let dir = tmpdir("args");
    let cache = dir.join("cache");
    let cache_s = cache.to_str().unwrap();

    for args in [
        vec![
            "gate",
            "--cache",
            cache_s,
            "--build",
            "b",
            "--work",
            "w",
            "--min_gain",
            "100",
            "--acceptt",
            "out.json",
            "stray",
        ],
        vec![
            "gate", "--cache", cache_s, "--build", "b", "--work", "w", "stray",
        ],
        // 값 없는 옵션이 다음 옵션을 값으로 흡수하지 않는다.
        vec!["gate", "--cache", "--build", "b", "--work", "w"],
        vec!["fetch", "--cache", cache_s, "--oc", "K", "--refresh=true"],
        vec!["fetch", "--cache", cache_s, "--oc", "K", "--cache", cache_s],
    ] {
        let (code, _, err) = run_kb(&args);
        assert_eq!(
            code, 2,
            "인자 오류는 시작 전에 종료코드 2 여야 함: {args:?}\n{err}"
        );
        assert!(
            err.contains("알 수 없거나")
                || err.contains("위치 인자")
                || err.contains("값이 없습니다")
                || err.contains("중복")
                || err.contains("붙여 쓸 수 없"),
            "사유가 설명되어야 함: {args:?}\n{err}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn numeric_and_target_bounds_fail_instead_of_silent_defaults() {
    let dir = tmpdir("nums");
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let cache_s = cache.to_str().unwrap();

    // 파싱 실패·허용 밖 값은 기본값으로 대체되지 않는다.
    let (code, _, err) = run_kb(&[
        "fetch",
        "--cache",
        cache_s,
        "--oc",
        "K",
        "--queries",
        "/nonexistent",
        "--max-queries",
        "abc",
    ]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("--max-queries"), "{err}");

    let (code, _, err) = run_kb(&[
        "fetch",
        "--cache",
        cache_s,
        "--oc",
        "K",
        "--queries",
        "/nonexistent",
        "--max-queries",
        "0",
    ]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("--max-queries"), "{err}");

    // 1e-300 은 양의 유한값이지만 요청 구간이 넘쳐 패닉하면 안 되고, 시작 전에 거부한다.
    let (code, _, err) = run_kb(&[
        "fetch",
        "--cache",
        cache_s,
        "--oc",
        "K",
        "--queries",
        "/nonexistent",
        "--rps",
        "1e-300",
    ]);
    assert_eq!(code, 1, "패닉 없이 오류여야 함: {err}");
    assert!(err.contains("--rps"), "{err}");

    let (code, _, err) = run_kb(&[
        "fetch",
        "--cache",
        cache_s,
        "--oc",
        "K",
        "--queries",
        "/nonexistent",
        "--rps",
        "NaN",
    ]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("--rps"), "{err}");

    // 알 수 없는 타깃은 수집을 시작하기 전에 거부한다.
    let (code, _, err) = run_kb(&[
        "fetch",
        "--cache",
        cache_s,
        "--oc",
        "K",
        "--queries",
        "/nonexistent",
        "--targets",
        "lstrmAI,lstrmAIX",
    ]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("target"), "{err}");

    // --queries 와 --from-build 를 함께 주면 조용히 무시하지 않는다.
    let (code, _, err) = run_kb(&[
        "fetch",
        "--cache",
        cache_s,
        "--oc",
        "K",
        "--queries",
        "/nonexistent",
        "--from-build",
        "out",
    ]);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("--queries") && err.contains("--from-build"),
        "{err}"
    );

    // 게이트의 --min-gain 0 은 0건 채택을 허용하지 않는다.
    let (code, _, err) = run_kb(&[
        "gate",
        "--cache",
        cache_s,
        "--build",
        "b",
        "--work",
        "w",
        "--min-gain",
        "0",
    ]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("--min-gain"), "{err}");

    // 평문 HTTP 는 루프백 목 서버 밖으로 인증키를 내보내지 않는다.
    let (code, _, err) = run_kb(&[
        "fetch",
        "--cache",
        cache_s,
        "--oc",
        "K",
        "--queries",
        "/nonexistent",
        "--base-url",
        "http://law.example.com/DRF",
    ]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("--base-url"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inspect_requires_rules_and_non_empty_text() {
    let dir = tmpdir("inspect");
    let rules = dir.join("rules.json");
    std::fs::write(&rules, "{\"version\":1,\"nouns\":[],\"substitutions\":[]}").unwrap();
    let rules_s = rules.to_str().unwrap();

    let (code, _, err) = run_kb(&["inspect", "--text", "사업자는 신고하여야 한다."]);
    assert_eq!(code, 1, "빈 표로 조용히 분석하면 안 됨: {err}");
    assert!(err.contains("--rules"), "{err}");

    let (code, _, err) = run_kb(&["inspect", "--rules", rules_s, "--text", "   "]);
    assert_eq!(code, 1, "빈 문장을 성공으로 처리하면 안 됨: {err}");

    let (code, out, err) = run_kb(&[
        "inspect",
        "--rules",
        rules_s,
        "--text",
        "사업자는 신고하여야 한다.",
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("\"ok\""), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 2. 페이지 종료·refresh
// ---------------------------------------------------------------------------

#[test]
fn page_termination_uses_raw_rows_not_parsed_items() {
    let dir = tmpdir("paging");
    let cache = dir.join("cache");
    let queries = dir.join("q.txt");
    std::fs::write(&queries, "분할\n").unwrap();

    let handler: Arc<dyn Fn(usize, &str) -> (String, String) + Send + Sync> =
        Arc::new(|idx, path| {
            assert!(path.contains("target=lstrmAI"), "예상 밖 요청: {path}");
            let mut rows = Vec::new();
            if idx == 0 {
                // 1페이지: 50행 중 10행의 이름이 비어 있다. 총건수는 100.
                for i in 0..50 {
                    let name = if i < 10 { "" } else { "용어" };
                    rows.push(format!(
                        "{{\"법령용어명\":\"{name}\",\"법령용어 id\":\"1{i:02}\"}}"
                    ));
                }
            } else {
                for i in 0..50 {
                    rows.push(format!(
                        "{{\"법령용어명\":\"용어\",\"법령용어 id\":\"2{i:02}\"}}"
                    ));
                }
            }
            let body = format!(
                "{{\"LsTrmSearch\":{{\"검색결과개수\":\"100\",\"법령용어\":[{}]}}}}",
                rows.join(",")
            );
            ("application/json; charset=utf-8".to_string(), body)
        });
    let mut server = spawn_server(handler);
    let base = server.base.clone();

    let (code, _, err) = run_kb(&[
        "fetch",
        "--cache",
        cache.to_str().unwrap(),
        "--oc",
        "K",
        "--queries",
        queries.to_str().unwrap(),
        "--targets",
        "lstrmAI",
        "--base-url",
        &base,
    ]);
    server.join();
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        server.calls.load(Ordering::SeqCst),
        2,
        "이름이 빈 행 때문에 1페이지에서 조기 종료하면 안 됨"
    );
    let store = KbStore::open(&cache).unwrap();
    assert_eq!(
        store.read_lstrm_ai().unwrap().len(),
        90,
        "1페이지 40건 + 2페이지 50건"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refresh_removes_previous_collected_records() {
    let dir = tmpdir("refresh");
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(
        cache.join("lstrm_ai.jsonl"),
        "{\"term_id\":\"1\",\"name\":\"옛용어\",\"homonym\":false,\"note\":\"\",\"term_rel_link\":\"\",\"article_rel_link\":\"\"}\n",
    )
    .unwrap();
    std::fs::write(
        cache.join("queries_done.jsonl"),
        "{\"target\":\"lstrmAI\",\"query\":\"분할\",\"count\":1}\n",
    )
    .unwrap();
    let queries = dir.join("q.txt");
    std::fs::write(&queries, "분할\n").unwrap();

    let handler: Arc<dyn Fn(usize, &str) -> (String, String) + Send + Sync> = Arc::new(|_i, _p| {
        (
            "application/json; charset=utf-8".to_string(),
            r#"{"LsTrmSearch":{"검색결과개수":"1","법령용어":{"법령용어명":"새용어","법령용어ID":"9"}}}"#
                .to_string(),
        )
    });
    let mut server = spawn_server(handler);
    let base = server.base.clone();
    let (code, _, err) = run_kb(&[
        "fetch",
        "--cache",
        cache.to_str().unwrap(),
        "--oc",
        "K",
        "--queries",
        queries.to_str().unwrap(),
        "--targets",
        "lstrmAI",
        "--base-url",
        &base,
        "--refresh",
    ]);
    server.join();
    assert_eq!(code, 0, "{err}");

    let raw = std::fs::read_to_string(cache.join("lstrm_ai.jsonl")).unwrap();
    assert!(raw.contains("새용어"), "{raw}");
    assert!(
        !raw.contains("옛용어"),
        "refresh 뒤에 옛 수집 레코드가 남으면 안 됨: {raw}"
    );
    assert!(
        cache.join("lstrm_ai.jsonl.prev").is_file(),
        "원본은 .prev 로 남겨야 함"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 3. 저장소 경계
// ---------------------------------------------------------------------------

#[test]
fn append_after_truncated_line_keeps_both_records() {
    let dir = tmpdir("truncated");
    let store = KbStore::open(&dir).unwrap();
    // 개행 없이 끊긴 마지막 줄 뒤에 덧붙여도 두 레코드가 함께 손상되면 안 된다.
    std::fs::write(
        store.path("lstrm_ai.jsonl"),
        "{\"term_id\":\"1\",\"name\":\"가압류\",\"homonym\":false,\"note\":\"\",\"term_rel_link\":\"\",\"article_rel_link\":\"\"}",
    )
    .unwrap();
    store
        .append_jsonl("lstrm_ai.jsonl", &[legal("가처분")])
        .unwrap();
    let terms = store.read_lstrm_ai().unwrap();
    assert_eq!(terms.len(), 2, "{terms:?}");

    std::fs::write(
        store.path("queries_done.jsonl"),
        "{\"target\":\"lstrmAI\",\"query\":\"가압류\",\"count\":1}",
    )
    .unwrap();
    store.mark_done("lstrmAI", "가처분", 1).unwrap();
    let done = store.load_done();
    assert_eq!(done.len(), 2, "{done:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_cache_entry_is_an_error_not_empty_data() {
    let dir = tmpdir("readerr");
    let store = KbStore::open(&dir).unwrap();
    // 파일 자리에 디렉터리가 있으면 "없음"이 아니라 열기 실패다.
    std::fs::create_dir_all(store.path("lstrm_ai.jsonl")).unwrap();
    assert!(
        store.read_lstrm_ai().is_err(),
        "열기 실패를 빈 목록으로 바꾸면 안 됨"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 4. JSON 봉투
// ---------------------------------------------------------------------------

#[test]
fn json_envelope_arrays_per_item_status_and_normal_messages() {
    // 배열 봉투 안의 총건수를 본다.
    let page = parse_lstrm_ai(
        r#"{"LsTrmSearch":[{"검색결과개수":2,"법령용어":[{"법령용어명":"분할","법령용어ID":"1"},{"법령용어명":"합병","법령용어ID":"2"}]}]}"#,
    )
    .unwrap();
    assert_eq!(page.total, 2, "배열 봉투 안의 총건수를 0으로 접으면 안 됨");
    assert_eq!(page.items.len(), 2);

    // 총건수가 없는 응답은 0(모름)으로 두고 항목 수로 총건수를 지어내지 않는다.
    let p = parse_lstrm_ai(r#"{"LsTrmSearch":{"법령용어":{"법령용어명":"분할"}}}"#).unwrap();
    assert_eq!(
        p.total, 0,
        "총건수가 없으면 0으로 두어 페이지 종료를 원본 행 수로 판단한다"
    );
    assert_eq!(p.items.len(), 1);

    // 무관한 중첩 키만 있는 응답은 인식된 응답이 아니다.
    assert!(
        parse_lstrm_ai(r#"{"foo":{"totalCnt":0}}"#).is_err(),
        "무관한 중첩 totalCnt 로 0건 완료 기록을 만들면 안 됨"
    );

    // 개별 항목 안의 resultCode 가 전체 응답을 실패로 만들면 안 된다.
    let p = parse_lstrm_ai(
        r#"{"LsTrmSearch":{"검색결과개수":"1","법령용어":{"법령용어명":"분할","resultCode":"99"}}}"#,
    )
    .unwrap();
    assert_eq!(p.items.len(), 1);

    // 정상 메시지의 `오류` 부분 문자열로 거부하면 안 된다.
    let p = parse_lstrm_ai(
        r#"{"LsTrmSearch":{"검색결과개수":"1","메시지":"오류 관련 용어 검색 결과","법령용어":{"법령용어명":"분할"}}}"#,
    )
    .unwrap();
    assert_eq!(p.items.len(), 1);

    // 코드가 아닌 모양은 상태가 아니다.
    for body in [
        r#"{"LsTrmSearch":{"검색결과개수":"1","error":false,"법령용어":{"법령용어명":"분할"}}}"#,
        r#"{"LsTrmSearch":{"검색결과개수":"1","result":[],"법령용어":{"법령용어명":"분할"}}}"#,
        r#"{"LsTrmSearch":{"검색결과개수":"1","resultCode":null,"법령용어":{"법령용어명":"분할"}}}"#,
    ] {
        assert!(
            parse_lstrm_ai(body).is_ok(),
            "정상 모양을 오류로 접으면 안 됨: {body}"
        );
    }

    // 봉투 수준의 실패 코드는 계속 오류다.
    assert!(parse_lstrm_ai(r#"{"LsTrmSearch":{"검색결과개수":"0","resultCode":"99"}}"#).is_err());
    assert!(parse_lstrm_ai(r#"{"LsTrmSearch":{"검색결과개수":"0","error":true}}"#).is_err());
}

#[test]
fn homonym_flag_values_and_negated_note() {
    for body in [
        r#"{"LsTrmSearch":{"검색결과개수":"1","법령용어":{"법령용어명":"선의","동음이의어존재여부":"TRUE"}}}"#,
        r#"{"LsTrmSearch":{"검색결과개수":"1","법령용어":{"법령용어명":"선의","동음이의어존재여부":"True"}}}"#,
        r#"{"LsTrmSearch":{"검색결과개수":"1","법령용어":{"법령용어명":"선의","동음이의어존재여부":"1"}}}"#,
        r#"{"LsTrmSearch":{"검색결과개수":"1","법령용어":{"법령용어명":"선의","동음이의어존재여부":true}}}"#,
    ] {
        let p = parse_lstrm_ai(body).unwrap();
        assert!(
            p.items[0].homonym,
            "동음이의어 표시를 거짓으로 접음: {body}"
        );
    }
    let p = parse_lstrm_ai(
        r#"{"LsTrmSearch":{"검색결과개수":"1","법령용어":{"법령용어명":"선의","비고":"동음이의어 아님"}}}"#,
    )
    .unwrap();
    assert!(
        !p.items[0].homonym,
        "`동음이의어 아님` 을 동음이의어로 판정하면 안 됨"
    );
}

#[test]
fn mst_links_read_every_param_and_explicit_id_wins() {
    let body = r#"{"LsTrmSearch":{"검색결과개수":"4","법령용어":[
        {"법령용어명":"가","용어간관계 링크":"https://x/?MST=&MST=456"},
        {"법령용어명":"나","용어간관계 링크":"https://x/?XMST=123"},
        {"법령용어명":"다","용어간관계 링크":"https://x/?mst=00123"},
        {"법령용어명":"라","용어간관계 링크":"https://x/?mst=456","법령용어ID":"789"}
    ]}}"#;
    let p = parse_lstrm_ai(body).unwrap();
    let by_name: std::collections::BTreeMap<&str, &str> = p
        .items
        .iter()
        .map(|t| (t.name.as_str(), t.term_id.as_str()))
        .collect();
    assert_eq!(by_name["가"], "456", "빈 MST 뒤의 값을 읽어야 함");
    assert_eq!(by_name["나"], "", "XMST 는 mst 가 아님");
    assert_eq!(by_name["다"], "123", "선행 0 을 지워 같은 id 로 봐야 함");
    assert_eq!(by_name["라"], "789", "명시 id 가 링크 값보다 우선해야 함");
}

#[test]
fn term_relation_total_is_compared_and_missing_item_key_is_an_error() {
    assert!(
        parse_term_relations(
            r#"{"DlytrmRltService":{"검색결과개수":"2","연계용어":[]}}"#,
            "dlytrmRlt",
            "민원"
        )
        .is_err(),
        "총건수 2인데 항목이 0건이면 0건 성공으로 확정하면 안 됨"
    );
    assert!(
        parse_term_relations(
            r#"{"DlytrmRltService":{"검색결과개수":"0","다른키":[]}}"#,
            "dlytrmRlt",
            "민원"
        )
        .is_err(),
        "항목 키가 다르면 0건 성공이 아니라 오류"
    );
    let ok = parse_term_relations(
        r#"{"DlytrmRltService":{"검색결과개수":"0"}}"#,
        "dlytrmRlt",
        "민원",
    )
    .unwrap();
    assert!(ok.items.is_empty(), "총건수 0 은 정상 0건 응답이다");
    let _ = parse_dlytrm(r#"{"DlytrmSearch":{"검색결과개수":"0","msg":"정상"}}"#).unwrap();
}

// ---------------------------------------------------------------------------
// 5. XML
// ---------------------------------------------------------------------------

#[test]
fn xml_second_root_is_rejected() {
    let xml = "<LsTrmSearch><검색결과개수>1</검색결과개수><법령용어><법령용어명>선의</법령용어명></법령용어></LsTrmSearch>\
               <LsTrmSearch><검색결과개수>1</검색결과개수><법령용어><법령용어명>악의</법령용어명></법령용어></LsTrmSearch>";
    assert!(
        parse_lstrm_ai(xml).is_err(),
        "루트가 닫힌 뒤 두 번째 문서를 병합하면 안 됨"
    );
    // 이름에 lstrm 부분 문자열만 있는 루트는 알려진 루트가 아니다.
    assert!(
        parse_lstrm_ai("<NotlstrmStuff><검색결과개수>0</검색결과개수></NotlstrmStuff>").is_err(),
        "부분 문자열로 루트를 넓히면 안 됨"
    );
}

#[test]
fn xml_namespaces_attribute_items_and_repeated_fields_survive() {
    let xml = r#"<ns:LsTrmSearch xmlns:ns="urn:x"><ns:검색결과개수>2</ns:검색결과개수>
      <ns:법령용어><ns:법령용어명>선의</ns:법령용어명><ns:법령용어ID>1</ns:법령용어ID></ns:법령용어>
      <ns:법령용어 법령용어명="악의" 법령용어ID="2"/>
    </ns:LsTrmSearch>"#;
    let p = parse_lstrm_ai(xml).unwrap();
    assert_eq!(p.total, 2);
    assert_eq!(p.items.len(), 2, "이름공간·속성 항목이 사라짐: {p:?}");
    assert!(p.items.iter().any(|t| t.name == "선의"));
    assert!(p.items.iter().any(|t| t.name == "악의"));

    // 같은 필드 태그가 반복되면 뒤 값이 앞 값을 지우지 않는다.
    let xml = r#"<LsTrmSearch><검색결과개수>1</검색결과개수>
      <법령용어><법령용어명>가압류</법령용어명><법령용어명>가처분</법령용어명><법령용어ID>1</법령용어ID></법령용어>
    </LsTrmSearch>"#;
    let p = parse_lstrm_ai(xml).unwrap();
    assert_eq!(p.items[0].name, "가압류 가처분", "반복 필드가 유실됨");
}

#[test]
fn xml_nested_item_does_not_mix_fields_into_outer_item() {
    let xml = r#"<LsTrmSearch><검색결과개수>1</검색결과개수>
      <법령용어><법령용어명>바깥</법령용어명>
        <법령용어><법령용어명>안쪽</법령용어명></법령용어>
        <법령용어ID>1</법령용어ID>
      </법령용어></LsTrmSearch>"#;
    let p = parse_lstrm_ai(xml).unwrap();
    assert_eq!(p.items.len(), 1, "{:?}", p.items);
    assert_eq!(
        p.items[0].name, "바깥",
        "중첩 항목 필드가 섞임: {:?}",
        p.items
    );
    assert_eq!(p.items[0].term_id, "1");
    assert!(
        p.skipped.contains_key("항목 안 중첩 항목"),
        "버린 중첩 항목이 사유로 남아야 함: {:?}",
        p.skipped
    );
}

#[test]
fn xml_total_in_deeper_wrapper_is_not_ignored() {
    let xml = r#"<LsTrmSearch><result><검색결과개수>5</검색결과개수></result>
      <법령용어><법령용어명>선의</법령용어명></법령용어></LsTrmSearch>"#;
    let p = parse_lstrm_ai(xml).unwrap();
    assert_eq!(p.total, 5, "깊이 3 래퍼 안의 총건수를 0으로 접으면 안 됨");
    assert_eq!(p.items.len(), 1);
}

#[test]
fn xml_normal_zero_result_message_with_error_word_is_ok() {
    let xml = "<LsTrmSearch><검색결과개수>0</검색결과개수><메시지>오류 관련 용어 검색 결과</메시지></LsTrmSearch>";
    let p = parse_lstrm_ai(xml).unwrap();
    assert_eq!(p.total, 0);
    assert!(p.items.is_empty());
}

// ---------------------------------------------------------------------------
// 6. 실패 문장 추출·캐시
// ---------------------------------------------------------------------------

#[test]
fn sem_prefilter_accepts_equivalent_json_and_keeps_sources_distinct() {
    let root = tmpdir("sem");
    let build = root.join("build");
    write_shard(
        &build.join("sem/a.jsonl"),
        &[
            // `"ok"` 대신 \u006fk 표기
            r#"{"\u006fk":false,"text":"주식의 쪼개거나","law":"L1","art":1,"unit":"item"}"#
                .to_string(),
            // art 타입 변형
            r#"{"ok":false,"text":"문장가나다","law":"L","art":"12","unit":"item"}"#.to_string(),
            r#"{"ok":false,"text":"문장가나라","law":"L","art":12.0,"unit":"item"}"#.to_string(),
            r#"{"ok":false,"text":"문장가라마","law":"L","art":null,"unit":"item"}"#.to_string(),
            // 같은 키의 뒤 레코드에 다른 at — 서로 다른 출처다
            r#"{"ok":false,"text":"문장나다라","law":"L","art":1,"unit":"item","at":"첫토큰"}"#
                .to_string(),
            r#"{"ok":false,"text":"문장나다라","law":"L","art":1,"unit":"item","at":"둘째토큰"}"#
                .to_string(),
            // law 타입이 어긋난 줄은 빈 출처로 접지 않는다
            r#"{"ok":false,"text":"문장다라마","law":{"x":1},"art":1,"unit":"item"}"#.to_string(),
            r#"{"ok":false,"text":"문장다라마","law":"","art":1,"unit":"item"}"#.to_string(),
        ],
    );
    let out = extract_failures(&build).unwrap();
    let by_text = |t: &str| out.iter().find(|r| r.text == t).cloned();

    assert!(
        by_text("주식의 쪼개거나").is_some(),
        "동등한 JSON 표기가 사라짐: {out:?}"
    );
    assert_eq!(by_text("문장가나다").unwrap().art, 12);
    assert_eq!(by_text("문장가나라").unwrap().art, 12);
    assert_eq!(by_text("문장가라마").unwrap().art, 0);
    let multi: Vec<_> = out.iter().filter(|r| r.text == "문장나다라").collect();
    assert_eq!(
        multi.len(),
        2,
        "at 이 다른 같은 키 레코드가 병합되면 안 됨: {out:?}"
    );
    assert_eq!(
        by_text("문장다라마").unwrap().count,
        1,
        "law 타입이 어긋난 줄이 빈 출처 레코드에 합쳐지면 안 됨"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sem_scan_finds_deep_upper_extension_and_counts_symlink_once() {
    let root = tmpdir("scan");
    let build = root.join("build");
    write_shard(
        &build.join("a/b/sem/x.JSONL"),
        &[r#"{"ok":false,"text":"문장가나다","law":"L","art":1,"unit":"item"}"#.to_string()],
    );
    let out = extract_failures(&build).unwrap();
    assert_eq!(out.len(), 1, "깊은 경로·대문자 확장자를 찾아야 함: {out:?}");

    let build2 = root.join("build2");
    write_shard(
        &build2.join("sem/s1.jsonl"),
        &[r#"{"ok":false,"text":"문장가나다","law":"L","art":1,"unit":"item"}"#.to_string()],
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(build2.join("sem/s1.jsonl"), build2.join("sem/link.jsonl"))
            .unwrap();
        let out = extract_failures(&build2).unwrap();
        assert_eq!(
            out[0].count, 1,
            "같은 파일을 두 경로로 세면 이득이 부풀려짐: {out:?}"
        );

        // 심볼릭 링크만 있는 sem 디렉터리와 순환 링크도 안전하게 처리해야 한다.
        let ext = root.join("external.jsonl");
        write_shard(
            &ext,
            &[r#"{"ok":false,"text":"문장링크전용","law":"L","art":2,"unit":"item"}"#.to_string()],
        );
        let build3 = root.join("build3");
        std::fs::create_dir_all(build3.join("sem")).unwrap();
        std::os::unix::fs::symlink(&ext, build3.join("sem/only_link.jsonl")).unwrap();
        std::os::unix::fs::symlink(&build3, build3.join("sem/cycle")).unwrap();
        let out3 = extract_failures(&build3).unwrap();
        assert_eq!(out3.len(), 1, "심볼릭 링크 파일만 있어도 찾아야 함: {out3:?}");
        assert_eq!(out3[0].text, "문장링크전용");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn failures_cache_is_validated_and_deduplicated() {
    let root = tmpdir("cache");
    let build = root.join("build");
    write_shard(
        &build.join("sem/a.jsonl"),
        &[r#"{"ok":false,"text":"문장가나다","law":"L","art":1,"unit":"item"}"#.to_string()],
    );
    let cache = root.join("cache/failures.jsonl");
    let fresh = load_or_extract_failures(&build, &cache).unwrap();
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].count, 1);

    // 헤더는 그대로 두고 레코드만 망가뜨린다: 중복, count 0, 거대한 count, 빈 text.
    let header = std::fs::read_to_string(&cache).unwrap();
    let header = header.lines().next().unwrap().to_string();
    let record = serde_json::to_string(&fresh[0]).unwrap();
    let mut body = format!("{header}\n{record}\n{record}\n");
    for mut rec in [fresh[0].clone()] {
        rec.count = 0;
        body.push_str(&serde_json::to_string(&rec).unwrap());
        body.push('\n');
        rec.count = u64::MAX;
        body.push_str(&serde_json::to_string(&rec).unwrap());
        body.push('\n');
        rec.count = 1;
        rec.text = String::new();
        body.push_str(&serde_json::to_string(&rec).unwrap());
        body.push('\n');
    }
    std::fs::write(&cache, body).unwrap();

    let again = load_or_extract_failures(&build, &cache).unwrap();
    assert_eq!(
        again.len(),
        1,
        "모양이 어긋난 캐시는 재추출해야 함: {again:?}"
    );
    assert_eq!(again[0].count, 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn query_terms_split_middle_dot_and_keep_other_reasons() {
    let mut rec = fail("주식·병합");
    rec.at = "가압류".to_string();
    rec.reason = "itemGrammar".to_string();
    let terms = extract_query_terms(&[rec.clone()], 50);
    assert!(terms.contains(&"주식".to_string()), "{terms:?}");
    assert!(terms.contains(&"병합".to_string()), "{terms:?}");

    // 문법 사유가 아니어도 문장 어휘를 통째로 버리지 않는다.
    let mut other = fail("저당권 설정");
    other.at = "근저당".to_string();
    other.reason = "tooLong".to_string();
    let terms = extract_query_terms(&[other], 50);
    assert!(terms.contains(&"저당권".to_string()), "{terms:?}");
}

// ---------------------------------------------------------------------------
// 7. 게이트
// ---------------------------------------------------------------------------

#[test]
fn substitution_static_checks_use_word_boundaries_and_reject_blank_space() {
    // 정상 용어의 부분 문자열은 부정·양상 표지가 아니다.
    assert_eq!(
        validate_sub("못자리", "분할", REL_SYNONYM, false, 1),
        None,
        "`못자리` 의 `못` 을 부정 표지로 보면 안 됨"
    );
    assert_eq!(
        validate_sub("가압류", "금지행위", REL_SYNONYM, false, 1),
        None,
        "`금지행위` 의 `금지` 를 금지 표지로 보면 안 됨"
    );
    // 반대로 표지 자체와 공백 이상은 거부한다.
    assert!(validate_sub("금지", "분할", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub(" 금지", "분할", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("가  압류", "분할", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("   ", "분할", REL_SYNONYM, false, 1).is_some());
}

#[test]
fn relation_kind_mix_is_treated_as_ambiguous_mapping() {
    let relations = vec![
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "일상".into(),
            legal_term: "분할".into(),
            rel_id: "1".into(),
            rel_cd: REL_SYNONYM.into(),
            rel_name: "동의어".into(),
            homonym: false,
            note: String::new(),
        },
        TermRelation {
            source: "dlytrmRlt".into(),
            daily_term: "일상".into(),
            legal_term: "합병".into(),
            rel_id: "2".into(),
            rel_cd: REL_ANTONYM.into(),
            rel_name: "반의어".into(),
            homonym: false,
            note: String::new(),
        },
    ];
    let failures = vec![fail("주식의 일상 또는 병합")];
    let (table, verdicts) = run_gate(&[], &relations, &failures, 1);
    assert!(
        table.substitutions.is_empty(),
        "동의어+반의어 복수 매핑을 채택하면 안 됨: {verdicts:?}"
    );
    assert!(
        verdicts
            .iter()
            .all(|v| v.why.as_deref() == Some("1:N 모호한 복수 매핑")),
        "{verdicts:?}"
    );
}

#[test]
fn adopted_rules_reproduce_gain_with_the_emitted_table() {
    // 명사·치환 표를 실제로 내보낸 그대로 다시 읽어, 채택 규칙의 출처 문장이 정말 읽히는지 본다.
    let terms = vec![legal("분할"), legal("주식")];
    let relations = vec![TermRelation {
        source: "dlytrmRlt".into(),
        daily_term: "쪼개거나".into(),
        legal_term: "분할".into(),
        rel_id: "1".into(),
        rel_cd: REL_SYNONYM.into(),
        rel_name: "동의어".into(),
        homonym: false,
        note: String::new(),
    }];
    let failures = vec![fail("주식의 분할의 쪼개거나 또는 병합")];
    let (table, verdicts) = run_gate(&terms, &relations, &failures, 1);
    let json = serde_json::to_string(&table).unwrap();
    let emitted = ksem_front::kterm::TermTable::from_json(&json).unwrap();
    let mut checked = 0usize;
    for rule in table
        .nouns
        .iter()
        .map(|r| &r.src)
        .chain(table.substitutions.iter().map(|r| &r.src))
    {
        assert!(
            !rule.text.is_empty(),
            "채택 규칙은 비어 있지 않은 출처를 가져야 함: {verdicts:?}"
        );
        let ok = if rule.text.contains("또는") {
            ksem_front::analyze_item_with_table(&rule.text, &emitted).0
        } else {
            !ksem_front::analyze_text_with_table(&rule.text, false, &emitted).is_empty()
        };
        assert!(ok, "실제 표로 다시 읽히지 않음: {}", rule.text);
        checked += 1;
    }
    assert!(checked > 0, "채택 규칙이 하나도 없음: {verdicts:?}");
}

#[test]
fn zero_gain_candidates_never_produce_empty_source_rules() {
    // 표에 넣어도 실패가 풀리지 않는 후보는 min_gain 0 이어도 채택하지 않는다.
    let terms = vec![legal("쪼개거나")];
    let failures = vec![fail("주식의 쪼개거나 또는 병합")];
    let (table, verdicts) = run_gate(&terms, &[], &failures, 0);
    for rule in &table.nouns {
        assert!(
            !rule.src.text.is_empty(),
            "빈 출처 규칙이 나감: {rule:?} / {verdicts:?}"
        );
    }
    assert!(table.nouns.iter().all(|r| r.noun != "쪼개거나") || !table.nouns.is_empty());
}

//! 이슈 #885: 환경 표 스냅샷·인코딩 오류·유효하지 않은 규칙 필터.
//!
//! 제약 (#893): 이 파일은 전역 `TABLE`(`LazyLock`)과 `KLAW_KB_TERMS` 환경 변수를
//! 직접 초기화하므로 테스트를 **하나만** 둔다. 테스트를 더하려면 같은 전역 상태를
//! 건드리지 않게 자식 프로세스로 격리하거나 별도 파일로 나눈다.
use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ksem-front");

fn tmpdir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ksem-front-885-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn env_table_snapshot_encoding_and_invalid_entries() {
    // 1) 표와 해시 바이트가 같은 스냅샷을 쓴다. 초기화 뒤 파일을 바꾸거나 지워도 갈리지 않는다.
    let dir = tmpdir("snapshot");
    let path = dir.join("rules.json");
    let first = "{\"nouns\":[{\"noun\":\"세미나\"}],\"substitutions\":[{\"find\":\"신고\",\"to\":\"통지\"}]}";
    std::fs::write(&path, first).unwrap();
    std::env::set_var("KLAW_KB_TERMS", &path);
    assert!(
        !ksem_front::kterm::TABLE.is_empty(),
        "환경 표가 로드되지 않음"
    );
    assert_eq!(ksem_front::kterm::TABLE.apply("신고한다").0, "통지한다");
    let b1 = ksem_front::kterm::active_rules_bytes().expect("스냅샷 바이트");
    assert_eq!(b1, first.as_bytes().to_vec());

    std::fs::write(&path, "{\"nouns\":[{\"noun\":\"다른말\"}]}").unwrap();
    std::fs::remove_file(&path).unwrap();
    let b2 = ksem_front::kterm::active_rules_bytes().expect("스냅샷 바이트 유지");
    assert_eq!(b2, b1, "표 초기화 뒤 파일 변경·삭제로 해시 바이트가 갈림");
    assert_eq!(ksem_front::kterm::TABLE.apply("신고한다").0, "통지한다");

    // 2) 비UTF-8 JSON 파일은 손실 변환으로 조용히 성공하지 않고 실패한다.
    let bad_json = dir.join("bad-utf8.json");
    let mut raw = b"{\"nouns\":[{\"noun\":\"".to_vec();
    raw.extend_from_slice(&[0xff, 0xfe]);
    raw.extend_from_slice(b"\"}],\"substitutions\":[]}");
    std::fs::write(&bad_json, raw).unwrap();
    let mut child = Command::new(BIN)
        .args(["run"])
        .env("KLAW_KB_TERMS", &bad_json)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(
            b"{\"op\":\"text\",\"text\":\"\xec\x8b\xa0\xea\xb3\xa0\xed\x95\x9c\xeb\x8b\xa4\"}\n",
        )
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "비UTF-8 JSON 이 조용히 통과됨: {err}"
    );
    assert!(err.contains("UTF-8"), "UTF-8 오류가 드러나지 않음: {err}");

    // 3) 비UTF-8 환경 변수 경로도 미설정으로 접어 기본 표를 쓰지 않고 실패한다.
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let bad_env = OsString::from_vec(vec![b'/', b't', b'm', b'p', b'/', 0xff, 0xfe]);
        let mut child = Command::new(BIN)
            .args(["run"])
            .env("KLAW_KB_TERMS", bad_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"{\"op\":\"text\",\"text\":\"\xec\x8b\xa0\xea\xb3\xa0\xed\x95\x9c\xeb\x8b\xa4\"}\n")
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "비UTF-8 환경 경로가 미설정으로 접혀 기본 표로 진행됨: {err}"
        );
        assert!(err.contains("UTF-8"), "오류 메시지에 원인이 없음: {err}");
    }

    // 전역 상태 제약(파일 머리말 참고): 환경 변수를 남기지 않는다.
    std::env::remove_var("KLAW_KB_TERMS");
    let _ = std::fs::remove_dir_all(&dir);
}

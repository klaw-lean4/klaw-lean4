//! `ksem-front` 바이너리 인자·JSONL 입출력 경계 시험.
use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ksem-front");

#[test]
fn jobs_without_value_is_rejected_with_usage_not_panic() {
    let out = Command::new(BIN)
        .args(["run", "--jobs"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("쓰기: ksem-front run [--jobs N]"), "stderr: {err}");
    assert!(!err.contains("panicked"), "패닉이 남음: {err}");
}

#[test]
fn invalid_jobs_values_are_rejected_with_usage() {
    for v in ["abc", "0", "-1", ""] {
        let out = Command::new(BIN)
            .args(["run", "--jobs", v])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "--jobs {v:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("쓰기: ksem-front run [--jobs N]"), "--jobs {v:?}: {err}");
        assert!(!err.contains("panicked"), "--jobs {v:?}: {err}");
    }
}

#[test]
fn unknown_argument_exits_2_with_usage() {
    let out = Command::new(BIN)
        .args(["run", "--bogus"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("쓰기: ksem-front run [--jobs N]"), "stderr: {err}");
}

#[test]
fn runs_jsonl_in_order_and_reports_malformed_lines_as_err() {
    let mut child = Command::new(BIN)
        .args(["run", "--jobs", "2"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        // op 생략(옛 호출자 형식)·정상 clean·손상 형식 세 줄을 보낸다.
        writeln!(stdin, "{{\"id\":1,\"text\":\"신고하여야 한다\"}}").unwrap();
        writeln!(stdin, "{{\"op\":\"clean\",\"text\":\"1. 가. 신고할 것\"}}").unwrap();
        writeln!(stdin, "{{\"op\":\"text\",\"text\":123}}").unwrap();
        writeln!(stdin, "{{}}").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "출력: {text}");
    let vals: Vec<serde_json::Value> = lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(vals[0]["out"].is_array(), "{}", lines[0]);
    assert_eq!(vals[1]["out"], "신고할 것");
    assert!(vals[2].get("err").is_some(), "{}", lines[2]);
    assert!(vals[3].get("err").is_some(), "{}", lines[3]);
}

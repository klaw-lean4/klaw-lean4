//! `ksem-front` 바이너리 인자·JSONL 입출력 경계 시험.
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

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

#[test]
fn missing_duplicate_run_and_jobs_and_huge_jobs_are_rejected_904() {
    // 인자 없음·`run run`·중복 `--jobs`·상한 초과 `--jobs` 는 정상 실행되지 않는다.
    for args in [
        vec![],
        vec!["run", "run"],
        vec!["run", "--jobs", "1", "--jobs", "2"],
        vec!["run", "--jobs", "1025"],
        vec!["--jobs", "2"],
    ] {
        let out = Command::new(BIN)
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("ksem-front run"), "{args:?}: {err}");
        assert!(!err.contains("panicked"), "{args:?}: {err}");
    }
}

#[cfg(unix)]
#[test]
fn non_utf8_arg_is_usage_error_904() {
    let out = Command::new(BIN)
        .arg(std::ffi::OsString::from_vec(vec![b'x', 0xff]))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("UTF-8"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn non_utf8_input_line_is_an_err_line_without_losing_the_window_904() {
    let mut child = Command::new(BIN)
        .args(["run", "--jobs", "2"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, "{{\"op\":\"clean\",\"text\":\"가. 신고할 것\"}}").unwrap();
        stdin.write_all(&[b'{', 0xff, b'}', b'\n']).unwrap();
        writeln!(stdin, "{{\"op\":\"clean\",\"text\":\"나. 신고할 것\"}}").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "입력 3줄 → 출력 3줄이어야 한다: {text}");
    let v0: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    let v1: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    let v2: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert!(v0["out"].is_string(), "{}", lines[0]);
    assert!(v1.get("err").is_some(), "비UTF-8 줄은 err 여야 한다: {}", lines[1]);
    assert!(v2["out"].is_string(), "{}", lines[2]);
}

#[test]
fn responses_are_flushed_per_window_for_interactive_callers_904() {
    let mut child = Command::new(BIN)
        .args(["run"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    writeln!(stdin, "{{\"op\":\"clean\",\"text\":\"가. 신고할 것\"}}").unwrap();
    stdin.flush().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut r = BufReader::new(stdout);
        let mut line = String::new();
        let res = r.read_line(&mut line).map(|_| line);
        let _ = tx.send(res);
    });
    let got = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("입력을 닫기 전에 응답 한 줄이 flush 돼야 한다")
        .unwrap();
    assert!(got.contains("신고할 것"), "got={got}");
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn multiline_burst_on_open_pipe_flushes_all_responses_904() {
    let mut child = Command::new(BIN)
        .args(["run", "--jobs", "2"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    for tag in ["가. 신고할 것", "나. 제출할 것", "다. 보존할 것"] {
        writeln!(stdin, "{{\"op\":\"clean\",\"text\":\"{tag}\"}}").unwrap();
    }
    stdin.flush().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut r = BufReader::new(stdout);
        let mut outs = Vec::new();
        for _ in 0..3 {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            outs.push(line);
        }
        let _ = tx.send(outs);
    });
    let outs = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("열린 파이프에서 한 번에 보낸 여러 줄 응답이 모두 flush 돼야 한다");
    assert_eq!(outs.len(), 3);
    assert!(outs[0].contains("신고할 것"), "{outs:?}");
    assert!(outs[1].contains("제출할 것"), "{outs:?}");
    assert!(outs[2].contains("보존할 것"), "{outs:?}");
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
}

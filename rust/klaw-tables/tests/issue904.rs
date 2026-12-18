//! `#904`: `klaw-tables amend` 가 깨진 JSON 줄과 `err` 래퍼를 조용히 버리고
//! 빈 결과로 성공하던 경계.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn tmp(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "klaw-tables-904-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn amend_only_err_wrapper_exits_nonzero_without_empty_output_904() {
    let d = tmp("err-only");
    let laws = d.join("laws.jsonl");
    fs::write(
        &laws,
        "{\"file\":\"x.xml\",\"law\":null,\"err\":\"broken xml\"}\n",
    )
    .unwrap();
    let out_dir = d.join("out");
    let out = Command::new(env!("CARGO_BIN_EXE_klaw-tables"))
        .args(["amend", "--laws"])
        .arg(&laws)
        .arg("--out")
        .arg(&out_dir)
        .arg("--no-lean")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr={err}");
    assert!(err.contains("err"), "경고로 err 줄을 드러낸다: {err}");
    assert!(
        !out_dir.join("amend_impact.jsonl").exists(),
        "0건이면 빈 산출물을 남기지 않는다"
    );
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn amend_broken_json_line_is_an_error_904() {
    let d = tmp("broken");
    let laws = d.join("laws.jsonl");
    fs::write(&laws, "{not json\n").unwrap();
    let out_dir = d.join("out");
    let out = Command::new(env!("CARGO_BIN_EXE_klaw-tables"))
        .args(["amend", "--laws"])
        .arg(&laws)
        .arg("--out")
        .arg(&out_dir)
        .arg("--no-lean")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr={err}");
    assert!(err.contains("입력 1번째 줄"), "깨진 줄 위치를 알린다: {err}");
    let _ = fs::remove_dir_all(&d);
}

//! 이슈 #815 의 CLI 경계 시험. libkiwi 가 없어도 되는 오류 경로만 다룬다.

use std::path::PathBuf;
use std::process::Command;

/// 시험할 실행 파일. `CARGO_BIN_EXE_*` 가 없는 빌드(카고 판에 따라 다르다)에서는
/// 시험 실행 파일의 상위 폴더에서 `target/debug/klaw-knp` 를 찾는다.
fn bin() -> PathBuf {
    if let Some(p) = option_env!("CARGO_BIN_EXE_klaw-knp") {
        return PathBuf::from(p);
    }
    let exe = std::env::current_exe().unwrap();
    let mut d = exe.parent().unwrap().to_path_buf();
    loop {
        let cand = d.join("klaw-knp");
        if cand.is_file() {
            return cand;
        }
        d = match d.parent() {
            Some(p) => p.to_path_buf(),
            None => panic!("klaw-knp 실행 파일을 찾지 못했습니다"),
        };
    }
}

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("klaw_knp_cli815_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&str]) -> (i32, String) {
    let out = Command::new(bin()).args(args).env_remove("KLAW_KIWI_LIB").env_remove("KLAW_KIWI_MODEL").output().unwrap();
    let mut msg = String::from_utf8_lossy(&out.stderr).into_owned();
    msg.push_str(&String::from_utf8_lossy(&out.stdout));
    (out.status.code().unwrap_or(-1), msg)
}

#[test]
fn empty_input_fails_and_keeps_existing_output() {
    let dir = tmpdir("empty");
    let texts = dir.join("texts.jsonl");
    std::fs::write(&texts, "").unwrap();
    let out = dir.join("out.jsonl");
    std::fs::write(&out, "이전 산출물\n").unwrap();
    let templates = dir.join("tpl.jsonl");
    std::fs::write(&templates, "이전 템플릿\n").unwrap();

    let (code, msg) = run(&[
        "table",
        "--texts",
        texts.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--templates",
        templates.to_str().unwrap(),
    ]);
    assert_eq!(code, 2, "빈 입력은 성공(0)이 아니라 오류여야 합니다: {msg}");
    assert!(msg.contains("줄이 없습니다"), "빈 입력 오류가 아닙니다: {msg}");
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "이전 산출물\n", "기존 --out 이 절삭되었습니다");
    assert_eq!(
        std::fs::read_to_string(&templates).unwrap(),
        "이전 템플릿\n",
        "기존 --templates 가 절삭되었습니다"
    );
    // 임시 파일이 남지 않는다
    let leftovers: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(leftovers.len(), 3, "임시 파일이 남았습니다: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_boundaries_exit_with_code_2() {
    let dir = tmpdir("bounds");
    let texts = dir.join("texts.jsonl");
    std::fs::write(&texts, "\"승인\"\n").unwrap();
    let out = dir.join("out.jsonl");

    let (code, _) = run(&["table", "--texts", texts.to_str().unwrap(), "--typo", "1"]);
    assert_eq!(code, 2, "미지원 플래그는 2 로 끝나야 합니다");

    let (code, msg) = run(&["table", "--texts", texts.to_str().unwrap(), "--out", texts.to_str().unwrap()]);
    assert_eq!(code, 2, "--out=--texts 는 2 로 끝나야 합니다: {msg}");

    let (code, msg) = run(&["table", "--texts", texts.to_str().unwrap(), "--kiwi-model", ""]);
    assert_eq!(code, 2, "빈 --kiwi-model 은 2 로 끝나야 합니다: {msg}");
    assert!(msg.contains("비어 있습니다"), "빈 값 오류가 아닙니다: {msg}");

    let (code, msg) = run(&["tokens", "--texts", texts.to_str().unwrap(), "--templates", out.to_str().unwrap()]);
    assert_eq!(code, 2, "tokens 의 --templates 는 2 로 끝나야 합니다: {msg}");
    assert!(!out.exists(), "쓰지 않는 --templates 파일을 만들었습니다");

    let (code, msg) = run(&["table", "--texts", texts.to_str().unwrap(), "--out", "-", "--templates", "-"]);
    assert_eq!(code, 2, "둘 다 표준 출력은 2 로 끝나야 합니다: {msg}");

    let missing = dir.join("없는파일.jsonl");
    let (code, _) = run(&["table", "--texts", missing.to_str().unwrap()]);
    assert_eq!(code, 2, "없는 입력은 2 로 끝나야 합니다");
    let _ = std::fs::remove_dir_all(&dir);
}

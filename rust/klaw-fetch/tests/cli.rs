//! `klaw-fetch` 실행 경계의 재현 시험 (#767).
//!
//! 저장소 코드는 손대지 않은 상태에서, 아래 시험 중 상당수는 수정 전 코드에서 실패했다
//! (예: `--targets law,law` 는 타깃을 두 번 세었고, `--rps NaN` 은 속도 제한기에서 패닉했다).

use std::process::Command;

/// 같은 패키지의 `klaw-fetch` 실행 파일 경로. 이 환경의 cargo 는 `env!` 로는 주지 않으므로
/// 실행 시점 환경변수를 먼저 보고, 없으면 target 디렉터리에서 찾는다.
fn bin_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("CARGO_BIN_EXE_klaw-fetch") {
        return std::path::PathBuf::from(p);
    }
    let exe = std::env::current_exe().expect("current_exe");
    let candidate = exe
        .parent()
        .and_then(|deps| deps.parent())
        .expect("target dir")
        .join("klaw-fetch");
    assert!(
        candidate.exists(),
        "klaw-fetch binary not found at {}",
        candidate.display()
    );
    candidate
}

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(bin_path())
        .args(args)
        .env_remove("KLAW_OC")
        .env_remove("LAW_OC")
        .output()
        .expect("run klaw-fetch");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("klaw_767_cli_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn rejects_nan_rps_before_sending_any_request() {
    let dir = temp_dir("nan");
    let snap = dir.to_string_lossy().into_owned();
    let (code, _, stderr) = run(&[
        "--snapshot",
        &snap,
        "--oc",
        "DUMMY",
        "--rps",
        "NaN",
        "--targets",
        "law",
    ]);
    assert_ne!(code, 0, "NaN rps must not exit 0 (stderr: {stderr})");
    assert!(
        stderr.contains("--rps must be a finite number"),
        "expected an explicit rps error, got: {stderr}"
    );
    let (code_nan, _, _) = run(&[
        "--snapshot",
        &snap,
        "--oc",
        "DUMMY",
        "--nts-rps",
        "NaN",
        "--targets",
        "law",
    ]);
    assert_ne!(code_nan, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_duplicate_targets_once_and_warns() {
    let dir = temp_dir("dup");
    let snap = dir.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run(&[
        "--snapshot",
        &snap,
        "--dry-run",
        "--targets",
        "law,law,prec",
    ]);
    assert_eq!(code, 0, "dry run should succeed: {stderr}");
    assert!(
        stderr.contains("duplicate target 'law'"),
        "expected a duplicate warning, got: {stderr}"
    );
    assert!(
        stdout.contains("Selected 2 targets"),
        "duplicate target must be listed once, got: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_base_url_with_query_or_plaintext_host() {
    let dir = temp_dir("base");
    let snap = dir.to_string_lossy().into_owned();
    let (code, _, stderr) = run(&[
        "--snapshot",
        &snap,
        "--oc",
        "DUMMY",
        "--targets",
        "law",
        "--base-url",
        "https://example.test/DRF?x=1",
    ]);
    assert_ne!(code, 0);
    assert!(stderr.contains("--base-url"), "stderr: {stderr}");

    let (code, _, stderr) = run(&[
        "--snapshot",
        &snap,
        "--oc",
        "DUMMY",
        "--targets",
        "law",
        "--base-url",
        "http://example.test/DRF",
    ]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains("clear text") || stderr.contains("https"),
        "stderr: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_missing_reuse_from_directory() {
    let dir = temp_dir("reuse");
    let snap = dir.to_string_lossy().into_owned();
    let missing = dir.join("nope").to_string_lossy().into_owned();
    let (code, _, stderr) = run(&[
        "--snapshot",
        &snap,
        "--oc",
        "DUMMY",
        "--targets",
        "law",
        "--reuse-from",
        &missing,
    ]);
    assert_ne!(code, 0);
    assert!(stderr.contains("--reuse-from"), "stderr: {stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_unknown_target() {
    let dir = temp_dir("unknown");
    let snap = dir.to_string_lossy().into_owned();
    let (code, _, stderr) = run(&["--snapshot", &snap, "--targets", "noSuchTarget"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("unknown target"), "stderr: {stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

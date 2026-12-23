//! 이슈 #1157 항목 4 INV-10 대조 테스트:
//! `klaw-emit --cache-sig` 단독 호출은 exit 0 및 정준 JSON 스키마를 출력하고,
//! 여분 인자가 붙은 모든 변형은 사용법 오류(exit 2)와 빈 stdout으로 즉시 거부한다.

use std::process::Command;

fn bin() -> String {
    std::env::var("CARGO_BIN_EXE_klaw-emit").expect("CARGO_BIN_EXE_klaw-emit")
}

#[test]
fn inv10_cache_sig_sole_flag_succeeds_and_extra_args_exit_2() {
    // 양성 대조: `--cache-sig` 단독 호출은 exit 0 + 단일 줄 유효 JSON 출력 + 빈 stderr
    let ok = Command::new(bin())
        .arg("--cache-sig")
        .output()
        .expect("run klaw-emit --cache-sig");
    assert_eq!(
        ok.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(
        ok.stderr.is_empty(),
        "successful --cache-sig must not pollute stderr: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8_lossy(&ok.stdout);
    assert_eq!(
        stdout.lines().count(),
        1,
        "expected single-line JSON: {stdout}"
    );
    let parsed = klaw_emit::pyval::parse_json(stdout.trim()).expect("valid --cache-sig JSON");
    assert_eq!(
        parsed.get("bin").and_then(|v| v.as_str()),
        Some("klaw-emit")
    );
    assert!(parsed
        .get("code_sem_hash")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.starts_with("KLW_EMIT_ALL_")));

    // 음성 대조: 여분 위치 인자·옵션·중복 플래그·빈 인자 모두 exit 2 + 빈 stdout 으로 거부해야 한다.
    let neg_cases: &[&[&str]] = &[
        &["--cache-sig", "extra"],
        &["--cache-sig", "--jobs", "1"],
        &["--cache-sig", "--cache-sig"],
        &["--cache-sig", ""],
    ];
    for args in neg_cases {
        let out = Command::new(bin())
            .args(*args)
            .output()
            .expect("run klaw-emit --cache-sig with extra args");
        assert_eq!(
            out.status.code(),
            Some(2),
            "args={args:?} must exit 2, got {:?} (stderr={})",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout.is_empty(),
            "args={args:?} must not emit partial cache-sig JSON on stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--cache-sig") && stderr.contains("usage:"),
            "args={args:?} stderr must explain --cache-sig rejection and usage, got: {stderr}"
        );
    }
}

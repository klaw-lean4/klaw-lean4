//! `klaw-sem` CLI 통합 시험 (#760).
//!
//! 통합 시험은 Cargo 가 `klaw-sem` 실행 파일을 자동으로 빌드하고 `CARGO_BIN_EXE_klaw-sem` 으로
//! 경로를 넘겨주므로, `cargo build` 를 먼저 돌리지 않은 `cargo test` 에서도 늘 실행된다.

use serde_json::{json, Value};
use std::path::PathBuf;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_sem_cli_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// #760: 법령 오류로 penalty 단계를 건너뛰면서도 옛 penalty 산출 파일이 남았다.
#[test]
fn issue_760_stale_penalty_outputs_removed_when_step_skipped() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("stale_pen");
    let laws = d.join("laws.jsonl");
    let out = d.join("out");
    let pen = d.join("penalty.jsonl");
    let stats = d.join("penalty-stats.json");
    std::fs::write(&laws, format!("{}\n", json!({"id": "BAD2", "name": "실패법", "kind": "법률", "articles": "not_a_list"}))).unwrap();
    std::fs::write(&pen, "{\"stale\":1}\n").unwrap();
    std::fs::write(&stats, "{}").unwrap();
    let status = std::process::Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--version",
            "vtest",
            "--penalty",
            &pen.to_string_lossy(),
            "--penalty-stats",
            &stats.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(!pen.exists(), "법령 오류로 penalty 를 건너뛰면 옛 산출물을 지워야 함");
    assert!(!stats.exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn test_cli_run_exits_nonzero_on_law_error() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let dir = tmp_dir("cli_fail");
    let laws_p = dir.join("laws.jsonl");
    let out_dir = dir.join("out");
    let pen_p = dir.join("penalty.jsonl");
    let rep_p = dir.join("report.json");
    std::fs::create_dir_all(out_dir.join("sem").join("_rec")).unwrap();
    // 손상된 구버전 sem 캐시 및 구버전 _rec 캐시·색인이 남아 있어도 재분석 실패 시 모두 정리되고 rc=1 로 종료해야 한다.
    std::fs::write(out_dir.join("sem").join("BADCLI.jsonl"), "{corrupt_stale_cache\n").unwrap();
    let rec_ver_str = "[\"vtest\",\"rhash\",false]";
    let rec_ver_p = klaw_rec::recpkl::ver_of(rec_ver_str).unwrap();
    let stale_rec_p = klaw_rec::recpkl::rec_path(&out_dir.join("sem").join("_rec"), "BADCLI");
    std::fs::write(&stale_rec_p, b"stale_rec_payload").unwrap();
    let mut stale_idx = klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
    stale_idx.map.insert(
        "BADCLI".into(),
        klaw_rec::recpkl::P::Tuple(vec![
            klaw_rec::recpkl::P::Str("old_sha".into()),
            klaw_rec::recpkl::P::Str("old_cs".into()),
            klaw_rec::recpkl::P::Str("old_sig".into()),
        ]),
    );
    stale_idx.save(&out_dir.join("sem").join("_rec_index.pkl")).unwrap();
    let bad_law = json!({
        "id": "BADCLI",
        "name": "실패법",
        "kind": "법률",
        "sha256": "1234",
        "articles": "not_a_list"
    });
    std::fs::write(&laws_p, format!("{bad_law}\n")).unwrap();
    let status = std::process::Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws_p.to_string_lossy(),
            "--out",
            &out_dir.to_string_lossy(),
            "--version",
            "vtest",
            "--rec-ver",
            rec_ver_str,
            "--penalty",
            &pen_p.to_string_lossy(),
            "--report",
            &rep_p.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1), "법령 오류 발생 시 klaw-sem run 은 종료 코드 1 이어야 함");
    assert!(!out_dir.join("sem").join("BADCLI.jsonl").exists());
    assert!(!stale_rec_p.exists(), "실패 법령의 구버전 _rec 피클이 삭제되어야 함");
    let reloaded_idx = klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
    assert!(!reloaded_idx.map.contains_key("BADCLI"), "실패 법령이 _rec_index.pkl 에 남으면 안 됨");
    let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep_p).unwrap()).unwrap();
    assert_eq!(rep_v["errors"], json!(1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// #816: 단독 `ord-deleg`·`run --ord-deleg-only` 도 법령 오류는 종료 코드 1 로 끝난다
/// (사용법·입출력 오류의 2 와 구분). 성공한 법령의 행은 오류가 있어도 쓴다.
#[test]
fn issue_816_ord_deleg_standalone_exits_one_on_law_error() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("ord_standalone");
    let laws = d.join("laws.jsonl");
    let good = json!({"id": "GOOD1", "name": "정상법", "kind": "법률",
        "articles": [{"code": 100, "text": "필요한 사항은 조례로 정한다.", "paras": []}]});
    let bad = json!({"id": "BAD1", "name": "실패법", "kind": "법률", "articles": "not_a_list"});
    std::fs::write(&laws, format!("{good}\n{bad}\n")).unwrap();
    for (tag, args) in [
        ("sub", vec!["ord-deleg", "--laws"]),
        ("only", vec!["run", "--ord-deleg-only", "--laws"]),
    ] {
        let out = d.join(tag);
        let status = std::process::Command::new(bin)
            .args(&args)
            .arg(&laws)
            .arg("--out")
            .arg(&out)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(1), "{tag}: 법령 오류는 종료 코드 1 이어야 함");
        let body = std::fs::read_to_string(out.join("ordinance_delegations.jsonl")).unwrap();
        assert!(body.contains("GOOD1"), "{tag}: 성공한 법령의 행은 써야 함: {body}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

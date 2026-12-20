//! 이슈 #929 재현: 원본 법령 정의가 빠진 인용·결함이 여럿일 때 `klaw-emit` 이
//! HashMap 순회 순서가 아니라 정렬된 첫 키를 오류 대상으로 보고한다.
//!
//! `klaw-emit` 바이너리를 여러 번 돌려 오류 문구가 실행마다 같아야 한다(수정 전 코드는
//! 프로세스마다 HashMap 해시 시드가 달라 빠진 키 중 어느 것을 고를지 바뀐다).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("klaw_emit_929_{}_{}_{}", tag, std::process::id(), n));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        TmpDir(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn kernel() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC")
}

fn bin() -> &'static str {
    static P: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    P.get_or_init(|| std::env::var("CARGO_BIN_EXE_klaw-emit").unwrap())
}

const LAW: &str = r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#;

fn run_emit(dir: &Path, refs: &str, faults: &str) -> String {
    fs::write(dir.join("laws.jsonl"), format!("{LAW}\n")).unwrap();
    fs::write(dir.join("refs.jsonl"), refs).unwrap();
    fs::write(dir.join("faults.jsonl"), faults).unwrap();
    let out = Command::new(bin())
        .arg("--laws")
        .arg(dir.join("laws.jsonl"))
        .arg("--refs")
        .arg(dir.join("refs.jsonl"))
        .arg("--faults")
        .arg(dir.join("faults.jsonl"))
        .arg("--out")
        .arg(dir.join("out"))
        .arg("--kernel")
        .arg(kernel())
        .arg("--jobs")
        .arg("1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "빠진 원본 법령은 오류여야 함");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn missing_source_law_error_is_deterministic_and_picks_first_sorted_key() {
    let tmp = TmpDir::new("refs-order");
    let refs = [
        r#"{"status":"ok","src":"000003","src_art":1000,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":0,"dst_item":0}"#,
        r#"{"status":"ok","src":"000002","src_art":1000,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":0,"dst_item":0}"#,
    ]
    .join("\n")
        + "\n";
    let mut seen = BTreeSet::new();
    for _ in 0..12 {
        let err = run_emit(tmp.path(), &refs, "");
        assert!(err.contains("refs 의 원본 법령 정의가 laws 에 없음: s000002"), "정렬된 첫 키가 아님: {err}");
        seen.insert(err);
    }
    assert_eq!(seen.len(), 1, "실행마다 오류 대상이 바뀌었다: {seen:?}");
}

#[test]
fn missing_fault_source_law_error_is_deterministic_and_picks_first_sorted_key() {
    let tmp = TmpDir::new("faults-order");
    let fault = |law: &str| {
        format!(
            r#"{{"grade":"A","kind":"danglingArticle","law":"{law}","dst":"000001","art":1000,"para":0,"item":0,"dst_art":1000,"dst_para":0,"dst_item":0}}"#
        )
    };
    let faults = format!("{}\n{}\n", fault("000003"), fault("000002"));
    let mut seen = BTreeSet::new();
    for _ in 0..12 {
        let err = run_emit(tmp.path(), "", &faults);
        assert!(err.contains("faults 의 원본 법령 정의가 laws 에 없음: s000002"), "정렬된 첫 키가 아님: {err}");
        seen.insert(err);
    }
    assert_eq!(seen.len(), 1, "실행마다 오류 대상이 바뀌었다: {seen:?}");
}

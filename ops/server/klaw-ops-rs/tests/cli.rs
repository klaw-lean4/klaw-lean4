//! #657 재현 입력을 실제 바이너리로 돌린다.
//!
//! `main` 의 배선(플래그 오타가 모의 실행으로 오해되던 문제, `KEEP_DAYS` 검증, `--help` 의 부작용)은
//! 단위 시험의 파서 시험만으로는 잡히지 않는다. HOME 을 임시 폴더로 돌려 실제 설정 파일과
//! 실제 삭제·동결 경로를 그대로 지나간다.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "klaw_ops_cli_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_janitor_env(home: &Path, roots: &Path, keep_days: &str) {
    let cfg = home.join(".config/klaw");
    fs::create_dir_all(&cfg).unwrap();
    fs::write(cfg.join("health.env"), "").unwrap();
    fs::write(
        cfg.join("janitor.env"),
        format!(
            "ROOTS={}\nKEEP_DAYS={}\nKEEP=\nDELETE=1\n",
            roots.display(),
            keep_days
        ),
    )
    .unwrap();
}

fn old_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    let status = Command::new("touch")
        .args(["-m", "-t", "202001010000"])
        .arg(path)
        .status()
        .expect("run touch");
    assert!(status.success(), "touch 실패: {}", path.display());
}

fn janitor() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_klaw-janitor"));
    c.env_remove("XDG_CONFIG_HOME");
    c
}

fn psi_guard() -> Command {
    Command::new(env!("CARGO_BIN_EXE_klaw-psi-guard"))
}

#[test]
fn janitor_help_does_not_delete_anything() {
    let td = TempDir::new("help");
    let home = td.path().join("home");
    let root = td.path().join("root");
    write_janitor_env(&home, &root, "7");
    let victim = root.join("old-build");
    old_dir(&victim);

    let out = janitor()
        .args(["--help"])
        .env("HOME", &home)
        .output()
        .expect("run klaw-janitor --help");

    assert!(out.status.success(), "--help 는 0 으로 끝나야 한다");
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("klaw-janitor"), "사용법이 보여야 한다: {text}");
    assert!(
        victim.is_dir(),
        "DELETE=1 인데 `--help` 가 실제 폴더를 지웠다: {}",
        victim.display()
    );
}

#[test]
fn janitor_typo_flag_is_rejected_before_delete() {
    let td = TempDir::new("typo");
    let home = td.path().join("home");
    let root = td.path().join("root");
    write_janitor_env(&home, &root, "7");
    let victim = root.join("old-build");
    old_dir(&victim);

    let out = janitor()
        .args(["--dryrun"])
        .env("HOME", &home)
        .output()
        .expect("run klaw-janitor --dryrun");

    assert_eq!(out.status.code(), Some(2), "모르는 플래그는 2 로 거부되어야 한다");
    assert!(
        victim.is_dir(),
        "오타 플래그가 실제 폴더를 지웠다: {}",
        victim.display()
    );
}

#[test]
fn janitor_invalid_keep_days_stops_before_delete() {
    for keep in ["-1", "0", "NaN"] {
        let td = TempDir::new(&format!("keep_{}", keep.replace('-', "neg")));
        let home = td.path().join("home");
        let root = td.path().join("root");
        write_janitor_env(&home, &root, keep);
        let fresh = root.join("just-made");
        fs::create_dir_all(&fresh).unwrap();

        let out = janitor()
            .env("HOME", &home)
            .output()
            .expect("run klaw-janitor");

        assert_eq!(out.status.code(), Some(2), "KEEP_DAYS={keep} 는 설정 오류다");
        assert!(
            fresh.is_dir(),
            "KEEP_DAYS={keep} 에서 방금 만든 폴더가 지워졌다: {}",
            fresh.display()
        );
    }
}

#[test]
fn janitor_still_deletes_old_dir_with_valid_config() {
    let td = TempDir::new("ok");
    let home = td.path().join("home");
    let root = td.path().join("root");
    write_janitor_env(&home, &root, "7");
    let old = root.join("old-build");
    let fresh = root.join("just-made");
    old_dir(&old);
    fs::create_dir_all(&fresh).unwrap();

    let out = janitor()
        .env("HOME", &home)
        .output()
        .expect("run klaw-janitor");

    assert!(out.status.success(), "정상 설정은 0 으로 끝나야 한다");
    assert!(!old.exists(), "기준(7일)을 넘긴 폴더는 지워져야 한다");
    assert!(fresh.is_dir(), "방금 만든 폴더는 남아야 한다");
}

#[test]
fn psi_guard_help_prints_usage_without_running() {
    let out = psi_guard()
        .args(["--help"])
        .output()
        .expect("run klaw-psi-guard --help");
    assert!(out.status.success(), "--help 는 0 으로 끝나야 한다");
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("--freeze"), "사용법이 보여야 한다: {text}");
    assert!(out.stdout.is_empty(), "--help 는 상태 JSON 을 내지 않는다");
}

#[test]
fn psi_guard_typo_flag_never_freezes_cgroup() {
    let td = TempDir::new("freeze");
    let cg = td.path().join("cg");
    let target = cg.join("buildsvc");
    fs::create_dir_all(&target).unwrap();
    let freeze = target.join("cgroup.freeze");
    fs::write(&freeze, "0\n").unwrap();

    let pressure = td.path().join("pressure");
    fs::write(
        &pressure,
        "some avg10=0.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
    )
    .unwrap();
    let meminfo = td.path().join("meminfo");
    fs::write(&meminfo, "MemAvailable: 2000000 kB\n").unwrap();

    let out = psi_guard()
        .args([
            "--dryrun",
            "--once",
            "--pressure",
            pressure.to_str().unwrap(),
            "--meminfo",
            meminfo.to_str().unwrap(),
            "--freeze",
            "buildsvc",
        ])
        .env("KLAW_PSI_CGROUP_ROOT", &cg)
        .env("HOME", td.path())
        .output()
        .expect("run klaw-psi-guard --dryrun");

    assert_eq!(out.status.code(), Some(2), "모르는 플래그는 2 로 거부되어야 한다");
    let got = fs::read_to_string(&freeze).unwrap();
    assert_eq!(got.trim(), "0", "오타 플래그인데 cgroup 을 동결했다");
}

#[test]
fn psi_guard_missing_memavailable_does_not_freeze_cgroup() {
    let td = TempDir::new("nomemavail");
    let cg = td.path().join("cg");
    let target = cg.join("buildsvc");
    fs::create_dir_all(&target).unwrap();
    let freeze = target.join("cgroup.freeze");
    fs::write(&freeze, "0\n").unwrap();

    let pressure = td.path().join("pressure");
    fs::write(
        &pressure,
        "some avg10=0.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
    )
    .unwrap();
    let meminfo = td.path().join("meminfo");
    fs::write(&meminfo, "MemTotal: 48000000 kB\nMemFree: 40000000 kB\n").unwrap();

    let out = psi_guard()
        .args([
            "--once",
            "--pressure",
            pressure.to_str().unwrap(),
            "--meminfo",
            meminfo.to_str().unwrap(),
            "--freeze",
            "buildsvc",
        ])
        .env("KLAW_PSI_CGROUP_ROOT", &cg)
        .env("HOME", td.path())
        .output()
        .expect("run klaw-psi-guard");

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("\"crit\""),
        "MemAvailable 누락이 crit 동결로 새어 나왔다: {stdout}"
    );
    let got = fs::read_to_string(&freeze).unwrap();
    assert_eq!(got.trim(), "0", "읽지 못한 표본으로 cgroup 을 동결했다");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("MemAvailable"),
        "읽지 못한 이유를 표준 오류에 남겨야 한다: {stderr}"
    );
}

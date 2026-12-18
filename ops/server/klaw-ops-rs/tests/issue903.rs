//! `#903` 회귀 테스트: 상태 도구(`klaw-status`)가 `queue.env` 를 klaw-queue 와 같은 규칙으로
//! 읽는지 확인한다. 인용부호 밖 `#` 주석과 `$HOME` 환경변수 확장이 적용되어야 한다.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write_exec(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
    let mut perm = fs::metadata(path).unwrap().permissions();
    perm.set_mode(0o755);
    fs::set_permissions(path, perm).unwrap();
}

#[test]
fn issue_903_status_reads_queue_env_with_queue_rules() {
    let dir = std::env::temp_dir().join(format!("klaw-ops-903-status-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let home = dir.join("home");
    let cfg = home.join(".config/klaw");
    let state = home.join(".local/state/klaw");
    let bin = dir.join("bin");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&state).unwrap();
    fs::create_dir_all(&bin).unwrap();

    // $HOME 확장과 인용부호 밖 '#' 주석(공백 없이 붙어 있어도)을 모두 거친다.
    fs::write(cfg.join("queue.env"), "QUEUE_LOCK=$HOME/queue.lock#frag # 주석\n").unwrap();
    fs::write(cfg.join("status.env"), "DISKS=/\nMEM_WARN=100\nCHANNEL=123\n").unwrap();

    write_exec(&bin.join("df"), "#!/bin/sh\nprintf 'Use%%\\n 42%%\\n'\n");
    write_exec(&bin.join("systemctl"), "#!/bin/sh\nexit 0\n");
    write_exec(&bin.join("klaw-queue"), "#!/bin/sh\nprintf '비어 있음\\n'\n");
    write_exec(
        &bin.join("curl"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"id\":\"1\"}\\n200'\n",
    );

    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run_once = || {
        Command::new(env!("CARGO_BIN_EXE_klaw-status"))
            .arg("--check")
            .env("HOME", &home)
            .env("PATH", &path)
            .env("DISCORD_BOT_TOKEN", "test-token")
            .env("DISCORD_GUILD_ID", "1")
            .env("KLAW_CURL_BIN", bin.join("curl"))
            .output()
            .expect("run klaw-status")
    };
    let first = run_once();
    assert_eq!(
        first.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    // warn 수준은 두 번째 확인에서 확정된다(기존 완충 규칙).
    let out = run_once();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stdout={stdout}\nstderr={stderr}");

    let expected = home.join("queue.lock.pause");
    assert!(
        expected.exists(),
        "queue.env 의 QUEUE_LOCK 을 $HOME 확장·# 주석 규칙으로 읽어야 한다: stdout={stdout}\nstderr={stderr}"
    );
    let body = fs::read_to_string(&expected).unwrap_or_default();
    assert!(body.starts_with("klaw-status"), "pause 파일 내용: {body:?}");
    let wrong = PathBuf::from(format!("{}/queue.lock#frag.pause", home.display()));
    assert!(!wrong.exists(), "'#' 뒤를 값으로 남기면 안 된다");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn issue_903_status_follows_symlinked_klaw_queue_shared_env() {
    let dir =
        std::env::temp_dir().join(format!("klaw-ops-903-shared-qenv-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let home = dir.join("home");
    let cfg = home.join(".config/klaw");
    let state = home.join(".local/state/klaw");
    let bin = dir.join("bin");
    let shared = dir.join("shared-ops");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&state).unwrap();
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&shared).unwrap();

    // 개인 ~/.config/klaw/queue.env 없이, 심링크된 klaw-queue 옆 공용 queue.env 만 있는 서버 구성.
    // status.env 에 빈 QUEUE_LOCK= 이 있어도 공용 queue.env 로 넘어가야 한다.
    write_exec(&shared.join("klaw-queue"), "#!/bin/sh\nprintf '비어 있음\\n'\n");
    std::os::unix::fs::symlink(shared.join("klaw-queue"), bin.join("klaw-queue")).unwrap();
    fs::write(
        shared.join("queue.env"),
        "QUEUE_LOCK=$HOME/shared$.lock#comment\n",
    )
    .unwrap();
    fs::write(
        cfg.join("status.env"),
        "DISKS=/\nMEM_WARN=100\nCHANNEL=123\nQUEUE_LOCK=   \n",
    )
    .unwrap();

    write_exec(&bin.join("df"), "#!/bin/sh\nprintf 'Use%%\\n 42%%\\n'\n");
    write_exec(&bin.join("systemctl"), "#!/bin/sh\nexit 0\n");
    write_exec(
        &bin.join("curl"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"id\":\"1\"}\\n200'\n",
    );

    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run_once = || {
        Command::new(env!("CARGO_BIN_EXE_klaw-status"))
            .arg("--check")
            .env("HOME", &home)
            .env("PATH", &path)
            .env_remove("QUEUE_LOCK")
            .env_remove("KLAW_BUILD_LOCK")
            .env_remove("KLAW_QUEUE_ENV")
            .env_remove("KLAW_QUEUE")
            .env("DISCORD_BOT_TOKEN", "test-token")
            .env("DISCORD_GUILD_ID", "1")
            .env("KLAW_CURL_BIN", bin.join("curl"))
            .output()
            .expect("run klaw-status")
    };
    assert_eq!(run_once().status.code(), Some(0));
    let out = run_once();
    assert_eq!(out.status.code(), Some(0));

    let expected = home.join("shared$.lock.pause");
    assert!(
        expected.exists(),
        "심링크된 klaw-queue 옆 공용 queue.env 에서 QUEUE_LOCK 을 읽어야 한다"
    );

    let _ = fs::remove_dir_all(&dir);
}

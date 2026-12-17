//! klaw-queue-board 의 배선(실행 인자, 스냅샷 시간 상한, 상태 파일, 채널 변경, 게시 응답)을
//! 실제 바이너리로 돌린다 (#727).
//!
//! 단위 시험은 순수 함수만 본다. 아래 경계는 `main`·`snapshot`·`publish` 의 배선이라
//! 가짜 `klaw-queue`(스냅샷 공급)와 가짜 `curl`(Discord 응답)을 두고 실제 프로세스를 띄워 확인한다.
//! HOME 을 임시 폴더로 돌리므로 실제 설정·상태 파일은 건드리지 않는다.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(1);

const SNAP: &str = r#"{"engine":"klaw-queue-rs","paused":"","outsider":null,"budget":38654705664,"cap_cpu":12,"mem":{"total":51539607552,"used":25769803776,"swap":0,"swap_used":0},"running":[],"waiting":[],"done":[]}"#;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "klaw_board_727_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn write_exec(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn cfg_dir(td: &TempDir) -> PathBuf {
    let d = td.join("home/.config/klaw");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("health.env"), "").unwrap();
    d
}

/// 최근에 만든 Discord 메시지 id (눈금). 55분 회전 안에 있으므로 PATCH 대상이 된다.
fn recent_mid_offset(delta: u64) -> String {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut id = ((now_ms - 1_420_070_400_000) << 22) | 1;
    id = id.saturating_add(delta);
    id.to_string()
}

fn recent_mid() -> String {
    recent_mid_offset(0)
}

#[cfg(unix)]
fn fake_queue(td: &TempDir, body: &str) -> PathBuf {
    let p = td.join("fake-queue.sh");
    write_exec(&p, body);
    p
}

/// Discord 응답을 흉내 내고 호출을 기록한다. 모드: `ok`, `no_id`, `patch_500`.
#[cfg(unix)]
fn fake_curl(td: &TempDir) -> PathBuf {
    let p = td.join("fake-curl.sh");
    write_exec(
        &p,
        r#"#!/usr/bin/env bash
method="GET"; url=""; body=""; prev=""
for a in "$@"; do
  case "$prev" in
    -X) method="$a" ;;
    -d) body="$a" ;;
  esac
  prev="$a"
done
url="${!#}"
printf '%s %s %s\n' "$method" "$url" "$body" >> "$FAKE_CURL_LOG"
case "$method" in
  POST)
    if [ "${FAKE_CURL_MODE:-ok}" = "no_id" ]; then printf '{}\n200'; else printf '{"id":"%s"}\n200' "$FAKE_ID"; fi ;;
  PATCH)
    if [ "${FAKE_CURL_MODE:-ok}" = "patch_500" ]; then printf '{"message":"boom"}\n500'; else printf '{}\n200'; fi ;;
  *) printf '\n204' ;;
esac
"#,
    );
    p
}

struct Board {
    child: Child,
}

impl Board {
    fn stop(&mut self) {
        let pid = self.child.id().to_string();
        let _ = Command::new("kill").args(["-TERM", &pid]).status();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return;
                }
            }
        }
    }
}

#[cfg(unix)]
fn board_command(td: &TempDir, queue: &Path, curl: &Path, cfg: &str) -> Command {
    let d = cfg_dir(td);
    fs::write(d.join("queue-board.env"), cfg).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_klaw-queue-board"));
    c.env("HOME", td.join("home"))
        .env_remove("XDG_CONFIG_HOME")
        .env("KLAW_QUEUE", queue)
        .env("KLAW_CURL_BIN", curl)
        .env("DISCORD_BOT_TOKEN", "placeholder_token")
        .env("DISCORD_GUILD_ID", "123")
        .env("FAKE_CURL_LOG", td.join("curl.log"))
        .env("FAKE_ID", recent_mid_offset(4096))
        .env("KLAW_BOARD_POLL_SEC", "1");
    c
}

#[cfg(unix)]
fn log_text(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

#[cfg(unix)]
fn wait_for(path: &Path, needle: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if log_text(path).contains(needle) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    log_text(path).contains(needle)
}

#[cfg(unix)]
#[test]
fn print_reports_failure_instead_of_silent_zero_727() {
    let td = TempDir::new("print");
    let queue = fake_queue(&td, "#!/bin/sh\nexit 1\n");
    let curl = fake_curl(&td);
    let out = board_command(&td, &queue, &curl, "LOG_LINES=0\n")
        .arg("--print")
        .output()
        .expect("run board");
    assert!(!out.status.success(), "실패를 0 으로 숨김: {:?}", out.status);
    assert!(out.stdout.is_empty(), "got={:?}", String::from_utf8_lossy(&out.stdout));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("스냅샷"), "stderr={err}");
}

#[cfg(unix)]
#[test]
fn unknown_flag_is_rejected_before_daemon_runs_727() {
    let td = TempDir::new("flag");
    let marker = td.join("queue-called");
    let queue = fake_queue(
        &td,
        &format!(
            "#!/bin/sh\necho called >> '{}'\nprintf '%s' '{}'\n",
            marker.display(),
            SNAP
        ),
    );
    let curl = fake_curl(&td);
    let mut cmd = board_command(&td, &queue, &curl, "LOG_LINES=0\n");
    cmd.env_remove("DISCORD_BOT_TOKEN");
    let out = cmd.arg("--prnit").output().expect("run board");
    assert_eq!(out.status.code(), Some(2), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert!(!marker.exists(), "오타 인자가 데몬 실행으로 이어짐");
}

#[cfg(unix)]
#[test]
fn queue_command_has_a_time_limit_727() {
    let td = TempDir::new("timeout");
    let queue = fake_queue(&td, "#!/bin/sh\nsleep 8\n");
    let curl = fake_curl(&td);
    let started = Instant::now();
    let out = board_command(&td, &queue, &curl, "LOG_LINES=0\n")
        .arg("--print")
        .env("KLAW_QUEUE_TIMEOUT_MS", "300")
        .output()
        .expect("run board");
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(5), "시간 상한 없이 매달림: {elapsed:?}");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("시간 초과"),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(unix)]
#[test]
fn corrupt_state_recovers_from_backup_without_duplicate_message_727() {
    let td = TempDir::new("bak");
    let d = cfg_dir(&td);
    let mid = recent_mid();
    // 본 상태는 손상, 백업 사본은 정상 → 백업의 메시지를 고쳐야 하고 새 메시지를 만들면 안 된다.
    fs::write(d.join("queue-board.json"), "{not json").unwrap();
    fs::write(
        d.join("queue-board.json.bak"),
        format!("{{\"channel\":\"111\",\"chan\":\"111\",\"mid\":\"{mid}\"}}"),
    )
    .unwrap();
    let queue = fake_queue(&td, &format!("#!/bin/sh\nprintf '%s' '{}'\n", SNAP));
    let curl = fake_curl(&td);
    let mut board = Board {
        child: board_command(&td, &queue, &curl, "CHANNEL=111\nLOG_LINES=0\n")
            .spawn()
            .expect("spawn board"),
    };
    let log = td.join("curl.log");
    let patched = wait_for(&log, "PATCH https://discord.com/api/v10/channels/111/messages/", Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(500));
    board.stop();
    let text = log_text(&log);
    assert!(patched, "백업 상태로 복구하지 못함: {text}");
    assert!(!text.contains("POST "), "새 메시지를 또 만듦: {text}");
}

#[cfg(unix)]
#[test]
fn post_without_id_is_an_error_and_keeps_state_clean_727() {
    let td = TempDir::new("noid");
    let d = cfg_dir(&td);
    let state = d.join("queue-board.json");
    let queue = fake_queue(&td, &format!("#!/bin/sh\nprintf '%s' '{}'\n", SNAP));
    let curl = fake_curl(&td);
    let mut board = Board {
        child: board_command(&td, &queue, &curl, "CHANNEL=111\nLOG_LINES=0\n")
            .env("FAKE_CURL_MODE", "no_id")
            .spawn()
            .expect("spawn board"),
    };
    let log = td.join("curl.log");
    assert!(wait_for(&log, "POST ", Duration::from_secs(10)), "게시 시도 없음");
    std::thread::sleep(Duration::from_millis(300));
    board.stop();
    let saved = fs::read_to_string(&state).unwrap_or_default();
    assert!(!saved.contains("\"mid\":\"\""), "빈 id 를 상태에 저장함: {saved}");
    assert!(!saved.contains("\"mid\""), "id 없는 응답을 상태에 남김: {saved}");
}

#[cfg(unix)]
#[test]
fn channel_change_posts_in_new_channel_and_deletes_old_727() {
    let td = TempDir::new("chan");
    let d = cfg_dir(&td);
    let mid = recent_mid();
    fs::write(
        d.join("queue-board.json"),
        format!("{{\"channel\":\"111\",\"chan\":\"build-queue\",\"mid\":\"{mid}\"}}"),
    )
    .unwrap();
    let queue = fake_queue(&td, &format!("#!/bin/sh\nprintf '%s' '{}'\n", SNAP));
    let curl = fake_curl(&td);
    let mut board = Board {
        child: board_command(&td, &queue, &curl, "CHANNEL=222\nLOG_LINES=0\n")
            .spawn()
            .expect("spawn board"),
    };
    let log = td.join("curl.log");
    let posted = wait_for(&log, "POST https://discord.com/api/v10/channels/222/messages", Duration::from_secs(10));
    // 새 메시지를 만든 뒤 옛 메시지를 지운다. 지우기는 비동기 로그라 조금 기다린다.
    let deleted = wait_for(
        &log,
        &format!("DELETE https://discord.com/api/v10/channels/111/messages/{mid}"),
        Duration::from_secs(10),
    );
    board.stop();
    let text = log_text(&log);
    assert!(posted, "새 채널에 게시하지 않음: {text}");
    assert!(deleted, "옛 채널 메시지를 지우지 않음: {text}");
}

#[cfg(unix)]
#[test]
fn repeated_patch_error_falls_back_to_new_message_727() {
    let td = TempDir::new("patch500");
    let d = cfg_dir(&td);
    let mid = recent_mid();
    fs::write(
        d.join("queue-board.json"),
        format!("{{\"channel\":\"111\",\"chan\":\"111\",\"mid\":\"{mid}\"}}"),
    )
    .unwrap();
    let queue = fake_queue(&td, &format!("#!/bin/sh\nprintf '%s' '{}'\n", SNAP));
    let curl = fake_curl(&td);
    let mut board = Board {
        child: board_command(&td, &queue, &curl, "CHANNEL=111\nLOG_LINES=0\n")
            .env("FAKE_CURL_MODE", "patch_500")
            .spawn()
            .expect("spawn board"),
    };
    let log = td.join("curl.log");
    let posted = wait_for(&log, "POST https://discord.com/api/v10/channels/111/messages", Duration::from_secs(20));
    board.stop();
    let text = log_text(&log);
    assert!(posted, "PATCH 오류가 이어져도 새 메시지를 만들지 못함: {text}");
}

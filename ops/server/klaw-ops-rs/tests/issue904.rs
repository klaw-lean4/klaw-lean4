//! `#904` 회귀 테스트: ops 바이너리의 비UTF-8 인자, 인자 무시, 숫자 상한,
//! 알림 실패 종료 코드, 상태 저장·알림보다 앞선 인쇄(EPIPE), 알림 재시도.
#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "klaw-ops-904-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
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

fn write_exec(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, body).expect("write script");
    let mut perm = fs::metadata(path).expect("meta").permissions();
    perm.set_mode(0o755);
    fs::set_permissions(path, perm).expect("chmod");
}

fn bad_arg() -> OsString {
    OsString::from_vec(vec![b'x', 0xff, b'y'])
}

struct Fx {
    dir: TempDir,
}

impl Fx {
    fn new(tag: &str) -> Self {
        let fx = Self { dir: TempDir::new(tag) };
        fs::create_dir_all(fx.home().join(".config/klaw")).unwrap();
        fs::create_dir_all(fx.mock_bin()).unwrap();
        fx.write_env("health.env", "CHANNEL=123\n");
        fx
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn mock_bin(&self) -> PathBuf {
        self.dir.path().join("mockbin")
    }

    fn curl_log(&self) -> PathBuf {
        self.dir.path().join("curl.log")
    }

    fn write_env(&self, name: &str, body: &str) {
        let p = self.home().join(".config/klaw").join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    fn write_mock_curl(&self, code: i32) {
        let log = self.curl_log();
        let path = self.mock_bin().join("curl");
        write_exec(
            &path,
            &format!(
                r#"#!/usr/bin/env bash
set -u
body=""
prev=""
for a in "$@"; do
  if [ "$prev" = "-d" ]; then body="$a"; fi
  prev="$a"
done
cat > /dev/null
printf '%s\n' "$body" >> '{log}'
printf '%s\n' '---' >> '{log}'
if [ {code} -ne 0 ]; then
  printf '%s\n' 'boom' >&2
  exit {code}
fi
printf '%s\n' '{{"id":"1"}}'
printf '%s\n' '200'
"#,
                log = log.display(),
                code = code
            ),
        );
    }

    fn cmd(&self, bin: &str) -> Command {
        let orig = std::env::var("PATH").unwrap_or_default();
        let mut c = Command::new(bin);
        c.env("HOME", self.home())
            .env("PATH", format!("{}:{}", self.mock_bin().display(), orig))
            .env("KLAW_CURL_BIN", self.mock_bin().join("curl"))
            .env("DISCORD_BOT_TOKEN", "test-token")
            .env("DISCORD_GUILD_ID", "1")
            .env_remove("DISCORD_TOKEN");
        c
    }

    fn embeds(&self) -> usize {
        let text = fs::read_to_string(self.curl_log()).unwrap_or_default();
        text.split("\n---\n")
            .filter(|c| !c.trim().is_empty())
            .count()
    }
}

// ───────────────────────── 비UTF-8 인자 ─────────────────────────

#[test]
fn ops_binaries_reject_non_utf8_args_with_exit_2() {
    let fx = Fx::new("nonutf8");
    for bin in [
        env!("CARGO_BIN_EXE_klaw-status"),
        env!("CARGO_BIN_EXE_klaw-queue-board"),
        env!("CARGO_BIN_EXE_klaw-psi-guard"),
        env!("CARGO_BIN_EXE_klaw-janitor"),
        env!("CARGO_BIN_EXE_klaw-ir-report"),
        env!("CARGO_BIN_EXE_klaw-boot-report"),
        env!("CARGO_BIN_EXE_klaw-psi-notify"),
    ] {
        let out = fx
            .cmd(bin)
            .arg(bad_arg())
            .stdin(Stdio::null())
            .output()
            .expect("run binary");
        assert_eq!(
            out.status.code(),
            Some(2),
            "{bin} 비UTF-8 인자: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("panicked"), "{bin}: {err}");
        assert!(err.contains("UTF-8"), "{bin}: {err}");
    }
}

// ───────────────────────── klaw-psi-notify ─────────────────────────

fn run_notify(fx: &Fx, args: &[&str], input: &str) -> std::process::Output {
    let mut child = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-psi-notify"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn klaw-psi-notify");
    // `--help`·오타 인자로 먼저 끝난 자식의 stdin 은 닫혀 있다. 쓰기 실패는 무시한다.
    let _ = child.stdin.as_mut().unwrap().write_all(input.as_bytes());
    drop(child.stdin.take());
    child.wait_with_output().unwrap()
}

#[test]
fn psi_notify_help_and_unknown_args_do_not_post_904() {
    let fx = Fx::new("notify-args");
    fx.write_mock_curl(0);
    let crit = r#"{"level":"crit","prev":"ok","some_avg10":30.0,"full_avg10":10.0,"avail_mb":1000}"#;

    let help = run_notify(&fx, &["--help"], crit);
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stderr).contains("klaw-psi-notify"));
    assert_eq!(fx.embeds(), 0, "--help 는 알림을 보내지 않는다");

    let typo = run_notify(&fx, &["--dry-run"], crit);
    assert_eq!(typo.status.code(), Some(2), "오타 플래그는 거부한다");
    assert_eq!(fx.embeds(), 0, "오타 플래그로 알림을 보내지 않는다");

    let help_then_typo = run_notify(&fx, &["--help", "--dry-run"], crit);
    assert_eq!(help_then_typo.status.code(), Some(2), "--help 뒤의 오타도 거부한다");
    assert_eq!(fx.embeds(), 0);
}

#[test]
fn psi_notify_delivery_failure_is_nonzero_904() {
    let fx = Fx::new("notify-fail");
    fx.write_mock_curl(1);
    let out = run_notify(
        &fx,
        &[],
        r#"{"level":"crit","prev":"ok","some_avg10":30.0,"full_avg10":10.0,"avail_mb":1000}"#,
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "전송 실패는 0 이 아니다: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fx.embeds(), 1, "전송을 시도한 흔적은 남는다");
}

#[test]
fn psi_notify_closed_stdout_still_sends_alert_904() {
    let fx = Fx::new("notify-epipe");
    fx.write_mock_curl(0);
    let mut child = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-psi-notify"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // stdout 읽는 쪽을 닫는다 → 인쇄는 EPIPE 다.
    drop(child.stdout.take());
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(br#"{"level":"crit","prev":"ok","some_avg10":30.0,"full_avg10":10.0,"avail_mb":1000}"#)
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(fx.embeds(), 1, "닫힌 stdout 때문에 알림이 빠지면 안 된다");
}

// ───────────────────────── klaw-boot-report ─────────────────────────

fn write_mock_journal(fx: &Fx, stdout: &str, code: i32, boots: &[&str]) {
    let out = fx.path().join("journal.out");
    let boot_list = fx.path().join("journal.boots");
    fs::write(&out, stdout).unwrap();
    fs::write(&boot_list, boots.join("\n")).unwrap();
    let path = fx.mock_bin().join("journalctl");
    write_exec(
        &path,
        &format!(
            r#"#!/usr/bin/env bash
for a in "$@"; do
  if [ "$a" = "--list-boots" ]; then cat '{boots}'; exit 0; fi
done
cat '{out}'
exit {code}
"#,
            boots = boot_list.display(),
            out = out.display(),
            code = code
        ),
    );
}

#[test]
fn boot_report_notify_failure_has_its_own_exit_code_904() {
    let fx = Fx::new("boot-notify-fail");
    fx.write_mock_curl(1);
    write_mock_journal(&fx, "", 0, &["-1 aaa", " 0 bbb"]);
    let ok = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-boot-report"))
        .output()
        .unwrap();
    assert_eq!(
        ok.status.code(),
        Some(3),
        "오류 없는 부팅 + 전송 실패: stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );

    write_mock_journal(
        &fx,
        "Dec 17 08:00:02 host kernel: Out of memory: Killed process 1 (x)\n",
        0,
        &["-1 aaa", " 0 bbb"],
    );
    let bad = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-boot-report"))
        .output()
        .unwrap();
    assert_eq!(
        bad.status.code(),
        Some(4),
        "커널 오류 + 전송 실패: stderr={}",
        String::from_utf8_lossy(&bad.stderr)
    );
}

#[test]
fn boot_report_rejects_unknown_flag_even_after_help_904() {
    let fx = Fx::new("boot-help-order");
    fx.write_mock_curl(0);
    write_mock_journal(&fx, "", 0, &["-1 aaa", " 0 bbb"]);
    let out = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-boot-report"))
        .args(["--help", "--bogus"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(fx.embeds(), 0);
}

#[test]
fn boot_report_closed_stdout_still_notifies_904() {
    let fx = Fx::new("boot-epipe");
    fx.write_mock_curl(0);
    write_mock_journal(&fx, "", 0, &["-1 aaa", " 0 bbb"]);
    let mut child = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-boot-report"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(fx.embeds(), 1, "닫힌 stdout 때문에 알림이 빠지면 안 된다");
}

// ───────────────────────── klaw-janitor ─────────────────────────

#[test]
fn janitor_closed_stdout_still_notifies_904() {
    let fx = Fx::new("janitor-epipe");
    fx.write_mock_curl(0);
    let roots = fx.path().join("roots");
    let old = roots.join("old-build");
    fs::create_dir_all(&old).unwrap();
    let st = Command::new("touch")
        .args(["-m", "-t", "202001010000"])
        .arg(&old)
        .status()
        .expect("touch");
    assert!(st.success());
    fx.write_env(
        "janitor.env",
        &format!(
            "ROOTS={}\nKEEP_DAYS=7\nKEEP=\nDELETE=0\n",
            roots.display()
        ),
    );
    let mut child = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-janitor"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(fx.embeds(), 1, "닫힌 stdout 때문에 알림이 빠지면 안 된다");
}

// ───────────────────────── klaw-queue-board ─────────────────────────

#[test]
fn queue_board_help_does_not_hide_unknown_args_904() {
    let fx = Fx::new("qb-args");
    let help = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-queue-board"))
        .arg("--help")
        .output()
        .unwrap();
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("klaw-queue-board"));

    for args in [["--help", "--bogus"], ["--bogus", "--help"]] {
        let out = fx
            .cmd(env!("CARGO_BIN_EXE_klaw-queue-board"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

// ───────────────────────── klaw-psi-guard ─────────────────────────

fn crit_sample(fx: &Fx) -> (PathBuf, PathBuf) {
    let pressure = fx.path().join("pressure");
    let meminfo = fx.path().join("meminfo");
    fs::write(
        &pressure,
        "some avg10=70.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=30.00 avg60=0.00 avg300=0.00 total=0\n",
    )
    .unwrap();
    fs::write(&meminfo, "MemTotal: 48000000 kB\nMemAvailable: 1000000 kB\n").unwrap();
    (pressure, meminfo)
}

#[test]
fn psi_guard_rejects_huge_timeout_and_interval_904() {
    let fx = Fx::new("guard-bounds");
    for args in [
        vec!["--freeze", "x", "--action-timeout", "1e30"],
        vec!["--freeze", "x", "--interval", "1e30"],
        vec!["--freeze", "x", "--calm-secs", "1e30"],
    ] {
        let out = fx
            .cmd(env!("CARGO_BIN_EXE_klaw-psi-guard"))
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("panicked"), "{args:?}: {err}");
    }
}

#[test]
fn psi_guard_closed_stdout_still_saves_and_notifies_904() {
    let fx = Fx::new("guard-epipe");
    let (pressure, meminfo) = crit_sample(&fx);
    // crit 에서 내릴 유닛의 systemctl 을 모두 성공으로 바꾼다.
    write_exec(&fx.mock_bin().join("systemctl"), "#!/usr/bin/env bash\nexit 0\n");
    let notify_log = fx.path().join("notify.log");
    let notify = fx.path().join("notify.sh");
    write_exec(
        &notify,
        &format!("#!/usr/bin/env bash\ncat >> '{}'\necho >> '{}'\n", notify_log.display(), notify_log.display()),
    );
    let status = fx.path().join("status.json");
    let mut child = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-psi-guard"))
        .args(["--once", "--stop", "demo.service", "--pressure"])
        .arg(&pressure)
        .arg("--meminfo")
        .arg(&meminfo)
        .arg("--status")
        .arg(&status)
        .arg("--notify-cmd")
        .arg(&notify)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert!(status.is_file(), "상태 파일이 저장돼야 한다");
    let notified = fs::read_to_string(&notify_log).unwrap_or_default();
    assert!(notified.contains("crit"), "알림이 빠지면 안 된다: {notified:?}");
}

#[test]
fn psi_guard_retries_failed_notification_on_next_tick_904() {
    let fx = Fx::new("guard-retry");
    let (pressure, meminfo) = crit_sample(&fx);
    write_exec(&fx.mock_bin().join("systemctl"), "#!/usr/bin/env bash\nexit 0\n");
    let attempts = fx.path().join("attempts");
    let ok_payload = fx.path().join("ok_payload.json");
    let notify = fx.path().join("notify.sh");
    write_exec(
        &notify,
        &format!(
            r#"#!/usr/bin/env bash
payload=$(cat)
f='{attempts}'
n=$(cat "$f" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "$f"
if [ "$n" -lt 2 ]; then exit 1; fi
printf '%s\n' "$payload" > '{ok_payload}'
exit 0
"#,
            attempts = attempts.display(),
            ok_payload = ok_payload.display()
        ),
    );
    let status = fx.path().join("status.json");
    let mut child = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-psi-guard"))
        .args(["--stop", "demo.service", "--interval", "0.05", "--action-timeout", "2", "--pressure"])
        .arg(&pressure)
        .arg("--meminfo")
        .arg(&meminfo)
        .arg("--status")
        .arg(&status)
        .arg("--notify-cmd")
        .arg(&notify)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let mut ok = false;
    while start.elapsed() < Duration::from_secs(5) {
        let n: i32 = fs::read_to_string(&attempts)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        if n >= 2 {
            ok = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let pid = child.id().to_string();
    // `kill` 은 셸 내장이라 실행 파일이 없는 환경이 있다.
    let _ = Command::new("bash")
        .args(["-c", &format!("kill -TERM {pid}")])
        .status();
    let start_kill = Instant::now();
    while start_kill.elapsed() < Duration::from_secs(5) {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let out = child.wait_with_output().unwrap();
    let n: i32 = fs::read_to_string(&attempts)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    assert!(ok, "알림 실패 뒤 다음 주기에 다시 시도해야 한다 (시도 {n}회): stderr={}",
        String::from_utf8_lossy(&out.stderr));
    assert!(n >= 2, "시도 {n}회");
    let delivered = fs::read_to_string(&ok_payload).unwrap_or_default();
    assert!(
        delivered.contains("demo.service 내림"),
        "재시도 알림에서도 전이 시점의 조치(actions)가 유실되면 안 된다: {delivered}"
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "두 번째 시도에서 알림이 나갔으면 종료 코드가 래치되지 않아야 한다: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn janitor_and_psi_guard_help_do_not_hide_unknown_args_904() {
    let fx = Fx::new("help-order-all");
    for (bin, bad_args) in [
        (env!("CARGO_BIN_EXE_klaw-janitor"), vec!["--help", "--bogus"]),
        (env!("CARGO_BIN_EXE_klaw-psi-guard"), vec!["--help", "--bogus"]),
        (env!("CARGO_BIN_EXE_klaw-psi-guard"), vec!["--help", "--freeze"]),
    ] {
        let out = fx.cmd(bin).args(&bad_args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{bin} {bad_args:?}: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

// ───────────────────────── klaw-ir-report ─────────────────────────

#[test]
fn ir_report_corrupt_state_is_an_error_not_a_reset_904() {
    let fx = Fx::new("ir-corrupt");
    let conf = fx.path().join("ir.env");
    fs::write(&conf, format!("INBOX={}\n", fx.path().join("inbox").display())).unwrap();
    let state = fx.path().join("state");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("status.json"), "{not json").unwrap();
    let out = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-ir-report"))
        .env("KLAW_IR_CONF", &conf)
        .env("KLAW_IR_STATE", &state)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "손상된 상태 파일은 빈 맵으로 덮지 않는다: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("손상"), "{err}");
    assert_eq!(fs::read_to_string(state.join("status.json")).unwrap(), "{not json");
}

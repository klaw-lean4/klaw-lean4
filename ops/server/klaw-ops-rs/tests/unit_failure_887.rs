//! #887 재현: `klaw-unit-failure` 의 시간 예산·상태·설정·전송·표시 경계.

use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let p =
            std::env::temp_dir().join(format!("klaw_ops_887_{tag}_{}_{seq}", std::process::id()));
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

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_klaw-unit-failure"))
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn write_exec(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Fixture {
    td: TempDir,
    home: PathBuf,
    mock: PathBuf,
    curl_log: PathBuf,
    curl: PathBuf,
    jargs: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let td = TempDir::new(tag);
        let home = td.path().join("home");
        let mock = td.path().join("mockbin");
        fs::create_dir_all(home.join(".config/klaw")).unwrap();
        fs::create_dir_all(&mock).unwrap();
        let curl_log = td.path().join("curl.log");
        let jargs = td.path().join("journal.args");
        let curl = mock.join("curl");
        write_exec(
            &curl,
            &format!(
                r#"#!/usr/bin/env bash
prev=""; hdr=""; url=""
for a in "$@"; do
  if [ "$prev" = "-D" ]; then hdr="$a"; fi
  prev="$a"
  url="$a"
done
cat > /dev/null
printf '%s\n' "$url" >> '{log}'
if [ -n "$hdr" ]; then printf 'HTTP/1.1 200 OK\r\n\r\n' > "$hdr"; fi
case "$url" in
  */guilds/*/channels) printf '%s\n' '[{{"id":"123","type":0,"name":"builds"}},{{"id":"555","type":5,"name":"notice"}}]' ;;
  *) printf '%s\n' '{{"id":"1"}}' ;;
esac
printf '%s\n' '200'
"#,
                log = curl_log.display()
            ),
        );
        Self {
            td,
            home,
            mock,
            curl_log,
            curl,
            jargs,
        }
    }

    fn systemctl(&self, props: &str) {
        write_exec(
            &self.mock.join("systemctl"),
            &format!(
                r#"#!/usr/bin/env bash
for a in "$@"; do
  if [ "$a" = "show" ]; then
    cat <<'PROPS'
{props}
PROPS
    exit 0
  fi
done
exit 0
"#
            ),
        );
    }

    fn systemctl_script(&self, body: &str) {
        write_exec(&self.mock.join("systemctl"), body);
    }

    fn journal_lines(&self, lines: &str) {
        write_exec(
            &self.mock.join("journalctl"),
            &format!(
                r#"#!/usr/bin/env bash
for a in "$@"; do printf '%s\n' "$a" >> '{args}'; done
cat <<'LINES'
{lines}
LINES
"#,
                args = self.jargs.display()
            ),
        );
    }

    fn journal_script(&self, body: &str) {
        write_exec(&self.mock.join("journalctl"), body);
    }

    fn state_file(&self) -> PathBuf {
        self.home.join(".local/state/klaw/unit-failure.json")
    }

    fn run(&self, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let orig_path = std::env::var("PATH").unwrap_or_default();
        let mut c = Command::new(bin());
        c.args(args)
            .env("HOME", &self.home)
            .env("PATH", format!("{}:{}", self.mock.display(), orig_path))
            .env("KLAW_CMD_TIMEOUT_SEC", "4")
            .env_remove("DISCORD_BOT_TOKEN")
            .env_remove("DISCORD_GUILD_ID")
            .env_remove("CHANNEL")
            .env_remove("SERVICE_RESULT")
            .env_remove("EXIT_CODE")
            .env_remove("EXIT_STATUS")
            .env_remove("MONITOR_SERVICE_RESULT")
            .env_remove("MONITOR_EXIT_CODE")
            .env_remove("MONITOR_EXIT_STATUS")
            .env_remove("MONITOR_INVOCATION_ID")
            .env_remove("MONITOR_UNIT")
            .env_remove("KLAW_UNIT_FAILURE_MIN_GAP_SEC")
            .env_remove("KLAW_UNIT_FAILURE_BUDGET_SEC")
            .env_remove("KLAW_DISCORD_TIMEOUT_MS")
            .env_remove("XDG_CONFIG_HOME");
        for (k, v) in extra {
            c.env(k, v);
        }
        c.output().expect("run klaw-unit-failure")
    }

    fn run_configured(&self, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let curl_s = self.curl.to_string_lossy().to_string();
        let mut envs: Vec<(&str, &str)> = vec![
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("KLAW_CURL_BIN", &curl_s),
            ("CHANNEL", "123"),
        ];
        envs.extend_from_slice(extra);
        self.run(args, &envs)
    }

    fn curl_urls(&self) -> Vec<String> {
        fs::read_to_string(&self.curl_log)
            .unwrap_or_default()
            .lines()
            .map(|s| s.to_string())
            .collect()
    }

    fn reset_curl_log(&self) {
        let _ = fs::remove_file(&self.curl_log);
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

const OK_PROPS: &str = "LoadState=loaded\nResult=exit-code\nExecMainCode=1\nExecMainStatus=2\nNRestarts=0\nActiveState=failed\nExecMainStartTimestamp=n/a\nExecMainExitTimestamp=n/a";

#[test]
fn invalid_unit_args_rejected_and_suffix_is_normalized_887() {
    let fx = Fixture::new("args");
    fx.systemctl("LoadState=loaded\nResult=exit-code\nExecMainCode=1\nExecMainStatus=1\nNRestarts=0\nActiveState=failed");
    fx.journal_lines("failed");

    let out = fx.run(&[], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr_of(&out).contains("사용법"), "{}", text(&out));
    fx.reset_curl_log();

    for bad in ["a\nb", "a b", "a\tb", "-evil", "   "] {
        let out = fx.run(&[bad], &[]);
        assert_eq!(out.status.code(), Some(2), "bad={bad:?} out={}", text(&out));
    }
    use std::ffi::OsString;
    let mut c = Command::new(bin());
    c.arg(OsString::from_vec(vec![0xff, 0xfe]))
        .env("HOME", &fx.home)
        .env(
            "PATH",
            format!(
                "{}:{}",
                fx.mock.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        );
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(2), "non-utf8 out={}", text(&out));

    // 접미사 없는 klaw-health 는 klaw-health.service 로 정규화되어 자체 보고 판정이 맞는다.
    let out = fx.run(&["klaw-health"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        stdout_of(&out).contains("유닛: klaw-health.service"),
        "{}",
        text(&out)
    );
    assert!(stdout_of(&out).contains("건너뜁니다"), "{}", text(&out));
    assert!(!fx.state_file().exists());
}

#[test]
fn future_huge_and_malformed_state_entries_warn_and_do_not_suppress_887() {
    let fx = Fixture::new("state_bad");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");
    let now = now_unix();
    let raw = format!(
        "{{\"klaw-test.service\":{},\"klaw-other.service\":1e30,\"klaw-str.service\":\"abc\",\"klaw-bool.service\":true,\"klaw-null.service\":null,\"klaw-old.service\":1000}}",
        now + 100_000
    );
    fs::create_dir_all(fx.state_file().parent().unwrap()).unwrap();
    fs::write(fx.state_file(), raw).unwrap();

    let out = fx.run_configured(&["klaw-test.service"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let err = stderr_of(&out);
    assert!(err.contains("미래"), "{}", err);
    assert!(err.contains("무시했습니다"), "{}", err);
    assert!(fx
        .curl_urls()
        .iter()
        .any(|u| u.contains("/channels/123/messages")));
    let state = fs::read_to_string(fx.state_file()).unwrap();
    assert!(state.contains("klaw-test.service"), "{state}");
    for gone in [
        "klaw-other.service",
        "klaw-str.service",
        "klaw-bool.service",
        "klaw-null.service",
        "klaw-old.service",
    ] {
        assert!(!state.contains(gone), "{gone} 가 남았다: {state}");
    }
}

#[test]
fn gap_message_reads_seconds_and_invalid_gap_warns_887() {
    let fx = Fixture::new("gap");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");
    fs::create_dir_all(fx.state_file().parent().unwrap()).unwrap();
    fs::write(
        fx.state_file(),
        format!("{{\"klaw-test.service\":{}}}", now_unix() - 10),
    )
    .unwrap();

    let out = fx.run_configured(
        &["klaw-test.service"],
        &[("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "90")],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        stdout_of(&out).contains("1분 30초 안에 이미 알렸습니다"),
        "{}",
        text(&out)
    );
    assert!(fx.curl_urls().is_empty(), "억제된 실행이 보내면 안 된다");

    // 0 은 억제를 끈다 — 그 사실이 보여야 한다.
    let out = fx.run_configured(
        &["klaw-test.service"],
        &[("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "0")],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(stdout_of(&out).contains("억제를 끕니다"), "{}", text(&out));
    assert!(fx
        .curl_urls()
        .iter()
        .any(|u| u.contains("/channels/123/messages")));

    // 잘못된 값은 경고하고 기본값을 쓴다.
    let fx2 = Fixture::new("gap_bad");
    fx2.systemctl(OK_PROPS);
    fx2.journal_lines("boom");
    let out = fx2.run_configured(
        &["klaw-test.service"],
        &[("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "30m")],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        stderr_of(&out).contains("해석할 수 없습니다"),
        "{}",
        text(&out)
    );
    assert!(stdout_of(&out).contains("기본 30분"), "{}", text(&out));
    for bad in ["-5", "999999999999999999999999"] {
        let out = fx2.run_configured(
            &["klaw-test.service"],
            &[("KLAW_UNIT_FAILURE_MIN_GAP_SEC", bad)],
        );
        assert!(
            stderr_of(&out).contains("경고") || stderr_of(&out).contains("해석할 수 없습니다"),
            "bad={bad} {}",
            text(&out)
        );
    }
}

#[test]
fn corrupt_state_is_backed_up_and_save_or_lock_failure_sets_exit_code_887() {
    // 손상 JSON: 경고 + .corrupt 백업 + 알림은 계속.
    let fx = Fixture::new("corrupt");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");
    fs::create_dir_all(fx.state_file().parent().unwrap()).unwrap();
    fs::write(fx.state_file(), "{broken").unwrap();
    let out = fx.run_configured(&["klaw-test.service"], &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "손상 상태는 종료 코드로 드러나야 한다: {}",
        text(&out)
    );
    assert!(stderr_of(&out).contains("손상"), "{}", text(&out));
    let backup = fx.state_file().with_extension("json.corrupt");
    assert!(backup.is_file(), "손상 파일 백업이 없다");
    assert_eq!(fs::read_to_string(&backup).unwrap(), "{broken");
    assert!(fx.curl_urls().iter().any(|u| u.contains("/messages")));
    let state = fs::read_to_string(fx.state_file()).unwrap();
    assert!(state.contains("klaw-test.service"), "{state}");

    // 바이트 상한을 넘는 상태 파일도 통째로 읽지 않고 백업·경고한다.
    let fx_big = Fixture::new("state_big");
    fx_big.systemctl(OK_PROPS);
    fx_big.journal_lines("boom");
    fs::create_dir_all(fx_big.state_file().parent().unwrap()).unwrap();
    let mut big = String::from("{");
    big.push_str(&" ".repeat(300 * 1024));
    big.push('}');
    fs::write(fx_big.state_file(), big).unwrap();
    let out = fx_big.run_configured(&["klaw-test.service"], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(stderr_of(&out).contains("상한"), "{}", text(&out));
    assert!(fx_big.state_file().with_extension("json.corrupt").is_file());

    // 상태 저장 실패: 상태 파일 자리에 폴더를 두어 쓰기를 실패시킨다.
    let fx_save = Fixture::new("save_fail");
    fx_save.systemctl(OK_PROPS);
    fx_save.journal_lines("boom");
    let state_path = fx_save.state_file();
    fs::create_dir_all(&state_path).unwrap();
    let out = fx_save.run_configured(&["klaw-test.service"], &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "저장 실패가 0 으로 보이면 안 된다: {}",
        text(&out)
    );
    assert!(
        stderr_of(&out).contains("저장하지 못했습니다"),
        "{}",
        text(&out)
    );
    assert!(fx_save.curl_urls().iter().any(|u| u.contains("/messages")));

    // 잠금 획득 실패: 다른 프로세스(이 시험)가 잠금을 쥐고 있어 예산 안에 못 얻는다.
    let fx_lock = Fixture::new("lock_busy");
    fx_lock.systemctl(OK_PROPS);
    fx_lock.journal_lines("boom");
    let lock_path = fx_lock.state_file().with_extension("lock");
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    let lock_file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .unwrap();
    assert!(
        klaw_ops::try_flock_exclusive(&lock_file),
        "시험용 잠금을 얻지 못했다"
    );
    let t0 = Instant::now();
    let out = fx_lock.run_configured(
        &["klaw-test.service"],
        &[("KLAW_UNIT_FAILURE_BUDGET_SEC", "4")],
    );
    let elapsed = t0.elapsed();
    assert_eq!(
        out.status.code(),
        Some(1),
        "잠금 실패가 종료 코드로 드러나야 한다: {}",
        text(&out)
    );
    assert!(stderr_of(&out).contains("상태 잠금"), "{}", text(&out));
    assert!(elapsed < Duration::from_secs(8), "elapsed={elapsed:?}");
    assert!(
        fx_lock.curl_urls().iter().any(|u| u.contains("/messages")),
        "잠금 없이도 알림은 가야 한다"
    );
    drop(lock_file);
}

#[test]
fn unconfigured_run_does_not_block_first_alert_after_enabling_discord_887() {
    let fx = Fixture::new("unconfigured");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");

    let out = fx.run(&["klaw-test.service"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(stdout_of(&out).contains("표준 출력만"), "{}", text(&out));
    assert!(
        !fx.state_file().exists(),
        "설정 없이 알림 시각을 기록하면 첫 알림이 억제된다"
    );

    let out = fx.run_configured(&["klaw-test.service"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(fx
        .curl_urls()
        .iter()
        .any(|u| u.contains("/channels/123/messages")));
    assert!(fx.state_file().is_file());

    // 설정 파일을 읽지 못한 경우는 '설정 없음'과 구분해 경고·종료 코드로 드러낸다.
    let fx2 = Fixture::new("cfg_err");
    fx2.systemctl(OK_PROPS);
    fx2.journal_lines("boom");
    fs::create_dir_all(fx2.home.join(".config/klaw/health.env")).unwrap();
    let curl_s = fx2.curl.to_string_lossy().to_string();
    let out = fx2.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("KLAW_CURL_BIN", &curl_s),
            ("CHANNEL", "123"),
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        stderr_of(&out).contains("health.env 를 읽지 못했습니다"),
        "{}",
        text(&out)
    );
    assert!(stderr_of(&out).contains("설정 파일 오류"), "{}", text(&out));
}

#[test]
fn health_exit_code_3_not_suppressed_and_env_overrides_rerun_state_887() {
    let fx = Fixture::new("health3");
    fx.systemctl("LoadState=loaded\nResult=exit-code\nExecMainCode=1\nExecMainStatus=3\nNRestarts=0\nActiveState=failed");
    fx.journal_lines("state save failed");
    let out = fx.run_configured(&["klaw-health.service"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        !stdout_of(&out).contains("건너뜁니다"),
        "3 은 자체 보고가 아니다: {}",
        text(&out)
    );
    assert!(
        fx.curl_urls().iter().any(|u| u.contains("/messages")),
        "상태 저장 실패 알림이 나가야 한다"
    );

    // 시간 초과로 죽은 뒤 다음 실행이 exit-code 1 로 끝난 경우: env 가 원래 실패를 알려 준다.
    let fx2 = Fixture::new("timeout_rerun");
    fx2.systemctl("LoadState=loaded\nResult=exit-code\nExecMainCode=1\nExecMainStatus=1\nNRestarts=0\nActiveState=failed");
    fx2.journal_lines("rerun output");
    let out = fx2.run_configured(
        &["klaw-health.service"],
        &[
            ("SERVICE_RESULT", "timeout"),
            ("EXIT_CODE", "killed"),
            ("EXIT_STATUS", "15"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let s = stdout_of(&out);
    assert!(s.contains("timeout (신호 15 (SIGTERM))"), "{}", s);
    assert!(s.contains("실패한 실행과 다른 값"), "{}", s);
    assert!(
        !s.contains("건너뜁니다"),
        "원래 실패를 자체 보고로 오인하면 안 된다: {s}"
    );
    assert!(fx2.curl_urls().iter().any(|u| u.contains("/messages")));

    // 재실행이 성공해 조회 시점 상태가 success/active 여도 실패 본문은 OnFailure 값으로 적는다.
    let fx3 = Fixture::new("rerun_success");
    fx3.systemctl("LoadState=loaded\nResult=success\nExecMainCode=1\nExecMainStatus=0\nNRestarts=0\nActiveState=active");
    fx3.journal_lines("ok");
    let out = fx3.run_configured(
        &["klaw-janitor.service"],
        &[
            ("SERVICE_RESULT", "exit-code"),
            ("EXIT_CODE", "exited"),
            ("EXIT_STATUS", "1"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let s = stdout_of(&out);
    assert!(
        s.contains("실패 결과(OnFailure 전달): exit-code (종료 코드 1)"),
        "{}",
        s
    );
    assert!(
        s.contains("Result=success") && s.contains("실패한 실행과 다른 값"),
        "{}",
        s
    );
    assert!(
        !s.contains("결과: success"),
        "제목은 실패인데 본문이 success 면 안 된다: {s}"
    );
    assert!(fx3.curl_urls().iter().any(|u| u.contains("/messages")));

    // 같은 값이면 klaw-health 의 자체 보고는 여전히 건너뛴다.
    let fx4 = Fixture::new("health_self_report_env");
    fx4.systemctl("LoadState=loaded\nResult=exit-code\nExecMainCode=1\nExecMainStatus=1\nNRestarts=0\nActiveState=failed");
    fx4.journal_lines("reported");
    let out = fx4.run_configured(
        &["klaw-health.service"],
        &[
            ("SERVICE_RESULT", "exit-code"),
            ("EXIT_CODE", "exited"),
            ("EXIT_STATUS", "1"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(stdout_of(&out).contains("건너뜁니다"), "{}", text(&out));
    assert!(fx4.curl_urls().is_empty());
}

#[test]
fn nonexistent_unit_is_reported_as_not_found_not_success_887() {
    let fx = Fixture::new("notfound");
    fx.systemctl("LoadState=not-found\nResult=success\nExecMainCode=0\nExecMainStatus=0\nNRestarts=0\nActiveState=inactive");
    fx.journal_lines("");
    let out = fx.run_configured(&["klaw-missing.service"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let s = stdout_of(&out);
    assert!(s.contains("유닛을 찾지 못했습니다"), "{}", s);
    assert!(s.contains("LoadState=not-found"), "{}", s);
    assert!(
        !s.contains("결과: success"),
        "없는 유닛을 성공 상태로 알리면 안 된다: {s}"
    );
    assert!(fx.curl_urls().iter().any(|u| u.contains("/messages")));
}

#[test]
fn journal_uses_failure_window_skips_blanks_and_survives_huge_line_887() {
    let fx = Fixture::new("journal");
    fx.systemctl("LoadState=loaded\nResult=exit-code\nExecMainCode=1\nExecMainStatus=2\nNRestarts=0\nActiveState=failed\nExecMainStartTimestamp=@1700000000\nExecMainExitTimestamp=@1700000100");
    let mut lines = String::new();
    for i in 1..=10 {
        lines.push_str(&format!("line{i}\n"));
    }
    for _ in 0..20 {
        lines.push('\n');
        lines.push_str("   \n");
    }
    fx.journal_lines(&lines);
    let out = fx.run_configured(&["klaw-test.service"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let args = fs::read_to_string(&fx.jargs).unwrap_or_default();
    assert!(args.contains("--since\n@1700000000\n"), "args={args}");
    assert!(args.contains("--until\n@1700000101\n"), "args={args}");
    let s = stdout_of(&out);
    assert!(s.contains("line10"), "{}", s);
    assert!(
        s.contains("line5"),
        "빈 줄에 밀려 실제 기록이 사라지면 안 된다: {s}"
    );
    assert!(!s.contains("line4"), "마지막 6줄만 보여야 한다: {s}");

    // 거대한 한 줄: 메모리를 다 쓰지 않고 200자만 남기며 뒤의 줄도 읽는다.
    let fx_huge = Fixture::new("journal_huge");
    fx_huge.systemctl(OK_PROPS);
    fx_huge.journal_script(
        "#!/usr/bin/env bash\nhead -c 2000000 /dev/zero | tr '\\0' 'A'\nprintf '\\n'\nprintf 'after-huge\\n'\nprintf 'tail-one\\n'\n",
    );
    let t0 = Instant::now();
    let out = fx_huge.run(&["klaw-test.service"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let s = stdout_of(&out);
    assert!(s.contains(&"A".repeat(200)), "긴 줄이 잘려 표시되어야 한다");
    assert!(
        s.contains("after-huge"),
        "거대한 줄 뒤의 기록도 읽어야 한다: {}",
        &s[s.len().min(500)..]
    );
    assert!(!s.contains(&"A".repeat(201)));
    assert!(
        t0.elapsed() < Duration::from_secs(6),
        "elapsed={:?}",
        t0.elapsed()
    );

    // journalctl 실패는 표준 오류 원인을 남긴다.
    let fx_fail = Fixture::new("journal_fail");
    fx_fail.systemctl(OK_PROPS);
    fx_fail.journal_script("#!/usr/bin/env bash\necho 'journal socket unavailable' >&2\nexit 1\n");
    let out = fx_fail.run(&["klaw-test.service"], &[]);
    assert!(
        stdout_of(&out).contains("journalctl 종료 코드 1): journal socket unavailable"),
        "{}",
        text(&out)
    );
}

#[test]
fn query_errors_and_signal_death_are_displayed_887() {
    let fx = Fixture::new("show_err");
    fx.systemctl_script("#!/usr/bin/env bash\necho 'Failed to connect to bus: No such file or directory' >&2\nexit 1\n");
    fx.journal_lines("ok");
    let out = fx.run(&["klaw-test.service"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        stdout_of(&out).contains("systemctl show 실패(종료 코드 1): Failed to connect to bus"),
        "{}",
        text(&out)
    );

    let fx2 = Fixture::new("signal");
    fx2.systemctl("LoadState=loaded\nResult=signal\nExecMainCode=2\nExecMainStatus=9\nNRestarts=0\nActiveState=failed");
    fx2.journal_lines("killed");
    let out = fx2.run(&["klaw-test.service"], &[]);
    let s = stdout_of(&out);
    assert!(s.contains("신호 9 (SIGKILL)"), "{}", s);
    assert!(!s.contains("종료 코드 9"), "{}", s);

    let fx3 = Fixture::new("coredump");
    fx3.systemctl("LoadState=loaded\nResult=core-dump\nExecMainCode=3\nExecMainStatus=11\nNRestarts=0\nActiveState=failed");
    fx3.journal_lines("segv");
    let out = fx3.run(&["klaw-test.service"], &[]);
    assert!(
        stdout_of(&out).contains("신호 11 (SIGSEGV, 코어 덤프)"),
        "{}",
        text(&out)
    );
}

#[test]
fn total_budget_caps_hung_query_and_retries_transient_send_once_887() {
    let fx = Fixture::new("budget");
    fx.systemctl_script(
        "#!/usr/bin/env bash\nfor a in \"$@\"; do if [ \"$a\" = \"show\" ]; then exec sleep 20; fi; done\nexit 0\n",
    );
    fx.journal_lines("ok");
    let t0 = Instant::now();
    let out = fx.run_configured(
        &["klaw-test.service"],
        &[
            ("KLAW_UNIT_FAILURE_BUDGET_SEC", "2"),
            ("KLAW_CMD_TIMEOUT_SEC", "10"),
        ],
    );
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_secs(6),
        "예산이 hung 조회를 자르지 못했다: elapsed={elapsed:?}\n{}",
        text(&out)
    );
    assert!(
        stdout_of(&out).contains("systemctl show 시간 초과"),
        "{}",
        text(&out)
    );
    assert!(
        fx.curl_urls().iter().any(|u| u.contains("/messages")),
        "{}",
        text(&out)
    );

    // 429 + Retry-After: 0 뒤 성공하면 알림 시각을 기록한다.
    let fx2 = Fixture::new("retry_ok");
    fx2.systemctl(OK_PROPS);
    fx2.journal_lines("boom");
    let count = fx2.td.path().join("post.count");
    let fake = fx2.mock.join("curl");
    write_exec(
        &fake,
        &format!(
            r#"#!/usr/bin/env bash
prev=""; hdr=""; url=""
for a in "$@"; do
  if [ "$prev" = "-D" ]; then hdr="$a"; fi
  prev="$a"
  url="$a"
done
cat > /dev/null
printf '%s\n' "$url" >> '{log}'
if [ -n "$hdr" ]; then printf 'HTTP/1.1 200 OK\r\n\r\n' > "$hdr"; fi
case "$url" in
  */guilds/*/channels) printf '%s\n' '[{{"id":"123","type":0,"name":"builds"}}]'; printf '%s\n' '200' ;;
  *)
    n=0; if [ -f '{c}' ]; then n=$(cat '{c}'); fi; n=$((n+1)); printf '%s' "$n" > '{c}'
    if [ "$n" -eq 1 ]; then
      if [ -n "$hdr" ]; then printf 'HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\n\r\n' > "$hdr"; fi
      printf '%s\n' '{{"message":"rate limited"}}'
      printf '%s\n' '429'
    else
      printf '%s\n' '{{"id":"1"}}'
      printf '%s\n' '200'
    fi
    ;;
esac
"#,
            log = fx2.curl_log.display(),
            c = count.display()
        ),
    );
    let out = fx2.run_configured(
        &["klaw-test.service"],
        &[("KLAW_UNIT_FAILURE_BUDGET_SEC", "10")],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let urls = fx2.curl_urls();
    let posts = urls.iter().filter(|u| u.contains("/messages")).count();
    assert_eq!(posts, 2, "urls={urls:?}");
    assert!(stdout_of(&out).contains("2번째 시도"), "{}", text(&out));
    assert!(fs::read_to_string(fx2.state_file())
        .unwrap()
        .contains("klaw-test.service"));

    // 5xx 가 계속되면 3회 시도 뒤 실패하고 시각을 기록하지 않는다.
    let fx3 = Fixture::new("retry_fail");
    fx3.systemctl(OK_PROPS);
    fx3.journal_lines("boom");
    let fake3 = fx3.mock.join("curl");
    write_exec(
        &fake3,
        &format!(
            r#"#!/usr/bin/env bash
prev=""; hdr=""; url=""
for a in "$@"; do
  if [ "$prev" = "-D" ]; then hdr="$a"; fi
  prev="$a"
  url="$a"
done
cat > /dev/null
printf '%s\n' "$url" >> '{log}'
if [ -n "$hdr" ]; then printf 'HTTP/1.1 500\r\nRetry-After: 0\r\n\r\n' > "$hdr"; fi
case "$url" in
  */guilds/*/channels) printf '%s\n' '[{{"id":"123","type":0,"name":"builds"}}]'; printf '%s\n' '200' ;;
  *) printf '%s\n' '{{"message":"server error"}}'; printf '%s\n' '500' ;;
esac
"#,
            log = fx3.curl_log.display()
        ),
    );
    let out = fx3.run_configured(
        &["klaw-test.service"],
        &[("KLAW_UNIT_FAILURE_BUDGET_SEC", "10")],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let posts = fx3
        .curl_urls()
        .iter()
        .filter(|u| u.contains("/messages"))
        .count();
    assert_eq!(posts, 3, "urls={:?}", fx3.curl_urls());
    assert!(
        stderr_of(&out).contains("Discord 로 알리지 못했습니다(3회 시도)"),
        "{}",
        text(&out)
    );
    assert!(
        !fx3.state_file().exists(),
        "전송 실패 시각을 기록하면 재시도를 막는다"
    );
}

#[test]
fn config_merge_and_channel_resolution_follow_health_and_env_887() {
    let fx = Fixture::new("cfg");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");

    // status.env 의 빈 CHANNEL 이 health.env 의 값을 지우지 않는다.
    fs::write(fx.home.join(".config/klaw/health.env"), "CHANNEL=111\n").unwrap();
    fs::write(fx.home.join(".config/klaw/status.env"), "CHANNEL=\n").unwrap();
    let out = fx.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("KLAW_CURL_BIN", fx.curl.to_str().unwrap()),
            ("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "0"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        fx.curl_urls()
            .iter()
            .any(|u| u.contains("/channels/111/messages")),
        "urls={:?}",
        fx.curl_urls()
    );

    // status.env 에 다른 값이 있어도 health.env 의 채널을 쓴다.
    fx.reset_curl_log();
    fs::write(fx.home.join(".config/klaw/status.env"), "CHANNEL=222\n").unwrap();
    let out = fx.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("KLAW_CURL_BIN", fx.curl.to_str().unwrap()),
            ("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "0"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        fx.curl_urls()
            .iter()
            .any(|u| u.contains("/channels/111/messages")),
        "urls={:?}",
        fx.curl_urls()
    );

    // 전용 unit-failure.env 가 health.env·status.env 보다 우선한다.
    fx.reset_curl_log();
    fs::write(
        fx.home.join(".config/klaw/unit-failure.env"),
        "CHANNEL=555\n",
    )
    .unwrap();
    let out = fx.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("KLAW_CURL_BIN", fx.curl.to_str().unwrap()),
            ("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "0"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        fx.curl_urls()
            .iter()
            .any(|u| u.contains("/channels/555/messages")),
        "urls={:?}",
        fx.curl_urls()
    );

    // unit-failure.env 의 빈 CHANNEL 은 health.env 값을 지우지 않는다.
    fx.reset_curl_log();
    fs::write(
        fx.home.join(".config/klaw/unit-failure.env"),
        "CHANNEL=\n",
    )
    .unwrap();
    let out = fx.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("KLAW_CURL_BIN", fx.curl.to_str().unwrap()),
            ("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "0"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        fx.curl_urls()
            .iter()
            .any(|u| u.contains("/channels/111/messages")),
        "urls={:?}",
        fx.curl_urls()
    );
    fs::remove_file(fx.home.join(".config/klaw/unit-failure.env")).unwrap();

    // 환경 변수 CHANNEL 이 설정 파일보다 우선한다.
    fx.reset_curl_log();
    let out = fx.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("KLAW_CURL_BIN", fx.curl.to_str().unwrap()),
            ("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "0"),
            ("CHANNEL", "333"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        fx.curl_urls()
            .iter()
            .any(|u| u.contains("/channels/333/messages")),
        "urls={:?}",
        fx.curl_urls()
    );

    // discord.env 의 CHANNEL 도 읽는다.
    fs::remove_file(fx.home.join(".config/klaw/health.env")).unwrap();
    fs::remove_file(fx.home.join(".config/klaw/status.env")).unwrap();
    fs::write(
        fx.home.join(".config/klaw/discord.env"),
        "DISCORD_BOT_TOKEN=file-token\nDISCORD_GUILD_ID=7\nCHANNEL=444\n",
    )
    .unwrap();
    fx.reset_curl_log();
    let out = fx.run(
        &["klaw-test.service"],
        &[("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "0")],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        fx.curl_urls()
            .iter()
            .any(|u| u.contains("/channels/444/messages")),
        "urls={:?}",
        fx.curl_urls()
    );
}

#[test]
fn missing_guild_is_config_error_and_oversized_config_warns_887() {
    let fx = Fixture::new("noguild");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");
    // 토큰만 있고 길드가 없으며 채널은 이름(기본 builds)이다 → 요청 자체를 못 만든다.
    let out = fx.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("KLAW_CURL_BIN", fx.curl.to_str().unwrap()),
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        stderr_of(&out).contains("Discord 설정이 모자랍니다"),
        "{}",
        text(&out)
    );
    assert!(
        stderr_of(&out).contains("DISCORD_GUILD_ID"),
        "{}",
        text(&out)
    );
    assert!(
        !stderr_of(&out).contains("Discord 로 알리지 못했습니다"),
        "{}",
        text(&out)
    );
    assert!(
        fx.curl_urls().is_empty(),
        "설정 오류로 요청을 만들면 안 된다"
    );
    assert!(!fx.state_file().exists());

    // 64K 상한을 넘는 설정 파일은 읽지 않고 경고한다(전체를 올리지 않는다).
    let fx2 = Fixture::new("cfg_big");
    fx2.systemctl(OK_PROPS);
    fx2.journal_lines("boom");
    let mut cfg = String::from("CHANNEL=111\n#");
    cfg.push_str(&"x".repeat(70 * 1024));
    fs::write(fx2.home.join(".config/klaw/health.env"), cfg).unwrap();
    let out = fx2.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("KLAW_CURL_BIN", fx2.curl.to_str().unwrap()),
            ("CHANNEL", "111"),
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        stderr_of(&out).contains("health.env 를 읽지 못했습니다"),
        "{}",
        text(&out)
    );
    assert!(stderr_of(&out).contains("상한"), "{}", text(&out));
    assert!(fx2
        .curl_urls()
        .iter()
        .any(|u| u.contains("/channels/111/messages")));
}

#[test]
fn systemd_monitor_env_signal_names_and_invocation_id_work_887() {
    // 실제 systemd 251+ OnFailure= 는 MONITOR_* 와 신호 이름(TERM 등), MONITOR_INVOCATION_ID 를 넘긴다.
    let fx = Fixture::new("monitor_env");
    let inv = "cc8fdc149b2b4ca698d4f259f4054236";
    fx.systemctl(&format!(
        "LoadState=loaded\nResult=timeout\nExecMainCode=2\nExecMainStatus=15\nNRestarts=0\nActiveState=failed\nInvocationID={inv}\nExecMainStartTimestamp=@1700000000\nExecMainExitTimestamp=@1700000100"
    ));
    fx.journal_lines("timed out waiting");
    let out = fx.run_configured(
        &["klaw-janitor.service"],
        &[
            ("MONITOR_SERVICE_RESULT", "timeout"),
            ("MONITOR_EXIT_CODE", "killed"),
            ("MONITOR_EXIT_STATUS", "TERM"),
            ("MONITOR_INVOCATION_ID", inv),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let s = stdout_of(&out);
    assert!(
        s.contains("실패 결과(OnFailure 전달): timeout (신호 15 (SIGTERM))"),
        "{s}"
    );
    assert!(
        !s.contains("실패한 실행과 다른 값"),
        "TERM 과 ExecMainStatus=15 는 같은 신호다: {s}"
    );
    assert!(
        !s.contains("최근 1시간 저널만"),
        "MONITOR_INVOCATION_ID 가 있으면 그 실행을 직접 조회해야 한다: {s}"
    );
    let jargs = fs::read_to_string(&fx.jargs).unwrap_or_default();
    assert!(
        jargs.contains(&format!("INVOCATION_ID={inv}\n+\n_SYSTEMD_INVOCATION_ID={inv}")),
        "jargs={jargs}"
    );

    // MONITOR_SERVICE_RESULT=protocol 은 EXIT_CODE·EXIT_STATUS 가 비어 온다. 뒤이은 성공 실행의 0 을 빌려 오면 안 된다.
    let fx2 = Fixture::new("monitor_protocol");
    fx2.systemctl(
        "LoadState=loaded\nResult=success\nExecMainCode=1\nExecMainStatus=0\nNRestarts=0\nActiveState=active\nInvocationID=6ab9af147b8c4a3ebe36e7a5f8611697",
    );
    fx2.journal_lines("protocol error");
    let out = fx2.run_configured(
        &["klaw-janitor.service"],
        &[
            ("MONITOR_SERVICE_RESULT", "protocol"),
            ("MONITOR_INVOCATION_ID", inv),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let s2 = stdout_of(&out);
    assert!(
        s2.contains("실패 결과(OnFailure 전달): protocol (종료 상태 없음)"),
        "{s2}"
    );
    assert!(!s2.contains("(종료 코드 0)"), "{s2}");
    assert!(s2.contains("실패한 실행과 다른 값"), "{s2}");

    // 두 실행이 모두 exit-code 1 이라도 InvocationID 가 바뀌었으면 다른 실행으로 구분한다.
    let fx3 = Fixture::new("monitor_inv_mismatch");
    fx3.systemctl(
        "LoadState=loaded\nResult=exit-code\nExecMainCode=1\nExecMainStatus=1\nNRestarts=1\nActiveState=failed\nInvocationID=6ab9af147b8c4a3ebe36e7a5f8611697",
    );
    fx3.journal_lines("second run");
    let out = fx3.run_configured(
        &["klaw-janitor.service"],
        &[
            ("MONITOR_SERVICE_RESULT", "exit-code"),
            ("MONITOR_EXIT_CODE", "exited"),
            ("MONITOR_EXIT_STATUS", "1"),
            ("MONITOR_INVOCATION_ID", inv),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(stdout_of(&out).contains("실패한 실행과 다른 값"), "{}", text(&out));
}

#[test]
fn concurrent_slow_discord_sends_do_not_starve_or_clobber_state_887() {
    let fx = Fixture::new("par_slow_send");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");
    let slow_curl = fx.mock.join("curl");
    write_exec(
        &slow_curl,
        &format!(
            r#"#!/usr/bin/env bash
cat > /dev/null
sleep 0.6
printf '%s\n' "$*" >> '{log}'
printf '%s\n' '{{"id":"1"}}'
printf '%s\n' '200'
"#,
            log = fx.curl_log.display()
        ),
    );
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let path_env = format!("{}:{}", fx.mock.display(), orig_path);
    let units: Vec<String> = (0..4).map(|i| format!("klaw-par-{i}.service")).collect();
    let mut children = Vec::new();
    for u in &units {
        let child = Command::new(bin())
            .arg(u)
            .env("HOME", &fx.home)
            .env("PATH", &path_env)
            .env("DISCORD_BOT_TOKEN", "test-token")
            .env("DISCORD_GUILD_ID", "1")
            .env("CHANNEL", "123")
            .env("KLAW_CURL_BIN", &slow_curl)
            .env("KLAW_UNIT_FAILURE_BUDGET_SEC", "4")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn klaw-unit-failure");
        children.push(child);
    }
    for c in children {
        let out = c.wait_with_output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "동시 느린 전송에서 잠금 대기 시간 초과가 나면 안 된다: {}",
            text(&out)
        );
    }
    let state = fs::read_to_string(fx.state_file()).expect("state file");
    for u in &units {
        assert!(
            state.contains(u),
            "동시 전송 뒤 {u} 기록이 덮어쓰여 사라졌다: {state}"
        );
    }
}

#[test]
fn hung_systemctl_leaves_budget_for_journal_and_many_blanks_keep_tail_887() {
    let fx = Fixture::new("hung_show_journal_ok");
    fx.systemctl_script(
        "#!/usr/bin/env bash\nfor a in \"$@\"; do if [ \"$a\" = \"show\" ]; then exec sleep 20; fi; done\nexit 0\n",
    );
    let mut lines = String::from("fatal-crash-line\n");
    for _ in 0..80 {
        lines.push_str("   \n");
    }
    fx.journal_lines(&lines);
    let out = fx.run_configured(
        &["klaw-test.service"],
        &[
            ("KLAW_UNIT_FAILURE_BUDGET_SEC", "4"),
            ("KLAW_CMD_TIMEOUT_SEC", "10"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let s = stdout_of(&out);
    assert!(s.contains("systemctl show 시간 초과"), "{s}");
    assert!(
        s.contains("fatal-crash-line"),
        "systemctl 이 매달리고 뒤에 빈 줄이 80줄 있어도 저널 핵심 줄이 남아야 한다: {s}"
    );
}

#[test]
fn discord_env_read_error_and_retry_channel_cache_887() {
    // 환경 변수 토큰이 있어도 discord.env 읽기 실패는 경고·종료 코드 1 로 드러난다.
    let fx = Fixture::new("discord_env_dir");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");
    fs::create_dir_all(fx.home.join(".config/klaw/discord.env")).unwrap();
    let out = fx.run_configured(&["klaw-test.service"], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        stderr_of(&out).contains("discord.env 를 읽지 못했습니다"),
        "{}",
        text(&out)
    );

    // 토큰을 못 찾은 이유가 설정 파일 읽기 오류면 'Discord 가 설정되지 않아'로 꾸미지 않는다.
    let out2 = fx.run(&["klaw-test.service"], &[]);
    assert_eq!(out2.status.code(), Some(1), "{}", text(&out2));
    assert!(
        stdout_of(&out2).contains("설정 파일을 읽지 못해"),
        "{}",
        text(&out2)
    );
    assert!(!stdout_of(&out2).contains("Discord 가 설정되지 않아"));

    // 이름 채널에서 POST 가 429 로 재시도될 때 길드 채널 목록 GET 은 한 번만 부른다.
    let fx3 = Fixture::new("chan_cache_retry");
    fx3.systemctl(OK_PROPS);
    fx3.journal_lines("boom");
    let count = fx3.td.path().join("post.count");
    let fake = fx3.mock.join("curl");
    write_exec(
        &fake,
        &format!(
            r#"#!/usr/bin/env bash
prev=""; hdr=""; url=""
for a in "$@"; do
  if [ "$prev" = "-D" ]; then hdr="$a"; fi
  prev="$a"
  url="$a"
done
cat > /dev/null
printf '%s\n' "$url" >> '{log}'
if [ -n "$hdr" ]; then printf 'HTTP/1.1 200 OK\r\n\r\n' > "$hdr"; fi
case "$url" in
  */guilds/*/channels) printf '%s\n' '[{{"id":"123","type":0,"name":"builds"}}]'; printf '%s\n' '200' ;;
  *)
    n=0; if [ -f '{c}' ]; then n=$(cat '{c}'); fi; n=$((n+1)); printf '%s' "$n" > '{c}'
    if [ "$n" -eq 1 ]; then
      if [ -n "$hdr" ]; then printf 'HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\n\r\n' > "$hdr"; fi
      printf '%s\n' '{{"message":"rate limited"}}'
      printf '%s\n' '429'
    else
      printf '%s\n' '{{"id":"1"}}'
      printf '%s\n' '200'
    fi
    ;;
esac
"#,
            log = fx3.curl_log.display(),
            c = count.display()
        ),
    );
    let curl_s = fake.to_string_lossy().to_string();
    let out3 = fx3.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("CHANNEL", "builds"),
            ("KLAW_CURL_BIN", &curl_s),
        ],
    );
    assert_eq!(out3.status.code(), Some(0), "{}", text(&out3));
    let urls = fx3.curl_urls();
    let gets = urls.iter().filter(|u| u.contains("/guilds/1/channels")).count();
    let posts = urls.iter().filter(|u| u.contains("/channels/123/messages")).count();
    assert_eq!(gets, 1, "재시도마다 채널 목록을 다시 조회하면 안 된다: {urls:?}");
    assert_eq!(posts, 2, "{urls:?}");
}

#[test]
fn user_invocation_id_and_large_journal_stderr_do_not_deadlock_887() {
    // systemd --user 매니저 자체 실패 줄(OOM·시간 초과·실행 실패)은 INVOCATION_ID 가 아니라
    // USER_INVOCATION_ID 에 기록된다. 또한 journalctl 이 stderr 에 64KiB 넘게 경고를 써도
    // stdout/stderr 동시 읽기로 교착되지 않아야 한다.
    let fx = Fixture::new("user_inv_stderr");
    let inv = "d90b395bad8f4e38a7c289e7d7fd7cc3";
    fx.systemctl(&format!(
        "LoadState=loaded\nResult=oom-kill\nExecMainCode=2\nExecMainStatus=9\nNRestarts=0\nActiveState=failed\nInvocationID={inv}"
    ));
    fx.journal_script(&format!(
        r#"#!/usr/bin/env bash
for a in "$@"; do printf '%s\n' "$a" >> '{args}'; done
head -c 131072 /dev/zero | tr '\0' 'W' >&2
printf '\n' >&2
if printf '%s\n' "$@" | grep -qx 'USER_INVOCATION_ID={inv}'; then
  printf 'klaw-oom.service: A process of this unit has been killed by the OOM killer.\n'
  printf 'klaw-oom.service: Failed with result '\''oom-kill'\''.\n'
fi
"#,
        args = fx.jargs.display()
    ));
    let t0 = Instant::now();
    let out = fx.run_configured(
        &["klaw-oom.service"],
        &[
            ("MONITOR_SERVICE_RESULT", "oom-kill"),
            ("MONITOR_EXIT_CODE", "killed"),
            ("MONITOR_EXIT_STATUS", "KILL"),
            ("MONITOR_INVOCATION_ID", inv),
            ("KLAW_UNIT_FAILURE_BUDGET_SEC", "6"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        t0.elapsed() < Duration::from_secs(4),
        "stderr 대량 출력에 파이프가 교착되면 안 된다: {:?}",
        t0.elapsed()
    );
    let s = stdout_of(&out);
    assert!(
        s.contains("killed by the OOM killer"),
        "USER_INVOCATION_ID 줄이 조회되어야 한다: {s}"
    );
    let jargs = fs::read_to_string(&fx.jargs).unwrap_or_default();
    assert!(jargs.contains(&format!("USER_INVOCATION_ID={inv}")), "{jargs}");
    assert!(
        jargs.contains(&format!("OBJECT_SYSTEMD_INVOCATION_ID={inv}")),
        "{jargs}"
    );
}

#[test]
fn slow_send_crossing_second_boundary_and_zero_gap_preserve_sibling_state_887() {
    // 1) 느린 전송(1.3초) 동안 초 경계가 넘어간 뒤 빠른 다른 유닛이 t+1 시각을 기록해도,
    //    2단계 저장이 최신 벽시계를 다시 읽어 형제 기록을 '미래 시각'으로 지우지 않아야 한다.
    let fx = Fixture::new("cross_sec_merge");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");
    let slow_curl = fx.td.path().join("slow-curl");
    write_exec(
        &slow_curl,
        r#"#!/usr/bin/env bash
cat > /dev/null
sleep 1.3
printf '%s\n' '{"id":"1"}'
printf '%s\n' '200'
"#,
    );
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let path_env = format!("{}:{}", fx.mock.display(), orig_path);
    let slow_child = Command::new(bin())
        .arg("klaw-slow.service")
        .env("HOME", &fx.home)
        .env("PATH", &path_env)
        .env("DISCORD_BOT_TOKEN", "test-token")
        .env("DISCORD_GUILD_ID", "1")
        .env("CHANNEL", "123")
        .env("KLAW_CURL_BIN", &slow_curl)
        .env("KLAW_UNIT_FAILURE_BUDGET_SEC", "8")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn slow");
    std::thread::sleep(Duration::from_millis(1050));
    let fast_out = fx.run_configured(&["klaw-fast.service"], &[]);
    assert_eq!(fast_out.status.code(), Some(0), "{}", text(&fast_out));
    let slow_out = slow_child.wait_with_output().unwrap();
    assert_eq!(slow_out.status.code(), Some(0), "{}", text(&slow_out));
    assert!(
        !stderr_of(&slow_out).contains("미래"),
        "느린 전송 뒤 저장에서 동시 기록을 미래 시각으로 오판하면 안 된다: {}",
        text(&slow_out)
    );
    let merged = fs::read_to_string(fx.state_file()).expect("state file");
    assert!(merged.contains("klaw-fast.service"), "fast 유실: {merged}");
    assert!(merged.contains("klaw-slow.service"), "slow 유실: {merged}");

    // 2) KLAW_UNIT_FAILURE_MIN_GAP_SEC=0(또는 짧은 개별 간격)으로 한 유닛을 실행해도
    //    공용 unit-failure.json 에 있는 다른 유닛들의 30분 억제 기록을 날리지 않아야 한다.
    let out_zero = fx.run_configured(
        &["klaw-burst.service"],
        &[("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "0")],
    );
    assert_eq!(out_zero.status.code(), Some(0), "{}", text(&out_zero));
    let after_zero = fs::read_to_string(fx.state_file()).expect("state file after gap=0");
    assert!(
        after_zero.contains("klaw-fast.service") && after_zero.contains("klaw-slow.service"),
        "gap=0 실행이 다른 유닛의 기록을 지우면 안 된다: {after_zero}"
    );
    let out_short = fx.run_configured(
        &["klaw-burst2.service"],
        &[("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "1")],
    );
    assert_eq!(out_short.status.code(), Some(0), "{}", text(&out_short));
    let after_short = fs::read_to_string(fx.state_file()).expect("state file after gap=1");
    assert!(
        after_short.contains("klaw-fast.service") && after_short.contains("klaw-slow.service"),
        "짧은 개별 gap 실행이 다른 유닛의 30분 기록을 지우면 안 된다: {after_short}"
    );
}

#[test]
fn numeric_channel_id_survives_guild_403_and_beats_same_number_name_887() {
    let fx = Fixture::new("num_chan_fallback");
    fx.systemctl(OK_PROPS);
    fx.journal_lines("boom");
    let fake_curl = fx.mock.join("curl");
    write_exec(
        &fake_curl,
        &format!(
            r#"#!/usr/bin/env bash
url=""
for a in "$@"; do url="$a"; done
cat > /dev/null
printf '%s\n' "$url" >> '{log}'
case "$url" in
  */guilds/*/channels)
    printf '%s\n' '{{"message":"Missing Access"}}'
    printf '%s\n' '403'
    ;;
  *)
    printf '%s\n' '{{"id":"1"}}'
    printf '%s\n' '200'
    ;;
esac
"#,
            log = fx.curl_log.display()
        ),
    );
    let out = fx.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("CHANNEL", "987654321098765432"),
            ("KLAW_CURL_BIN", fake_curl.to_str().unwrap()),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        fx.curl_urls()
            .iter()
            .any(|u| u.contains("/channels/987654321098765432/messages")),
        "길드 목록 403 이어도 명시적 숫자 채널 ID 전송은 성공해야 한다: {:?}",
        fx.curl_urls()
    );

    // 길드 목록에 실제 ID="555" 채널과 name="555"(ID="999") 채널이 함께 있으면 실제 ID="555" 가 우선한다.
    fx.reset_curl_log();
    write_exec(
        &fake_curl,
        &format!(
            r#"#!/usr/bin/env bash
url=""
for a in "$@"; do url="$a"; done
cat > /dev/null
printf '%s\n' "$url" >> '{log}'
case "$url" in
  */guilds/*/channels)
    printf '%s\n' '[{{"id":"555","type":0,"name":"alerts"}},{{"id":"999","type":0,"name":"555"}}]'
    printf '%s\n' '200'
    ;;
  *)
    printf '%s\n' '{{"id":"1"}}'
    printf '%s\n' '200'
    ;;
esac
"#,
            log = fx.curl_log.display()
        ),
    );
    let out2 = fx.run(
        &["klaw-test.service"],
        &[
            ("DISCORD_BOT_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "1"),
            ("CHANNEL", "555"),
            ("KLAW_CURL_BIN", fake_curl.to_str().unwrap()),
            ("KLAW_UNIT_FAILURE_MIN_GAP_SEC", "0"),
        ],
    );
    assert_eq!(out2.status.code(), Some(0), "{}", text(&out2));
    assert!(
        fx.curl_urls()
            .iter()
            .any(|u| u.contains("/channels/555/messages")),
        "실제 채널 ID=555 가 동명 채널보다 우선해야 한다: {:?}",
        fx.curl_urls()
    );
}

#[test]
fn health_unconfigured_problem_stays_exit_2_and_notifies_once_discord_enabled_887() {
    let fx = Fixture::new("health_late_discord");
    fs::create_dir_all(fx.home.join(".config/systemd/user/default.target.wants")).unwrap();
    fs::write(fx.home.join(".config/klaw/health.env"), "CHANNEL=123\n").unwrap();
    fx.systemctl("Type=simple");
    let health_bin = PathBuf::from(env!("CARGO_BIN_EXE_klaw-health"));
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let path_env = format!("{}:{}", fx.mock.display(), orig_path);

    // 1) Discord 미설정 상태에서 점검 대상 0건: 알림이 안 나갔으므로 첫 실행·두 번째 실행 모두 종료 코드 2 여야 한다.
    for round in 1..=2 {
        let out = Command::new(&health_bin)
            .env("HOME", &fx.home)
            .env("PATH", &path_env)
            .env_remove("DISCORD_BOT_TOKEN")
            .env_remove("DISCORD_GUILD_ID")
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "round={round}: Discord 미전송 이상이 종료 코드 1(자체 보고)로 바뀌면 안 된다: {}",
            text(&out)
        );
    }
    assert!(fx.curl_urls().is_empty());

    // 2) Discord 를 켠 뒤 첫 실행은 이전 로컬 기록에 막히지 않고 즉시 알림을 보내며 종료 코드 1 로 끝난다.
    let out_on = Command::new(&health_bin)
        .env("HOME", &fx.home)
        .env("PATH", &path_env)
        .env("DISCORD_BOT_TOKEN", "test-token")
        .env("DISCORD_GUILD_ID", "1")
        .env("KLAW_CURL_BIN", &fx.curl)
        .output()
        .unwrap();
    assert_eq!(out_on.status.code(), Some(1), "{}", text(&out_on));
    assert!(
        fx.curl_urls()
            .iter()
            .any(|u| u.contains("/channels/123/messages")),
        "Discord 활성화 뒤 첫 점검 알림이 억제되면 안 된다: {:?}",
        fx.curl_urls()
    );
}

#[test]
fn monitor_env_isolation_exit_only_window_invisible_arg_and_1s_budget_887() {
    let fx = Fixture::new("misc_edges");
    // 1) 보이지 않는 제로폭 문자만 든 유닛 이름은 거부한다.
    let bad = fx.run(&["\u{200b}"], &[]);
    assert_eq!(bad.status.code(), Some(2), "{}", text(&bad));

    // 2) MONITOR_SERVICE_RESULT=protocol 일 때 무관한 EXIT_CODE/EXIT_STATUS 가 섞이지 않고,
    //    일시 유닛이 이미 소멸해 LoadState=not-found 여도 OnFailure 전달 결과를 보존한다.
    fx.systemctl("LoadState=not-found\nResult=success\nExecMainCode=0\nExecMainStatus=0\nNRestarts=0\nActiveState=inactive");
    fx.journal_lines("transient unit failed");
    let out = fx.run(
        &["klaw-transient.service"],
        &[
            ("MONITOR_SERVICE_RESULT", "protocol"),
            ("EXIT_CODE", "exited"),
            ("EXIT_STATUS", "0"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let s = stdout_of(&out);
    assert!(
        s.contains("실패 결과(OnFailure 전달): protocol (종료 상태 없음)"),
        "{s}"
    );
    assert!(s.contains("LoadState=not-found"), "{s}");

    // 3) MONITOR_UNIT 이 다른 유닛을 가리키면 해당 MONITOR_* 를 섞어 쓰지 않는다.
    let out_mismatch = fx.run(
        &["klaw-transient.service"],
        &[
            ("MONITOR_UNIT", "other.service"),
            ("MONITOR_SERVICE_RESULT", "watchdog"),
        ],
    );
    assert_eq!(out_mismatch.status.code(), Some(0), "{}", text(&out_mismatch));
    assert!(!stdout_of(&out_mismatch).contains("watchdog"));

    // 4) ExecMainStartTimestamp 없이 ExecMainExitTimestamp 만 있을 때도 --since 1시간 하한이 걸린다.
    let fx2 = Fixture::new("exit_only_window");
    fx2.systemctl("LoadState=loaded\nResult=resources\nExecMainCode=0\nExecMainStatus=0\nNRestarts=0\nActiveState=failed\nExecMainStartTimestamp=\nExecMainExitTimestamp=@1700003600");
    fx2.journal_lines("spawn failed");
    let out2 = fx2.run_configured(
        &["klaw-test.service"],
        &[("KLAW_UNIT_FAILURE_BUDGET_SEC", "1")],
    );
    assert_eq!(out2.status.code(), Some(0), "{}", text(&out2));
    let jargs = fs::read_to_string(&fx2.jargs).unwrap_or_default();
    assert!(jargs.contains("--since\n@1700000000\n"), "jargs={jargs}");
    assert!(jargs.contains("--until\n@1700003601\n"), "jargs={jargs}");
    assert!(stdout_of(&out2).contains("최근 1시간 저널만"));
}

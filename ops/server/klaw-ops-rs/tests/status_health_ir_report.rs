//! `#666` 회귀 테스트: klaw-status, klaw-ir-report, klaw-health, klaw-rc-start.

use klaw_ops::{parse_json, JVal};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "klaw-ops-test-{tag}-{}-{seq}",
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

fn klaw_rc_start_script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../bin/klaw-rc-start")
        .canonicalize()
        .expect("klaw-rc-start path")
}

#[test]
fn test_klaw_status_rejects_unknown_flags_and_preserves_state_on_read_modes() {
    let tmp = TempDir::new("status");
    let home = tmp.path();
    let state_path = home.join(".local/state/klaw/status.json");
    fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    let initial = r#"{"_vm":{"pswpin":123,"t":1000}}"#;
    fs::write(&state_path, initial).unwrap();

    // #735: 디스크·실패 유닛 조회가 실패하면 "정상"이 아니라 오류다. 이 시험은 상태 파일 보존만
    // 보므로, 러너의 `df`/systemd 유무에 기대지 않고 모의 명령을 PATH 앞에 둔다.
    let mock_bin = home.join("mockbin");
    write_exec(
        &mock_bin.join("df"),
        "#!/usr/bin/env bash\nprintf 'Use%%\\n 42%%\\n'\nexit 0\n",
    );
    write_exec(&mock_bin.join("systemctl"), "#!/usr/bin/env bash\nexit 0\n");
    let test_path = format!(
        "{}:{}",
        mock_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let bin = env!("CARGO_BIN_EXE_klaw-status");
    let run = |args: &[&str]| {
        Command::new(bin)
            .args(args)
            .env("HOME", home)
            .env("PATH", &test_path)
            .output()
            .expect("run klaw-status")
    };

    // 알 수 없는 플래그는 exit 2로 거부하고 status.json을 건드리지 않는다.
    let bad = run(&["--chek"]);
    assert_eq!(bad.status.code(), Some(2));
    assert_eq!(fs::read_to_string(&state_path).unwrap(), initial);

    // --help는 exit 0이고 status.json을 건드리지 않는다.
    let help = run(&["--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("사용법:"));
    assert_eq!(fs::read_to_string(&state_path).unwrap(), initial);

    // 읽기 전용 모드(인자 없음, --print, --daily)는 status.json의 _vm 기준선을 덮어쓰지 않는다.
    for args in [&[][..], &["--print"][..], &["--daily"][..]] {
        let out = run(args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "args={args:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            fs::read_to_string(&state_path).unwrap(),
            initial,
            "read mode {args:?} must not overwrite status.json"
        );
    }

    // --check 모드에서만 status.json의 _vm 기준선을 갱신한다.
    let chk = run(&["--check"]);
    assert_eq!(
        chk.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&chk.stderr)
    );
    let updated = parse_json(&fs::read_to_string(&state_path).unwrap()).expect("valid json");
    let vm_t = updated
        .get("_vm")
        .and_then(|v| v.get("t"))
        .and_then(JVal::as_f64)
        .unwrap_or(0.0);
    assert!(vm_t > 1000.0, "--check should update _vm.t");
}

#[test]
fn test_klaw_ir_report_missing_config_and_unknown_flags() {
    let tmp = TempDir::new("ir-cfg");
    let bin = env!("CARGO_BIN_EXE_klaw-ir-report");

    let bad = Command::new(bin)
        .arg("--tik")
        .output()
        .expect("run klaw-ir-report --tik");
    assert_eq!(bad.status.code(), Some(2));

    let help = Command::new(bin)
        .arg("--help")
        .output()
        .expect("run klaw-ir-report --help");
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("사용법:"));

    // --tick에서도 설정 파일이 없거나 비어 있으면 exit 2로 실패해야 한다.
    let missing = Command::new(bin)
        .arg("--tick")
        .env("KLAW_IR_CONF", tmp.path().join("nope.env"))
        .env("KLAW_IR_STATE", tmp.path().join("state"))
        .output()
        .expect("run klaw-ir-report --tick missing");
    assert_eq!(missing.status.code(), Some(2));

    let empty_env = tmp.path().join("empty.env");
    fs::write(&empty_env, "# comment only\n").unwrap();
    let empty = Command::new(bin)
        .arg("--tick")
        .env("KLAW_IR_CONF", &empty_env)
        .env("KLAW_IR_STATE", tmp.path().join("state"))
        .output()
        .expect("run klaw-ir-report --tick empty");
    assert_eq!(empty.status.code(), Some(2));
}

#[test]
fn test_klaw_ir_report_failed_daily_not_marked_and_github_cache_preserved() {
    let tmp = TempDir::new("ir-pub");
    let bin = env!("CARGO_BIN_EXE_klaw-ir-report");

    let code_dir = tmp.path().join("code");
    let state_dir = tmp.path().join("state");
    let inbox_dir = tmp.path().join("inbox");
    let report_dir = state_dir.join("report");
    fs::create_dir_all(&code_dir).unwrap();
    fs::create_dir_all(&inbox_dir).unwrap();
    fs::create_dir_all(&report_dir).unwrap();

    // 모의 klaw-tools: github 서브커맨드는 --out에 쓰레기를 남기고 실패, apply/render/guard는 성공.
    let mock_tools = tmp.path().join("mock-klaw-tools");
    let render_seen = tmp.path().join("render_github_seen.json");
    write_exec(
        &mock_tools,
        &format!(
            r#"#!/usr/bin/env bash
set -eu
sub="${{2:-}}"
if [ "$sub" = "github" ]; then
  out=""
  shift 2
  while [ $# -gt 0 ]; do
    if [ "$1" = "--out" ]; then out="$2"; shift 2; else shift; fi
  done
  if [ -n "$out" ]; then
    printf '{{"partial":' > "$out"
  fi
  echo "simulated github api error" >&2
  exit 1
elif [ "$sub" = "render" ]; then
  shift 2
  while [ $# -gt 0 ]; do
    if [ "$1" = "--github" ]; then cp "$2" "{}"; shift 2; else shift; fi
  done
  exit 0
else
  exit 0
fi
"#,
            render_seen.display()
        ),
    );

    let conf = tmp.path().join("ir-report.env");
    fs::write(
        &conf,
        format!(
            "CODE_DIR={}\nINBOX={}\nKLAW_TOOLS={}\nDAILY_HOUR=0\n",
            code_dir.display(),
            inbox_dir.display(),
            mock_tools.display()
        ),
    )
    .unwrap();

    // 시나리오 A: 인박스가 비어 있는 일간 실행에서 github 실패 → made=false, daily 미기록, exit 1.
    let run_a = Command::new(bin)
        .env("KLAW_IR_CONF", &conf)
        .env("KLAW_IR_STATE", &state_dir)
        .output()
        .expect("run klaw-ir-report daily fail");
    assert_eq!(run_a.status.code(), Some(1));
    let st_a = parse_json(&fs::read_to_string(state_dir.join("status.json")).unwrap())
        .expect("status json");
    assert!(
        st_a.get("daily").is_none(),
        "failed daily publish must not record daily key: {st_a:?}"
    );
    assert!(
        !st_a
            .get("errors")
            .and_then(JVal::as_arr)
            .map(|a| a.is_empty())
            .unwrap_or(true),
        "errors should be recorded"
    );

    // 시나리오 B: 정상 github.json 캐시가 있고 인박스에 새 빌드가 있을 때 일시 github 실패 →
    // 기존 유효 github.json 보존, render에 캐시 전달, errors 기록 및 exit 1.
    let cached_gh = r#"{"at":"2026-12-16T00:00:00+09:00","open_issues":7}"#;
    fs::write(state_dir.join("github.json"), cached_gh).unwrap();
    fs::write(inbox_dir.join("build1.json"), r#"{"type":"build","row":{},"date":"2026-12-16","ok":true}"#).unwrap();

    let run_b = Command::new(bin)
        .env("KLAW_IR_CONF", &conf)
        .env("KLAW_IR_STATE", &state_dir)
        .output()
        .expect("run klaw-ir-report inbox with github fail");
    assert_eq!(run_b.status.code(), Some(1));
    assert_eq!(
        fs::read_to_string(state_dir.join("github.json")).unwrap(),
        cached_gh,
        "valid cached github.json must be preserved on transient failure"
    );
    assert!(
        !state_dir.join("github.json.tmp").exists(),
        "temporary github.json.tmp must be cleaned up"
    );
    assert_eq!(
        fs::read_to_string(&render_seen).unwrap(),
        cached_gh,
        "render should receive preserved github.json cache"
    );
    let st_b = parse_json(&fs::read_to_string(state_dir.join("status.json")).unwrap())
        .expect("status json B");
    assert!(st_b.get("daily").and_then(JVal::as_str).is_some());
    assert!(st_b.get("made").and_then(JVal::as_str).is_some());
    assert!(
        !st_b
            .get("errors")
            .and_then(JVal::as_arr)
            .map(|a| a.is_empty())
            .unwrap_or(true),
        "transient github failure must still be surfaced in errors"
    );
    assert!(state_dir.join("done/build1.json").is_file());
}

#[test]
fn test_klaw_health_rejects_unknown_flags_and_normalizes_skip() {
    let tmp = TempDir::new("health");
    let home = tmp.path();
    let wants = home.join(".config/systemd/user/default.target.wants");
    fs::create_dir_all(&wants).unwrap();
    fs::write(wants.join("klaw-demo.service"), "").unwrap();
    fs::write(wants.join("klaw-target.service"), "").unwrap();

    fs::create_dir_all(home.join(".config/klaw")).unwrap();
    fs::write(home.join(".config/klaw/health.env"), "SKIP=klaw-demo\n").unwrap();

    let log_file = tmp.path().join("systemctl.log");
    let mock_bin = tmp.path().join("bin");
    write_exec(
        &mock_bin.join("systemctl"),
        &format!(
            r#"#!/usr/bin/env bash
echo "$*" >> "{}"
if [ "${{2:-}}" = "show" ]; then
  echo "simple"
elif [ "${{2:-}}" = "is-active" ]; then
  echo "inactive"
fi
exit 0
"#,
            log_file.display()
        ),
    );

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let test_path = format!("{}:{orig_path}", mock_bin.display());
    let bin = env!("CARGO_BIN_EXE_klaw-health");

    // --dryrun 오타는 exit 2로 거부되며 systemctl을 절대 호출하지 않는다.
    let bad = Command::new(bin)
        .arg("--dryrun")
        .env("HOME", home)
        .env("PATH", &test_path)
        .output()
        .expect("run klaw-health --dryrun");
    assert_eq!(bad.status.code(), Some(2));
    assert!(!log_file.exists(), "unknown flag must not invoke systemctl");

    // --help는 exit 0이며 systemctl을 호출하지 않는다.
    let help = Command::new(bin)
        .arg("--help")
        .env("HOME", home)
        .env("PATH", &test_path)
        .output()
        .expect("run klaw-health --help");
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("사용법:"));
    assert!(!log_file.exists(), "--help must not invoke systemctl");

    // SKIP=klaw-demo(.service 미포함)는 klaw-demo.service를 정상 제외하고 klaw-target.service만 점검한다.
    let dry = Command::new(bin)
        .arg("--dry-run")
        .env("HOME", home)
        .env("PATH", &test_path)
        .output()
        .expect("run klaw-health --dry-run");
    // 내려간 유닛이 있으면 미리보기도 종료 코드로 알린다 (#733).
    assert_eq!(dry.status.code(), Some(1));
    let calls = fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        !calls.contains("klaw-demo.service"),
        "SKIP=klaw-demo must exclude klaw-demo.service; calls:\n{calls}"
    );
    assert!(
        calls.contains("klaw-target.service"),
        "non-skipped unit should still be checked; calls:\n{calls}"
    );
    assert!(
        !calls.contains(" start "),
        "--dry-run must never start services"
    );
}

#[test]
fn test_klaw_rc_start_flags_path_preservation_and_restart_sleep_detection() {
    let tmp = TempDir::new("rc-start");
    let home = tmp.path().join("home");
    let rc_dir = tmp.path().join("rc_work");
    let mock_bin = tmp.path().join("mock_bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&rc_dir).unwrap();
    fs::create_dir_all(&mock_bin).unwrap();

    let tmux_log = tmp.path().join("tmux.log");
    write_exec(
        &mock_bin.join("tmux"),
        &format!(
            r#"#!/usr/bin/env bash
echo "$*" >> "{}"
case "${{1:-}}" in
  has-session) exit 0 ;;
  list-panes) exit 0 ;;
  *) exit 0 ;;
esac
"#,
            tmux_log.display()
        ),
    );
    // 재시작 루프가 즉시 claude 종료 → 대기 구간으로 들어가도록 더미 claude를 배치한다.
    write_exec(&mock_bin.join("claude"), "#!/usr/bin/env bash\nexit 1\n");

    let rc_env = tmp.path().join("rc.env");
    fs::write(
        &rc_env,
        format!("RC_DIR={}\nRC_TMUX=klaw-rc-test\n", rc_dir.display()),
    )
    .unwrap();

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let test_path = format!("{}:{orig_path}", mock_bin.display());
    let script = klaw_rc_start_script();

    // --dryrun 오타는 exit 2이고 tmux를 호출하지 않는다.
    let bad = Command::new(&script)
        .arg("--dryrun")
        .env("HOME", &home)
        .env("KLAW_RC_ENV", &rc_env)
        .env("PATH", &test_path)
        .output()
        .expect("run klaw-rc-start --dryrun");
    assert_eq!(bad.status.code(), Some(2));
    assert!(!tmux_log.exists());

    // --help는 exit 0이고 tmux를 호출하지 않는다.
    let help = Command::new(&script)
        .arg("--help")
        .env("HOME", &home)
        .env("KLAW_RC_ENV", &rc_env)
        .env("PATH", &test_path)
        .output()
        .expect("run klaw-rc-start --help");
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("사용법:"));
    assert!(!tmux_log.exists());

    // 실행 중인 루프가 없을 때 호출자 PATH의 모의 tmux가 호출되어 PATH 보존을 검증한다.
    let start_out = Command::new(&script)
        .env("HOME", &home)
        .env("KLAW_RC_ENV", &rc_env)
        .env("PATH", &test_path)
        .output()
        .expect("run klaw-rc-start");
    assert_eq!(start_out.status.code(), Some(10));
    let log_first = fs::read_to_string(&tmux_log).expect("mock tmux must be called via caller PATH");
    assert!(
        log_first.contains("new-window -t =klaw-rc-test -n rc"),
        "exact-match session target expected; log:\n{log_first}"
    );

    // 이제 재시작 대기 루프(claude remote-control 종료 후 sleep 구간)를 실제로 띄운 뒤
    // klaw-rc-start가 중복 윈도우를 만들지 않고 exit 0으로 종료하는지 검증한다.
    let _ = fs::remove_file(&tmux_log);
    let marker = tmp.path().join("in_sleep");
    let loop_cmd = format!(
        "while true; do claude remote-control ; touch '{}'; sleep 2; done",
        marker.display()
    );
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(&loop_cmd)
        .current_dir(&rc_dir)
        .env("PATH", &test_path)
        .spawn()
        .expect("spawn restart loop");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(marker.exists(), "restart loop should enter sleep wait");

    let during_sleep = Command::new(&script)
        .env("HOME", &home)
        .env("KLAW_RC_ENV", &rc_env)
        .env("PATH", &test_path)
        .output()
        .expect("run klaw-rc-start during restart sleep");

    let _ = child.kill();
    let _ = child.wait();

    assert_eq!(
        during_sleep.status.code(),
        Some(0),
        "restart-loop sleep window must be detected as running; stdout={} stderr={}",
        String::from_utf8_lossy(&during_sleep.stdout),
        String::from_utf8_lossy(&during_sleep.stderr)
    );
    let log_second = fs::read_to_string(&tmux_log).unwrap_or_default();
    assert!(
        !log_second.contains("new-window") && !log_second.contains("new-session"),
        "must not spawn duplicate rc window during sleep; log:\n{log_second}"
    );
}

//! klaw-queue CLI 통합 시험 (#658).
//!
//! 실제 바이너리를 격리된 임시 잠금·설정으로 실행해 환경변수 우선순위, 따옴표 안 `#`,
//! `--mem`/`--elastic` 0 거부, `--bypass` 의 `--key` 캐시·합류, cgroup 표본이 없는
//! 성공 작업의 `.hist`/`done` 기록을 확인한다.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_klaw-queue")
}

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "klaw_queue_cli_{}_{}_{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(dir.join("bin")).unwrap();
        // user systemd bus 가 없는 환경을 흉내 낸다: systemctl 이 즉시 실패한다.
        let systemctl = dir.join("bin/systemctl");
        fs::write(&systemctl, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn lock(&self) -> PathBuf {
        self.dir.join("queue.lock")
    }

    fn side(&self, suffix: &str) -> PathBuf {
        PathBuf::from(format!("{}{}", self.lock().display(), suffix))
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(bin());
        c.env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.dir.join("bin").display()),
            )
            .env("HOME", &self.dir)
            .env("KLAW_QUEUE_ENV", "/dev/null")
            .env("QUEUE_LOCK", self.lock())
            .env("QUEUE_BUDGET_MEM", "1G")
            .env("QUEUE_MEM", "64M")
            .env("QUEUE_CPUS", "2")
            // 기본 user bus 경로와 달라 ensure_user_bus 가 즉시 통과한다.
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/tmp/klaw-queue-test-nobus")
            .current_dir(&self.dir);
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn running_section(s: &str) -> &str {
    let Some(rest) = s.split("\"running\":[").nth(1) else {
        return "";
    };
    rest.split("],\"slots\"").next().unwrap_or(rest)
}

#[test]
fn cli_rejects_zero_mem_and_elastic() {
    let sb = Sandbox::new("zero");
    for (args, needle) in [
        (vec!["--mem", "0", "--", "true"], "--mem"),
        (vec!["--mem", "0.5", "--", "true"], "--mem"),
        (vec!["--mem", "64M", "--elastic", "0", "--", "true"], "--elastic"),
        (vec!["--mem", "64M", "--elastic", "0.4", "--", "true"], "--elastic"),
    ] {
        let out = sb.run(&args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args={:?} stderr={}",
            args,
            stderr(&out)
        );
        assert!(
            stderr(&out).contains(needle),
            "args={:?} stderr={}",
            args,
            stderr(&out)
        );
    }
    assert!(!sb.side(".wait").exists(), "0 인자 작업이 큐에 들어가면 안 됨");
}

#[test]
fn cli_env_file_does_not_override_process_env_and_preserves_quoted_hash() {
    let sb = Sandbox::new("conf");
    let notify_file = sb.dir.join("notify.txt");
    let env_file = sb.dir.join("queue.env");
    let lock_from_file = sb.dir.join("file.lock");
    fs::write(
        &env_file,
        format!(
            "QUEUE_LOCK={}\nQUEUE_NOTIFY_CMD=\"printf '%s' 'has # hash' > {} # 주석\"\n",
            lock_from_file.display(),
            notify_file.display()
        ),
    )
    .unwrap();
    // 프로세스 환경의 QUEUE_LOCK 이 queue.env 값보다 우선해야 한다.
    let out = sb
        .cmd()
        .env("KLAW_QUEUE_ENV", &env_file)
        .args(["--name", "conf-test", "--notify", "--", "sh", "-c", "exit 0"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    assert!(
        sb.side(".wait").exists(),
        "프로세스 환경의 QUEUE_LOCK 이 적용되지 않음 (#658)"
    );
    assert!(
        !PathBuf::from(format!("{}.wait", lock_from_file.display())).exists(),
        "queue.env 의 QUEUE_LOCK 이 프로세스 환경을 덮어씀 (#658)"
    );
    assert_eq!(
        fs::read_to_string(&notify_file).unwrap_or_default(),
        "has # hash",
        "따옴표 안 '#' 이 주석으로 절삭됨 (#658)"
    );
}

#[test]
fn cli_bypass_uses_cached_key_result() {
    let sb = Sandbox::new("bypass-cache");
    let runs = sb.dir.join("runs.txt");
    let script = format!("echo x >> {}", runs.display());
    let out1 = sb.run(&[
        "--mem",
        "64M",
        "--key",
        "bypass-k1",
        "--key-ttl",
        "300",
        "--name",
        "bypass-k1-first",
        "--",
        "sh",
        "-c",
        &script,
    ]);
    assert_eq!(out1.status.code(), Some(0), "stderr={}", stderr(&out1));
    assert_eq!(fs::read_to_string(&runs).unwrap_or_default(), "x\n");

    let out2 = sb.run(&[
        "--bypass",
        "--mem",
        "64M",
        "--key",
        "bypass-k1",
        "--key-ttl",
        "300",
        "--name",
        "bypass-k1-second",
        "--",
        "sh",
        "-c",
        &script,
    ]);
    assert_eq!(out2.status.code(), Some(0), "stderr={}", stderr(&out2));
    assert_eq!(
        fs::read_to_string(&runs).unwrap_or_default(),
        "x\n",
        "--bypass 가 --key 캐시를 무시하고 명령을 다시 실행함 (#658)"
    );
}

#[test]
fn cli_bypass_joins_active_key() {
    let sb = Sandbox::new("bypass-join");
    let runs = sb.dir.join("runs.txt");
    let script1 = format!("echo A >> {}; sleep 2; exit 0", runs.display());
    let mut first = sb
        .cmd()
        .args([
            "--mem",
            "64M",
            "--cpu",
            "1",
            "--key",
            "bypass-k2",
            "--key-ttl",
            "300",
            "--name",
            "bypass-k2-first",
            "--",
            "sh",
            "-c",
            &script1,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut running = false;
    while Instant::now() < deadline {
        let st = sb.run(&["--status", "--json"]);
        if running_section(&stdout(&st)).contains("bypass-k2-first") {
            running = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(running, "첫 작업이 실행 상태가 되지 않음: {}", stdout(&sb.run(&["--status", "--json"])));

    let script2 = format!("echo B >> {}", runs.display());
    let out2 = sb.run(&[
        "--bypass",
        "--mem",
        "64M",
        "--key",
        "bypass-k2",
        "--key-ttl",
        "300",
        "--name",
        "bypass-k2-second",
        "--",
        "sh",
        "-c",
        &script2,
    ]);
    let st1 = first.wait().unwrap();
    assert_eq!(st1.code(), Some(0));
    assert_eq!(out2.status.code(), Some(0), "stderr={}", stderr(&out2));
    let text = fs::read_to_string(&runs).unwrap_or_default();
    assert!(
        !text.contains('B'),
        "--bypass 가 실행 중인 같은 키에 합류하지 않고 중복 실행함 (#658): {:?}",
        text
    );
    assert!(text.contains('A'));
}

#[test]
fn cli_records_successful_job_history_without_cgroup_telemetry() {
    let sb = Sandbox::new("hist");
    // fake systemctl 이 실패하므로 cgroup scope 없이 직접 실행되고 cpu_total 은 0.0 으로 남는다.
    let out = sb.run(&[
        "--mem",
        "64M",
        "--name",
        "hist-success",
        "--",
        "sh",
        "-c",
        "exit 0",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    let hist_path = sb.side(".hist");
    let hist = fs::read_to_string(&hist_path).unwrap_or_default();
    assert!(
        hist.contains("\"name\":\"hist-success\"") && hist.contains("\"rc\":0"),
        ".hist 에 성공 작업이 기록되지 않음 (#658): {:?}",
        hist
    );
    assert!(
        hist.contains("\"measured\":false"),
        "cgroup 표본 없는 기록의 measured 표시 누락: {:?}",
        hist
    );
    let status = sb.run(&["--status", "--json"]);
    let sj = stdout(&status);
    assert!(
        sj.contains("\"name\":\"hist-success\""),
        "--status --json done 목록에 성공 작업이 없음: {}",
        sj
    );
}

#[test]
fn cli_rejects_overflow_mem_extreme_prio_bad_env_and_zero_max_jobs() {
    let sb = Sandbox::new("bounds");
    for bad_mem in ["1e30", "999999999999999999999G", "5i", "5iB"] {
        let out = sb.run(&["--mem", bad_mem, "--", "true"]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "--mem {} 가 거부되어야 함: stderr={}",
            bad_mem,
            stderr(&out)
        );
    }
    for bad_prio in ["1001", "-1001", "9999999999999999"] {
        let out = sb.run(&["--mem", "64M", "--prio", bad_prio, "--", "true"]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "--prio {} 가 거부되어야 함: stderr={}",
            bad_prio,
            stderr(&out)
        );
    }
    for (k, v) in [
        ("QUEUE_AGE_SEC", "0"),
        ("QUEUE_AGE_SEC", "-5"),
        ("QUEUE_BUDGET_MEM", "0"),
        ("QUEUE_MAX_JOBS", "-1"),
        // #903: 침묵 기본값으로 돌아가던 숫자 키도 같은 규칙으로 오류다.
        ("QUEUE_KEY_TTL", "abc"),
        ("QUEUE_KEY_TTL", "inf"),
        ("QUEUE_RAISE_SEC", "0"),
        ("QUEUE_QUANTUM", "NaN"),
        ("QUEUE_CPU_WEIGHT", "0"),
        ("QUEUE_IO_WEIGHT", "10001"),
    ] {
        let out = sb
            .cmd()
            .env(k, v)
            .args(["--status", "--json"])
            .output()
            .unwrap();
        assert_ne!(
            out.status.code(),
            Some(0),
            "{}={} 가 거부되어야 함: stderr={}",
            k,
            v,
            stderr(&out)
        );
    }
    // QUEUE_MAX_JOBS=0 은 빈 큐에서도 새 작업을 실행하지 않고 --no-wait 시 75 로 거절해야 한다 (#690).
    let out_zero = sb
        .cmd()
        .env("QUEUE_MAX_JOBS", "0")
        .args(["--mem", "64M", "--no-wait", "--", "true"])
        .output()
        .unwrap();
    assert_eq!(
        out_zero.status.code(),
        Some(75),
        "QUEUE_MAX_JOBS=0 에서 --no-wait 는 75 이어야 함: stderr={}",
        stderr(&out_zero)
    );
}

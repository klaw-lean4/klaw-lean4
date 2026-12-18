//! `#735` 회귀 테스트: klaw-psi-guard·klaw-janitor·klaw-status·klaw-ir-report 가
//! "보지 못한 것"·"하지 못한 것"을 정상으로 보고하거나 조용히 삼키던 경계.
//!
//! 시험은 실제 `/proc`, systemd, Discord, GitHub 를 건드리지 않는다. 표본·설정·명령은
//! 모두 임시 폴더에 두고, `systemctl`·`df`·`git`·`klaw-tools`·`curl` 은 `PATH` 에 둔
//! 모의 스크립트로 바꾼다.

use klaw_ops::{flock_exclusive, parse_json, JVal};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "klaw-ops-735-{tag}-{}-{seq}",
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

fn old_mtime(path: &Path) {
    let status = Command::new("touch")
        .args(["-h", "-m", "-t", "202001010000"])
        .arg(path)
        .status()
        .expect("run touch");
    assert!(status.success(), "touch failed for {}", path.display());
}

/// 시험 하나가 쓰는 임시 HOME·모의 명령 폴더.
struct Fx {
    dir: TempDir,
}

impl Fx {
    fn new(tag: &str) -> Self {
        let fx = Self { dir: TempDir::new(tag) };
        fs::create_dir_all(fx.home().join(".config/klaw")).unwrap();
        fs::create_dir_all(fx.home().join(".local/state/klaw")).unwrap();
        fs::create_dir_all(fx.mock_bin()).unwrap();
        fx
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn home(&self) -> PathBuf {
        self.path().join("home")
    }

    fn mock_bin(&self) -> PathBuf {
        self.path().join("mockbin")
    }

    fn write_env(&self, name: &str, body: &str) {
        let p = self.home().join(".config/klaw").join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    fn path_with_mocks(&self) -> String {
        format!(
            "{}:{}",
            self.mock_bin().display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }

    /// 호출 인자를 한 줄씩 적는 모의 systemctl. `fail_on` 이 인자에 들어 있으면 exit 1.
    fn mock_systemctl(&self, fail_on: &[&str]) -> PathBuf {
        let log = self.path().join("systemctl.log");
        let mut cases = String::new();
        for pat in fail_on {
            cases.push_str(&format!(
                "case \"$*\" in *'{pat}'*) echo \"simulated failure\" >&2; exit 1;; esac\n"
            ));
        }
        let p = self.mock_bin().join("systemctl");
        write_exec(
            &p,
            &format!(
                "#!/usr/bin/env bash\nprintf '%s\\n' \"$*\" >> '{}'\n{}exit 0\n",
                log.display(),
                cases
            ),
        );
        p
    }

    fn systemctl_log(&self) -> String {
        fs::read_to_string(self.path().join("systemctl.log")).unwrap_or_default()
    }

    /// Discord 로 나가는 POST 본문을 `curl.log` 에 남기는 모의 curl. `fail` 이면 exit 1.
    fn mock_curl(&self, fail: bool) -> PathBuf {
        let log = self.path().join("curl.log");
        let p = self.mock_bin().join("curl");
        write_exec(
            &p,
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
if [ '{fail}' = 'yes' ]; then exit 7; fi
printf '%s\n' '{{"id":"1"}}'
printf '%s\n' '200'
"#,
                log = log.display(),
                fail = if fail { "yes" } else { "no" }
            ),
        );
        p
    }

    fn curl_log(&self) -> String {
        fs::read_to_string(self.path().join("curl.log")).unwrap_or_default()
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(c: Child) -> Self {
        Self(Some(c))
    }
    fn wait_timeout(&mut self, limit: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + limit;
        let child = self.0.as_mut().expect("child alive");
        loop {
            match child.try_wait().expect("try_wait") {
                Some(st) => return Some(st),
                None => {
                    if Instant::now() >= deadline {
                        return None;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
    fn kill(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill();
    }
}

fn send_sigterm(child: &Child) {
    let pid = child.id().to_string();
    // `kill` 은 셸 내장 명령이라 별도 실행 파일이 없는 환경에서도 동작한다.
    let st = Command::new("bash")
        .args(["-c", &format!("kill -TERM {pid}")])
        .status()
        .expect("run kill");
    assert!(st.success(), "kill -TERM {pid} failed");
}

// ───────────────────────────── klaw-psi-guard ─────────────────────────────

struct PsiFx {
    fx: Fx,
}

impl PsiFx {
    fn new(tag: &str, pressure: &str, mem_avail_mb: i64) -> Self {
        let fx = Fx::new(tag);
        fx.mock_systemctl(&[]);
        let p = fx.path().join("pressure");
        let m = fx.path().join("meminfo");
        fs::write(&p, pressure).unwrap();
        fs::write(
            &m,
            format!(
                "MemTotal: 48000000 kB\nMemFree: 1000 kB\nMemAvailable: {} kB\n",
                mem_avail_mb * 1024
            ),
        )
        .unwrap();
        Self { fx }
    }

    fn cgroup_root(&self) -> PathBuf {
        self.fx.path().join("cgroup")
    }

    fn freeze_leaf(&self, name: &str) -> PathBuf {
        let d = self.cgroup_root().join(name);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("cgroup.freeze"), "0").unwrap();
        d.join("cgroup.freeze")
    }

    fn base_cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_klaw-psi-guard"));
        c.env("KLAW_PSI_CGROUP_ROOT", self.cgroup_root())
            .env("PATH", self.fx.path_with_mocks())
            .arg("--pressure")
            .arg(self.fx.path().join("pressure"))
            .arg("--meminfo")
            .arg(self.fx.path().join("meminfo"));
        c
    }

    fn status_path(&self) -> PathBuf {
        self.fx.path().join("psi-status.json")
    }

    fn status(&self) -> Option<JVal> {
        fs::read_to_string(self.status_path())
            .ok()
            .and_then(|s| parse_json(&s))
    }
}

const PSI_OK_SAMPLE: &str = "some avg10=0.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";

#[test]
fn psi_guard_unreadable_pressure_sample_is_not_reported_ok_735() {
    // 압력 파일이 쓰레기여도 지금은 (0.0, 0.0) 이 되어, 가용 12GB(게이트 16GB 아래)인데도 ok 다.
    let fx = PsiFx::new("unreadable-pressure", "garbage without avg10\n", 12000);
    let leaf = fx.freeze_leaf("demo");
    let out = fx
        .base_cmd()
        .args(["--once", "--freeze", "demo", "--status"])
        .arg(fx.status_path())
        .output()
        .expect("run psi-guard");
    assert_eq!(
        out.status.code(),
        Some(1),
        "읽지 못한 표본은 성공으로 끝나면 안 된다: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let st = fx.status().expect("status file must be written");
    assert_eq!(
        st.get("sample").and_then(JVal::as_str),
        Some("unreadable"),
        "상태 파일이 표본을 읽었다고 적으면 안 된다: {st:?}"
    );
    assert!(
        !st.get("errors")
            .and_then(JVal::as_arr)
            .map(|a| a.is_empty())
            .unwrap_or(true),
        "표본 읽기 실패가 상태 파일에 남아야 한다: {st:?}"
    );
    assert_eq!(
        fs::read_to_string(&leaf).unwrap().trim(),
        "0",
        "읽지 못한 표본으로 cgroup 을 얼리면 안 된다"
    );
}

#[test]
fn psi_guard_nan_pressure_value_is_rejected_735() {
    // `avg10=NaN` 은 f64 파싱에 성공하고 모든 비교가 거짓이라 지금은 ok 로 통과한다.
    let text = "some avg10=NaN avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    let fx = PsiFx::new("nan-pressure", text, 12000);
    let leaf = fx.freeze_leaf("demo");
    let out = fx
        .base_cmd()
        .args(["--once", "--freeze", "demo", "--status"])
        .arg(fx.status_path())
        .output()
        .expect("run psi-guard");
    assert_eq!(
        out.status.code(),
        Some(1),
        "NaN 표본은 읽지 못한 표본으로 다뤄야 한다: stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let st = fx.status().expect("status file");
    assert_eq!(st.get("sample").and_then(JVal::as_str), Some("unreadable"));
    assert_eq!(fs::read_to_string(&leaf).unwrap().trim(), "0");
}

#[test]
fn psi_guard_out_of_range_and_duplicate_pressure_lines_are_rejected_735() {
    for text in [
        "some avg10=101.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
        "some avg10=-1.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
        "some avg10=0.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\nsome avg10=50.00 avg60=0.00 avg300=0.00 total=2\n",
        "some avg10=0.00 avg60=0.00 avg300=0.00 total=1\n",
    ] {
        let fx = PsiFx::new("bad-pressure", text, 12000);
        fx.freeze_leaf("demo");
        let out = fx
            .base_cmd()
            .args(["--once", "--freeze", "demo", "--status"])
            .arg(fx.status_path())
            .output()
            .expect("run psi-guard");
        assert_eq!(
            out.status.code(),
            Some(1),
            "잘못된 압력 표본을 정상으로 받았다: {text:?}"
        );
        let st = fx.status().expect("status file");
        assert_eq!(st.get("sample").and_then(JVal::as_str), Some("unreadable"));
    }
}

#[test]
fn psi_guard_clears_stale_crit_status_file_at_start_735() {
    // 이전 실행이 남긴 crit 상태 파일은 첫 표본이 ok 여도 지금은 무기한 남는다.
    let fx = PsiFx::new("stale-crit", PSI_OK_SAMPLE, 40000);
    fx.freeze_leaf("demo");
    fs::write(
        fx.status_path(),
        r#"{"level":"crit","prev":"warn","some_avg10":0,"full_avg10":0,"avail_mb":1000,"actions":["demo 멈춤"],"frozen":["demo"],"stopped":[],"ts":0}"#,
    )
    .unwrap();

    let child = fx
        .base_cmd()
        .args(["--freeze", "demo", "--interval", "0.05", "--status"])
        .arg(fx.status_path())
        .spawn()
        .expect("spawn psi-guard");
    let mut guard = ChildGuard::new(child);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut level = None;
    while Instant::now() < deadline {
        level = fx
            .status()
            .and_then(|v| v.get("level").and_then(JVal::as_str).map(String::from));
        if level.as_deref() == Some("ok") {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    if let Some(c) = guard.0.as_ref() {
        send_sigterm(c);
    }
    let _ = guard.wait_timeout(Duration::from_secs(5));
    assert_eq!(
        level.as_deref(),
        Some("ok"),
        "시작한 감시기가 남은 crit 상태 파일을 ok 로 덮어써야 한다"
    );
}

#[test]
fn psi_guard_freeze_failure_is_reported_and_notified_735() {
    // 동결이 실패하면 지금은 다음 반복에서 조용히 재시도만 하고 어디에도 남지 않는다.
    let crit = "some avg10=60.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=30.00 avg60=0.00 avg300=0.00 total=0\n";
    let fx = PsiFx::new("freeze-fail", crit, 1000);
    let notify_log = fx.fx.path().join("notify.log");
    let notify = fx.fx.path().join("notify.sh");
    write_exec(
        &notify,
        &format!("#!/usr/bin/env bash\ncat >> '{}'\necho >> '{}'\n", notify_log.display(), notify_log.display()),
    );

    let out = fx
        .base_cmd()
        .args(["--once", "--freeze", "missing-cgroup", "--status"])
        .arg(fx.status_path())
        .arg("--notify-cmd")
        .arg(&notify)
        .output()
        .expect("run psi-guard");
    assert_eq!(
        out.status.code(),
        Some(1),
        "동결 실패는 종료 코드로 드러나야 한다: stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let st = fx.status().expect("status file");
    let errors = st
        .get("errors")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_str).collect::<Vec<_>>().join(" | "))
        .unwrap_or_default();
    assert!(
        errors.contains("동결 실패"),
        "상태 파일에 동결 실패가 남아야 한다: {st:?}"
    );
    let notified = fs::read_to_string(&notify_log).unwrap_or_default();
    assert!(
        notified.contains("동결 실패"),
        "동결 실패가 알림으로도 나가야 한다: {notified:?}"
    );
}

#[test]
fn psi_guard_hanging_notify_command_does_not_stall_the_watcher_735() {
    let crit = "some avg10=60.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=30.00 avg60=0.00 avg300=0.00 total=0\n";
    let fx = PsiFx::new("notify-hang", crit, 1000);
    fx.freeze_leaf("demo");
    let out = fx
        .base_cmd()
        .args(["--once", "--freeze", "demo", "--action-timeout", "1", "--status"])
        .arg(fx.status_path())
        .args(["--notify-cmd", "sleep 30"])
        .output()
        .expect("run psi-guard");
    // `output()` 는 끝까지 기다리므로, 여기까지 왔다는 것 자체가 상한이 걸렸다는 뜻이다.
    assert_eq!(
        out.status.code(),
        Some(1),
        "알림 명령이 멈추면 그 실패가 종료 코드로 드러나야 한다: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("시간 초과") || stderr.contains("알림"),
        "알림 명령 중단 이유가 표준 오류에 남아야 한다: {stderr}"
    );
}

#[test]
fn psi_guard_restarts_stopped_units_when_it_exits_735() {
    // `crit` 중 종료하면 지금은 동결만 풀고 내려 둔 유닛은 다시 띄우지 않는다.
    let crit = "some avg10=60.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=30.00 avg60=0.00 avg300=0.00 total=0\n";
    let fx = PsiFx::new("restart-on-exit", crit, 1000);
    let out = fx
        .base_cmd()
        .args(["--once", "--stop", "demo.service", "--status"])
        .arg(fx.status_path())
        .output()
        .expect("run psi-guard");
    assert_eq!(out.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let calls = fx.fx.systemctl_log();
    assert!(
        calls.contains("stop demo.service"),
        "crit 에서 유닛을 내려야 한다: {calls:?}"
    );
    assert!(
        calls.contains("start demo.service"),
        "종료할 때 내려 둔 유닛을 다시 띄워야 한다: {calls:?}"
    );
}

#[test]
fn psi_guard_release_failure_is_not_success_735() {
    let fx = PsiFx::new("release-fail", PSI_OK_SAMPLE, 40000);
    let out = fx
        .base_cmd()
        .args(["--release", "--freeze", "missing-cgroup"])
        .output()
        .expect("run psi-guard --release");
    assert_eq!(
        out.status.code(),
        Some(1),
        "풀지 못한 동결을 성공으로 끝내면 안 된다: stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
}

// ───────────────────────────── klaw-janitor ─────────────────────────────

fn janitor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_klaw-janitor")
}

fn run_janitor(fx: &Fx, args: &[&str]) -> std::process::Output {
    Command::new(janitor_bin())
        .args(args)
        .env("HOME", fx.home())
        .env("PATH", fx.path_with_mocks())
        .output()
        .expect("run klaw-janitor")
}

#[test]
fn janitor_report_names_skips_and_truncates_lists_735() {
    let fx = Fx::new("report-trunc");
    let root = fx.path().join("root");
    fs::create_dir_all(&root).unwrap();
    for i in 0..25 {
        let d = root.join(format!("old-{i:02}"));
        fs::create_dir_all(&d).unwrap();
        old_mtime(&d);
    }
    let with_repo = root.join("old-with-repo");
    fs::create_dir_all(with_repo.join("sub/.git")).unwrap();
    fs::write(with_repo.join("sub/f"), "x").unwrap();
    old_mtime(&with_repo.join("sub/.git"));
    old_mtime(&with_repo.join("sub/f"));
    old_mtime(&with_repo.join("sub"));
    old_mtime(&with_repo);

    fx.write_env("janitor.env", &format!("ROOTS={}\nKEEP_DAYS=7\n", root.display()));
    let out = run_janitor(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("정리 후보 25개"), "{stdout}");
    assert!(
        stdout.contains("…외 5개"),
        "20개에서 자른 뒤 남은 수를 알려야 한다: {stdout}"
    );
    assert!(
        stdout.contains("중첩 git 저장소"),
        "건너뛴 이유가 보고에 남아야 한다: {stdout}"
    );
}

#[test]
fn janitor_missing_roots_config_is_an_error_735() {
    let fx = Fx::new("no-roots");
    fx.write_env("janitor.env", "KEEP_DAYS=7\n");
    let out = run_janitor(&fx, &[]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "ROOTS 가 없는데 성공하면 타이머는 영원히 조용히 돈다"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("ROOTS"));
}

#[test]
fn janitor_unreadable_root_is_failure_735() {
    let fx = Fx::new("bad-root");
    fx.write_env(
        "janitor.env",
        &format!("ROOTS={}\nKEEP_DAYS=7\n", fx.path().join("nope").display()),
    );
    let out = run_janitor(&fx, &[]);
    assert_eq!(out.status.code(), Some(1), "읽지 못한 루트는 실패다");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("루트를 읽지 못함"), "{stdout}");
}

#[test]
fn janitor_non_utf8_name_is_reported_not_silently_dropped_735() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let fx = Fx::new("non-utf8");
    let root = fx.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let odd = root.join(OsStr::from_bytes(b"old-\xff\xfe"));
    fs::create_dir_all(&odd).unwrap();
    old_mtime(&odd);

    fx.write_env("janitor.env", &format!("ROOTS={}\nKEEP_DAYS=7\n", root.display()));
    let out = run_janitor(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("이름이 UTF-8 이 아님"),
        "이름이 UTF-8 이 아닌 폴더가 조용히 빠지면 안 된다: {stdout}"
    );
}

#[test]
fn janitor_keep_path_pattern_protects_folder_735() {
    let fx = Fx::new("keep-path");
    let root = fx.path().join("root");
    let keep = root.join("keep-gold");
    let old = root.join("old-out");
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&old).unwrap();
    old_mtime(&keep);
    old_mtime(&old);

    fx.write_env(
        "janitor.env",
        &format!(
            "ROOTS={}\nKEEP_DAYS=7\nDELETE=1\nKEEP={}/keep-*\n",
            root.display(),
            root.display()
        ),
    );
    let out = run_janitor(&fx, &[]);
    assert_eq!(out.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert!(keep.exists(), "경로로 적은 KEEP 패턴이 무효가 되면 안 된다");
    assert!(!old.exists(), "KEEP 밖의 오래된 폴더는 지워져야 한다");
}

// ───────────────────────────── klaw-status ─────────────────────────────

/// 상태 시험용 HOME·모의 명령. `df_fail` 은 인자에 그 문자열이 들어 있을 때 실패한다.
fn status_fx(tag: &str, df_fail: &[&str], systemctl_fail: &[&str], curl_fail: bool) -> Fx {
    let fx = Fx::new(tag);
    let df_log = fx.path().join("df.log");
    let mut df_cases = String::new();
    for pat in df_fail {
        df_cases.push_str(&format!(
            "case \"$*\" in *'{pat}'*) echo \"df: '{pat}': No such file or directory\" >&2; exit 1;; esac\n"
        ));
    }
    write_exec(
        &fx.mock_bin().join("df"),
        &format!(
            "#!/usr/bin/env bash\nprintf '%s\\n' \"$*\" >> '{}'\n{}printf 'Use%%\\n 42%%\\n'\nexit 0\n",
            df_log.display(),
            df_cases
        ),
    );
    fx.mock_systemctl(systemctl_fail);
    fx.mock_curl(curl_fail);
    fx
}

fn run_status(fx: &Fx, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_klaw-status"))
        .args(args)
        .env("HOME", fx.home())
        .env("PATH", fx.path_with_mocks())
        .env("DISCORD_BOT_TOKEN", "test-token")
        .env("DISCORD_GUILD_ID", "1")
        .env("KLAW_CURL_BIN", fx.mock_bin().join("curl"))
        .output()
        .expect("run klaw-status")
}

#[test]
fn status_nan_threshold_is_config_error_735() {
    let fx = status_fx("nan-cfg", &[], &[], false);
    fx.write_env("status.env", "DISK_WARN=NaN\nDISK_CRIT=NaN\n");
    let out = run_status(&fx, &["--check"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "NaN 임계값을 받아들이면 디스크 99% 도 ok 가 된다: stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("설정 오류"));
}

/// #911: 잠금을 얻기 전에 상태 파일을 읽으면, 먼저 잠금을 잡은 쪽이 쓴 새 상태를
/// 나중 쪽이 자기 낡은 사본으로 덮어쓴다. 잠금 실패 시 상태를 읽지도 쓰지도 않고 물러나야 한다.
#[test]
fn status_check_acquires_lock_before_reading_state_911() {
    let fx = status_fx("lock-before-read", &[], &[], false);
    fx.write_env("status.env", "DISKS=/\n");
    let state_path = fx.home().join(".local/state/klaw/status.json");
    fs::write(&state_path, "{not json").unwrap();
    let lock_path = fx.home().join(".local/state/klaw/status.lock");
    let lf = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    flock_exclusive(&lf).unwrap();
    let out = run_status(&fx, &["--check"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "잠금을 얻지 못했으면 상태 파일을 읽기 전에 물러나야 함: stdout={stdout} stderr={stderr}"
    );
    assert!(stdout.contains("다른 상태 점검"), "{stdout}");
    drop(lf);
}

#[test]
fn status_unmeasurable_disk_is_reported_and_state_kept_735() {
    let fx = status_fx("df-fail", &["/data"], &[], false);
    fx.write_env("status.env", "DISKS=/,/data\n");
    let state_path = fx.home().join(".local/state/klaw/status.json");
    fs::write(
        &state_path,
        r#"{"disk /data":"crit","disk /data@":10,"disk /":"ok","_vm":{"pswpin":1,"t":1}}"#,
    )
    .unwrap();
    let out = run_status(&fx, &["--check"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(1),
        "재지 못한 디스크를 정상으로 보고하면 안 된다: {stdout}"
    );
    assert!(stdout.contains("측정 실패"), "{stdout}");
    let st = parse_json(&fs::read_to_string(&state_path).unwrap()).expect("state json");
    assert_eq!(
        st.get("disk /data").and_then(JVal::as_str),
        Some("crit"),
        "측정 실패로 이전 crit 기록이 지워지면 경고가 흔적 없이 사라진다"
    );
}

#[test]
fn status_thaw_failure_keeps_frozen_list_735() {
    let fx = status_fx("thaw-fail", &[], &["thaw"], false);
    fx.write_env("status.env", "DISKS=/\n");
    let state_path = fx.home().join(".local/state/klaw/status.json");
    fs::write(
        &state_path,
        r#"{"frozen":["klaw-queue:1.scope"],"disk /":"ok","mem avail":"ok","_vm":{"pswpin":1,"t":1}}"#,
    )
    .unwrap();
    let out = run_status(&fx, &["--check"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "녹이지 못한 것을 '녹임: N개' 성공으로 보고하면 안 된다"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("녹이지 못함") || stdout.contains("서버 자원"), "{stdout}");
    let st = parse_json(&fs::read_to_string(&state_path).unwrap()).expect("state json");
    let frozen: Vec<String> = st
        .get("frozen")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_str).map(String::from).collect())
        .unwrap_or_default();
    assert_eq!(
        frozen,
        vec!["klaw-queue:1.scope".to_string()],
        "얼어 있는데 녹이지 못한 유닛은 목록에 남아 다시 시도돼야 한다"
    );
}

/// #915: 얼린 scope 목록을 메인 끝이 아니라 freeze 직후에 저장해야, 알림 중 종료·전원 상실 뒤
/// 재실행이 메모리 회복 시점에도 그 scope 를 녹일 수 있다.
#[test]
fn status_freeze_persists_before_notify_and_thaws_on_rerun_915() {
    let fx = status_fx("freeze-persist", &[], &[], false);
    fx.write_env("health.env", "CHANNEL=123\n");
    let scope = "klaw-queue:1.scope";
    write_exec(
        &fx.mock_bin().join("systemctl"),
        &format!(
            "#!/usr/bin/env bash\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in\n  *list-units*type=scope*) echo '{scope} loaded active running klaw-queue' ; exit 0;;\nesac\nexit 0\n",
            fx.path().join("systemctl.log").display()
        ),
    );
    let state_path = fx.home().join(".local/state/klaw/status.json");
    fs::write(
        &state_path,
        r#"{"disk /":"ok","mem avail":"ok","_vm":{"pswpin":1,"t":1}}"#,
    )
    .unwrap();
    fx.write_env("status.env", "DISKS=/\nMEM_CRIT=100\n");
    // 알림(curl)이 전달되는 도중 프로세스를 죽여 main 끝의 상태 저장에 도달하지 못하게 한다.
    write_exec(
        &fx.mock_bin().join("curl"),
        "#!/usr/bin/env bash\nkill -9 \"$PPID\" 2>/dev/null\nexit 0\n",
    );
    let out = run_status(&fx, &["--check"]);
    assert!(
        !out.status.success(),
        "알림 중 프로세스가 종료되는 시험이어야 한다: {:?}",
        out.status
    );
    let st = parse_json(&fs::read_to_string(&state_path).unwrap()).expect("state json");
    let frozen: Vec<String> = st
        .get("frozen")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_str).map(String::from).collect())
        .unwrap_or_default();
    assert_eq!(
        frozen,
        vec![scope.to_string()],
        "freeze 직후 상태 파일에 얼린 목록이 저장돼야 한다 (#915)"
    );

    // 메모리가 회복된 뒤 재실행하면 상태 파일의 목록으로 그 scope 를 녹여야 한다.
    fx.write_env("status.env", "DISKS=/\n");
    fx.mock_curl(false);
    let out = run_status(&fx, &["--check"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={} stdout={}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        fx.systemctl_log().contains(&format!("thaw {scope}")),
        "얼린 목록이 저장돼 있으면 재실행이 녹여야 한다: {}",
        fx.systemctl_log()
    );
    let st = parse_json(&fs::read_to_string(&state_path).unwrap()).expect("state json");
    let frozen: Vec<String> = st
        .get("frozen")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_str).map(String::from).collect())
        .unwrap_or_default();
    assert!(frozen.is_empty(), "녹인 뒤 목록이 비어야 한다: {frozen:?}");
}

#[test]
fn status_failed_unit_query_failure_is_not_reported_as_none_735() {
    let fx = status_fx("units-fail", &[], &["list-units"], false);
    let out = run_status(&fx, &["--check"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.contains("실패한 klaw 유닛: 조회 실패"),
        "조회 실패를 '없음'으로 보고하면 안 된다: {stdout}"
    );
}

#[test]
fn status_concurrent_check_takes_lock_735() {
    let fx = status_fx("lock", &[], &[], false);
    let state_path = fx.home().join(".local/state/klaw/status.json");
    let initial = r#"{"_vm":{"pswpin":1,"t":1}}"#;
    fs::write(&state_path, initial).unwrap();
    let lock_path = fx.home().join(".local/state/klaw/status.lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    assert!(klaw_ops::try_flock_exclusive(&lock), "시험이 잠금을 잡아야 한다");

    let out = run_status(&fx, &["--check"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("다른 상태 점검이 돌고 있음"),
        "겹쳐 도는 --check 는 상태 파일을 건드리지 않고 물러나야 한다"
    );
    assert_eq!(fs::read_to_string(&state_path).unwrap(), initial);
}

#[test]
fn status_corrupt_state_is_not_overwritten_and_reports_735() {
    let fx = status_fx("corrupt", &[], &[], false);
    let state_path = fx.home().join(".local/state/klaw/status.json");
    let corrupt = r#"{"frozen":["u1"],"#;
    fs::write(&state_path, corrupt).unwrap();
    let out = run_status(&fx, &["--check"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "손상된 상태 파일을 빈 상태로 덮어쓰면 얼린 유닛을 영영 못 녹인다"
    );
    assert_eq!(fs::read_to_string(&state_path).unwrap(), corrupt);
}

#[test]
fn status_daily_notify_failure_is_in_exit_code_735() {
    let fx = status_fx("daily-fail", &[], &[], true);
    fx.write_env("health.env", "CHANNEL=123\n");
    let out = run_status(&fx, &["--daily"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "하루 요약을 보내지 못했으면 종료 코드로 드러나야 한다: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ───────────────────────────── klaw-ir-report ─────────────────────────────

/// 보고서 생성 파이프라인(code·report repo·klaw-tools)을 임시 폴더와 모의 도구로 바꾼다.
struct IrFx {
    fx: Fx,
    code: PathBuf,
    state: PathBuf,
    inbox: PathBuf,
    conf: PathBuf,
}

impl IrFx {
    fn new(tag: &str, extra_conf: &str) -> Self {
        let fx = Fx::new(tag);
        let code = fx.path().join("code");
        let state = fx.path().join("state");
        let inbox = fx.path().join("inbox");
        fs::create_dir_all(&code).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&inbox).unwrap();

        let render_seen = fx.path().join("render.log");
        let tools = fx.mock_bin().join("klaw-tools");
        write_exec(
            &tools,
            &format!(
                r#"#!/usr/bin/env bash
set -eu
sub="${{2:-}}"
printf '%s\n' "$*" >> '{log}'
case "$sub" in
  github)
    out=""
    shift 2
    while [ $# -gt 0 ]; do
      if [ "$1" = "--out" ]; then out="$2"; shift 2; else shift; fi
    done
    printf '{{"at":"2026-12-17T00:00:00+09:00","open_issues":3}}\n' > "$out"
    exit 0 ;;
  apply)
    shift 2
    ws=""
    if [ $# -gt 0 ]; then ws="$1"; shift; fi
    rp=""
    if [ "${{1:-}}" = "--reject-file" ] && [ $# -ge 2 ]; then rp="$2"; shift 2; fi
    rej=""
    for f in "$@"; do
      if grep -q '"type"[[:space:]]*:[[:space:]]*"unknown"' "$f" 2>/dev/null || ! grep -q '"type"' "$f" 2>/dev/null; then
        rej="$rej{{\"path\":\"$f\",\"reason\":\"알 수 없는 type\"}},"
      fi
    done
    rej="${{rej%,}}"
    if [ -n "$rp" ]; then printf '{{"rejected":[%s]}}\n' "$rej" > "$rp"; fi
    exit 0 ;;
  render)
    ws="$3"
    date=""
    shift 3
    while [ $# -gt 0 ]; do
      if [ "$1" = "--date" ]; then date="$2"; shift 2; else shift; fi
    done
    mkdir -p "$ws/reports"
    printf 'report\n' > "$ws/reports/$date.md"
    exit 0 ;;
  *)
    exit 0 ;;
esac
"#,
                log = render_seen.display()
            ),
        );

        let conf = fx.path().join("ir-report.env");
        fs::write(
            &conf,
            format!(
                "CODE_DIR={}\nINBOX={}\nKLAW_TOOLS={}\n{}\n",
                code.display(),
                inbox.display(),
                tools.display(),
                extra_conf.trim()
            ),
        )
        .unwrap();
        Self { fx, code, state, inbox, conf }
    }

    fn status_json(&self) -> Option<JVal> {
        fs::read_to_string(self.state.join("status.json"))
            .ok()
            .and_then(|s| parse_json(&s))
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_klaw-ir-report"));
        c.env("KLAW_IR_CONF", &self.conf)
            .env("KLAW_IR_STATE", &self.state)
            .env("PATH", self.fx.path_with_mocks());
        c
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.cmd().args(args).output().expect("run klaw-ir-report")
    }
}

fn kst_hour_now() -> u32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    (((secs + 9 * 3600) / 3600) % 24) as u32
}

#[test]
fn ir_report_invalid_daily_hour_is_config_error_735() {
    for bad in ["abc", "24", "99", "-1"] {
        let fx = IrFx::new("daily-hour", &format!("DAILY_HOUR={bad}"));
        let out = fx.run(&[]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "DAILY_HOUR={bad} 를 조용히 7 로 바꾸거나 일간을 영원히 건너뛰면 안 된다: stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains("DAILY_HOUR"));
    }
}

#[test]
fn ir_report_build_publish_before_daily_hour_does_not_mark_daily_735() {
    let h = kst_hour_now();
    if h >= 23 {
        // 23시에는 어떤 DAILY_HOUR 도 '아직 아님'이 될 수 없다.
        return;
    }
    let fx = IrFx::new("daily-vs-posted", &format!("DAILY_HOUR={}", h + 1));
    fs::write(
        fx.inbox.join("build1.json"),
        r#"{"type":"build","row":{},"date":"2026-12-17","ok":true}"#,
    )
    .unwrap();
    let out = fx.run(&[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let st = fx.status_json().expect("status json");
    assert!(
        st.get("posted").and_then(JVal::as_str).is_some(),
        "무엇이든 올렸으면 posted 를 적는다: {st:?}"
    );
    assert!(
        st.get("daily").is_none(),
        "일간 시각 전의 빌드 보고서가 그날 일간 완료로 기록되면 일간 보고서가 건너뛰어진다: {st:?}"
    );
}

#[test]
fn ir_report_done_copy_failure_keeps_source_735() {
    let fx = IrFx::new("done-fail", "DAILY_HOUR=23");
    fs::write(fx.inbox.join("build1.json"), r#"{"type":"build","row":{},"date":"2026-12-17"}"#).unwrap();
    let done = fx.state.join("done");
    fs::create_dir_all(done.join("build1.json")).unwrap();
    let out = fx.run(&[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "완료 기록을 복사하지 못했는데 성공하면 안 된다"
    );
    assert!(
        fx.inbox.join("build1.json").is_file(),
        "복사에 실패했으면 원본을 지우면 안 된다"
    );
}

#[test]
fn ir_report_directory_named_json_is_reported_not_moved_735() {
    let fx = IrFx::new("dir-json", "DAILY_HOUR=0");
    fs::create_dir_all(fx.inbox.join("sub.json")).unwrap();
    fs::write(fx.inbox.join("sub.json/keep.txt"), "x").unwrap();
    let out = fx.run(&[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr={stderr}");
    assert!(
        fx.inbox.join("sub.json").is_dir(),
        "이름이 .json 인 디렉터리를 옮기면 안 된다: stderr={stderr}"
    );
    assert!(
        stderr.contains("디렉터리"),
        "디렉터리를 건너뛴 이유가 남아야 한다: {stderr}"
    );
}

#[test]
fn ir_report_bad_rename_does_not_overwrite_existing_bad_735() {
    let fx = IrFx::new("bad-rename", "DAILY_HOUR=23");
    fs::write(fx.inbox.join("build1.json"), "{not json").unwrap();
    fs::write(fx.inbox.join("build1.json.bad"), "이전 기록").unwrap();
    let out = fx.run(&[]);
    assert_eq!(out.status.code(), Some(1), "읽지 못한 기록은 오류다");
    assert_eq!(
        fs::read_to_string(fx.inbox.join("build1.json.bad")).unwrap(),
        "이전 기록",
        "기존 .bad 를 덮어쓰면 안 된다"
    );
    assert!(!fx.inbox.join("build1.json").exists());
    assert!(
        fx.inbox.join("build1.json.bad.2").is_file(),
        "새 이름으로 옮겨야 기존 .bad 를 덮지 않는다"
    );
}

#[test]
fn ir_report_missing_inbox_is_error_735() {
    let fx = IrFx::new("no-inbox", "DAILY_HOUR=0");
    let conf = fs::read_to_string(&fx.conf)
        .unwrap()
        .replace(&fx.inbox.display().to_string(), "/definitely/not/here-735");
    fs::write(&fx.conf, conf).unwrap();
    let out = fx.run(&[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "받은편지함을 읽지 못했는데 빈 것으로 통과하면 안 된다"
    );
    let st = fx.status_json().expect("status json");
    let errors = st
        .get("errors")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_str).collect::<Vec<_>>().join(" | "))
        .unwrap_or_default();
    assert!(errors.contains("받은편지함"), "{errors}");
}

#[test]
fn ir_report_hanging_git_times_out_and_releases_lock_735() {
    let fx = IrFx::new(
        "git-hang",
        &format!(
            "DAILY_HOUR=23\nREPORT_REPO={}\nCMD_TIMEOUT_SECS=1\n",
            fx_repo_placeholder().display()
        ),
    );
    // `exec` 로 바꿔 자식이 곧 sleep 이 되게 한다(상한이 걸리면 바로 죽는다).
    write_exec(&fx.fx.mock_bin().join("git"), "#!/usr/bin/env bash\nexec sleep 30\n");

    let mut child = fx.cmd().spawn().expect("spawn klaw-ir-report");
    // 상한이 걸리지 않으면 이 시험이 20초를 넘겨 실패한다.
    let status = wait_process(&mut child, Duration::from_secs(20));
    assert!(
        status.is_some(),
        "git 이 멈추면 보고서 생성이 무기한 매달린다(잠금을 쥔 채)"
    );
    let code = status.unwrap().code();
    assert_eq!(code, Some(1), "시간 초과는 실패로 끝나야 한다: {code:?}");
}

fn fx_repo_placeholder() -> PathBuf {
    PathBuf::from("https://example.invalid/report.git")
}

/// 자식이 `limit` 안에 끝나면 종료 상태를 돌려주고, 아니면 죽이고 `None`.
fn wait_process(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait().expect("try_wait") {
            Some(st) => return Some(st),
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[test]
fn ir_report_unrelated_config_is_error_735() {
    let fx = Fx::new("ir-unrelated");
    let conf = fx.path().join("ir.env");
    fs::write(&conf, "CHANNEL=123\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_klaw-ir-report"))
        .env("KLAW_IR_CONF", &conf)
        .env("KLAW_IR_STATE", fx.path().join("state"))
        .output()
        .expect("run klaw-ir-report");
    assert_eq!(
        out.status.code(),
        Some(2),
        "관계없는 키만 있는 설정으로 빈 보고서를 '성공'으로 기록하면 안 된다"
    );
}

#[test]
fn ir_report_multibyte_commit_boundary_does_not_crash_735() {
    let fx = IrFx::new("commit-slice", "DAILY_HOUR=23");
    let hist = fx.fx.path().join("queue.hist");
    fs::write(
        &hist,
        "{\"name\":\"build abcdefghijk가나다\",\"rc\":0,\"anon\":777}\n",
    )
    .unwrap();
    let base = fs::read_to_string(&fx.conf).unwrap();
    fs::write(&fx.conf, format!("{base}QUEUE_HIST={}\n", hist.display())).unwrap();
    fs::write(
        fx.inbox.join("build1.json"),
        "{\"type\":\"build\",\"row\":{\"commit\":\"abcdefghijk가나다\",\"build\":{}}}",
    )
    .unwrap();
    let out = fx.run(&[]);
    assert!(
        out.status.code().is_some(),
        "문자 경계가 아닌 커밋 값에서 프로세스가 패닉해 죽었다: {:?}",
        out.status
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(fx.state.join("status.json").is_file(), "상태 기록 없이 죽으면 안 된다");
    assert!(fx.state.join("done/build1.json").is_file());
}

/// #915: 알 수 없는 type 항목 하나가 정상 기록까지 묶어 보고 파이프라인을 영원히 막지 않는다.
/// 형식 오류 항목은 .bad 로 격리하고 정상 항목은 apply·render·done 이동까지 진행한다.
#[test]
fn ir_report_shape_invalid_item_is_quarantined_and_pipeline_continues_915() {
    let fx = IrFx::new("shape-bad", "DAILY_HOUR=23");
    fs::write(
        fx.inbox.join("good.json"),
        r#"{"type":"build","row":{"commit":"abc"}}"#,
    )
    .unwrap();
    fs::write(fx.inbox.join("bad.json"), r#"{"type":"unknown"}"#).unwrap();
    let out = fx.run(&[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "격리 사실은 오류로 남아야 한다: stderr={stderr}"
    );
    assert!(
        fx.inbox.join("bad.json.bad").is_file(),
        "형식 오류 기록이 .bad 로 격리되지 않았다: {:?}",
        fs::read_dir(&fx.inbox).map(|r| r.flatten().map(|e| e.file_name()).collect::<Vec<_>>())
    );
    assert!(!fx.inbox.join("bad.json").exists());
    assert!(
        fx.state.join("done/good.json").is_file(),
        "정상 기록은 done 으로 옮겨져야 한다"
    );
    assert!(
        !fx.state.join("done/bad.json").exists(),
        "격리한 기록을 완료로 옮기면 안 된다"
    );
    let log = fs::read_to_string(fx.fx.path().join("render.log")).unwrap_or_default();
    assert!(log.contains("render"), "정상 항목은 render 단계까지 진행해야 한다: {log}");
    assert!(fx.state.join("status.json").is_file());
}

#[test]
fn ir_report_tick_missing_inbox_is_not_silent_success_743() {
    let h = kst_hour_now();
    if h >= 23 {
        return;
    }
    // 일간 시각 전 틱에서 INBOX 읽기 실패만 있으면, 보고서를 만들지 않되
    // status.json 에 오류를 남기고 종료 코드 1이어야 한다(판정 리뷰 차단).
    let fx = IrFx::new("tick-no-inbox", &format!("DAILY_HOUR={}", h + 1));
    let conf = fs::read_to_string(&fx.conf)
        .unwrap()
        .replace(&fx.inbox.display().to_string(), "/definitely/not/here-743");
    fs::write(&fx.conf, conf).unwrap();
    let out = fx.run(&["--tick"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "틱에서 받은편지함을 읽지 못했는데 성공으로 끝나면 안 된다: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let st = fx.status_json().expect("status json");
    let errors = st
        .get("errors")
        .and_then(JVal::as_arr)
        .map(|a| {
            a.iter()
                .filter_map(JVal::as_str)
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .unwrap_or_default();
    assert!(errors.contains("받은편지함"), "{errors}");
}

#[test]
fn janitor_notify_failure_is_in_exit_code_743() {
    let fx = Fx::new("janitor-notify-fail");
    let root = fx.path().join("root");
    let old = root.join("old-out");
    fs::create_dir_all(&old).unwrap();
    old_mtime(&old);
    fx.mock_curl(true);
    fx.write_env(
        "janitor.env",
        &format!("ROOTS={}\nKEEP_DAYS=7\nCHANNEL=123\n", root.display()),
    );
    let out = Command::new(janitor_bin())
        .env("HOME", fx.home())
        .env("PATH", fx.path_with_mocks())
        .env("DISCORD_BOT_TOKEN", "test-token")
        .env("DISCORD_GUILD_ID", "1")
        .env("KLAW_CURL_BIN", fx.mock_bin().join("curl"))
        .output()
        .expect("run klaw-janitor");
    assert_eq!(
        out.status.code(),
        Some(1),
        "알림이 설정됐는데 보내지 못했으면 종료 코드로 드러나야 한다: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn status_daily_measured_error_is_not_green_743() {
    // df 측정 실패 시 하루 요약 본문·종료 코드는 실패인데 색만 초록이면 안 된다.
    let fx = status_fx("daily-df-fail", &["/data"], &[], false);
    fx.write_env("status.env", "DISKS=/,/data\n");
    fx.write_env("health.env", "CHANNEL=123\n");
    let out = run_status(&fx, &["--daily"]);
    assert_eq!(out.status.code(), Some(1));
    let log = fx.curl_log();
    assert!(
        !log.contains(&format!("{}", 0x2EA043u32)),
        "측정 실패 요약이 GREEN 으로 나가면 안 된다: {log}"
    );
    assert!(
        log.contains(&format!("{}", 0xD29922u32)),
        "측정 실패 요약은 YELLOW 여야 한다: {log}"
    );
}

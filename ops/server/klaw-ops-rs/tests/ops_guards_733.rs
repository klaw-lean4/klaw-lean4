//! `#733` 회귀 테스트: klaw-boot-report, klaw-psi-notify, klaw-health 의
//! "실패를 정상으로 보고"·"알림 침묵 소실" 경계.
//!
//! 세 바이너리는 `journalctl`·`systemctl`·`curl` 을 부르므로, 시험은 `PATH` 와
//! `KLAW_CURL_BIN` 에 모의 스크립트를 두고 Discord 로 나가는 embed(제목·색·본문)를
//! `curl.log` 에 남겨 실제 보고 내용을 확인한다.

use klaw_ops::{parse_json, JVal};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

const GREEN: u32 = 0x2EA043;
const YELLOW: u32 = 0xD29922;
const RED: u32 = 0xDA3633;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "klaw-ops-733-{tag}-{}-{seq}",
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

/// 시험 하나가 쓰는 HOME·모의 명령 폴더·Discord 기록 파일.
struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let fx = Self { dir: TempDir::new(tag) };
        fs::create_dir_all(fx.home().join(".config/klaw")).expect("config dir");
        // 채널 ID 를 숫자로 두어 길드 조회 없이 POST 한 번만 나가게 한다.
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

    /// 전송이 실패하는 모의 curl (exit 7).
    fn write_failing_curl(&self) -> PathBuf {
        let path = self.mock_bin().join("curl");
        write_exec(
            &path,
            "#!/usr/bin/env bash\ncat > /dev/null\necho 'mock curl failed' >&2\nexit 7\n",
        );
        path
    }

    /// Discord 로 나가는 POST 본문을 `curl.log` 에 남기는 모의 curl.
    fn write_mock_curl(&self) -> PathBuf {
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
# 인증 헤더는 `-K -` 로 표준 입력에 온다.
cat > /dev/null
printf '%s\n' "$body" >> '{log}'
printf '%s\n' '---' >> '{log}'
printf '%s\n' '{{"id":"1"}}'
printf '%s\n' '200'
"#,
                log = log.display()
            ),
        );
        path
    }

    /// journalctl 모의: `--list-boots` 는 부팅 목록, 그 밖에는 지정한 결과를 낸다.
    fn write_mock_journalctl(
        &self,
        stdout: &str,
        stderr: &str,
        code: i32,
        boots: &[&str],
    ) -> PathBuf {
        let out = self.path().join("journal.out");
        let err = self.path().join("journal.err");
        let boot_list = self.path().join("journal.boots");
        fs::write(&out, stdout).unwrap();
        fs::write(&err, stderr).unwrap();
        fs::write(&boot_list, boots.join("\n")).unwrap();
        let path = self.mock_bin().join("journalctl");
        write_exec(
            &path,
            &format!(
                r#"#!/usr/bin/env bash
for a in "$@"; do
  if [ "$a" = "--list-boots" ]; then
    cat '{boots}'
    exit 0
  fi
done
cat '{out}'
cat '{err}' >&2
exit {code}
"#,
                boots = boot_list.display(),
                out = out.display(),
                err = err.display(),
                code = code
            ),
        );
        path
    }

    /// systemctl 모의: Type·ActiveEnterTimestampMonotonic·is-active 만 답한다.
    /// `after` 가 있으면 `start` 호출 뒤의 is-active 응답을 바꾼다.
    fn write_mock_systemctl(&self, type_out: &str, state: &str, ts: &str, after: Option<&str>) {
        let log = self.path().join("systemctl.log");
        let path = self.mock_bin().join("systemctl");
        let after_branch = match after {
            Some(a) => format!("if grep -q ' start ' '{log}' 2>/dev/null; then echo '{a}'; exit 0; fi\n", log = log.display()),
            None => String::new(),
        };
        write_exec(
            &path,
            &format!(
                r#"#!/usr/bin/env bash
echo "$*" >> '{log}'
if [ "${{2:-}}" = "show" ]; then
  if [ "${{5:-}}" = "Type" ]; then echo '{type_out}'; exit 0; fi
  if [ "${{5:-}}" = "ActiveEnterTimestampMonotonic" ]; then echo '{ts}'; exit 0; fi
  echo ''
  exit 0
fi
if [ "${{2:-}}" = "is-active" ]; then
  {after_branch}echo '{state}'
  exit 0
fi
exit 0
"#,
                log = log.display(),
                type_out = type_out,
                ts = ts,
                state = state,
                after_branch = after_branch
            ),
        );
    }

    fn systemctl_log(&self) -> String {
        fs::read_to_string(self.path().join("systemctl.log")).unwrap_or_default()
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

    fn write_wants(&self, units: &[&str]) {
        let wants = self.home().join(".config/systemd/user/default.target.wants");
        fs::create_dir_all(&wants).unwrap();
        for u in units {
            fs::write(wants.join(u), "").unwrap();
        }
    }

    fn embeds(&self) -> Vec<JVal> {
        let text = fs::read_to_string(self.curl_log()).unwrap_or_default();
        text.split("\n---\n")
            .filter_map(|chunk| {
                let chunk = chunk.trim();
                if chunk.is_empty() {
                    None
                } else {
                    parse_json(chunk)
                }
            })
            .collect()
    }
}

fn embed_attr(e: &JVal, attr: &str) -> String {
    e.get("embeds")
        .and_then(|a| a.as_arr())
        .and_then(|a| a.first())
        .and_then(|x| x.get(attr))
        .and_then(JVal::as_str)
        .unwrap_or("")
        .to_string()
}

fn embed_color(e: &JVal) -> u32 {
    e.get("embeds")
        .and_then(|a| a.as_arr())
        .and_then(|a| a.first())
        .and_then(|x| x.get("color"))
        .and_then(JVal::as_f64)
        .unwrap_or(0.0) as u32
}

fn embed_desc(e: &JVal) -> String {
    embed_attr(e, "description")
}

// ---------------------------------------------------------------------------
// klaw-boot-report
// ---------------------------------------------------------------------------

fn run_boot(fx: &Fixture, args: &[&str]) -> std::process::Output {
    fx.cmd(env!("CARGO_BIN_EXE_klaw-boot-report"))
        .args(args)
        .output()
        .expect("run klaw-boot-report")
}

#[test]
fn boot_report_journal_failure_is_not_reported_as_no_errors_733() {
    // 이전 부팅이 저널에 있는데 `-b -1` 조회가 실패하면 "오류 없음"이 아니라 실패로 보고한다.
    let fx = Fixture::new("boot-fail");
    fx.write_mock_curl();
    fx.write_mock_journalctl(
        "",
        "Failed to look up boot -1: No such boot ID in journal\n",
        1,
        &["-1 aaa Wed 2026-12-16 03:00:00 KST", " 0 bbb Thu 2026-12-17 09:00:00 KST"],
    );

    let out = run_boot(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(1), "조회 실패는 종료 코드 1: {stdout}");
    assert!(stdout.contains("조회 실패"), "실패를 밝혀야 한다: {stdout}");
    assert!(!stdout.contains("오류 없음"), "조회 실패를 오류 없음으로 쓰지 않는다: {stdout}");

    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1, "보고는 한 번 나간다");
    assert!(
        embed_attr(&embeds[0], "title").contains("조회 실패"),
        "제목이 실패를 가리켜야 한다: {}",
        embed_attr(&embeds[0], "title")
    );
    assert_eq!(embed_color(&embeds[0]), YELLOW, "실패는 경고 색");
}

#[test]
fn boot_report_no_previous_boot_is_told_apart_from_no_errors_733() {
    // 저널에 이전 부팅이 없으면(첫 부팅·회전) "오류 없음"과 다른 문구로 알린다.
    let fx = Fixture::new("boot-first");
    fx.write_mock_curl();
    fx.write_mock_journalctl(
        "",
        "Failed to look up boot -1: No such boot ID in journal\n",
        1,
        &[" 0 bbb Thu 2026-12-17 09:00:00 KST"],
    );

    let out = run_boot(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(0), "첫 부팅은 실패가 아니다: {stdout}");
    assert!(stdout.contains("지난 부팅 커널 로그 없음"), "사실대로 적는다: {stdout}");
    assert!(!stdout.contains("오류 없음"), "보지 못한 것을 오류 없음이라 쓰지 않는다: {stdout}");

    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    assert_eq!(embed_color(&embeds[0]), GREEN, "첫 부팅은 정상 색");
}

#[test]
fn boot_report_error_lines_without_keywords_are_flagged_733() {
    // `-p err..emerg` 로 가져온 줄은 키워드가 없어도 커널 오류다.
    let fx = Fixture::new("boot-kw");
    fx.write_mock_curl();
    fx.write_mock_journalctl(
        "-- Logs begin at Wed 2026-12-16 03:00:00 KST, end at Thu 2026-12-17 09:00:00 KST. --\n\
         Dec 17 08:59:12 host kernel: EXT4-fs error (device sda1): ext4_lookup: deleted inode referenced\n",
        "",
        0,
        &["-1 aaa", " 0 bbb"],
    );

    let out = run_boot(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    // 진단·보고를 마쳤으면(boot-report 자체는 성공) 종료 코드 0 이다 (#912).
    assert_eq!(out.status.code(), Some(0), "진단 성공은 0 으로 끝난다: {stdout}");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    assert!(
        embed_attr(&embeds[0], "title").contains("커널 오류 1줄"),
        "키워드 없이도 오류로 센다: {}",
        embed_attr(&embeds[0], "title")
    );
    assert_eq!(embed_color(&embeds[0]), YELLOW);
    assert!(embed_desc(&embeds[0]).contains("EXT4-fs error"));
    assert!(
        !embed_desc(&embeds[0]).contains("Logs begin"),
        "journalctl 제어 줄은 오류로 세지 않는다: {}",
        embed_desc(&embeds[0])
    );
}

#[test]
fn boot_report_oom_keyword_uses_word_boundary_733() {
    // `Zoom` 안의 `oom` 은 OOM kill 이 아니다. 진짜 OOM 은 표시한다.
    let fx = Fixture::new("boot-oom");
    fx.write_mock_curl();
    fx.write_mock_journalctl(
        "Dec 17 08:00:01 host kernel: Zoom Video device disconnected\n\
         Dec 17 08:00:02 host kernel: Out of memory: Killed process 4242 (python3) total-vm:1kB\n",
        "",
        0,
        &["-1 aaa", " 0 bbb"],
    );

    run_boot(&fx, &[]);
    let desc = {
        let embeds = fx.embeds();
        assert_eq!(embeds.len(), 1);
        embed_desc(&embeds[0])
    };
    let zoom_line = desc
        .lines()
        .find(|l| l.contains("Zoom Video"))
        .expect("Zoom 줄이 보고에 있어야 한다");
    assert!(
        !zoom_line.contains("⚠️"),
        "Zoom 은 비정상 종료 표시가 아니다: {zoom_line}"
    );
    let oom_line = desc
        .lines()
        .find(|l| l.contains("Killed process"))
        .expect("OOM 줄이 보고에 있어야 한다");
    assert!(oom_line.contains("⚠️"), "진짜 OOM 은 표시한다: {oom_line}");
}

#[test]
fn boot_report_keeps_newest_lines_733() {
    // journalctl -n 은 최신 줄을 주므로 앞이 아니라 뒤를 남긴다.
    let fx = Fixture::new("boot-tail");
    fx.write_mock_curl();
    let lines: Vec<String> = (1..=15)
        .map(|i| format!("Dec 17 08:00:{i:02} host kernel: kmsg-line-{i:02}"))
        .collect();
    fx.write_mock_journalctl(&(lines.join("\n") + "\n"), "", 0, &["-1 aaa", " 0 bbb"]);

    run_boot(&fx, &[]);
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    let desc = embed_desc(&embeds[0]);
    assert!(desc.contains("kmsg-line-15"), "가장 최근 줄이 빠지면 안 된다: {desc}");
    assert!(desc.contains("kmsg-line-04"), "최신 12줄을 싣는다: {desc}");
    for old in ["kmsg-line-01", "kmsg-line-02", "kmsg-line-03"] {
        assert!(!desc.contains(old), "오래된 줄은 상한 밖: {desc}");
    }
    assert!(desc.contains("앞 3줄 생략"), "생략을 밝힌다: {desc}");
}

#[test]
fn boot_report_rejects_unknown_flags_733() {
    let fx = Fixture::new("boot-args");
    fx.write_mock_curl();
    fx.write_mock_journalctl("", "", 0, &["-1 aaa", " 0 bbb"]);

    let bad = run_boot(&fx, &["--dryrun"]);
    assert_eq!(bad.status.code(), Some(2), "오타 인자는 실행하지 않는다");
    assert!(
        fx.embeds().is_empty(),
        "오타 인자로 Discord 알림을 보내지 않는다: {}",
        fs::read_to_string(fx.curl_log()).unwrap_or_default()
    );

    let help = run_boot(&fx, &["--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("사용법:"));
    assert!(fx.embeds().is_empty());

    let dry = run_boot(&fx, &["--dry-run"]);
    assert!(fx.embeds().is_empty(), "--dry-run 은 알림을 보내지 않는다");
    assert!(String::from_utf8_lossy(&dry.stdout).contains("지난 부팅"));
}

// ---------------------------------------------------------------------------
// klaw-psi-notify
// ---------------------------------------------------------------------------

fn run_notify(fx: &Fixture, input: &str) -> std::process::Output {
    let mut child = fx
        .cmd(env!("CARGO_BIN_EXE_klaw-psi-notify"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn klaw-psi-notify");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait notify")
}

#[test]
fn psi_notify_unknown_level_is_not_reported_as_recovery_733() {
    // `critical` 같은 표기 차이는 위험으로 읽고, 모르는 값은 정상 복귀로 쓰지 않는다.
    let fx = Fixture::new("psi-level");
    fx.write_mock_curl();

    let alias = run_notify(
        &fx,
        r#"{"level":"critical","prev":"ok","some_avg10":31.5,"full_avg10":9.0,"avail_mb":8000}"#,
    );
    assert_eq!(alias.status.code(), Some(0), "표기 차이는 위험으로 읽는다");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    assert_eq!(embed_color(&embeds[0]), RED);
    assert!(
        embed_attr(&embeds[0], "title").contains("위험"),
        "critical 은 위험 알림: {}",
        embed_attr(&embeds[0], "title")
    );

    let _ = fs::remove_file(fx.curl_log());
    let unknown = run_notify(
        &fx,
        r#"{"level":"broken","prev":"ok","some_avg10":31.5,"full_avg10":9.0,"avail_mb":8000}"#,
    );
    let stdout = String::from_utf8_lossy(&unknown.stdout).to_string();
    assert_eq!(unknown.status.code(), Some(2), "모르는 수준은 실패로 끝난다");
    assert!(
        !stdout.contains("정상 복귀"),
        "모르는 수준을 정상 복귀로 쓰지 않는다: {stdout}"
    );
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1, "모르는 수준도 알린다");
    assert!(embed_attr(&embeds[0], "title").contains("알 수 없는"));
    assert_eq!(embed_color(&embeds[0]), YELLOW);
}

#[test]
fn psi_notify_missing_level_is_not_recovery_733() {
    let fx = Fixture::new("psi-nolevel");
    fx.write_mock_curl();

    let out = run_notify(&fx, r#"{"prev":"ok","some_avg10":40.0,"full_avg10":12.0}"#);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(2));
    assert!(!stdout.contains("정상 복귀"), "level 누락은 정상이 아니다: {stdout}");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    assert!(embed_attr(&embeds[0], "title").contains("알 수 없는"));
}

#[test]
fn psi_notify_empty_or_broken_payload_is_not_silent_733() {
    let fx = Fixture::new("psi-empty");
    fx.write_mock_curl();

    let empty = run_notify(&fx, "   \n");
    assert_eq!(empty.status.code(), Some(2), "빈 입력은 조용히 끝나지 않는다");
    assert!(!empty.stderr.is_empty(), "표준 오류에 이유를 남긴다");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1, "빈 입력도 알린다");
    assert!(embed_attr(&embeds[0], "title").contains("페이로드"));
    assert!(embed_desc(&embeds[0]).contains("비어"));

    let _ = fs::remove_file(fx.curl_log());
    let broken = run_notify(&fx, r#"{"level":"crit","#);
    assert_eq!(broken.status.code(), Some(2), "깨진 JSON 은 조용히 끝나지 않는다");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    assert!(
        embed_attr(&embeds[0], "title").contains("해석"),
        "깨진 입력은 해석 실패로 알린다: {}",
        embed_attr(&embeds[0], "title")
    );
}

#[test]
fn psi_notify_sanitizes_injected_values_733() {
    // 백틱·개행이 든 값이 코드 스팬을 닫거나 줄을 주입하지 못하게 한다.
    let fx = Fixture::new("psi-inject");
    fx.write_mock_curl();

    let payload = r#"{"level":"crit","prev":"ok` **가짜**\n🔴 메모리 압력 위험 (PSI crit)","some_avg10":30.0,"full_avg10":8.0,"avail_mb":9000,"actions":["a`\n조치: 가짜 조치","b"]}"#;
    let out = run_notify(&fx, payload);
    assert_eq!(out.status.code(), Some(0));
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    let desc = embed_desc(&embeds[0]);
    assert_eq!(
        desc.lines().count(),
        2,
        "값이 줄을 주입하지 못한다: {desc:?}"
    );
    assert_eq!(
        desc.matches('`').count(),
        4,
        "값 안의 백틱이 코드 스팬을 닫지 못한다: {desc:?}"
    );
    assert_eq!(
        desc.lines().filter(|l| l.starts_with("조치:")).count(),
        1,
        "값이 조치 줄을 주입하지 못한다: {desc:?}"
    );
    assert!(
        !desc.lines().any(|l| l.starts_with("🔴")),
        "값이 새 줄·제목을 주입하지 못한다: {desc:?}"
    );
}

#[test]
fn psi_notify_reports_out_of_range_numbers_733() {
    let fx = Fixture::new("psi-range");
    fx.write_mock_curl();

    let out = run_notify(
        &fx,
        r#"{"level":"warn","prev":"ok","some_avg10":-5,"full_avg10":130,"avail_mb":-3}"#,
    );
    assert_eq!(out.status.code(), Some(0));
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    let desc = embed_desc(&embeds[0]);
    assert!(desc.contains("범위 밖"), "범위 밖 값을 그대로 쓰지 않는다: {desc}");
    assert!(!desc.contains("-5.0%"), "{desc}");
    assert!(!desc.contains("130.0%"), "{desc}");
    assert!(!desc.contains("-3 MB"), "{desc}");
}

#[test]
fn psi_notify_caps_actions_and_level_text_733() {
    let fx = Fixture::new("psi-cap");
    fx.write_mock_curl();

    let actions: Vec<String> = (1..=40)
        .map(|i| format!("\"{}번 {}\"", i, "가".repeat(300)))
        .collect();
    let long_level = "x".repeat(4000);
    let payload = format!(
        "{{\"level\":\"{}\",\"prev\":\"ok\",\"actions\":[{}]}}",
        long_level,
        actions.join(",")
    );
    let out = run_notify(&fx, &payload);
    assert_eq!(out.status.code(), Some(2), "모르는 수준은 실패로 끝난다");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    let title = embed_attr(&embeds[0], "title");
    assert!(title.chars().count() < 200, "제목이 길이 상한을 넘지 않는다: {title}");
    let desc = embed_desc(&embeds[0]);
    assert!(desc.chars().count() <= 3500, "본문 상한: {}", desc.chars().count());
}

#[test]
fn psi_notify_ok_level_is_still_recovery_733() {
    let fx = Fixture::new("psi-ok");
    fx.write_mock_curl();

    let out = run_notify(
        &fx,
        r#"{"level":"ok","prev":"warn","some_avg10":1.0,"full_avg10":0.0,"avail_mb":40000}"#,
    );
    assert_eq!(out.status.code(), Some(0));
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    assert_eq!(embed_color(&embeds[0]), GREEN);
    assert!(embed_attr(&embeds[0], "title").contains("정상 복귀"));
}

// ---------------------------------------------------------------------------
// #912 진단·오류 보고 경계
// ---------------------------------------------------------------------------

#[test]
fn psi_notify_unreadable_sample_is_not_recovery_912() {
    let fx = Fixture::new("psi-912-unreadable");
    fx.write_mock_curl();
    let out = run_notify(
        &fx,
        r#"{"level":"ok","prev":"ok","sample":"unreadable","some_avg10":null,"full_avg10":null,"avail_mb":null,"errors":["표본 읽기 실패: 압력 파일이 비어 있음"],"frozen":[],"stopped":[]}"#,
    );
    assert_eq!(out.status.code(), Some(0), "{} ", String::from_utf8_lossy(&out.stderr));
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    let title = embed_attr(&embeds[0], "title");
    assert!(!title.contains("정상 복귀"), "읽기 실패를 정상 복귀로 보내면 안 된다: {title}");
    assert!(title.contains("읽기 실패"), "{title}");
    assert_eq!(embed_color(&embeds[0]), YELLOW);
    let desc = embed_desc(&embeds[0]);
    assert!(desc.contains("unreadable"), "표본 상태를 보여 준다: {desc}");
    assert!(desc.contains("표본 읽기 실패: 압력 파일이 비어 있음"), "오류 사유를 남긴다: {desc}");
}

#[test]
fn psi_notify_shows_errors_and_held_targets_when_actions_failed_912() {
    let fx = Fixture::new("psi-912-errors");
    fx.write_mock_curl();
    let out = run_notify(
        &fx,
        r#"{"level":"crit","prev":"ok","sample":"ok","some_avg10":40.0,"full_avg10":10.0,"avail_mb":100,"actions":[],"errors":["app.slice/my 동결 실패: denied","search.service 중지 실패: timeout"],"frozen":[],"stopped":["klaw-queue.service"]}"#,
    );
    assert_eq!(out.status.code(), Some(0));
    let desc = embed_desc(&fx.embeds()[0]);
    assert!(desc.contains("오류: app.slice/my 동결 실패: denied, search.service 중지 실패: timeout"), "실패 대상·이유를 보여 준다: {desc}");
    assert!(desc.contains("중지 중: klaw-queue.service"), "현재 중지 상태를 보여 준다: {desc}");
    assert!(!desc.lines().any(|l| l.starts_with("조치:")), "성공한 조치가 없으면 조치 줄을 만들지 않는다: {desc}");
}

#[test]
fn psi_notify_recovery_with_action_errors_is_not_green_recovery_912() {
    let fx = Fixture::new("psi-912-recovery-err");
    fx.write_mock_curl();
    let out = run_notify(
        &fx,
        r#"{"level":"ok","prev":"crit","sample":"ok","some_avg10":0.5,"full_avg10":0.0,"avail_mb":32000,"actions":["app.slice/build 풀림"],"errors":["search.service 다시 띄우기 실패: timeout"],"frozen":[],"stopped":["search.service"]}"#,
    );
    assert_eq!(out.status.code(), Some(0));
    let embed = &fx.embeds()[0];
    let title = embed_attr(embed, "title");
    assert!(
        title.contains("조치 실패") && !title.starts_with("🟢"),
        "동결 해제·재시작 실패가 남은 복귀를 녹색 정상 복귀로 보내면 안 된다: {title}"
    );
    assert_eq!(embed_color(embed), YELLOW);
    let desc = embed_desc(embed);
    assert!(desc.contains("오류: search.service 다시 띄우기 실패: timeout"), "{desc}");
    assert!(desc.contains("중지 중: search.service"), "{desc}");
}

#[test]
fn boot_report_success_is_exit_zero_and_notify_failure_is_nonzero_912() {
    let fx = Fixture::new("boot-912-exit");
    fx.write_mock_curl();
    fx.write_mock_journalctl(
        "Dec 17 08:59:12 host kernel: EXT4-fs error (device sda1): deleted inode referenced\n",
        "",
        0,
        &["-1 aaa", " 0 bbb"],
    );
    let out = run_boot(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "진단·보고 성공은 0: {stdout}");
    assert!(stdout.contains("커널 오류 1줄"), "{stdout}");

    let fx2 = Fixture::new("boot-912-notifyfail");
    fx2.write_failing_curl();
    fx2.write_mock_journalctl("", "", 0, &["-1 aaa", " 0 bbb"]);
    let out2 = run_boot(&fx2, &[]);
    assert_ne!(out2.status.code(), Some(0), "알림 전송 실패를 0 으로 숨기면 안 된다");
    assert!(String::from_utf8_lossy(&out2.stderr).contains("보내지 못했습니다"));
}

#[test]
fn boot_report_capped_count_is_marked_912() {
    let fx = Fixture::new("boot-912-cap");
    fx.write_mock_curl();
    let lines: Vec<String> = (1..=16)
        .map(|i| format!("Dec 17 08:00:{i:02} host kernel: kmsg-line-{i:02}"))
        .collect();
    fx.write_mock_journalctl(&(lines.join("\n") + "\n"), "", 0, &["-1 aaa", " 0 bbb"]);
    let out = run_boot(&fx, &[]);
    assert_eq!(out.status.code(), Some(0));
    let embed = &fx.embeds()[0];
    let title = embed_attr(embed, "title");
    assert!(title.contains("16줄 이상"), "상한에서 잘린 건수를 단정하지 않는다: {title}");
    let desc = embed_desc(embed);
    assert!(desc.contains("16줄 이상"), "{desc}");
    assert!(desc.contains("이상 생략") && desc.contains("최근 16줄만 조회"), "{desc}");
}

#[test]
fn janitor_failure_and_root_errors_come_before_lists_912() {
    let fx = Fixture::new("janitor-912-order");
    fx.write_mock_curl();
    let root = fx.path().join("root");
    let old = root.join("old-00");
    fs::create_dir_all(&old).unwrap();
    let _ = Command::new("touch")
        .args(["-h", "-m", "-t", "202001010000"])
        .arg(&old)
        .status();
    let missing = fx.path().join("missing-root");
    fx.write_env(
        "janitor.env",
        &format!("ROOTS={},{}\nKEEP_DAYS=7\nCHANNEL=123\n", missing.display(), root.display()),
    );
    let out = fx.cmd(env!("CARGO_BIN_EXE_klaw-janitor")).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let desc = embed_desc(&fx.embeds()[0]);
    let root_err = desc.find("루트를 읽지 못함").expect("루트 오류가 본문에 있어야 한다");
    let cand = desc.find("old-00").expect("후보 목록이 있어야 한다");
    assert!(root_err < cand, "루트 오류가 후보 목록보다 먼저 와야 한다: {desc}");
}

#[test]
fn health_restart_failure_keeps_systemctl_stderr_912() {
    let fx = Fixture::new("health-912-stderr");
    fx.write_mock_curl();
    fx.write_wants(&["klaw-bad.service"]);
    let log = fx.path().join("systemctl.log");
    write_exec(
        &fx.mock_bin().join("systemctl"),
        &format!(
            r#"#!/usr/bin/env bash
echo "$*" >> '{log}'
if [ "${{2:-}}" = "show" ]; then
  if [ "${{5:-}}" = "Type" ]; then echo 'simple'; exit 0; fi
  echo '0'
  exit 0
fi
if [ "${{2:-}}" = "is-active" ]; then echo 'failed'; exit 3; fi
if [ "${{2:-}}" = "start" ]; then echo 'Failed to start klaw-bad.service: Unit not found' >&2; exit 1; fi
exit 0
"#,
            log = log.display()
        ),
    );
    let out = run_health(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("systemctl start 종료 코드 1"), "종료 코드를 남긴다: {stdout}");
    assert!(stdout.contains("Failed to start klaw-bad.service"), "stderr 를 남긴다: {stdout}");
    let desc = embed_desc(&fx.embeds()[0]);
    assert!(desc.contains("Failed to start klaw-bad.service"), "알림에도 이유가 있어야 한다: {desc}");
}

#[test]
fn health_counts_include_remote_control_and_put_failures_first_912() {
    let fx = Fixture::new("health-912-count");
    fx.write_mock_curl();
    fx.write_mock_systemctl("simple", "active", "0", None);
    fx.write_wants(&["klaw-ok.service"]);
    let rc = fx.home().join(".local/bin/klaw-rc-start");
    fs::create_dir_all(rc.parent().unwrap()).unwrap();
    write_exec(&rc, "#!/usr/bin/env bash\nexit 0\n");
    let out = run_health(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("점검 2건 (상주 유닛 1, Remote Control 1)"), "{stdout}");
    assert!(stdout.contains("정상 2"), "{stdout}");
    let desc = embed_desc(&fx.embeds()[0]);
    assert!(desc.contains("점검 대상 2건 (상주 유닛 1, Remote Control 1)"), "{desc}");

    // 실패 항목이 있으면 정상 목록보다 먼저 나와야 한다.
    let fx2 = Fixture::new("health-912-order");
    fx2.write_mock_curl();
    fx2.write_mock_systemctl("simple", "active", "0", None);
    fx2.write_wants(&["klaw-ok.service", "klaw-bad.service"]);
    let rc2 = fx2.home().join(".local/bin/klaw-rc-start");
    fs::create_dir_all(rc2.parent().unwrap()).unwrap();
    write_exec(&rc2, "#!/usr/bin/env bash\nexit 3\n");
    let _ = run_health(&fx2, &[]);
    let desc2 = embed_desc(&fx2.embeds()[0]);
    let fail_at = desc2.find("실패:").expect("실패 줄");
    let fine_at = desc2.find("정상:").expect("정상 줄");
    assert!(fail_at < fine_at, "실패가 정상보다 먼저 와야 한다: {desc2}");
}

// ---------------------------------------------------------------------------
// klaw-health
// ---------------------------------------------------------------------------

fn run_health(fx: &Fixture, args: &[&str]) -> std::process::Output {
    fx.cmd(env!("CARGO_BIN_EXE_klaw-health"))
        .args(args)
        .output()
        .expect("run klaw-health")
}

/// 시작 중 유예를 시험이 정한 값으로 고정해 실행한다(러너의 부팅 경과에 기대지 않게).
fn run_health_grace(fx: &Fixture, args: &[&str], grace_secs: &str) -> std::process::Output {
    fx.cmd(env!("CARGO_BIN_EXE_klaw-health"))
        .env("KLAW_HEALTH_STARTING_GRACE_SEC", grace_secs)
        .args(args)
        .output()
        .expect("run klaw-health with grace")
}

/// 부팅 뒤 `secs` 초 전 시각(모노토닉, µs).
fn uptime_micros_ago(secs: u64) -> String {
    let now: u64 = uptime_micros().parse().unwrap_or(0);
    now.saturating_sub(secs * 1_000_000).max(1).to_string()
}

fn uptime_micros() -> String {
    let text = fs::read_to_string("/proc/uptime").unwrap_or_else(|_| "0 0".to_string());
    let secs: f64 = text
        .split_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    ((secs * 1_000_000.0) as u64).to_string()
}

#[test]
fn health_wants_read_failure_is_not_all_present_733() {
    let fx = Fixture::new("health-nowants");
    fx.write_mock_curl();
    fx.write_mock_systemctl("simple", "active", "0", None);

    let out = run_health(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(1), "읽지 못한 점검은 실패로 끝난다: {stdout}");
    assert!(stdout.contains("읽지 못"), "읽기 실패를 밝힌다: {stdout}");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    let title = embed_attr(&embeds[0], "title");
    assert!(!title.contains("모두 떠 있음"), "읽지 못한 것을 정상으로 쓰지 않는다: {title}");
    assert_eq!(embed_color(&embeds[0]), YELLOW);
}

#[test]
fn health_zero_targets_is_not_all_present_733() {
    let fx = Fixture::new("health-zero");
    fx.write_mock_curl();
    fx.write_mock_systemctl("simple", "active", "0", None);
    fx.write_wants(&[]);

    let out = run_health(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(1), "점검 대상 0건은 실패로 끝난다: {stdout}");
    assert!(stdout.contains("점검 대상 0건"), "{stdout}");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    let title = embed_attr(&embeds[0], "title");
    assert!(title.contains("0건"), "제목이 0건을 밝힌다: {title}");
    assert!(!title.contains("모두 떠 있음"), "{title}");
}

#[test]
fn health_rc_start_exec_failure_is_reported_733() {
    // 실행 권한이 없는 klaw-rc-start 는 어느 칸에도 기록되지 않으면 안 된다.
    let fx = Fixture::new("health-rc-exec");
    fx.write_mock_curl();
    fx.write_mock_systemctl("simple", "active", "0", None);
    fx.write_wants(&["klaw-ok.service"]);
    let rc = fx.home().join(".local/bin/klaw-rc-start");
    fs::create_dir_all(rc.parent().unwrap()).unwrap();
    fs::write(&rc, "#!/usr/bin/env bash\nexit 0\n").unwrap();
    let mut perm = fs::metadata(&rc).unwrap().permissions();
    perm.set_mode(0o644);
    fs::set_permissions(&rc, perm).unwrap();

    let out = run_health(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(1), "실행 실패는 실패로 끝난다: {stdout}");
    assert!(stdout.contains("klaw-rc-start"), "실행 실패를 밝힌다: {stdout}");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    assert!(embed_desc(&embeds[0]).contains("Remote Control"));
}

#[test]
fn health_rc_start_dangling_symlink_is_reported_733() {
    let fx = Fixture::new("health-rc-link");
    fx.write_mock_curl();
    fx.write_mock_systemctl("simple", "active", "0", None);
    fx.write_wants(&["klaw-ok.service"]);
    let rc = fx.home().join(".local/bin/klaw-rc-start");
    fs::create_dir_all(rc.parent().unwrap()).unwrap();
    symlink("/nonexistent/klaw-rc-start", &rc).unwrap();

    let out = run_health(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(1), "깨진 링크는 실패로 끝난다: {stdout}");
    assert!(stdout.contains("klaw-rc-start"), "{stdout}");
    assert!(
        stdout.contains("깨") || stdout.contains("링크"),
        "깨진 링크임을 밝힌다: {stdout}"
    );
}

#[test]
fn health_stuck_activating_unit_is_restarted_733() {
    // 오래 `activating` 에 머문 유닛은 정상이 아니라 다시 시작 대상이다.
    let fx = Fixture::new("health-activating-stuck");
    fx.write_mock_curl();
    // 5초 전에 activating 에 들어간 것으로 보고하고, 유예를 1초로 고정한다
    // (러너의 부팅 경과에 기대지 않게).
    let ts = uptime_micros_ago(5);
    fx.write_mock_systemctl("simple", "activating", &ts, None);
    fx.write_wants(&["klaw-stuck.service"]);

    let out = run_health_grace(&fx, &[], "1");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let log = fx.systemctl_log();
    assert!(
        log.contains(" start klaw-stuck.service"),
        "멈춘 시작 상태는 다시 시작을 시도한다: {log}"
    );
    assert_eq!(out.status.code(), Some(1), "다시 시작해도 안 뜨면 실패: {stdout}");
    assert!(stdout.contains("실패"), "{stdout}");
}

#[test]
fn health_fresh_activating_unit_is_reported_as_starting_733() {
    let fx = Fixture::new("health-activating-fresh");
    fx.write_mock_curl();
    let ts = uptime_micros();
    fx.write_mock_systemctl("simple", "activating", &ts, None);
    fx.write_wants(&["klaw-starting.service"]);

    // 기본 유예(5분)에서 방금 시작한 유닛은 시작 중으로 남는다.
    let out = run_health_grace(&fx, &[], "300");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let log = fx.systemctl_log();
    assert!(
        !log.contains(" start klaw-starting.service"),
        "막 시작한 유닛은 다시 시작하지 않는다: {log}"
    );
    assert_eq!(out.status.code(), Some(0), "시작 중은 실패가 아니다: {stdout}");
    assert!(stdout.contains("시작 중"), "정상과 구분해 적는다: {stdout}");
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    assert!(embed_desc(&embeds[0]).contains("시작 중"));
    assert!(!embed_attr(&embeds[0], "title").contains("모두 떠 있음"));
}

#[test]
fn health_dry_run_exit_code_reflects_findings_733() {
    let fx = Fixture::new("health-dry");
    fx.write_mock_curl();
    fx.write_mock_systemctl("simple", "inactive", "0", None);
    fx.write_wants(&["klaw-down.service"]);

    let down = run_health(&fx, &["--dry-run"]);
    let log = fx.systemctl_log();
    assert_eq!(down.status.code(), Some(1), "--dry-run 도 내려간 유닛을 실패로 알린다");
    assert!(String::from_utf8_lossy(&down.stdout).contains("dry-run"));
    assert!(!log.contains(" start klaw-down.service"), "미리보기는 시작하지 않는다");

    // 모두 떠 있으면 0.
    let fx2 = Fixture::new("health-dry-ok");
    fx2.write_mock_curl();
    fx2.write_mock_systemctl("simple", "active", "0", None);
    fx2.write_wants(&["klaw-ok.service"]);
    let ok = run_health(&fx2, &["--dry-run"]);
    assert_eq!(ok.status.code(), Some(0), "이상이 없으면 0");
}

#[test]
fn health_state_write_failure_is_surfaced_733() {
    let fx = Fixture::new("health-state");
    fx.write_mock_curl();
    fx.write_mock_systemctl("simple", "active", "0", None);
    fx.write_wants(&["klaw-ok.service"]);
    // 상태 파일 자리를 일반 파일로 만들어 쓰기를 실패시킨다.
    let block = fx.home().join(".local/state/klaw");
    fs::create_dir_all(block.parent().unwrap()).unwrap();
    fs::write(&block, "not a directory").unwrap();

    let out = run_health(&fx, &[]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    // 상태 저장 실패는 자체 보고(1)와 구분되는 종료 코드 3 이다 (#887).
    assert_eq!(out.status.code(), Some(3), "상태 저장 실패는 정상 종료가 아니며 자체 보고로 오인되면 안 된다");
    assert!(stderr.contains("상태"), "표준 오류에 이유를 남긴다: {stderr}");
}

#[test]
fn health_type_query_failure_skips_restart_and_reports_error_733() {
    let fx = Fixture::new("health-type-fail");
    fx.write_mock_curl();
    let log = fx.path().join("systemctl.log");
    let mock_sc = fx.mock_bin().join("systemctl");
    write_exec(
        &mock_sc,
        &format!(
            r#"#!/usr/bin/env bash
echo "$*" >> '{log}'
if [ "${{2:-}}" = "show" ] && [ "${{5:-}}" = "Type" ]; then
  if [ "${{3:-}}" = "klaw-bad-type.service" ]; then
    exit 1
  fi
  echo 'simple'
  exit 0
fi
if [ "${{2:-}}" = "is-active" ]; then
  if [ "${{3:-}}" = "klaw-bad-type.service" ]; then
    echo 'inactive'
  else
    echo 'active'
  fi
  exit 0
fi
exit 0
"#,
            log = log.display()
        ),
    );
    fx.write_wants(&["klaw-bad-type.service", "klaw-ok.service"]);

    let out = run_health(&fx, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let sc_log = fx.systemctl_log();
    assert_eq!(out.status.code(), Some(1), "Type 조회 실패는 오류로 끝난다: {stdout}");
    assert!(
        stdout.contains("klaw-bad-type.service: Type 을 읽지 못함"),
        "점검 오류를 출력한다: {stdout}"
    );
    assert!(
        !sc_log.contains(" start klaw-bad-type.service"),
        "Type 조회에 실패한 유닛은 다시 시작하지 않는다: {sc_log}"
    );
    assert!(
        !sc_log.contains(" is-active klaw-bad-type.service"),
        "Type 조회에 실패한 유닛은 점검 목록에서 제외한다: {sc_log}"
    );
    let embeds = fx.embeds();
    assert_eq!(embeds.len(), 1);
    assert!(!embed_attr(&embeds[0], "title").contains("모두 떠 있음"));
    assert_eq!(embed_color(&embeds[0]), YELLOW);
    assert!(embed_desc(&embeds[0]).contains("점검 오류: klaw-bad-type.service: Type 을 읽지 못함"));
}

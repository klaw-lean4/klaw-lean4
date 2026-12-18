//! klaw-ops 공용 유틸리티 (무의존성 순수 std Rust).
//! env 설정 읽기, 최소 JSON 파서/직렬화, 시그널/flock 래퍼, Discord 알림(curl) 지원.

pub mod actions;
pub mod env_contract;

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const GREEN: u32 = 0x2EA043;
pub const BLUE: u32 = 0x2F81F7;
pub const YELLOW: u32 = 0xD29922;
pub const RED: u32 = 0xDA3633;
pub const PURPLE: u32 = 0x8957E5;
pub const GREY: u32 = 0x6E7781;

const DISCORD_MAX_TITLE_CHARS: usize = 256;
const DISCORD_MAX_DESC_CHARS: usize = 3500;
const DISCORD_DEFAULT_TIMEOUT_MS: u64 = 25_000;
const DISCORD_MAX_RESP_BYTES: usize = 4 * 1024 * 1024;

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/root"))
}

pub fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 벽시계가 epoch 이전이라 읽히면 `None` (#887). `now_unix_secs` 의 0 을 실제 시각으로
/// 오해하면 상태 기록이 통째로 억제 조건에 들어가므로, 시각이 필요한 판정은 이 함수를 쓴다.
pub fn now_unix_secs_checked() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
}

/// 파일을 `max_bytes` 까지만 읽는다. 넘으면 오류다(전체를 메모리에 올리지 않는다, #887).
pub fn read_file_bounded(path: &Path, max_bytes: usize) -> std::io::Result<String> {
    let f = fs::File::open(path)?;
    let mut buf = Vec::new();
    let mut take = f.take(max_bytes as u64 + 1);
    take.read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("파일이 상한({max_bytes}바이트)을 넘습니다"),
        ));
    }
    String::from_utf8(buf)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("UTF-8 이 아닙니다: {e}")))
}

/// YYYY-MM-DD HH:MM:SS (UTC+9 KST)
pub fn kst_date_hms(unix_secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let s = unix_secs + 9 * 3600;
    let days = s.div_euclid(86400);
    let rem = s.rem_euclid(86400) as u32;
    let (h, m, sec) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    (y, mo, d, h, m, sec)
}

pub fn utc_iso8601(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86400);
    let rem = unix_secs.rem_euclid(86400) as u32;
    let (h, m, sec) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{sec:02}Z")
}

pub fn kst_iso8601(unix_secs: i64) -> String {
    let (y, mo, d, h, m, sec) = kst_date_hms(unix_secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{sec:02}+09:00")
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

fn strip_inline_env_comment(v: &str) -> String {
    let bytes = v.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'#' && idx > 0 && bytes[idx - 1].is_ascii_whitespace() {
            return v[..idx].trim_end().to_string();
        }
    }
    v.to_string()
}

fn parse_env_value(raw_v: &str) -> String {
    let v = raw_v.trim();
    if v.len() >= 2 && (v.starts_with('"') || v.starts_with('\'')) {
        let q = v.as_bytes()[0];
        let bytes = v.as_bytes();
        let mut idx = 1usize;
        let mut close_idx = None;
        while idx < bytes.len() {
            if q == b'"' && bytes[idx] == b'\\' && idx + 1 < bytes.len() {
                idx += 2;
                continue;
            }
            if bytes[idx] == q {
                close_idx = Some(idx);
                break;
            }
            idx += 1;
        }
        if let Some(end) = close_idx {
            let tail = v[end + 1..].trim();
            if tail.is_empty() || tail.starts_with('#') {
                let inner = &v[1..end];
                if q == b'"' && inner.contains('\\') {
                    let mut unescaped = String::with_capacity(inner.len());
                    let mut chars = inner.chars();
                    while let Some(c) = chars.next() {
                        if c == '\\' {
                            match chars.next() {
                                Some('"') => unescaped.push('"'),
                                Some('\\') => unescaped.push('\\'),
                                Some(other) => {
                                    unescaped.push('\\');
                                    unescaped.push(other);
                                }
                                None => unescaped.push('\\'),
                            }
                        } else {
                            unescaped.push(c);
                        }
                    }
                    return unescaped;
                }
                return inner.to_string();
            }
        }
    }
    strip_inline_env_comment(v)
}

/// KEY=VAL 형식 설정 본문 파싱 (UTF-8 BOM, `export `, 짝 맞는 따옴표, 인라인 `#` 주석 처리, #702).
pub fn parse_env_text(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for raw_line in text.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export") {
            if rest.starts_with(char::is_whitespace) {
                line = rest.trim_start();
            }
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if k.is_empty() {
                continue;
            }
            out.insert(k.to_string(), parse_env_value(v));
        }
    }
    out
}

/// KEY=VAL 형식 설정 파일 파싱 (UTF-8 BOM, `export `, 짝 맞는 따옴표, 인라인 `#` 주석 처리, #702).
pub fn read_env_file(path: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(path)
        .map(|t| parse_env_text(&t))
        .unwrap_or_default()
}

/// 설정 파일을 바이트 상한 안에서 읽는다. 없는 파일은 `Ok(None)`, 읽기·크기·UTF-8 오류는 `Err` 로
/// 돌려주어 '설정 없음'과 구분한다 (#887).
pub fn read_env_file_bounded(path: &Path, max_bytes: usize) -> std::io::Result<Option<BTreeMap<String, String>>> {
    match read_file_bounded(path, max_bytes) {
        Ok(text) => Ok(Some(parse_env_text(&text))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// 자식 프로세스 출력을 기다리는 기본 상한(초). `KLAW_CMD_TIMEOUT_SEC` 로 바꾼다.
///
/// `Command::output()` 은 시간 상한이 없어, 네트워크가 끊긴 `git fetch`·느린 `systemctl` 하나에
/// oneshot 유닛이 영원히 `activating` 에 남았다 (#805). 유닛의 `TimeoutStartSec` 이 마지막
/// 그물이지만, 프로그램도 스스로 끊어야 실패 이유가 남는다.
const CMD_TIMEOUT_DEFAULT_SECS: u64 = 120;

fn cmd_timeout() -> Duration {
    let secs = env_contract::env_u64_positive("KLAW_CMD_TIMEOUT_SEC", CMD_TIMEOUT_DEFAULT_SECS);
    Duration::from_secs(secs)
}

/// `run_limited`(#735) 를 `Output` 으로 감싼다. 상한을 넘기면 `TimedOut` 오류다.
///
/// 파이프를 물린 손자 프로세스가 남아 있어도 매달리지 않도록 자식 대기·파이프 읽기 모두
/// 시간 상한을 둔다(#805).
pub fn run_cmd_timeout(
    prog: &str,
    args: &[&str],
    timeout: Duration,
    cwd: Option<&Path>,
    extra_env: &[(&str, &str)],
) -> std::io::Result<Output> {
    let mut cmd = Command::new(prog);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = run_limited(cmd, timeout, None)?;
    let Some(status) = out.status else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!("{prog} 가 {}초 안에 끝나지 않아 멈췄습니다", timeout.as_secs()),
        ));
    };
    Ok(Output {
        status,
        stdout: out.stdout.into_bytes(),
        stderr: out.stderr.into_bytes(),
    })
}

pub fn run_cmd(prog: &str, args: &[&str]) -> std::io::Result<Output> {
    run_cmd_timeout(prog, args, cmd_timeout(), None, &[])
}

/// 환경 변수를 얹어 실행한다. 오류 문구를 문자열로 가르는 호출부가 로케일을 고정할 때 쓴다.
pub fn run_cmd_env(prog: &str, args: &[&str], envs: &[(&str, &str)]) -> std::io::Result<Output> {
    run_cmd_timeout(prog, args, cmd_timeout(), None, envs)
}

pub fn run_cmd_stdout(prog: &str, args: &[&str]) -> String {
    run_cmd(prog, args)
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

pub(crate) fn wait_child_with_timeout(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// 시간 상한을 건 외부 명령 실행 결과 (#735).
#[derive(Debug, Clone)]
pub struct LimitedOutput {
    /// `None` 이면 상한을 넘겨 중단했다(`timed_out`).
    pub status: Option<std::process::ExitStatus>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

/// 외부 명령을 `timeout` 안에서만 기다린다. 상한을 넘기면 프로세스를 죽이고 `timed_out` 으로 돌려준다.
///
/// 표준 출력·오류를 파이프로 읽는 스레드를 따로 두어, 출력이 파이프 버퍼를 넘겨도 멈추지 않는다
/// (#735: 알림 명령·`git` 이 멈추면 감시기·보고서 생성 전체가 무기한 매달리던 문제).
pub fn run_limited(
    mut cmd: std::process::Command,
    timeout: Duration,
    stdin_bytes: Option<Vec<u8>>,
) -> std::io::Result<LimitedOutput> {
    cmd.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;

    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();
    // 파이프 읽기는 채널로 받는다. 상한을 넘겨 자식을 죽여도 손자 프로세스가 파이프를 쥐고 있으면
    // `read_to_end` 가 끝나지 않을 수 있어, 일정 시간만 기다리고 포기한다.
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
    if let Some(mut s) = out_pipe {
        thread::spawn(move || {
            let mut b = Vec::new();
            let _ = Read::read_to_end(&mut s, &mut b);
            let _ = out_tx.send(b);
        });
    }
    let (err_tx, err_rx) = mpsc::channel::<Vec<u8>>();
    if let Some(mut s) = err_pipe {
        thread::spawn(move || {
            let mut b = Vec::new();
            let _ = Read::read_to_end(&mut s, &mut b);
            let _ = err_tx.send(b);
        });
    }
    if let (Some(mut sink), Some(data)) = (child.stdin.take(), stdin_bytes) {
        // 자식이 입력을 읽지 않고 멈춰도 여기서 막히지 않게 따로 쓴다.
        let _ = thread::spawn(move || {
            let _ = Write::write_all(&mut sink, &data);
        });
    }

    let status = wait_child_with_timeout(&mut child, timeout);
    let timed_out = status.is_none();
    let wait = Duration::from_millis(500);
    let stdout = out_rx
        .recv_timeout(wait)
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .unwrap_or_else(|_| String::from("[출력을 읽지 못했습니다]"));
    let stderr = err_rx
        .recv_timeout(wait)
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .unwrap_or_default();
    Ok(LimitedOutput {
        status,
        stdout,
        stderr,
        timed_out,
    })
}

/// 출력 상한을 건 외부 명령 실행 결과 (#887).
#[derive(Debug, Clone)]
pub struct CappedOutput {
    /// `None` 이면 상한을 넘겨 중단했다(`timed_out`).
    pub status: Option<std::process::ExitStatus>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

/// `run_limited` 와 달리 파이프를 `max_stdout`·`max_stderr` 바이트까지만 읽는다 (#887).
///
/// 거대한 한 줄을 남긴 유닛의 저널을 상한 없이 버퍼링하면 `MemoryMax=64M` 의 알림기가
/// 자르기 전에 OOM 으로 죽는다. 상한을 넘으면 나머지를 버리며 읽어 자식이 SIGPIPE 로
/// 죽지 않게 한다.
pub fn run_limited_capped(
    mut cmd: std::process::Command,
    timeout: Duration,
    max_stdout: usize,
    max_stderr: usize,
) -> std::io::Result<CappedOutput> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel::<(Vec<u8>, bool)>();
    if let Some(mut s) = out_pipe {
        thread::spawn(move || {
            let mut b = Vec::new();
            let mut truncated = false;
            {
                let mut limited = (&mut s).take(max_stdout as u64 + 1);
                let _ = Read::read_to_end(&mut limited, &mut b);
            }
            if b.len() > max_stdout {
                b.truncate(max_stdout);
                truncated = true;
                // 파이프를 바로 닫으면 자식이 SIGPIPE 로 죽어 잘림 안내에 닿지 못할 수
                // 있다. 나머지는 버리며 끝까지 읽는다(메모리 상한 유지, #887).
                let mut sink = [0u8; 8192];
                while matches!(s.read(&mut sink), Ok(n) if n > 0) {}
            }
            drop(s);
            let _ = out_tx.send((b, truncated));
        });
    }
    let (err_tx, err_rx) = mpsc::channel::<(Vec<u8>, bool)>();
    if let Some(mut s) = err_pipe {
        thread::spawn(move || {
            let mut b = Vec::new();
            let mut truncated = false;
            {
                let mut limited = (&mut s).take(max_stderr as u64 + 1);
                let _ = Read::read_to_end(&mut limited, &mut b);
            }
            if b.len() > max_stderr {
                b.truncate(max_stderr);
                truncated = true;
                // 파이프를 바로 닫으면 자식이 SIGPIPE 로 죽어 잘림 안내에 닿지 못할 수
                // 있다. 나머지는 버리며 끝까지 읽는다(메모리 상한 유지, #887).
                let mut sink = [0u8; 8192];
                while matches!(s.read(&mut sink), Ok(n) if n > 0) {}
            }
            drop(s);
            let _ = err_tx.send((b, truncated));
        });
    }
    let status = wait_child_with_timeout(&mut child, timeout);
    let timed_out = status.is_none();
    let wait = Duration::from_millis(500);
    let (out_b, out_trunc) = out_rx.recv_timeout(wait).unwrap_or_else(|_| {
        (
            "[출력을 읽지 못했습니다]".as_bytes().to_vec(),
            false,
        )
    });
    let (err_b, err_trunc) = err_rx.recv_timeout(wait).unwrap_or_default();
    Ok(CappedOutput {
        status,
        stdout: String::from_utf8_lossy(&out_b).to_string(),
        stderr: String::from_utf8_lossy(&err_b).to_string(),
        timed_out,
        stdout_truncated: out_trunc,
        stderr_truncated: err_trunc,
    })
}

/// `run_cmd` 의 출력 상한판 (#887).
pub fn run_cmd_capped(
    prog: &str,
    args: &[&str],
    timeout: Duration,
    max_stdout: usize,
    max_stderr: usize,
) -> std::io::Result<CappedOutput> {
    let mut cmd = Command::new(prog);
    cmd.args(args);
    run_limited_capped(cmd, timeout, max_stdout, max_stderr)
}

/// 오류 메시지의 마지막 `max_chars` 글자만 남긴다.
pub fn tail_chars(s: &str, max_chars: usize) -> String {
    let t = s.trim();
    let n = t.chars().count();
    if n <= max_chars {
        return t.to_string();
    }
    t.chars().skip(n - max_chars).collect()
}

/// 고유 임시 파일(`create_new`), 심볼릭 링크 거부, 기존 권한 승계, `sync_all` 후 원자적 교체 (#702).
pub fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)?;
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "잘못된 대상 파일 경로"))?;

    let existing_perms = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "심볼릭 링크 대상에는 write_atomic을 허용하지 않음",
            ));
        }
        Ok(meta) if meta.is_file() => Some(meta.permissions()),
        _ => None,
    };

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);

    let mut opened = None;
    for _ in 0..8 {
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{fname}.tmp.{pid}.{seq}.{nanos}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                opened = Some((candidate, f));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let (tmp, mut file) = opened.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "임시 파일을 안전하게 생성하지 못함",
        )
    })?;

    let write_res = (|| -> std::io::Result<()> {
        if let Some(perms) = existing_perms {
            file.set_permissions(perms)?;
        }
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();

    drop(file);
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// SIGTERM / SIGINT 수신 플래그 (Linux).
static STOP_FLAG: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_stop(_sig: i32) {
    STOP_FLAG.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
    fn flock(fd: i32, operation: i32) -> i32;
    fn sysconf(name: i32) -> i64;
}

pub fn install_stop_handlers() {
    STOP_FLAG.store(false, Ordering::SeqCst);
    #[cfg(unix)]
    unsafe {
        const SIGINT: i32 = 2;
        const SIGTERM: i32 = 15;
        signal(SIGINT, handle_stop as *const () as usize);
        signal(SIGTERM, handle_stop as *const () as usize);
    }
}

pub fn stop_requested() -> bool {
    STOP_FLAG.load(Ordering::SeqCst)
}

/// `$NOTIFY_SOCKET` 로 상태 문자열을 보낸다(sd_notify(3) 의 최소판).
///
/// systemd 는 `WatchdogSec=` 를 켜면 이 신호가 끊길 때 프로세스를 "살아 있는 채 멈춘 것"으로
/// 보고 다시 띄운다(#805). 소켓이 없거나(손으로 실행) 보내지 못하면 조용히 `false` 다.
#[cfg(target_os = "linux")]
pub fn sd_notify(state: &str) -> bool {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let Some(path) = env::var_os("NOTIFY_SOCKET") else {
        return false;
    };
    let raw = path.to_string_lossy().to_string();
    if raw.is_empty() {
        return false;
    }
    let Ok(sock) = UnixDatagram::unbound() else {
        return false;
    };
    // 추상 소켓은 앞의 '@' 대신 NUL 로 시작하는 주소다.
    let addr = match raw.strip_prefix('@') {
        Some(name) => match SocketAddr::from_abstract_name(name.as_bytes()) {
            Ok(a) => a,
            Err(_) => return false,
        },
        None => match SocketAddr::from_pathname(&raw) {
            Ok(a) => a,
            Err(_) => return false,
        },
    };
    sock.connect_addr(&addr).is_ok() && sock.send(state.as_bytes()).is_ok()
}

#[cfg(not(target_os = "linux"))]
pub fn sd_notify(_state: &str) -> bool {
    false
}

/// systemd watchdog 에 "살아 있다"를 알린다. `WatchdogSec` 를 켜지 않은 실행에서는 무해하다.
pub fn watchdog_ping() -> bool {
    sd_notify("WATCHDOG=1")
}

#[cfg(unix)]
pub fn try_flock_exclusive(file: &fs::File) -> bool {
    use std::os::unix::io::AsRawFd;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) == 0 }
}

/// 파일 잠금을 얻을 때까지 기다린다. 잠금은 `file` 을 닫을 때 풀린다.
///
/// 읽고 고쳐 쓰는 상태 파일을 여러 프로세스가 동시에 건드릴 때 쓴다. 잠금 없이
/// 각자 읽은 사본을 쓰면 한쪽 갱신이 통째로 유실된다 (#805 리뷰).
#[cfg(unix)]
pub fn flock_exclusive(file: &fs::File) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    const LOCK_EX: i32 = 2;
    loop {
        if unsafe { flock(file.as_raw_fd(), LOCK_EX) } == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

#[cfg(unix)]
pub fn page_size() -> u64 {
    // _SC_PAGESIZE = 30 on Linux
    let v = unsafe { sysconf(30) };
    if v > 0 { v as u64 } else { 4096 }
}

/// 보이지 않는 방향·제로폭 문자인가 (#733).
pub fn is_invisible_char(c: char) -> bool {
    matches!(c,
        '\u{00ad}' | '\u{061c}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{2069}'
        | '\u{feff}')
}

/// 알림 본문·제목에 값을 넣기 전에 정리한다 (#733).
///
/// - 개행·탭은 공백으로, 제어문자와 보이지 않는 방향·제로폭 문자는 버려 한 줄로 만든다.
/// - 백틱은 코드 스팬을 닫아 가짜 서식·가짜 줄을 만들 수 있으므로 `'` 로 바꾼다.
/// - 연속 공백은 하나로 줄이고, `max_chars` 를 넘으면 `…` 를 붙여 자른다.
pub fn one_line(s: &str, max_chars: usize) -> String {
    let mut buf = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' | '\r' | '\t' => buf.push(' '),
            '`' => buf.push('\''),
            c if c.is_control() => {}
            c if is_invisible_char(c) => {}
            c => buf.push(c),
        }
    }
    let collapsed = buf.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut out: String = collapsed.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// JSON 문자열 이스케이프.
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 최소 JSON 값 트리 (무의존성 파서/직렬화).
#[derive(Debug, Clone, PartialEq)]
pub enum JVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JVal>),
    Obj(BTreeMap<String, JVal>),
}

impl JVal {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JVal::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JVal::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        self.as_f64().map(|n| n as i64)
    }
    pub fn as_u64(&self) -> Option<u64> {
        let n = self.as_f64()?;
        // 음수·소수·비유한·u64 범위 초과 숫자는 침묵 변환하지 않고 거부한다 (#702).
        if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n >= 18446744073709551616.0 {
            return None;
        }
        Some(n as u64)
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JVal::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_arr(&self) -> Option<&[JVal]> {
        match self {
            JVal::Arr(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_obj(&self) -> Option<&BTreeMap<String, JVal>> {
        match self {
            JVal::Obj(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_obj_mut(&mut self) -> Option<&mut BTreeMap<String, JVal>> {
        match self {
            JVal::Obj(m) => Some(m),
            _ => None,
        }
    }
    pub fn get(&self, key: &str) -> Option<&JVal> {
        self.as_obj().and_then(|m| m.get(key))
    }

    pub fn to_json(&self) -> String {
        match self {
            JVal::Null => "null".to_string(),
            JVal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            JVal::Num(n) => {
                if n.is_finite() {
                    if n.fract() == 0.0 && n.abs() < 1e15 {
                        format!("{}", *n as i64)
                    } else {
                        format!("{n}")
                    }
                } else {
                    "null".to_string()
                }
            }
            JVal::Str(s) => json_escape(s),
            JVal::Arr(a) => {
                let parts: Vec<String> = a.iter().map(JVal::to_json).collect();
                format!("[{}]", parts.join(","))
            }
            JVal::Obj(m) => {
                let parts: Vec<String> = m
                    .iter()
                    .map(|(k, v)| format!("{}:{}", json_escape(k), v.to_json()))
                    .collect();
                format!("{{{}}}", parts.join(","))
            }
        }
    }
}

/// JSON 중첩 깊이 상한 (#887). 깊게 중첩된 상태 파일이 재귀 파서의 스택을 넘기지 않게 한다.
const JSON_MAX_DEPTH: usize = 128;

pub fn parse_json(input: &str) -> Option<JVal> {
    let mut p = JsonParser {
        bytes: input.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let val = p.parse_val()?;
    p.skip_ws();
    if p.pos == p.bytes.len() {
        Some(val)
    } else {
        None
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }
    fn parse_val(&mut self) -> Option<JVal> {
        match self.peek()? {
            b'n' => self.lit(b"null").map(|_| JVal::Null),
            b't' => self.lit(b"true").map(|_| JVal::Bool(true)),
            b'f' => self.lit(b"false").map(|_| JVal::Bool(false)),
            b'"' => self.parse_str().map(JVal::Str),
            b'[' => {
                if self.depth >= JSON_MAX_DEPTH {
                    return None;
                }
                self.depth += 1;
                let r = self.parse_arr();
                self.depth -= 1;
                r
            }
            b'{' => {
                if self.depth >= JSON_MAX_DEPTH {
                    return None;
                }
                self.depth += 1;
                let r = self.parse_obj();
                self.depth -= 1;
                r
            }
            b'-' | b'0'..=b'9' => self.parse_num(),
            _ => None,
        }
    }
    fn lit(&mut self, expected: &[u8]) -> Option<()> {
        if self.bytes.get(self.pos..self.pos + expected.len()) == Some(expected) {
            self.pos += expected.len();
            Some(())
        } else {
            None
        }
    }
    fn parse_str(&mut self) -> Option<String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Some(out);
            }
            if b == b'\\' {
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex = std::str::from_utf8(self.bytes.get(self.pos..self.pos + 4)?).ok()?;
                        self.pos += 4;
                        let code = u32::from_str_radix(hex, 16).ok()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // UTF-16 상위 서러게이트: 뒤따르는 \uDC00..\uDFFF 하위 서러게이트와 결합 (#540)
                            if self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u") {
                                if let Some(low_bytes) = self.bytes.get(self.pos + 2..self.pos + 6) {
                                    if let Ok(low_hex) = std::str::from_utf8(low_bytes) {
                                        if let Ok(low) = u32::from_str_radix(low_hex, 16) {
                                            if (0xDC00..=0xDFFF).contains(&low) {
                                                self.pos += 6;
                                                let cp = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                                if let Some(ch) = char::from_u32(cp) {
                                                    out.push(ch);
                                                    continue;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            out.push(char::REPLACEMENT_CHARACTER);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            out.push(char::REPLACEMENT_CHARACTER);
                        } else if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        } else {
                            out.push(char::REPLACEMENT_CHARACTER);
                        }
                    }
                    _ => return None,
                }
            } else {
                let start = self.pos - 1;
                let width = if b < 0x80 {
                    1
                } else if b & 0xE0 == 0xC0 {
                    2
                } else if b & 0xF0 == 0xE0 {
                    3
                } else if b & 0xF8 == 0xF0 {
                    4
                } else {
                    return None;
                };
                let slice = self.bytes.get(start..start + width)?;
                out.push_str(std::str::from_utf8(slice).ok()?);
                self.pos = start + width;
            }
        }
        None
    }
    fn parse_num(&mut self) -> Option<JVal> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        s.parse::<f64>().ok().map(JVal::Num)
    }
    fn parse_arr(&mut self) -> Option<JVal> {
        self.pos += 1;
        let mut arr = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(JVal::Arr(arr));
        }
        loop {
            arr.push(self.parse_val()?);
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(JVal::Arr(arr));
                }
                _ => return None,
            }
        }
    }
    fn parse_obj(&mut self) -> Option<JVal> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(JVal::Obj(map));
        }
        loop {
            if self.peek()? != b'"' {
                return None;
            }
            let k = self.parse_str()?;
            if self.peek()? != b':' {
                return None;
            }
            self.pos += 1;
            let v = self.parse_val()?;
            map.insert(k, v);
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(JVal::Obj(map));
                }
                _ => return None,
            }
        }
    }
}

fn non_empty_trimmed(opt: Option<String>) -> Option<String> {
    opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn curl_cfg_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Discord REST 호출 결과의 오류 (#887).
///
/// '설정이 모자라 요청을 만들 수 없음'과 '전송이 일시적으로 실패함', '영구 실패'를 구분한다.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscordError {
    pub message: String,
    pub status: Option<u16>,
    pub retry_after_secs: Option<u64>,
    pub retryable: bool,
    /// 토큰·길드·채널 설정이 모자라 요청 자체를 만들 수 없는 경우.
    pub config: bool,
}

impl DiscordError {
    fn config(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
            retry_after_secs: None,
            retryable: false,
            config: true,
        }
    }
    fn permanent(message: impl Into<String>, status: Option<u16>) -> Self {
        Self {
            message: message.into(),
            status,
            retry_after_secs: None,
            retryable: false,
            config: false,
        }
    }
    fn transient(
        message: impl Into<String>,
        status: Option<u16>,
        retry_after_secs: Option<u64>,
    ) -> Self {
        Self {
            message: message.into(),
            status,
            retry_after_secs,
            retryable: true,
            config: false,
        }
    }
}

impl std::fmt::Display for DiscordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn discord_timeout() -> Duration {
    let timeout_ms: u64 =
        env_contract::env_u64_positive("KLAW_DISCORD_TIMEOUT_MS", DISCORD_DEFAULT_TIMEOUT_MS);
    Duration::from_millis(timeout_ms)
}

fn remaining_until(deadline: Instant) -> Option<Duration> {
    deadline.checked_duration_since(Instant::now())
}

/// `deadline` 안에서 curl 한 번에 줄 수 있는 시간. 남은 시간이 없으면 `None`.
fn curl_timeout_for(deadline: Instant) -> Option<Duration> {
    let rem = remaining_until(deadline)?;
    if rem.is_zero() {
        return None;
    }
    Some(discord_timeout().min(rem))
}

static CURL_HEADER_SEQ: AtomicU64 = AtomicU64::new(1);

/// curl 응답 헤더(`Retry-After`)를 담을 사설 임시 폴더 (#887).
///
/// 공유 `/tmp` 의 예측 가능한 파일 이름을 쓰면 다른 사용자가 심볼릭 링크로 우리 파일을 덮어쓸 수
/// 있어, 0700 폴더를 만들고 그 안에만 헤더를 쓴다. `Drop` 에서 폴더째 지운다.
struct CurlHeaders {
    dir: PathBuf,
    file: PathBuf,
}

impl CurlHeaders {
    fn new() -> Option<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for _ in 0..8 {
            let seq = CURL_HEADER_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = env::temp_dir().join(format!(
                "klaw-curl-{}-{seq}-{nanos}",
                std::process::id()
            ));
            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&dir)
            };
            #[cfg(not(unix))]
            let created = fs::create_dir(&dir);
            match created {
                Ok(()) => {
                    let file = dir.join("headers");
                    return Some(Self { dir, file });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return None,
            }
        }
        None
    }

    fn path(&self) -> &Path {
        &self.file
    }

    fn read(&self) -> String {
        read_file_bounded(&self.file, 16 * 1024).unwrap_or_default()
    }
}

impl Drop for CurlHeaders {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// IMF-fixdate (`Fri, 18 Dec 2026 07:30:05 GMT`) 형식의 HTTP 날짜를 Unix 초로 바꾼다 (#887).
fn parse_http_date_unix(s: &str) -> Option<i64> {
    let (_, rest) = s.trim().split_once(',')?;
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() != 5 || !parts[4].eq_ignore_ascii_case("GMT") {
        return None;
    }
    let day: u32 = parts[0].parse().ok()?;
    let month: u32 = match parts[1].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[2].parse().ok()?;
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if day == 0 || day > max_day {
        return None;
    }
    let mut hms = parts[3].split(':');
    let hh: i64 = hms.next()?.parse().ok()?;
    let mm: i64 = hms.next()?.parse().ok()?;
    let ss: i64 = hms.next()?.parse().ok()?;
    if hms.next().is_some() || !(0..=23).contains(&hh) || !(0..=59).contains(&mm) || !(0..=59).contains(&ss) {
        return None;
    }
    let days = actions::days_from_civil(year, month, day);
    Some(days * 86400 + hh * 3600 + mm * 60 + ss)
}

/// `Retry-After` 헤더(초, 소수, 또는 HTTP-date) 또는 Discord 응답 본문의 `retry_after` 를 읽는다 (#887).
fn parse_retry_after_at(headers: &str, body: &str, now_unix: Option<i64>) -> Option<u64> {
    let mut header_val: Option<u64> = None;
    for line in headers.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("retry-after") {
                let raw = v.trim();
                if let Ok(secs) = raw.parse::<f64>() {
                    if secs.is_finite() && secs >= 0.0 {
                        header_val = Some(secs.ceil().min(u64::MAX as f64) as u64);
                    }
                } else if let (Some(target), Some(now)) = (parse_http_date_unix(raw), now_unix) {
                    header_val = Some(if target > now { (target - now) as u64 } else { 0 });
                }
            }
        }
    }
    if header_val.is_some() {
        return header_val;
    }
    if let Some(v) = parse_json(body.trim()) {
        if let Some(secs) = v.get("retry_after").and_then(JVal::as_f64) {
            if secs.is_finite() && secs >= 0.0 {
                return Some(secs.ceil().min(u64::MAX as f64) as u64);
            }
        }
    }
    None
}

fn parse_retry_after(headers: &str, body: &str) -> Option<u64> {
    parse_retry_after_at(headers, body, now_unix_secs_checked())
}

/// Discord REST 호출 (봇 토큰 + 길드 ID + 채널: 환경변수 또는 ~/.config/klaw/discord*.env).
pub struct DiscordClient {
    pub token: String,
    pub guild: String,
    pub channel: Option<String>,
}

impl DiscordClient {
    pub fn from_cfg(cfg: &BTreeMap<String, String>) -> Option<Self> {
        let mut token = non_empty_trimmed(env::var("DISCORD_BOT_TOKEN").ok())
            .or_else(|| {
                non_empty_trimmed(
                    cfg.get("DISCORD_BOT_TOKEN")
                        .or_else(|| cfg.get("BOT_TOKEN"))
                        .cloned(),
                )
            })
            .unwrap_or_default();
        let mut guild = non_empty_trimmed(env::var("DISCORD_GUILD_ID").ok())
            .or_else(|| {
                non_empty_trimmed(
                    cfg.get("DISCORD_GUILD_ID")
                        .or_else(|| cfg.get("GUILD"))
                        .cloned(),
                )
            })
            .unwrap_or_default();
        let mut channel = non_empty_trimmed(env::var("CHANNEL").ok()).or_else(|| {
            non_empty_trimmed(
                cfg.get("CHANNEL")
                    .or_else(|| cfg.get("DISCORD_CHANNEL"))
                    .cloned(),
            )
        });
        if token.is_empty() || guild.is_empty() || channel.is_none() {
            for p in [
                home_dir().join(".config/klaw/discord.env"),
                home_dir().join(".config/klaw/discord-bot.env"),
                home_dir().join(".config/klaw/dcard.env"),
            ] {
                let m = read_env_file_bounded(&p, 64 * 1024)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if token.is_empty() {
                    if let Some(t) = non_empty_trimmed(
                        m.get("DISCORD_BOT_TOKEN")
                            .or_else(|| m.get("BOT_TOKEN"))
                            .cloned(),
                    ) {
                        token = t;
                    }
                }
                if guild.is_empty() {
                    if let Some(g) = non_empty_trimmed(
                        m.get("DISCORD_GUILD_ID")
                            .or_else(|| m.get("GUILD"))
                            .cloned(),
                    ) {
                        guild = g;
                    }
                }
                if channel.is_none() {
                    if let Some(c) = non_empty_trimmed(
                        m.get("CHANNEL")
                            .or_else(|| m.get("DISCORD_CHANNEL"))
                            .cloned(),
                    ) {
                        channel = Some(c);
                    }
                }
            }
        }
        if token.is_empty() {
            return None;
        }
        Some(Self {
            token,
            guild,
            channel,
        })
    }

    /// 알림에 쓸 채널 이름(또는 숫자 ID). 비어 있으면 기본 `builds`.
    pub fn channel_name(&self) -> &str {
        self.channel.as_deref().unwrap_or("builds")
    }

    pub fn call(&self, method: &str, path: &str, body: Option<&str>) -> Result<JVal, String> {
        self.call_detailed(method, path, body, discord_timeout())
            .map_err(|e| e.message)
    }

    /// 시간 상한을 건 Discord REST 호출 (#887).
    ///
    /// curl 이 실패하면 `-w` 가 남기는 `HTTP 0` 이 아니라 curl 종료 코드와 표준 오류를 남기고,
    /// 429·5xx·네트워크 오류는 재시도 가능(`retryable`)으로 표시하며 `Retry-After` 를 읽는다.
    pub fn call_detailed(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        timeout: Duration,
    ) -> Result<JVal, DiscordError> {
        if timeout.is_zero() {
            return Err(DiscordError::transient(
                "Discord 요청 시간 예산을 넘었습니다",
                None,
                None,
            ));
        }
        let url = format!("https://discord.com/api/v10{path}");
        let curl_bin = non_empty_trimmed(env::var("KLAW_CURL_BIN").ok())
            .unwrap_or_else(|| "curl".to_string());
        let max_secs = timeout.as_secs_f64().max(0.001);
        let connect_time = format!("{:.3}", max_secs.min(10.0));
        let max_time = format!("{:.3}", max_secs);
        let curl_headers = CurlHeaders::new();

        // 인증 헤더는 프로세스 인자(ps/cmdline)에 노출하지 않고 `-K -` stdin 파이프로만 전달한다 (#702).
        let mut cmd = Command::new(&curl_bin);
        cmd.args([
            "-sS",
            "--connect-timeout",
            &connect_time,
            "--max-time",
            &max_time,
            "-w",
            "\n%{http_code}",
            "-X",
            method,
            "-K",
            "-",
            "-H",
            "Content-Type: application/json",
            "-H",
            "User-Agent: klaw-ops/1.0",
        ]);
        if let Some(h) = &curl_headers {
            cmd.arg("-D").arg(h.path());
        }
        if let Some(b) = body {
            cmd.args(["-d", b]);
        }
        cmd.arg(&url);
        let mut child = match cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                return Err(DiscordError::permanent(
                    format!("curl 실행 실패: {e}"),
                    None,
                ));
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            let cfg_line = format!(
                "header = {}\n",
                curl_cfg_escape(&format!("Authorization: Bot {}", self.token))
            );
            let _ = stdin.write_all(cfg_line.as_bytes());
        }
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DiscordError::permanent("curl stdout 파이프 생성 실패", None));
        };
        let stderr = child.stderr.take();

        let (out_tx, out_rx) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.take((DISCORD_MAX_RESP_BYTES + 1) as u64).read_to_end(&mut buf);
            let _ = out_tx.send(buf);
        });
        let (err_tx, err_rx) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(e) = stderr {
                let _ = e.take(4096).read_to_end(&mut buf);
            }
            let _ = err_tx.send(buf);
        });

        // curl 이 `--max-time` 에 닿아 스스로 표준 오류·종료 코드(28)를 남기고 빠져나올 짧은 여유를 둔다.
        let wait_limit = timeout.saturating_add(Duration::from_millis(200));
        let Some(st) = wait_child_with_timeout(&mut child, wait_limit) else {
            return Err(DiscordError::transient(
                format!("curl 시간 초과 ({}ms)", timeout.as_millis()),
                None,
                None,
            ));
        };
        let out_bytes = match out_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(b) => b,
            Err(_) => {
                return Err(DiscordError::transient("curl 응답 읽기 시간 초과", None, None));
            }
        };
        let err_bytes = err_rx.recv_timeout(Duration::from_millis(100)).unwrap_or_default();
        let headers = curl_headers.as_ref().map(|h| h.read()).unwrap_or_default();

        let err_snip: String = String::from_utf8_lossy(&err_bytes)
            .trim()
            .chars()
            .take(200)
            .collect();
        let text = String::from_utf8_lossy(&out_bytes);
        let trimmed = text.trim_end_matches(['\r', '\n']);
        let (resp, code_str) = trimmed.rsplit_once('\n').unwrap_or((trimmed, ""));
        let code: u16 = code_str.trim().parse().unwrap_or(0);
        let retry_after = parse_retry_after(&headers, resp);

        if out_bytes.len() > DISCORD_MAX_RESP_BYTES {
            return Err(DiscordError::permanent("Discord 응답 크기 상한 초과", None));
        }
        if !st.success() {
            let detail = if err_snip.is_empty() {
                format!("{st}")
            } else {
                format!("{st}: {err_snip}")
            };
            let status = if code > 0 { Some(code) } else { None };
            return Err(DiscordError::transient(
                format!("curl 종료 오류({detail})"),
                status,
                retry_after,
            ));
        }
        if code == 0 {
            let detail = if err_snip.is_empty() {
                "응답 코드 없음".to_string()
            } else {
                format!("응답 코드 없음: {err_snip}")
            };
            return Err(DiscordError::transient(
                format!("curl 오류: {detail}"),
                None,
                retry_after,
            ));
        }
        if code >= 400 {
            let snip: String = resp.trim().chars().take(200).collect();
            let msg = format!("HTTP {code}: {snip}");
            if code == 429 || (500..=599).contains(&code) {
                return Err(DiscordError::transient(msg, Some(code), retry_after));
            }
            return Err(DiscordError::permanent(msg, Some(code)));
        }
        if resp.trim().is_empty() {
            return Ok(JVal::Null);
        }
        parse_json(resp).ok_or_else(|| {
            let snip: String = resp.trim().chars().take(120).collect();
            DiscordError::permanent(format!("JSON 파싱 실패: {snip}"), Some(code))
        })
    }

    /// 채널 이름(또는 숫자 ID)을 채널 ID 로 푼다. `deadline` 안에서만 Discord 를 부른다 (#887).
    pub fn find_channel_id_deadline(
        &self,
        chan_name: &str,
        deadline: Instant,
    ) -> Result<String, DiscordError> {
        let chan_name = chan_name.trim();
        if chan_name.is_empty() {
            return Err(DiscordError::config("채널 이름이 비어 있음"));
        }
        let pure_digits = chan_name.chars().all(|c| c.is_ascii_digit());
        let guild = self.guild.trim();
        if guild.is_empty() {
            if pure_digits {
                return Ok(chan_name.to_string());
            }
            return Err(DiscordError::config(format!(
                "DISCORD_GUILD_ID가 비어 있어 채널 '{chan_name}'을 조회할 수 없음"
            )));
        }
        let Some(timeout) = curl_timeout_for(deadline) else {
            return Err(DiscordError::transient(
                "Discord 채널 조회 시간 예산을 넘었습니다",
                None,
                None,
            ));
        };
        let chans = match self.call_detailed(
            "GET",
            &format!("/guilds/{guild}/channels"),
            None,
            timeout,
        ) {
            Ok(v) => v,
            // 명시적 숫자 채널 ID 가 주어졌으면 길드 채널 목록 조회가 어떤 오류로 실패하든
            // (권한·경로 등 비일시 오류는 물론 429·5xx·네트워크 일시 오류까지) 숫자 채널 ID 로
            // 직접 전송을 시도할 수 있게 폴백한다. 조회 성공 시에는 숫자 채널명 우선 규칙을
            // 그대로 따르되, 조회 실패만으로 알림을 소실시키지 않는다. 전송 자체가 일시 오류로
            // 실패하면 상위 재시도가 그 오류를 보고 다시 보낸다.
            Err(_) if pure_digits => return Ok(chan_name.to_string()),
            Err(e) => return Err(e),
        };
        if let Some(arr) = chans.as_arr() {
            // 숫자 입력이 길드 내 텍스트(0)·공지(5) 채널의 실제 ID 와 정확히 일치하면 동명 채널보다 우선한다.
            if pure_digits {
                for c in arr {
                    let ty = c.get("type").and_then(JVal::as_i64);
                    let is_text = ty == Some(0) || ty == Some(5);
                    if is_text && c.get("id").and_then(JVal::as_str) == Some(chan_name) {
                        return Ok(chan_name.to_string());
                    }
                }
            }
            // 글자 채널(0)과 공지 채널(5)을 모두 찾는다. 동명 채널이 여럿이면 조용히 고르지 않는다.
            let mut matches: Vec<String> = Vec::new();
            for c in arr {
                let ty = c.get("type").and_then(JVal::as_i64);
                let is_text = ty == Some(0) || ty == Some(5);
                if is_text && c.get("name").and_then(JVal::as_str) == Some(chan_name) {
                    if let Some(id) = c.get("id").and_then(JVal::as_str) {
                        if !matches.iter().any(|m| m == id) {
                            matches.push(id.to_string());
                        }
                    }
                }
            }
            if matches.len() == 1 {
                return Ok(matches.remove(0));
            }
            if matches.len() > 1 {
                return Err(DiscordError::permanent(
                    format!(
                        "채널 '{chan_name}' 이름이 {}개라 하나를 고를 수 없음: {}",
                        matches.len(),
                        matches.join(", ")
                    ),
                    None,
                ));
            }
            if pure_digits {
                return Ok(chan_name.to_string());
            }
            return Err(DiscordError::permanent(
                format!("채널 '{chan_name}' 을 찾을 수 없음"),
                None,
            ));
        }
        if pure_digits {
            return Ok(chan_name.to_string());
        }
        Err(DiscordError::permanent(
            format!("채널 '{chan_name}' 을 찾을 수 없음"),
            None,
        ))
    }

    pub fn find_channel_id(&self, chan_name: &str) -> Result<String, String> {
        let deadline = Instant::now() + discord_timeout();
        self.find_channel_id_deadline(chan_name, deadline)
            .map_err(|e| e.message)
    }

    fn post_embed_to_channel_deadline(
        &self,
        cid: &str,
        title: &str,
        color: u32,
        desc: &str,
        deadline: Instant,
    ) -> Result<(), DiscordError> {
        let Some(timeout) = curl_timeout_for(deadline) else {
            return Err(DiscordError::transient(
                "Discord 전송 시간 예산을 넘었습니다",
                None,
                None,
            ));
        };
        let safe_title: String = title.chars().take(DISCORD_MAX_TITLE_CHARS).collect();
        let safe_desc = fit_embed_desc(desc, DISCORD_MAX_DESC_CHARS);
        let payload = format!(
            "{{\"embeds\":[{{\"title\":{},\"color\":{},\"description\":{}}}],\"allowed_mentions\":{{\"parse\":[]}}}}",
            json_escape(&safe_title),
            color,
            json_escape(&safe_desc)
        );
        self.call_detailed(
            "POST",
            &format!("/channels/{cid}/messages"),
            Some(&payload),
            timeout,
        )?;
        Ok(())
    }

    fn send_embed_deadline_inner(
        &self,
        chan_name: &str,
        title: &str,
        color: u32,
        desc: &str,
        deadline: Instant,
    ) -> Result<(), DiscordError> {
        let cid = self.find_channel_id_deadline(chan_name, deadline)?;
        self.post_embed_to_channel_deadline(&cid, title, color, desc, deadline)
    }

    /// `deadline` 안에서만 채널 조회·전송을 한다 (#887).
    pub fn send_embed_deadline(
        &self,
        chan_name: &str,
        title: &str,
        color: u32,
        desc: &str,
        deadline: Instant,
    ) -> Result<(), DiscordError> {
        self.send_embed_deadline_inner(chan_name, title, color, desc, deadline)
    }

    pub fn send_embed(&self, chan_name: &str, title: &str, color: u32, desc: &str) -> Result<(), String> {
        let deadline = Instant::now() + discord_timeout() * 2;
        self.send_embed_deadline_inner(chan_name, title, color, desc, deadline)
            .map_err(|e| e.message)
    }
}

/// Discord 설명 본문을 상한 안에 맞춘다. 상한을 넘으면 잘랐다는 사실과 버린 글자 수를 남긴다 (#912).
/// 예전에는 `take` 로 조용히 잘라, 뒤쪽의 실패 항목이 사라져도 알 수 없었다.
fn fit_embed_desc(desc: &str, max_chars: usize) -> String {
    let total = desc.chars().count();
    if total <= max_chars {
        return desc.to_string();
    }
    let mut keep = max_chars.saturating_sub(32).min(total);
    loop {
        let omitted = total - keep;
        let marker = format!("\n… (본문 상한 초과: {omitted}자 생략)");
        let mlen = marker.chars().count();
        if keep + mlen <= max_chars {
            let mut out: String = desc.chars().take(keep).collect();
            out.push_str(&marker);
            return out;
        }
        if keep == 0 {
            return marker.chars().take(max_chars).collect();
        }
        keep -= 1;
    }
}

/// Discord 알림이 설정되어 있는가. `notify_discord` 의 `false` 가 '설정 없음'인지 '보내지 못함'인지
/// 가라내는 데 쓴다(#735).
pub fn discord_configured(cfg: &BTreeMap<String, String>) -> bool {
    DiscordClient::from_cfg(cfg).is_some()
}

pub fn notify_discord(cfg: &BTreeMap<String, String>, title: &str, color: u32, lines: &[String]) -> bool {
    let Some(client) = DiscordClient::from_cfg(cfg) else {
        return false;
    };
    let chan = client.channel_name().to_string();
    let desc = lines.join("\n");
    let deadline = Instant::now() + discord_timeout() * 2;
    match client.send_embed_deadline(&chan, title, color, &desc, deadline) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("klaw-ops: Discord 보고 실패: {}", e.message);
            false
        }
    }
}

/// `notify_discord_until` 의 결과 (#887).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyResult {
    /// 토큰이 없어 Discord 가 꺼져 있다.
    Unconfigured,
    Posted {
        attempts: u32,
    },
    /// 설정이 모자라 보낼 수 없다(재시도해도 같다).
    Misconfigured(String),
    /// 여러 번 시도했지만 보내지 못했다.
    Failed {
        message: String,
        attempts: u32,
    },
}

/// `deadline` 안에서 `max_attempts` 까지 Discord 알림을 다시 보낸다 (#887).
///
/// 429 는 `Retry-After`(초)를 지키고, 5xx·네트워크 오류는 짧게 물러났다가 다시 보낸다.
/// 4xx(429 제외)와 설정 부족은 재시도하지 않는다.
pub fn notify_discord_until(
    cfg: &BTreeMap<String, String>,
    title: &str,
    color: u32,
    lines: &[String],
    deadline: Instant,
    max_attempts: u32,
) -> NotifyResult {
    let Some(client) = DiscordClient::from_cfg(cfg) else {
        return NotifyResult::Unconfigured;
    };
    let chan = client.channel_name().to_string();
    let desc = lines.join("\n");
    let attempts = max_attempts.max(1);
    let mut last = String::new();
    let mut cached_cid: Option<String> = None;
    for n in 1..=attempts {
        if remaining_until(deadline).is_none() {
            return NotifyResult::Failed {
                message: if last.is_empty() {
                    "Discord 전송 시간 예산을 넘었습니다".to_string()
                } else {
                    format!("{last} (시간 예산 소진)")
                },
                attempts: if last.is_empty() { 0 } else { n - 1 },
            };
        }
        let step_res = match cached_cid.as_deref() {
            Some(cid) => client.post_embed_to_channel_deadline(cid, title, color, &desc, deadline),
            None => match client.find_channel_id_deadline(&chan, deadline) {
                Ok(cid) => {
                    let res =
                        client.post_embed_to_channel_deadline(&cid, title, color, &desc, deadline);
                    cached_cid = Some(cid);
                    res
                }
                Err(e) => Err(e),
            },
        };
        match step_res {
            Ok(()) => return NotifyResult::Posted { attempts: n },
            Err(e) if e.config => return NotifyResult::Misconfigured(e.message),
            Err(e) => {
                last = e.message.clone();
                if !e.retryable || n == attempts {
                    return NotifyResult::Failed {
                        message: last,
                        attempts: n,
                    };
                }
                let wait_secs = e.retry_after_secs.unwrap_or(1u64 << (n - 1).min(5));
                let Some(rem) = remaining_until(deadline) else {
                    return NotifyResult::Failed {
                        message: format!("{last} (시간 예산 소진)"),
                        attempts: n,
                    };
                };
                if Duration::from_secs(wait_secs) >= rem {
                    return NotifyResult::Failed {
                        message: format!(
                            "{last} (재시도 대기 {wait_secs}초가 남은 시간 {:.0}초를 넘음)",
                            rem.as_secs_f64()
                        ),
                        attempts: n,
                    };
                }
                if wait_secs > 0 {
                    thread::sleep(Duration::from_secs(wait_secs));
                }
            }
        }
    }
    NotifyResult::Failed {
        message: last,
        attempts,
    }
}

#[cfg(test)]
mod lib_tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_test_dir(tag: &str) -> PathBuf {
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = env::temp_dir().join(format!("klaw-ops-lib-{tag}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn test_run_cmd_timeout_cuts_a_hung_child_805() {
        // `Command::output()` 는 상한이 없어 oneshot 유닛이 영원히 activating 에 남았다 (#805).
        let t0 = Instant::now();
        let err = run_cmd_timeout("sleep", &["30"], Duration::from_millis(120), None, &[])
            .expect_err("상한을 넘으면 오류여야 한다");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(t0.elapsed() < Duration::from_secs(5), "상한이 듣지 않았다");

        let out = run_cmd_timeout("echo", &["hello"], Duration::from_secs(5), None, &[])
            .expect("짧은 명령은 그대로 끝난다");
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hello");
    }

    #[cfg(unix)]
    #[test]
    fn test_sd_notify_sends_watchdog_to_notify_socket_805() {
        use std::os::unix::net::UnixDatagram;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_test_dir("notify");
        let sock_path = dir.join("notify.sock");
        let sock = UnixDatagram::bind(&sock_path).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        let prev = env::var_os("NOTIFY_SOCKET");
        env::set_var("NOTIFY_SOCKET", &sock_path);
        assert!(watchdog_ping(), "소켓이 있는데 보내지 못했다");
        let mut buf = [0u8; 64];
        let n = sock.recv(&mut buf).expect("watchdog 신호");
        assert_eq!(&buf[..n], b"WATCHDOG=1");

        env::remove_var("NOTIFY_SOCKET");
        assert!(!watchdog_ping(), "소켓이 없으면 조용히 false 여야 한다");
        match prev {
            Some(v) => env::set_var("NOTIFY_SOCKET", v),
            None => env::remove_var("NOTIFY_SOCKET"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_one_line_strips_control_invisible_backticks_and_caps_733() {
        assert_eq!(one_line("a\nb\tc", 40), "a b c");
        assert_eq!(one_line("  lots   of\u{200b} space  ", 40), "lots of space");
        assert_eq!(one_line("x`y", 40), "x'y");
        assert_eq!(one_line("abc\u{1b}\u{202e}def", 40), "abcdef");
        assert_eq!(one_line("가나다라", 2), "가나…");
        assert_eq!(one_line("짧음", 10), "짧음");
        assert_eq!(one_line("", 10), "");
    }

    #[test]
    fn test_read_env_file_bom_export_inline_comments_and_quotes_702() {
        let dir = temp_test_dir("env");
        let f = dir.join("sample.env");
        fs::write(
            &f,
            "\u{feff}FIRST_KEY=first_val # 첫 줄 주석\n\
             export EXPORTED_KEY=\"quoted # keep\" # 바깥 주석\n\
             SINGLE_Q='single # keep' # 주석\n\
             FRAGMENT=https://example.test/a#frag\n\
             MISMATCH=\"abc'\n\
             UNCLOSED=\"abc # comment\n",
        )
        .unwrap();
        let m = read_env_file(&f);
        assert_eq!(m.get("FIRST_KEY").map(String::as_str), Some("first_val"));
        assert_eq!(m.get("EXPORTED_KEY").map(String::as_str), Some("quoted # keep"));
        assert_eq!(m.get("SINGLE_Q").map(String::as_str), Some("single # keep"));
        assert_eq!(
            m.get("FRAGMENT").map(String::as_str),
            Some("https://example.test/a#frag")
        );
        assert_eq!(m.get("MISMATCH").map(String::as_str), Some("\"abc'"));
        assert_eq!(m.get("UNCLOSED").map(String::as_str), Some("\"abc"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_write_atomic_permissions_symlink_and_same_stem_702() {
        let dir = temp_test_dir("atomic");
        let victim = dir.join("victim.txt");
        fs::write(&victim, "untouched").unwrap();
        // 기존 구현이 덮어쓰던 고정 `state.tmp` 심볼릭 링크를 미리 심어도 victim이 건드려지지 않는다.
        symlink(&victim, dir.join("state.tmp")).unwrap();

        let state_json = dir.join("state.json");
        let state_txt = dir.join("state.txt");
        fs::write(&state_json, "{\"v\":1}").unwrap();
        fs::set_permissions(&state_json, fs::Permissions::from_mode(0o640)).unwrap();

        write_atomic(&state_json, "{\"v\":2}").unwrap();
        write_atomic(&state_txt, "plain").unwrap();

        assert_eq!(fs::read_to_string(&victim).unwrap(), "untouched");
        assert_eq!(fs::read_to_string(&state_json).unwrap(), "{\"v\":2}");
        assert_eq!(fs::read_to_string(&state_txt).unwrap(), "plain");
        let mode = fs::metadata(&state_json).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);

        // 대상 경로 자체가 심볼릭 링크면 거부한다.
        let link_target = dir.join("link.json");
        symlink(&victim, &link_target).unwrap();
        assert!(write_atomic(&link_target, "bad").is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "untouched");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_as_u64_rejects_negative_fractional_and_overflow_702() {
        assert_eq!(JVal::Num(0.0).as_u64(), Some(0));
        assert_eq!(JVal::Num(49732576697.0).as_u64(), Some(49732576697));
        assert_eq!(JVal::Num(-1.0).as_u64(), None);
        assert_eq!(JVal::Num(-0.1).as_u64(), None);
        assert_eq!(JVal::Num(12.5).as_u64(), None);
        assert_eq!(JVal::Num(f64::NAN).as_u64(), None);
        assert_eq!(JVal::Num(f64::INFINITY).as_u64(), None);
        assert_eq!(JVal::Num(1e30).as_u64(), None);
    }

    #[cfg(unix)]
    #[test]
    fn fit_embed_desc_marks_truncation_912() {
        let short = "짧은 본문";
        assert_eq!(fit_embed_desc(short, 100), short);
        let long: String = "가".repeat(200);
        let fitted = fit_embed_desc(&long, 100);
        assert!(fitted.chars().count() <= 100, "상한 초과: {}", fitted.chars().count());
        assert!(fitted.ends_with("생략)"), "잘림을 밝혀야 한다: {fitted}");
        assert!(fitted.contains("본문 상한 초과"), "{fitted}");
    }

    #[test]
    fn test_discord_client_stdin_auth_timeout_title_cap_and_empty_env_702() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_test_dir("discord");
        let home = dir.join("home");
        let cfg_dir = home.join(".config/klaw");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::write(
            cfg_dir.join("discord.env"),
            "DISCORD_BOT_TOKEN=placeholder_tok_702\nDISCORD_GUILD_ID=\n",
        )
        .unwrap();

        let prev_home = env::var_os("HOME");
        let prev_tok = env::var_os("DISCORD_BOT_TOKEN");
        let prev_guild = env::var_os("DISCORD_GUILD_ID");
        let prev_curl = env::var_os("KLAW_CURL_BIN");
        let prev_tmo = env::var_os("KLAW_DISCORD_TIMEOUT_MS");

        env::set_var("HOME", &home);
        // 빈 문자열 환경 변수는 설정 파일 폴백을 가로막지 않아야 한다.
        env::set_var("DISCORD_BOT_TOKEN", "   ");
        env::set_var("DISCORD_GUILD_ID", "");

        let client = DiscordClient::from_cfg(&BTreeMap::new()).expect("fallback token");
        assert_eq!(client.token, "placeholder_tok_702");
        assert!(client.guild.is_empty());
        // 빈 길드에서 비숫자 채널 이름은 HTTP 호출 전에 즉시 오류로 드러난다.
        assert!(client.find_channel_id("builds").is_err());
        assert_eq!(client.find_channel_id("1234567890").unwrap(), "1234567890");

        // 가짜 curl 1: argv와 stdin을 기록하고 200 응답을 반환해 argv 토큰 미노출·제목 256자 제한을 검증한다.
        let argv_log = dir.join("argv.txt");
        let stdin_log = dir.join("stdin.txt");
        let fake_ok = dir.join("fake-curl-ok.sh");
        fs::write(
            &fake_ok,
            format!(
                "#!/usr/bin/env bash\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\nprintf '{{\"id\":\"99\"}}\\n200'\n",
                argv_log.display(),
                stdin_log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_ok, fs::Permissions::from_mode(0o755)).unwrap();

        env::set_var("KLAW_CURL_BIN", &fake_ok);
        env::set_var("KLAW_DISCORD_TIMEOUT_MS", "2000");
        let long_title = "가".repeat(300);
        client
            .send_embed("1234567890", &long_title, BLUE, "본문")
            .expect("send_embed ok");
        let argv_dump = fs::read_to_string(&argv_log).unwrap();
        let stdin_dump = fs::read_to_string(&stdin_log).unwrap();
        assert!(
            !argv_dump.contains("placeholder_tok_702"),
            "토큰이 프로세스 인자에 노출되면 안 됨: {argv_dump}"
        );
        assert!(stdin_dump.contains("Authorization: Bot placeholder_tok_702"));
        let sent_json_line = argv_dump
            .lines()
            .find(|l| l.starts_with("{\"embeds\":"))
            .expect("payload arg");
        let parsed = parse_json(sent_json_line).expect("valid payload json");
        let got_title = parsed
            .get("embeds")
            .and_then(JVal::as_arr)
            .and_then(|a| a.first())
            .and_then(|e| e.get("title"))
            .and_then(JVal::as_str)
            .unwrap();
        assert_eq!(got_title.chars().count(), 256);

        // 가짜 curl 2: 손자 프로세스가 파이프를 물고 멈춰도 시간 상한 안에 반환해야 한다.
        let fake_hang = dir.join("fake-curl-hang.sh");
        fs::write(&fake_hang, "#!/usr/bin/env bash\n(sleep 30) &\nsleep 30\n").unwrap();
        fs::set_permissions(&fake_hang, fs::Permissions::from_mode(0o755)).unwrap();
        env::set_var("KLAW_CURL_BIN", &fake_hang);
        env::set_var("KLAW_DISCORD_TIMEOUT_MS", "150");
        let t0 = Instant::now();
        let err = client.call("GET", "/users/@me", None).unwrap_err();
        assert!(err.contains("시간 초과"), "err={err}");
        assert!(t0.elapsed() < Duration::from_secs(3));

        match prev_home {
            Some(v) => env::set_var("HOME", v),
            None => env::remove_var("HOME"),
        }
        match prev_tok {
            Some(v) => env::set_var("DISCORD_BOT_TOKEN", v),
            None => env::remove_var("DISCORD_BOT_TOKEN"),
        }
        match prev_guild {
            Some(v) => env::set_var("DISCORD_GUILD_ID", v),
            None => env::remove_var("DISCORD_GUILD_ID"),
        }
        match prev_curl {
            Some(v) => env::set_var("KLAW_CURL_BIN", v),
            None => env::remove_var("KLAW_CURL_BIN"),
        }
        match prev_tmo {
            Some(v) => env::set_var("KLAW_DISCORD_TIMEOUT_MS", v),
            None => env::remove_var("KLAW_DISCORD_TIMEOUT_MS"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_json_depth_limit_and_bounded_io_887() {
        let deep = format!("{}{}", "[".repeat(500), "]".repeat(500));
        assert!(parse_json(&deep).is_none(), "깊은 중첩은 스택을 넘기지 않고 거부해야 한다");
        assert!(parse_json("{\"a\":[1,{\"b\":2}]}").is_some());

        let dir = temp_test_dir("bounded");
        let f = dir.join("big.txt");
        fs::write(&f, "a".repeat(100)).unwrap();
        assert!(read_file_bounded(&f, 99).is_err());
        assert_eq!(read_file_bounded(&f, 100).unwrap().len(), 100);
        assert!(read_file_bounded(&dir.join("missing"), 10).is_err());
        let env_map = read_env_file_bounded(&f, 10);
        assert!(env_map.is_err());

        let out = run_cmd_capped(
            "sh",
            &["-c", "i=0; while [ $i -lt 20000 ]; do printf 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'; i=$((i+1)); done"],
            Duration::from_secs(5),
            1024,
            1024,
        )
        .expect("run capped");
        assert!(out.stdout_truncated, "상한을 넘으면 잘렸다고 표시해야 한다");
        assert!(out.stdout.len() <= 1024);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_retry_after_header_and_body_887() {
        assert_eq!(
            parse_retry_after("HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1.2\r\n", ""),
            Some(2)
        );
        assert_eq!(parse_retry_after("", "{\"message\":\"x\",\"retry_after\":0.5}"), Some(1));
        assert_eq!(parse_retry_after("HTTP/1.1 429\r\nretry-after: 0\r\n", ""), Some(0));
        assert_eq!(
            parse_retry_after_at(
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: Fri, 18 Dec 2026 07:30:05 GMT\r\n",
                "",
                Some(1_797_579_000),
            ),
            Some(5)
        );
        assert_eq!(
            parse_retry_after_at(
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: Fri, 18 Dec 2026 07:29:50 GMT\r\n",
                "",
                Some(1_797_579_000),
            ),
            Some(0)
        );
        assert_eq!(parse_retry_after("", "not json"), None);
    }

    #[cfg(unix)]
    #[test]
    fn test_curl_connection_error_keeps_curl_cause_not_http_zero_887() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_test_dir("curlerr");
        let fake = dir.join("curl");
        fs::write(
            &fake,
            "#!/usr/bin/env bash\ncat > /dev/null\necho 'curl: (6) Could not resolve host: discord.com' >&2\nexit 6\n",
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let prev = env::var_os("KLAW_CURL_BIN");
        env::set_var("KLAW_CURL_BIN", &fake);
        let client = DiscordClient { token: "t".into(), guild: "1".into(), channel: None };
        let err = client
            .call_detailed("GET", "/users/@me", None, Duration::from_secs(2))
            .unwrap_err();
        match prev {
            Some(v) => env::set_var("KLAW_CURL_BIN", v),
            None => env::remove_var("KLAW_CURL_BIN"),
        }
        assert!(err.retryable);
        assert!(err.message.contains("curl 종료 오류"), "msg={}", err.message);
        assert!(err.message.contains("Could not resolve host"), "msg={}", err.message);
        assert!(!err.message.contains("HTTP 0"), "msg={}", err.message);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_find_channel_duplicate_announcement_and_numeric_name_887() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_test_dir("channels");
        let fake = dir.join("curl");
        let body = r#"[{"id":"111","type":0,"name":"dup"},{"id":"112","type":0,"name":"dup"},{"id":"555","type":5,"name":"notice"},{"id":"777","type":0,"name":"123"},{"id":"888","type":2,"name":"voice"}]"#;
        fs::write(
            &fake,
            format!(
                "#!/usr/bin/env bash\ncat > /dev/null\nprintf '%s\\n' '{}'\nprintf '%s\\n' '200'\n",
                body
            ),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let prev = env::var_os("KLAW_CURL_BIN");
        env::set_var("KLAW_CURL_BIN", &fake);
        let client = DiscordClient { token: "t".into(), guild: "1".into(), channel: None };
        let dup = client.find_channel_id("dup").unwrap_err();
        let notice = client.find_channel_id("notice").unwrap();
        let numeric_name = client.find_channel_id("123").unwrap();
        let numeric_missing = client.find_channel_id("999").unwrap();
        let voice = client.find_channel_id("voice").unwrap_err();
        match prev {
            Some(v) => env::set_var("KLAW_CURL_BIN", v),
            None => env::remove_var("KLAW_CURL_BIN"),
        }
        assert!(dup.contains("여러 개") || dup.contains("하나를 고를 수 없음"), "dup={dup}");
        assert_eq!(notice, "555");
        assert_eq!(numeric_name, "777", "숫자 채널명은 ID 가 아니라 이름으로 먼저 찾아야 한다");
        assert_eq!(numeric_missing, "999");
        assert!(voice.contains("찾을 수 없"), "voice={voice}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_find_channel_numeric_id_falls_back_on_retryable_error_887() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_test_dir("chan429");
        // 길드 채널 목록 조회가 429(재시도 가능)·503 으로 실패해도 숫자 채널 ID 는 폴백한다.
        for (tag, code) in [("429", "429"), ("503", "503")] {
            let fake = dir.join(format!("curl-{tag}"));
            fs::write(
                &fake,
                format!(
                    "#!/usr/bin/env bash\ncat > /dev/null\nprintf '%s\\n' '{{\"message\":\"busy\"}}'\nprintf '%s\\n' '{code}'\n"
                ),
            )
            .unwrap();
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
            let prev = env::var_os("KLAW_CURL_BIN");
            env::set_var("KLAW_CURL_BIN", &fake);
            let client = DiscordClient { token: "t".into(), guild: "1".into(), channel: None };
            let numeric = client.find_channel_id("1234567890");
            let named = client.find_channel_id("notice");
            match prev {
                Some(v) => env::set_var("KLAW_CURL_BIN", v),
                None => env::remove_var("KLAW_CURL_BIN"),
            }
            assert_eq!(
                numeric.unwrap(),
                "1234567890",
                "HTTP {code} 에서도 숫자 채널 ID 로 폴백해야 한다"
            );
            assert!(named.is_err(), "이름 채널은 조회 실패를 그대로 드러내야 한다");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_notify_retries_429_then_succeeds_and_stops_on_400_887() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_test_dir("retry");
        let home = dir.join("home");
        fs::create_dir_all(home.join(".config/klaw")).unwrap();
        let count = dir.join("count");
        let fake = dir.join("curl");
        fs::write(
            &fake,
            format!(
                r#"#!/usr/bin/env bash
cat > /dev/null
n=0
if [ -f '{c}' ]; then n=$(cat '{c}'); fi
n=$((n+1))
printf '%s' "$n" > '{c}'
hdr=""
prev=""
for a in "$@"; do if [ "$prev" = "-D" ]; then hdr="$a"; fi; prev="$a"; done
if [ "$n" -eq 1 ]; then
  if [ -n "$hdr" ]; then printf 'HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\n\r\n' > "$hdr"; fi
  printf '%s\n' '{{"message":"rate limited","retry_after":0}}'
  printf '%s\n' '429'
else
  if [ -n "$hdr" ]; then printf 'HTTP/1.1 200 OK\r\n\r\n' > "$hdr"; fi
  printf '%s\n' '{{"id":"1"}}'
  printf '%s\n' '200'
fi
"#,
                c = count.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let prev_home = env::var_os("HOME");
        let prev_tok = env::var_os("DISCORD_BOT_TOKEN");
        let prev_guild = env::var_os("DISCORD_GUILD_ID");
        let prev_chan = env::var_os("CHANNEL");
        let prev_curl = env::var_os("KLAW_CURL_BIN");
        let prev_tmo = env::var_os("KLAW_DISCORD_TIMEOUT_MS");
        env::set_var("HOME", &home);
        env::set_var("DISCORD_BOT_TOKEN", "t");
        env::remove_var("DISCORD_GUILD_ID");
        env::remove_var("CHANNEL");
        env::set_var("KLAW_CURL_BIN", &fake);
        env::set_var("KLAW_DISCORD_TIMEOUT_MS", "2000");
        let mut cfg = BTreeMap::new();
        cfg.insert("CHANNEL".to_string(), "123".to_string());
        let res = notify_discord_until(
            &cfg,
            "제목",
            RED,
            &["본문".to_string()],
            Instant::now() + Duration::from_secs(5),
            3,
        );
        let attempts = fs::read_to_string(&count).unwrap_or_default();
        assert_eq!(res, NotifyResult::Posted { attempts: 2 }, "res={res:?}");
        assert_eq!(attempts.trim(), "2");

        // 400 은 재시도하지 않는다.
        let fake400 = dir.join("curl400");
        let count400 = dir.join("count400");
        fs::write(
            &fake400,
            format!(
                "#!/usr/bin/env bash\ncat > /dev/null\nprintf '1' >> '{}'\nprintf '%s\\n' '{{\"message\":\"bad\"}}'\nprintf '%s\\n' '400'\n",
                count400.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake400, fs::Permissions::from_mode(0o755)).unwrap();
        env::set_var("KLAW_CURL_BIN", &fake400);
        let res = notify_discord_until(
            &cfg,
            "제목",
            RED,
            &["본문".to_string()],
            Instant::now() + Duration::from_secs(5),
            3,
        );
        assert!(matches!(res, NotifyResult::Failed { attempts: 1, .. }), "res={res:?}");
        assert_eq!(fs::read_to_string(&count400).unwrap().len(), 1);

        for (k, v) in [
            ("HOME", prev_home),
            ("DISCORD_BOT_TOKEN", prev_tok),
            ("DISCORD_GUILD_ID", prev_guild),
            ("CHANNEL", prev_chan),
            ("KLAW_CURL_BIN", prev_curl),
            ("KLAW_DISCORD_TIMEOUT_MS", prev_tmo),
        ] {
            match v {
                Some(v) => env::set_var(k, v),
                None => env::remove_var(k),
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_discord_channel_resolution_env_cfg_and_file_887() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_test_dir("chanresolve");
        let home = dir.join("home");
        fs::create_dir_all(home.join(".config/klaw")).unwrap();
        fs::write(
            home.join(".config/klaw/discord.env"),
            "DISCORD_BOT_TOKEN=tok\nDISCORD_GUILD_ID=9\nCHANNEL=444\n",
        )
        .unwrap();
        let prev_home = env::var_os("HOME");
        let prev_tok = env::var_os("DISCORD_BOT_TOKEN");
        let prev_guild = env::var_os("DISCORD_GUILD_ID");
        let prev_chan = env::var_os("CHANNEL");
        env::set_var("HOME", &home);
        env::remove_var("DISCORD_BOT_TOKEN");
        env::remove_var("DISCORD_GUILD_ID");
        env::remove_var("CHANNEL");
        let mut cfg = BTreeMap::new();
        cfg.insert("CHANNEL".to_string(), "".to_string());
        let c = DiscordClient::from_cfg(&cfg).expect("file token");
        assert_eq!(c.channel_name(), "444", "빈 CHANNEL 은 discord.env 값을 지우면 안 된다");
        cfg.insert("CHANNEL".to_string(), "111".to_string());
        let c = DiscordClient::from_cfg(&cfg).expect("cfg channel");
        assert_eq!(c.channel_name(), "111");
        env::set_var("CHANNEL", "222");
        let c = DiscordClient::from_cfg(&cfg).expect("env channel");
        assert_eq!(c.channel_name(), "222", "환경 변수 CHANNEL 이 우선해야 한다");
        for (k, v) in [
            ("HOME", prev_home),
            ("DISCORD_BOT_TOKEN", prev_tok),
            ("DISCORD_GUILD_ID", prev_guild),
            ("CHANNEL", prev_chan),
        ] {
            match v {
                Some(v) => env::set_var(k, v),
                None => env::remove_var(k),
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

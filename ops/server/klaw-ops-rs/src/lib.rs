//! klaw-ops 공용 유틸리티 (무의존성 순수 std Rust).
//! env 설정 읽기, 최소 JSON 파서/직렬화, 시그널/flock 래퍼, Discord 알림(curl) 지원.

pub mod actions;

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

/// KEY=VAL 형식 설정 파일 파싱 (UTF-8 BOM, `export `, 짝 맞는 따옴표, 인라인 `#` 주석 처리, #702).
pub fn read_env_file(path: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return out;
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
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

/// 자식 프로세스 출력을 기다리는 기본 상한(초). `KLAW_CMD_TIMEOUT_SEC` 로 바꾼다.
///
/// `Command::output()` 은 시간 상한이 없어, 네트워크가 끊긴 `git fetch`·느린 `systemctl` 하나에
/// oneshot 유닛이 영원히 `activating` 에 남았다 (#805). 유닛의 `TimeoutStartSec` 이 마지막
/// 그물이지만, 프로그램도 스스로 끊어야 실패 이유가 남는다.
const CMD_TIMEOUT_DEFAULT_SECS: u64 = 120;

fn cmd_timeout() -> Duration {
    let secs = env::var("KLAW_CMD_TIMEOUT_SEC")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(CMD_TIMEOUT_DEFAULT_SECS);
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
fn is_invisible_char(c: char) -> bool {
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

pub fn parse_json(input: &str) -> Option<JVal> {
    let mut p = JsonParser {
        bytes: input.as_bytes(),
        pos: 0,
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
            b'[' => self.parse_arr(),
            b'{' => self.parse_obj(),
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

/// Discord REST 호출 (봇 토큰 + 길드 ID: 환경변수 또는 ~/.config/klaw/discord.env).
pub struct DiscordClient {
    pub token: String,
    pub guild: String,
}

impl DiscordClient {
    pub fn from_cfg(cfg: &BTreeMap<String, String>) -> Option<Self> {
        let mut token = non_empty_trimmed(env::var("DISCORD_BOT_TOKEN").ok())
            .or_else(|| non_empty_trimmed(cfg.get("DISCORD_BOT_TOKEN").cloned()))
            .unwrap_or_default();
        let mut guild = non_empty_trimmed(env::var("DISCORD_GUILD_ID").ok())
            .or_else(|| non_empty_trimmed(cfg.get("DISCORD_GUILD_ID").cloned()))
            .unwrap_or_default();
        if token.is_empty() || guild.is_empty() {
            for p in [
                home_dir().join(".config/klaw/discord.env"),
                home_dir().join(".config/klaw/discord-bot.env"),
                home_dir().join(".config/klaw/dcard.env"),
            ] {
                let m = read_env_file(&p);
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
            }
        }
        if token.is_empty() {
            return None;
        }
        Some(Self { token, guild })
    }

    pub fn call(&self, method: &str, path: &str, body: Option<&str>) -> Result<JVal, String> {
        let url = format!("https://discord.com/api/v10{path}");
        let curl_bin = non_empty_trimmed(env::var("KLAW_CURL_BIN").ok())
            .unwrap_or_else(|| "curl".to_string());
        let timeout_ms: u64 = env::var("KLAW_DISCORD_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DISCORD_DEFAULT_TIMEOUT_MS);
        let timeout = Duration::from_millis(timeout_ms);

        // 인증 헤더는 프로세스 인자(ps/cmdline)에 노출하지 않고 `-K -` stdin 파이프로만 전달한다 (#702).
        let mut cmd = Command::new(&curl_bin);
        cmd.args([
            "-sS",
            "--connect-timeout",
            "10",
            "--max-time",
            "20",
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
        if let Some(b) = body {
            cmd.args(["-d", b]);
        }
        cmd.arg(&url);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("curl 실행 실패: {e}"))?;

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
            return Err("curl stdout 파이프 생성 실패".to_string());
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

        let Some(st) = wait_child_with_timeout(&mut child, timeout) else {
            return Err(format!("curl 시간 초과 ({timeout_ms}ms)"));
        };
        let out_bytes = out_rx
            .recv_timeout(Duration::from_millis(200))
            .map_err(|_| "curl 응답 읽기 시간 초과".to_string())?;
        if out_bytes.len() > DISCORD_MAX_RESP_BYTES {
            return Err("Discord 응답 크기 상한 초과".to_string());
        }
        let err_bytes = err_rx.recv_timeout(Duration::from_millis(100)).unwrap_or_default();
        if !st.success() && out_bytes.is_empty() {
            let err_snip: String = String::from_utf8_lossy(&err_bytes).trim().chars().take(200).collect();
            return Err(format!("curl 종료 오류({st}): {err_snip}"));
        }

        let text = String::from_utf8_lossy(&out_bytes);
        let trimmed = text.trim_end_matches(['\r', '\n']);
        let (resp, code_str) = trimmed.rsplit_once('\n').unwrap_or((trimmed, "0"));
        let code: u16 = code_str.trim().parse().unwrap_or(0);
        if code >= 400 || code == 0 {
            let snip: String = resp.chars().take(200).collect();
            return Err(format!("HTTP {code}: {snip}"));
        }
        if resp.trim().is_empty() {
            return Ok(JVal::Null);
        }
        parse_json(resp).ok_or_else(|| {
            let snip: String = resp.chars().take(120).collect();
            format!("JSON 파싱 실패: {snip}")
        })
    }

    pub fn find_channel_id(&self, chan_name: &str) -> Result<String, String> {
        let chan_name = chan_name.trim();
        if chan_name.is_empty() {
            return Err("채널 이름이 비어 있음".to_string());
        }
        if chan_name.chars().all(|c| c.is_ascii_digit()) {
            return Ok(chan_name.to_string());
        }
        let guild = self.guild.trim();
        if guild.is_empty() {
            return Err(format!(
                "DISCORD_GUILD_ID가 비어 있어 채널 '{chan_name}'을 조회할 수 없음"
            ));
        }
        let chans = self.call("GET", &format!("/guilds/{guild}/channels"), None)?;
        if let Some(arr) = chans.as_arr() {
            for c in arr {
                if c.get("type").and_then(JVal::as_i64) == Some(0)
                    && c.get("name").and_then(JVal::as_str) == Some(chan_name)
                {
                    if let Some(id) = c.get("id").and_then(JVal::as_str) {
                        return Ok(id.to_string());
                    }
                }
            }
        }
        Err(format!("채널 '{chan_name}' 을 찾을 수 없음"))
    }

    pub fn send_embed(&self, chan_name: &str, title: &str, color: u32, desc: &str) -> Result<(), String> {
        let cid = self.find_channel_id(chan_name)?;
        let safe_title: String = title.chars().take(DISCORD_MAX_TITLE_CHARS).collect();
        let safe_desc = fit_embed_desc(desc, DISCORD_MAX_DESC_CHARS);
        let payload = format!(
            "{{\"embeds\":[{{\"title\":{},\"color\":{},\"description\":{}}}],\"allowed_mentions\":{{\"parse\":[]}}}}",
            json_escape(&safe_title),
            color,
            json_escape(&safe_desc)
        );
        self.call("POST", &format!("/channels/{cid}/messages"), Some(&payload))?;
        Ok(())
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
    let chan = cfg.get("CHANNEL").map(String::as_str).unwrap_or("builds");
    let desc = lines.join("\n");
    match client.send_embed(chan, title, color, &desc) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("klaw-ops: Discord 보고 실패: {e}");
            false
        }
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
}

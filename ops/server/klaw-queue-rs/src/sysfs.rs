//! Linux OS-Wide 리소스 텔레메트리, cgroup v2 제어, 파일 잠금(flock) 및 시그널 FFI.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LOCK_SH: i32 = 1;
pub const LOCK_EX: i32 = 2;
pub const LOCK_NB: i32 = 4;

const F_GETFD: i32 = 1;
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;

pub const SIGHUP: i32 = 1;
pub const SIGINT: i32 = 2;
pub const SIGTERM: i32 = 15;

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn umask(mask: u32) -> u32;
    fn getuid() -> u32;
    fn getpid() -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    fn inotify_init1(flags: i32) -> i32;
    fn inotify_add_watch(fd: i32, pathname: *const i8, mask: u32) -> i32;
    fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
    fn read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
    fn close(fd: i32) -> i32;
    fn sysconf(name: i32) -> i64;
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const IN_NONBLOCK: i32 = 0o4000;
const IN_CLOEXEC: i32 = 0o2000000;
const IN_CLOSE_WRITE: u32 = 0x0000_0008;
const IN_MOVED_TO: u32 = 0x0000_0080;
const IN_CREATE: u32 = 0x0000_0100;
const POLLIN: i16 = 0x0001;

/// Linux inotify 기반 디렉터리 이벤트 감시기 (#243).
pub struct InotifyWatcher {
    fd: i32,
}

impl InotifyWatcher {
    pub fn new(dir: &Path) -> Option<Self> {
        let cstr = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).ok()?;
        let fd = unsafe { inotify_init1(IN_NONBLOCK | IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let wd = unsafe {
            inotify_add_watch(
                fd,
                cstr.as_ptr(),
                IN_CLOSE_WRITE | IN_MOVED_TO | IN_CREATE,
            )
        };
        if wd < 0 {
            unsafe {
                close(fd);
            }
            return None;
        }
        Some(Self { fd })
    }

    pub fn wait_ms(&self, timeout_ms: i32) -> bool {
        let mut pfd = PollFd {
            fd: self.fd,
            events: POLLIN,
            revents: 0,
        };
        let n = unsafe { poll(&mut pfd as *mut PollFd, 1, timeout_ms) };
        if n > 0 && (pfd.revents & POLLIN) != 0 {
            let mut buf = [0u8; 4096];
            loop {
                let r = unsafe { read(self.fd, buf.as_mut_ptr() as *mut std::ffi::c_void, buf.len()) };
                if r <= 0 {
                    break;
                }
            }
            true
        } else {
            false
        }
    }
}

impl Drop for InotifyWatcher {
    fn drop(&mut self) {
        unsafe {
            close(self.fd);
        }
    }
}

static RECEIVED_SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn handle_term_signal(sig: i32) {
    RECEIVED_SIGNAL.store(sig, Ordering::SeqCst);
}

pub fn install_signal_handlers() {
    unsafe {
        signal(SIGTERM, handle_term_signal);
        signal(SIGHUP, handle_term_signal);
        signal(SIGINT, handle_term_signal);
    }
}

pub fn received_signal() -> Option<i32> {
    let s = RECEIVED_SIGNAL.load(Ordering::SeqCst);
    if s != 0 {
        Some(s)
    } else {
        None
    }
}

pub fn set_umask(mask: u32) {
    unsafe {
        umask(mask);
    }
}

pub fn current_uid() -> u32 {
    unsafe { getuid() }
}

pub fn current_pid() -> u32 {
    unsafe { getpid() as u32 }
}

pub fn send_signal(pid: u32, sig: i32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    unsafe { kill(pid as i32, sig) == 0 }
}

pub fn current_user() -> String {
    if let Ok(u) = std::env::var("USER") {
        if !u.is_empty() {
            return u;
        }
    }
    let uid_str = current_uid().to_string();
    if let Ok(passwd) = fs::read_to_string("/etc/passwd") {
        for line in passwd.lines() {
            let mut parts = line.split(':');
            let name = parts.next().unwrap_or("");
            let _pw = parts.next();
            let uid = parts.next().unwrap_or("");
            if uid == uid_str && !name.is_empty() {
                return name.to_string();
            }
        }
    }
    uid_str
}

/// `EINTR` 로 중단된 호출을 다시 시도한다. 큐 프로세스는 SIGTERM/SIGHUP/SIGINT 핸들러를
/// 설치하므로 잠금을 기다리는 동안 신호가 오면 flock 이 EINTR 로 실패할 수 있다 (#911).
fn retry_eintr<T, F: FnMut() -> std::io::Result<T>>(mut f: F) -> std::io::Result<T> {
    loop {
        match f() {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

pub fn flock_blocking(file: &File, how: i32) -> std::io::Result<()> {
    retry_eintr(|| {
        if unsafe { flock(file.as_raw_fd(), how) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    })
}

pub fn try_flock(file: &File, how: i32) -> bool {
    retry_eintr(|| {
        if unsafe { flock(file.as_raw_fd(), how | LOCK_NB) } == 0 {
            Ok(true)
        } else {
            Err(std::io::Error::last_os_error())
        }
    })
    .unwrap_or(false)
}

#[cfg(test)]
mod flock_tests {
    use super::*;

    #[test]
    fn retry_eintr_retries_interrupted_and_preserves_result() {
        let mut calls = 0;
        let got = retry_eintr(|| {
            calls += 1;
            if calls < 3 {
                Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
            } else {
                Ok(7)
            }
        })
        .unwrap();
        assert_eq!(got, 7);
        assert_eq!(calls, 3);
        let mut calls = 0;
        let err = retry_eintr::<(), _>(|| {
            calls += 1;
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        })
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }
}

pub fn clear_cloexec(file: &File) {
    let fd = file.as_raw_fd();
    unsafe {
        let flags = fcntl(fd, F_GETFD);
        if flags >= 0 {
            fcntl(fd, F_SETFD, flags & !FD_CLOEXEC);
        }
    }
}

pub fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub fn proc_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{}", pid)).is_dir()
}

pub fn cpu_count() -> f64 {
    std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(4.0)
}

pub fn page_size_bytes() -> u64 {
    // _SC_PAGESIZE == 30 (Linux)
    let v = unsafe { sysconf(30) };
    if v > 0 {
        v as u64
    } else {
        4096
    }
}

pub fn read_vmstat_pswpin() -> u64 {
    let Ok(text) = fs::read_to_string("/proc/vmstat") else {
        return 0;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("pswpin ") {
            if let Ok(n) = rest.trim().parse::<u64>() {
                return n;
            }
        }
    }
    0
}

pub fn meminfo(key: &str) -> u64 {
    let Ok(text) = fs::read_to_string("/proc/meminfo") else {
        return 0;
    };
    let prefix = format!("{}:", key);
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(&prefix) {
            if let Some(num) = rest.split_whitespace().next() {
                if let Ok(kb) = num.parse::<u64>() {
                    return kb.saturating_mul(1024);
                }
            }
        }
    }
    0
}

#[derive(Debug, Clone, Default)]
pub struct MemTelemetry {
    pub total: u64,
    pub available: u64,
    pub used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub cached: u64,
}

pub fn read_mem_telemetry() -> MemTelemetry {
    let total = meminfo("MemTotal");
    let available = meminfo("MemAvailable");
    let swap_total = meminfo("SwapTotal");
    let swap_free = meminfo("SwapFree");
    let cached = meminfo("Cached");
    MemTelemetry {
        total,
        available,
        used: total.saturating_sub(available),
        swap_total,
        swap_used: swap_total.saturating_sub(swap_free),
        cached,
    }
}

#[derive(Debug, Clone, Default)]
pub struct PsiTelemetry {
    pub cpu_some10: f64,
    pub cpu_some60: f64,
    pub mem_some10: f64,
    pub mem_full10: f64,
    pub io_some10: f64,
    pub io_full10: f64,
}

fn parse_psi_line(text: &str, kind: &str, field: &str) -> f64 {
    for line in text.lines() {
        if line.starts_with(kind) {
            for tok in line.split_whitespace().skip(1) {
                if let Some(val) = tok.strip_prefix(&format!("{}=", field)) {
                    if let Ok(v) = val.parse::<f64>() {
                        return v;
                    }
                }
            }
        }
    }
    0.0
}

pub fn read_psi() -> PsiTelemetry {
    let mut out = PsiTelemetry::default();
    if let Ok(t) = fs::read_to_string("/proc/pressure/cpu") {
        out.cpu_some10 = parse_psi_line(&t, "some", "avg10");
        out.cpu_some60 = parse_psi_line(&t, "some", "avg60");
    }
    if let Ok(t) = fs::read_to_string("/proc/pressure/memory") {
        out.mem_some10 = parse_psi_line(&t, "some", "avg10");
        out.mem_full10 = parse_psi_line(&t, "full", "avg10");
    }
    if let Ok(t) = fs::read_to_string("/proc/pressure/io") {
        out.io_some10 = parse_psi_line(&t, "some", "avg10");
        out.io_full10 = parse_psi_line(&t, "full", "avg10");
    }
    out
}

pub fn read_loadavg() -> (f64, f64, f64) {
    let Ok(t) = fs::read_to_string("/proc/loadavg") else {
        return (0.0, 0.0, 0.0);
    };
    let mut it = t.split_whitespace();
    let l1 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let l5 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let l15 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    (l1, l5, l15)
}

#[derive(Debug, Clone, Default)]
pub struct DiskTelemetry {
    pub mount: String,
    pub total: u64,
    pub used: u64,
    pub avail: u64,
    pub pct: f64,
}

pub fn read_disk(path: &str) -> Option<DiskTelemetry> {
    let out = Command::new("df")
        .args(["-B1", "--output=size,used,avail,target", path])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    let total: u64 = parts[0].parse().ok()?;
    let used: u64 = parts[1].parse().ok()?;
    let avail: u64 = parts[2].parse().ok()?;
    let mount = parts[3..].join(" ");
    let pct = if total > 0 {
        (used as f64) * 100.0 / (total as f64)
    } else {
        0.0
    };
    Some(DiskTelemetry {
        mount,
        total,
        used,
        avail,
        pct,
    })
}

#[derive(Debug, Clone, Default)]
pub struct CgroupUsage {
    pub anon_mem: u64,
    pub cpu_sec: f64,
    pub file_mapped: u64,
    pub file_cache: u64,
    pub high_events: u64,
    pub frozen: bool,
}

pub fn find_scope_cgroup_dir(pid: u32, scope: &str) -> Option<PathBuf> {
    if let Ok(cg) = fs::read_to_string(format!("/proc/{}/cgroup", pid)) {
        let rel = cg.trim().rsplit("::").next().unwrap_or("");
        if rel.ends_with(scope) {
            let p = PathBuf::from(format!("/sys/fs/cgroup{}", rel));
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    let root = Path::new("/sys/fs/cgroup/user.slice");
    let entries = fs::read_dir(root).ok()?;
    for e in entries.flatten() {
        let user_dir = e.path();
        if let Ok(sub) = fs::read_dir(&user_dir) {
            for se in sub.flatten() {
                let candidate = se.path().join("klawqueue.slice").join(scope);
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn parse_kv_file(path: &Path) -> BTreeMap<String, u64> {
    let mut map = BTreeMap::new();
    if let Ok(text) = fs::read_to_string(path) {
        for line in text.lines() {
            let mut it = line.split_whitespace();
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                if let Ok(n) = v.parse::<u64>() {
                    map.insert(k.to_string(), n);
                }
            }
        }
    }
    map
}

pub fn cgroup_usage(pid: u32, scope: &str) -> Option<CgroupUsage> {
    let dir = find_scope_cgroup_dir(pid, scope)?;
    let mem = parse_kv_file(&dir.join("memory.stat"));
    let cpu = parse_kv_file(&dir.join("cpu.stat"));
    let events = parse_kv_file(&dir.join("memory.events"));
    let frozen = fs::read_to_string(dir.join("cgroup.freeze"))
        .map(|s| s.trim() == "1")
        .unwrap_or(false);
    let anon_mem = mem.get("anon").copied().unwrap_or(0)
        + mem.get("shmem").copied().unwrap_or(0)
        + mem.get("kernel").copied().unwrap_or(0);
    let cpu_sec = cpu.get("usage_usec").copied().unwrap_or(0) as f64 / 1e6;
    let file_mapped = mem.get("file_mapped").copied().unwrap_or(0);
    let file_cache = mem.get("file").copied().unwrap_or(0);
    let high_events = events.get("high").copied().unwrap_or(0);
    Some(CgroupUsage {
        anon_mem,
        cpu_sec,
        file_mapped,
        file_cache,
        high_events,
        frozen,
    })
}

pub fn cgroup_set_freeze(pid: u32, scope: &str, freeze: bool) -> bool {
    let Some(dir) = find_scope_cgroup_dir(pid, scope) else {
        return false;
    };
    fs::write(dir.join("cgroup.freeze"), if freeze { "1" } else { "0" }).is_ok()
}

/// cgroup v2 `memory.reclaim` 으로 파일 캐시 등 회수 가능 메모리의 선제 회수를 시도한다(지원·권한 없으면 false).
pub fn cgroup_try_reclaim(pid: u32, scope: &str, bytes: u64) -> bool {
    if bytes == 0 {
        return false;
    }
    let Some(dir) = find_scope_cgroup_dir(pid, scope) else {
        return false;
    };
    fs::write(dir.join("memory.reclaim"), bytes.to_string()).is_ok()
}

pub fn user_systemd_available() -> bool {
    Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn systemctl_set_property(unit: &str, props: &[String]) {
    let mut cmd = Command::new("systemctl");
    cmd.args(["--user", "set-property", "--runtime", unit]);
    for p in props {
        cmd.arg(p);
    }
    let _ = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn set_memory_high(scope: &str, high: Option<u64>) {
    let val = match high {
        Some(v) => format!("MemoryHigh={}", v),
        None => "MemoryHigh=infinity".to_string(),
    };
    systemctl_set_property(scope, &[val]);
}

pub fn set_cpu_io_weight(scope: &str, cpu_weight: u32, io_weight: u32) {
    systemctl_set_property(
        scope,
        &[
            format!("CPUWeight={}", cpu_weight.clamp(1, 10000)),
            format!("IOWeight={}", io_weight.clamp(1, 10000)),
        ],
    );
}

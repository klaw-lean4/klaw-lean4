//! OS 추상화 계층(Unix `flock`/`statvfs`/`/dev/urandom` 및 Windows Win32/HIP/CUDA FFI).

use std::fs::{self, OpenOptions};
use std::path::Path;

/// 심볼릭 링크(Windows 재분석 지점)를 따라가지 않고 파일을 연다 (#890).
///
/// - Unix: `O_NOFOLLOW`를 붙인다. 자리에 링크가 있으면 `ELOOP`로 실패한다.
/// - Windows: 열기 전에 링크인지 확인해 거부하고, `FILE_FLAG_OPEN_REPARSE_POINT`로
///   연 뒤에도 핸들이 가리키는 대상이 링크인지 다시 확인한다. 검사와 열기 사이에
///   링크로 바뀌어도 링크 대상을 읽거나 쓰지 않는다.
///
/// 링크 자리에 파일을 새로 만들고 싶은 호출자는 오류를 받은 뒤 링크 자체만 지우고
/// 다시 호출한다(링크 대상은 건드리지 않는다).
pub fn open_no_follow(path: &Path, opts: &mut OpenOptions) -> std::io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW).open(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        if let Ok(md) = fs::symlink_metadata(path) {
            if md.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("symbolic link not allowed: {}", path.display()),
                ));
            }
        }
        let file = opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
        if file.metadata()?.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("symbolic link not allowed: {}", path.display()),
            ));
        }
        Ok(file)
    }
}

/// 파일 권한 비트(`& 0o777`)를 읽는다 (#890).
///
/// Windows에는 Unix 권한 비트가 없어 읽기 전용 여부로만 근사한다(읽기 전용 `0o444`,
/// 그 외 `0o644`). 실행 비트는 Windows에서 표현할 수 없으므로, 실행 파일이 든 트리의
/// 매니페스트 해시는 Unix에서 만든 것과 달라진다. 그 차이를 숨기지 않고 여기서 드러낸다.
pub fn file_mode(md: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        md.permissions().mode() & 0o777
    }
    #[cfg(windows)]
    {
        if md.permissions().readonly() {
            0o444
        } else {
            0o644
        }
    }
}

/// 파일 권한 비트(`& 0o777`)를 적용한다 (#890).
///
/// Windows에서는 쓰기 비트가 하나도 없을 때만 읽기 전용으로 만들고, 그 외에는 읽기
/// 전용을 푼다. 실행 비트는 표현할 수 없어 버린다([`file_mode`]의 한계와 같다).
pub fn set_file_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777))
    }
    #[cfg(windows)]
    {
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_readonly(mode & 0o222 == 0);
        fs::set_permissions(path, perms)
    }
}

/// OS 암호학적 난수 생성기로 버퍼를 채운다.
pub fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    if buf.is_empty() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::sync::{Mutex, OnceLock};
        static URANDOM: OnceLock<Mutex<fs::File>> = OnceLock::new();
        if let Some(lock) = URANDOM.get() {
            let mut f = lock.lock().map_err(|_| "urandom mutex poisoned".to_string())?;
            f.read_exact(buf)
                .map_err(|e| format!("read /dev/urandom failed: {e}"))?;
        } else {
            let mut f = fs::File::open("/dev/urandom")
                .map_err(|e| format!("open /dev/urandom failed: {e}"))?;
            f.read_exact(buf)
                .map_err(|e| format!("read /dev/urandom failed: {e}"))?;
            let _ = URANDOM.set(Mutex::new(f));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut core::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        for chunk in buf.chunks_mut(u32::MAX as usize) {
            let status = unsafe {
                BCryptGenRandom(
                    std::ptr::null_mut(),
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
                )
            };
            if status < 0 {
                return Err(format!("BCryptGenRandom failed: NTSTATUS 0x{status:08x}"));
            }
        }
        Ok(())
    }
}

/// 프로세스 간 배타적 파일 잠금 가드(Drop 시 자동 해제).
pub struct ExclusiveFileLock {
    file: fs::File,
}

#[cfg(windows)]
#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    h_event: *mut core::ffi::c_void,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LockFileEx(
        h_file: *mut core::ffi::c_void,
        dw_flags: u32,
        dw_reserved: u32,
        n_number_of_bytes_to_lock_low: u32,
        n_number_of_bytes_to_lock_high: u32,
        lp_overlapped: *mut Overlapped,
    ) -> i32;
    fn UnlockFileEx(
        h_file: *mut core::ffi::c_void,
        dw_reserved: u32,
        n_number_of_bytes_to_unlock_low: u32,
        n_number_of_bytes_to_unlock_high: u32,
        lp_overlapped: *mut Overlapped,
    ) -> i32;
}

impl ExclusiveFileLock {
    pub fn acquire(path: &Path) -> Result<Self, String> {
        // 잠금 파일 자리에 링크가 있으면 링크 대상을 잠그지 않고 실패한다 (#890).
        let file = open_no_follow(
            path,
            OpenOptions::new().create(true).read(true).write(true),
        )
        .map_err(|e| e.to_string())?;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc != 0 {
                return Err(format!(
                    "flock LOCK_EX failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
            let mut ov = Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: std::ptr::null_mut(),
            };
            let ok = unsafe {
                LockFileEx(
                    file.as_raw_handle(),
                    LOCKFILE_EXCLUSIVE_LOCK,
                    0,
                    u32::MAX,
                    u32::MAX,
                    &mut ov,
                )
            };
            if ok == 0 {
                return Err(format!(
                    "LockFileEx failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        Ok(Self { file })
    }

    pub fn try_acquire_nonblocking(path: &Path) -> Result<Option<Self>, String> {
        // 잠금 파일 자리에 링크가 있으면 링크 대상을 잠그지 않고 실패한다 (#890).
        let file = open_no_follow(
            path,
            OpenOptions::new().create(true).read(true).write(true),
        )
        .map_err(|e| e.to_string())?;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                    || err.raw_os_error() == Some(libc::EAGAIN)
                {
                    return Ok(None);
                }
                return Err(format!("flock LOCK_EX|LOCK_NB failed: {err}"));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
            const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
            const ERROR_LOCK_VIOLATION: i32 = 33;
            let mut ov = Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: std::ptr::null_mut(),
            };
            let ok = unsafe {
                LockFileEx(
                    file.as_raw_handle(),
                    LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                    0,
                    u32::MAX,
                    u32::MAX,
                    &mut ov,
                )
            };
            if ok == 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
                    return Ok(None);
                }
                return Err(format!("LockFileEx(nonblocking) failed: {err}"));
            }
        }
        Ok(Some(Self { file }))
    }
}

impl Drop for ExclusiveFileLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            let mut ov = Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: std::ptr::null_mut(),
            };
            unsafe {
                UnlockFileEx(self.file.as_raw_handle(), 0, u32::MAX, u32::MAX, &mut ov);
            }
        }
    }
}

/// 지정 경로가 속한 파일시스템의 가용 디스크 용량(GiB)을 반환한다.
pub fn disk_free_gb(path: &Path) -> f64 {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut target = abs.ancestors().find(|p| p.exists()).unwrap_or(&abs);
    if target.is_file() {
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            target = parent;
        }
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        let Ok(cpath) = CString::new(target.to_string_lossy().as_bytes()) else {
            return 0.0;
        };
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
        if rc != 0 {
            return 0.0;
        }
        let avail = (stat.f_bavail as f64) * (stat.f_frsize as f64);
        avail / (1024.0 * 1024.0 * 1024.0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                lp_directory_name: *const u16,
                lp_free_bytes_available_to_caller: *mut u64,
                lp_total_number_of_bytes: *mut u64,
                lp_total_number_of_free_bytes: *mut u64,
            ) -> i32;
        }
        let mut wide: Vec<u16> = target.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut free_avail: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_avail,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return 0.0;
        }
        (free_avail as f64) / (1024.0 * 1024.0 * 1024.0)
    }
}

/// Windows HIP/CUDA FFI 및 OS GPU 프로브 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeGpuProbe {
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub backend: &'static str,
    pub name: Option<String>,
}

/// `/proc/stat`의 `cpu ...` 첫 줄에서 `(total_jiffies, idle_jiffies)`를 파싱한다.
pub fn parse_proc_stat_cpu_line(line: &str) -> Option<(u64, u64)> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "cpu" {
        return None;
    }
    let vals: Vec<u64> = parts.filter_map(|s| s.parse::<u64>().ok()).collect();
    if vals.len() < 4 {
        return None;
    }
    let idle = vals[3].saturating_add(vals.get(4).copied().unwrap_or(0));
    let total: u64 = vals.iter().copied().sum();
    if total == 0 {
        return None;
    }
    Some((total, idle))
}

/// Windows `Get-CimInstance Win32_VideoController` 출력(`Name|AdapterRAM`)에서
/// 가상 디스플레이 어댑터를 제외하고 대표 GPU 이름과 VRAM(MB)을 선택한다.
/// 이름과 어댑터 RAM(MB)을 돌려준다. RAM을 읽지 못한 어댑터는 `None`으로
/// 표시해 측정된 `0`과 섞지 않는다(#741).
pub fn parse_windows_video_controller_lines(text: &str) -> Option<(String, Option<u64>)> {
    let mut best: Option<(i32, String, u64)> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let (name_raw, ram_raw) = line.split_once('|').unwrap_or((line, ""));
        let name = name_raw.trim();
        if name.is_empty() {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if lower.contains("virtual")
            || lower.contains("microsoft basic")
            || lower.contains("remote display")
            || lower.contains("vnc")
            || lower.contains("parsec")
            || lower.contains("sudomaker")
            || lower.contains("iddcx")
        {
            continue;
        }
        let ram_bytes: u64 = ram_raw.trim().parse().unwrap_or(0);
        let ram_mb = ram_bytes / (1024 * 1024);
        // 외장 GPU(NVIDIA / AMD Radeon RX/PRO / Intel Arc) 우선, 그 다음 VRAM 크기 순
        let mut score: i32 = 0;
        if lower.contains("nvidia") || lower.contains("geforce") || lower.contains("rtx") || lower.contains("quadro") || lower.contains("tesla") {
            score += 100;
        } else if lower.contains("radeon rx") || lower.contains("radeon pro") || lower.contains("instinct") || lower.contains("intel(r) arc") {
            score += 90;
        } else if lower.contains("amd radeon(tm) graphics") || lower.contains("uhd graphics") || lower.contains("iris") {
            score += 10;
        } else {
            score += 30;
        }
        if ram_mb >= 2048 {
            score += 20;
        }
        let replace = match &best {
            None => true,
            Some((best_score, _, best_ram)) => (score, ram_mb) > (*best_score, *best_ram),
        };
        if replace {
            best = Some((score, name.to_string(), ram_mb));
        }
    }
    best.map(|(_, name, ram_mb)| (name, (ram_mb > 0).then_some(ram_mb)))
}

/// Linux `lspci` 출력에서 VGA / 3D / Display 컨트롤러 이름을 추출한다.
pub fn parse_lspci_gpu_name(text: &str) -> Option<String> {
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if !(lower.contains("vga compatible controller")
            || lower.contains("3d controller")
            || lower.contains("display controller"))
        {
            continue;
        }
        if let Some((_, rest)) = line.split_once(": ") {
            let clean = rest
                .split(" (rev ")
                .next()
                .unwrap_or(rest)
                .trim();
            let cl = clean.to_ascii_lowercase();
            if cl.contains("hyper-v")
                || cl.contains("virtual")
                || cl.contains("virtio")
                || cl.contains("bochs")
                || cl.contains("qxl")
                || cl.contains("cirrus")
                || cl.contains("vmware")
                || cl.contains("aspeed")
                || cl.contains("matrox")
                || cl.contains("llvmpipe")
                || cl.contains("microsoft basic")
            {
                continue;
            }
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// 현재 호스트의 CPU 사용률(0.0 ~ 100.0%)을 측정한다.
pub fn cpu_usage_pct() -> f64 {
    #[cfg(unix)]
    {
        if let Ok(s1) = fs::read_to_string("/proc/stat") {
            if let Some((t1, i1)) = s1.lines().next().and_then(parse_proc_stat_cpu_line) {
                std::thread::sleep(std::time::Duration::from_millis(120));
                if let Ok(s2) = fs::read_to_string("/proc/stat") {
                    if let Some((t2, i2)) = s2.lines().next().and_then(parse_proc_stat_cpu_line) {
                        let dt = t2.saturating_sub(t1);
                        let di = i2.saturating_sub(i1);
                        if dt > 0 {
                            let pct = ((dt.saturating_sub(di)) as f64 / (dt as f64)) * 100.0;
                            return (pct.clamp(0.0, 100.0) * 10.0).round() / 10.0;
                        }
                    }
                }
            }
        }
        if let Ok(load) = fs::read_to_string("/proc/loadavg") {
            if let Some(one_min) = load.split_whitespace().next().and_then(|s| s.parse::<f64>().ok()) {
                let cpus = std::thread::available_parallelism()
                    .map(|n| n.get() as f64)
                    .unwrap_or(1.0)
                    .max(1.0);
                let pct = (one_min / cpus) * 100.0;
                return (pct.clamp(0.0, 100.0) * 10.0).round() / 10.0;
            }
        }
        0.0
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        impl FileTime {
            fn to_u64(self) -> u64 {
                ((self.high as u64) << 32) | (self.low as u64)
            }
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetSystemTimes(
                lp_idle_time: *mut FileTime,
                lp_kernel_time: *mut FileTime,
                lp_user_time: *mut FileTime,
            ) -> i32;
        }
        let sample = || -> Option<(u64, u64, u64)> {
            let mut idle = FileTime { low: 0, high: 0 };
            let mut kernel = FileTime { low: 0, high: 0 };
            let mut user = FileTime { low: 0, high: 0 };
            let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
            if ok == 0 {
                None
            } else {
                Some((idle.to_u64(), kernel.to_u64(), user.to_u64()))
            }
        };
        if let Some((i1, k1, u1)) = sample() {
            std::thread::sleep(std::time::Duration::from_millis(120));
            if let Some((i2, k2, u2)) = sample() {
                let di = i2.saturating_sub(i1);
                let dk = k2.saturating_sub(k1);
                let du = u2.saturating_sub(u1);
                let total = dk.saturating_add(du);
                if total > 0 {
                    let busy = total.saturating_sub(di);
                    let pct = (busy as f64 / total as f64) * 100.0;
                    return (pct.clamp(0.0, 100.0) * 10.0).round() / 10.0;
                }
            }
        }
        if let Ok(out) = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-CimInstance Win32_Processor | Measure-Object -Property LoadPercentage -Average).Average",
            ])
            .output()
        {
            if out.status.success() {
                if let Ok(v) = String::from_utf8_lossy(&out.stdout).trim().parse::<f64>() {
                    return (v.clamp(0.0, 100.0) * 10.0).round() / 10.0;
                }
            }
        }
        0.0
    }
}

/// OS 어댑터 쿼리(Windows `Win32_VideoController`, Linux `lspci`)로 GPU 모델명과 VRAM(MB)을 조회한다.
/// Linux `lspci`는 이름만 주므로 VRAM은 `None`(미상)이다. 측정된 `0`으로 뭉개지 않는다(#741).
pub fn probe_os_gpu_adapter() -> Option<(String, Option<u64>)> {
    #[cfg(windows)]
    {
        if let Ok(out) = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_VideoController | ForEach-Object { \"$($_.Name)|$($_.AdapterRAM)\" }",
            ])
            .output()
        {
            if out.status.success() {
                if let Some(found) =
                    parse_windows_video_controller_lines(&String::from_utf8_lossy(&out.stdout))
                {
                    return Some(found);
                }
            }
        }
        None
    }
    #[cfg(unix)]
    {
        if let Ok(out) = std::process::Command::new("lspci").output() {
            if out.status.success() {
                if let Some(name) = parse_lspci_gpu_name(&String::from_utf8_lossy(&out.stdout)) {
                    return Some((name, None));
                }
            }
        }
        None
    }
}

/// Windows 환경에서 AMD ROCm HIP (`amdhip64_*.dll`) 또는 NVIDIA CUDA (`nvcuda.dll`)의
/// 디바이스 가용/전체 VRAM(바이트), 백엔드, 디바이스 이름을 동적 FFI로 조회한다.
#[cfg(windows)]
pub fn probe_windows_hip_or_cuda_detailed() -> Option<NativeGpuProbe> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::OnceLock;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExW(
            lp_lib_file_name: *const u16,
            h_file: *mut core::ffi::c_void,
            dw_flags: u32,
        ) -> *mut core::ffi::c_void;
        fn GetProcAddress(
            h_module: *mut core::ffi::c_void,
            lp_proc_name: *const u8,
        ) -> *mut core::ffi::c_void;
    }

    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

    fn load_dll(path_or_name: &std::ffi::OsStr, altered: bool) -> *mut core::ffi::c_void {
        let mut wide: Vec<u16> = path_or_name.encode_wide().collect();
        wide.push(0);
        let flags = if altered { LOAD_WITH_ALTERED_SEARCH_PATH } else { 0 };
        unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) }
    }

    // HIP 런타임 스레드 언로드 방지를 위해 모듈 핸들을 프로세스 수명 동안 유지한다.
    static HIP_MOD: OnceLock<Option<usize>> = OnceLock::new();
    let hip_handle = *HIP_MOD.get_or_init(|| {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for env_key in ["HIP_PATH", "ROCM_PATH"] {
            if let Ok(val) = std::env::var(env_key) {
                let p = PathBuf::from(val.trim()).join("bin");
                if p.is_dir() {
                    dirs.push(p);
                }
            }
        }
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        let rocm_root = PathBuf::from(pf).join("AMD").join("ROCm");
        if let Ok(rd) = fs::read_dir(&rocm_root) {
            let mut vers: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("bin")).collect();
            vers.sort();
            vers.reverse();
            for b in vers {
                if b.is_dir() {
                    dirs.push(b);
                }
            }
        }
        let dll_names = ["amdhip64_7.dll", "amdhip64_6.dll", "amdhip64.dll"];
        for dir in dirs {
            for name in dll_names {
                let cand = dir.join(name);
                if cand.is_file() {
                    let h = load_dll(cand.as_os_str(), true);
                    if !h.is_null() {
                        return Some(h as usize);
                    }
                }
            }
        }
        for name in dll_names {
            let h = load_dll(std::ffi::OsStr::new(name), false);
            if !h.is_null() {
                return Some(h as usize);
            }
        }
        None
    });

    if let Some(h_addr) = hip_handle {
        let h = h_addr as *mut core::ffi::c_void;
        let p_init = unsafe { GetProcAddress(h, b"hipInit\0".as_ptr()) };
        let p_count = unsafe { GetProcAddress(h, b"hipGetDeviceCount\0".as_ptr()) };
        let p_set = unsafe { GetProcAddress(h, b"hipSetDevice\0".as_ptr()) };
        let p_get = unsafe { GetProcAddress(h, b"hipDeviceGet\0".as_ptr()) };
        let p_name = unsafe { GetProcAddress(h, b"hipDeviceGetName\0".as_ptr()) };
        let p_mem = unsafe { GetProcAddress(h, b"hipMemGetInfo\0".as_ptr()) };
        if !p_init.is_null() && !p_count.is_null() && !p_set.is_null() && !p_mem.is_null() {
            type HipInitFn = unsafe extern "C" fn(u32) -> i32;
            type HipGetDeviceCountFn = unsafe extern "C" fn(*mut i32) -> i32;
            type HipSetDeviceFn = unsafe extern "C" fn(i32) -> i32;
            type HipDeviceGetFn = unsafe extern "C" fn(*mut i32, i32) -> i32;
            type HipDeviceGetNameFn = unsafe extern "C" fn(*mut u8, i32, i32) -> i32;
            type HipMemGetInfoFn = unsafe extern "C" fn(*mut usize, *mut usize) -> i32;
            unsafe {
                let hip_init: HipInitFn = std::mem::transmute(p_init);
                let hip_get_count: HipGetDeviceCountFn = std::mem::transmute(p_count);
                let hip_set_device: HipSetDeviceFn = std::mem::transmute(p_set);
                let hip_mem_info: HipMemGetInfoFn = std::mem::transmute(p_mem);
                if hip_init(0) == 0 {
                    let mut count = 0i32;
                    if hip_get_count(&mut count) == 0 && count > 0 && hip_set_device(0) == 0 {
                        let (mut free_b, mut total_b) = (0usize, 0usize);
                        if hip_mem_info(&mut free_b, &mut total_b) == 0 && total_b > 0 {
                            let mut dev_name = None;
                            if !p_get.is_null() && !p_name.is_null() {
                                let hip_device_get: HipDeviceGetFn = std::mem::transmute(p_get);
                                let hip_device_get_name: HipDeviceGetNameFn = std::mem::transmute(p_name);
                                let mut dev = 0i32;
                                if hip_device_get(&mut dev, 0) == 0 {
                                    let mut buf = [0u8; 256];
                                    if hip_device_get_name(buf.as_mut_ptr(), buf.len() as i32, dev) == 0 {
                                        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                                        let s = String::from_utf8_lossy(&buf[..end]).trim().to_string();
                                        if !s.is_empty() {
                                            dev_name = Some(s);
                                        }
                                    }
                                }
                            }
                            return Some(NativeGpuProbe {
                                free_bytes: free_b as u64,
                                total_bytes: total_b as u64,
                                backend: "rocm",
                                name: dev_name,
                            });
                        }
                    }
                }
            }
        }
    }

    static CUDA_MOD: OnceLock<Option<usize>> = OnceLock::new();
    let cuda_handle = *CUDA_MOD.get_or_init(|| {
        let h = load_dll(std::ffi::OsStr::new("nvcuda.dll"), false);
        if h.is_null() { None } else { Some(h as usize) }
    });

    if let Some(h_addr) = cuda_handle {
        let h = h_addr as *mut core::ffi::c_void;
        let p_init = unsafe { GetProcAddress(h, b"cuInit\0".as_ptr()) };
        let p_count = unsafe { GetProcAddress(h, b"cuDeviceGetCount\0".as_ptr()) };
        let p_get = unsafe { GetProcAddress(h, b"cuDeviceGet\0".as_ptr()) };
        let p_name = unsafe { GetProcAddress(h, b"cuDeviceGetName\0".as_ptr()) };
        let p_total = unsafe { GetProcAddress(h, b"cuDeviceTotalMem_v2\0".as_ptr()) };
        if !p_init.is_null() && !p_count.is_null() && !p_get.is_null() && !p_total.is_null() {
            type CuInitFn = unsafe extern "C" fn(u32) -> i32;
            type CuDeviceGetCountFn = unsafe extern "C" fn(*mut i32) -> i32;
            type CuDeviceGetFn = unsafe extern "C" fn(*mut i32, i32) -> i32;
            type CuDeviceGetNameFn = unsafe extern "C" fn(*mut u8, i32, i32) -> i32;
            type CuDeviceTotalMemFn = unsafe extern "C" fn(*mut usize, i32) -> i32;
            unsafe {
                let cu_init: CuInitFn = std::mem::transmute(p_init);
                let cu_count: CuDeviceGetCountFn = std::mem::transmute(p_count);
                let cu_get: CuDeviceGetFn = std::mem::transmute(p_get);
                let cu_total: CuDeviceTotalMemFn = std::mem::transmute(p_total);
                if cu_init(0) == 0 {
                    let mut count = 0i32;
                    let mut dev = 0i32;
                    let mut total_b = 0usize;
                    if cu_count(&mut count) == 0
                        && count > 0
                        && cu_get(&mut dev, 0) == 0
                        && cu_total(&mut total_b, dev) == 0
                        && total_b > 0
                    {
                        let mut dev_name = None;
                        if !p_name.is_null() {
                            let cu_name: CuDeviceGetNameFn = std::mem::transmute(p_name);
                            let mut buf = [0u8; 256];
                            if cu_name(buf.as_mut_ptr(), buf.len() as i32, dev) == 0 {
                                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                                let s = String::from_utf8_lossy(&buf[..end]).trim().to_string();
                                if !s.is_empty() {
                                    dev_name = Some(s);
                                }
                            }
                        }
                        return Some(NativeGpuProbe {
                            free_bytes: total_b as u64,
                            total_bytes: total_b as u64,
                            backend: "cuda",
                            name: dev_name,
                        });
                    }
                }
            }
        }
    }

    None
}

#[cfg(windows)]
pub fn probe_windows_hip_or_cuda_vram() -> Option<(u64, u64)> {
    probe_windows_hip_or_cuda_detailed().map(|p| (p.free_bytes, p.total_bytes))
}

/// 호스트에 Vulkan 로더(`vulkan-1.dll` / `libvulkan.so.1` / `libvulkan.1.dylib`)가 설치되어 있는지 확인한다.
pub fn has_vulkan_loader() -> bool {
    #[cfg(windows)]
    {
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        if Path::new(&sys_root).join("System32").join("vulkan-1.dll").is_file() {
            return true;
        }
        if let Ok(sdk) = std::env::var("VULKAN_SDK") {
            if Path::new(sdk.trim()).join("Bin").join("vulkan-1.dll").is_file() {
                return true;
            }
        }
        false
    }
    #[cfg(unix)]
    {
        let candidates = [
            "/usr/lib/x86_64-linux-gnu/libvulkan.so.1",
            "/usr/lib/aarch64-linux-gnu/libvulkan.so.1",
            "/usr/lib/libvulkan.so.1",
            "/usr/lib64/libvulkan.so.1",
            "/usr/local/lib/libvulkan.so.1",
            "/opt/homebrew/lib/libvulkan.1.dylib",
            "/usr/local/lib/libvulkan.1.dylib",
        ];
        if candidates.iter().any(|p| Path::new(p).exists()) {
            return true;
        }
        if let Ok(sdk) = std::env::var("VULKAN_SDK") {
            let p = Path::new(sdk.trim()).join("lib");
            if p.join("libvulkan.so.1").exists() || p.join("libvulkan.1.dylib").exists() {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("klaw_sys_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn open_no_follow_rejects_symlink_and_opens_regular_file() {
        let dir = temp_dir("nofollow");
        let target = dir.join("target.txt");
        fs::write(&target, "data").unwrap();
        let link = dir.join("link.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&target, &link).unwrap();
        assert!(
            open_no_follow(&link, OpenOptions::new().read(true)).is_err(),
            "링크를 따라 열면 안 됨 (#890)"
        );
        assert!(open_no_follow(&target, OpenOptions::new().read(true)).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_mode_roundtrips_writable_and_readonly() {
        let dir = temp_dir("mode");
        let f = dir.join("a.txt");
        fs::write(&f, "x").unwrap();
        set_file_mode(&f, 0o444).unwrap();
        assert_eq!(file_mode(&fs::metadata(&f).unwrap()) & 0o222, 0);
        set_file_mode(&f, 0o644).unwrap();
        assert_ne!(file_mode(&fs::metadata(&f).unwrap()) & 0o222, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}

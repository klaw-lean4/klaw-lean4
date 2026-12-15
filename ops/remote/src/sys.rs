//! OS 추상화 계층(Unix `flock`/`statvfs`/`/dev/urandom` 및 Windows Win32/HIP/CUDA FFI).

use std::fs::{self, OpenOptions};
use std::path::Path;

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
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(path)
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
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(path)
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

/// Windows 환경에서 AMD ROCm HIP (`amdhip64_*.dll`) 또는 NVIDIA CUDA (`nvcuda.dll`)의
/// 디바이스 가용/전체 VRAM(바이트)을 동적 FFI로 조회한다.
#[cfg(windows)]
pub fn probe_windows_hip_or_cuda_vram() -> Option<(u64, u64)> {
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
        let p_mem = unsafe { GetProcAddress(h, b"hipMemGetInfo\0".as_ptr()) };
        if !p_init.is_null() && !p_count.is_null() && !p_set.is_null() && !p_mem.is_null() {
            type HipInitFn = unsafe extern "C" fn(u32) -> i32;
            type HipGetDeviceCountFn = unsafe extern "C" fn(*mut i32) -> i32;
            type HipSetDeviceFn = unsafe extern "C" fn(i32) -> i32;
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
                            return Some((free_b as u64, total_b as u64));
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
        let p_total = unsafe { GetProcAddress(h, b"cuDeviceTotalMem_v2\0".as_ptr()) };
        if !p_init.is_null() && !p_count.is_null() && !p_get.is_null() && !p_total.is_null() {
            type CuInitFn = unsafe extern "C" fn(u32) -> i32;
            type CuDeviceGetCountFn = unsafe extern "C" fn(*mut i32) -> i32;
            type CuDeviceGetFn = unsafe extern "C" fn(*mut i32, i32) -> i32;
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
                        return Some((total_b as u64, total_b as u64));
                    }
                }
            }
        }
    }

    None
}

//! 읽고-고쳐-쓰는 파일 갱신을 프로세스 사이에서 직렬화하는 flock 잠금 (#911).

use std::fs::{File, OpenOptions};
use std::path::Path;

/// `lock_path` 에 배타적 flock 을 잡고 파일 핸들을 돌려준다. 잠금은 반환된 핸들이
/// 닫히거나 drop 될 때 풀린다. `EINTR` 은 재시도한다.
#[cfg(unix)]
pub fn lock_exclusive(lock_path: &Path) -> Result<File, String> {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    if let Some(parent) = lock_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|e| format!("잠금 파일 {} 열기 실패: {e}", lock_path.display()))?;
    loop {
        if unsafe { flock(f.as_raw_fd(), LOCK_EX) } == 0 {
            return Ok(f);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(format!("잠금 파일 {} 획득 실패: {e}", lock_path.display()));
    }
}

#[cfg(not(unix))]
pub fn lock_exclusive(lock_path: &Path) -> Result<File, String> {
    if let Some(parent) = lock_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|e| format!("잠금 파일 {} 열기 실패: {e}", lock_path.display()))
}

/// 대상 파일과 같은 디렉터리의 숨은 잠금 파일 경로.
pub fn sibling_lock_path(path: &Path) -> std::path::PathBuf {
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(format!(".{fname}.lock")),
        _ => std::path::PathBuf::from(format!(".{fname}.lock")),
    }
}

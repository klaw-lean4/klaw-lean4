//! 읽고-고쳐-쓰는 파일 갱신을 프로세스 사이에서 직렬화하는 flock 잠금 (#911).

use std::fs::{File, OpenOptions};
use std::path::Path;

fn open_lock_file_no_follow(lock_path: &Path) -> Result<File, String> {
    if let Some(parent) = lock_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    for _ in 0..8 {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(lock_path)
        {
            Ok(f) => return Ok(f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let sm = match std::fs::symlink_metadata(lock_path) {
                    Ok(m) => m,
                    Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e2) => {
                        return Err(format!("잠금 파일 {} 확인 실패: {e2}", lock_path.display()))
                    }
                };
                if sm.file_type().is_symlink() || !sm.file_type().is_file() {
                    return Err(format!(
                        "잠금 파일 {} 자리에 심볼릭 링크 또는 비정규 항목이 있습니다",
                        lock_path.display()
                    ));
                }
                let f = match OpenOptions::new().read(true).write(true).open(lock_path) {
                    Ok(f) => f,
                    Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e2) => {
                        return Err(format!("잠금 파일 {} 열기 실패: {e2}", lock_path.display()))
                    }
                };
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let fm = f
                        .metadata()
                        .map_err(|e2| format!("잠금 파일 {} 확인 실패: {e2}", lock_path.display()))?;
                    if !fm.file_type().is_file() || fm.dev() != sm.dev() || fm.ino() != sm.ino() {
                        continue;
                    }
                }
                return Ok(f);
            }
            Err(e) => return Err(format!("잠금 파일 {} 열기 실패: {e}", lock_path.display())),
        }
    }
    Err(format!("잠금 파일 {} 를 안전하게 열지 못했습니다", lock_path.display()))
}

/// `lock_path` 에 배타적 flock 을 잡고 파일 핸들을 돌려준다. 잠금은 반환된 핸들이
/// 닫히거나 drop 될 때 풀린다. `EINTR` 은 재시도한다.
#[cfg(unix)]
pub fn lock_exclusive(lock_path: &Path) -> Result<File, String> {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    let f = open_lock_file_no_follow(lock_path)?;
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
    open_lock_file_no_follow(lock_path)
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

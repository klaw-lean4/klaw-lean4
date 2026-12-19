//! 읽고-고쳐-쓰는 파일 갱신을 프로세스 사이에서 직렬화하는 flock 잠금 (#911).

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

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

/// 모든 대상 파일을 임시 파일에 먼저 기록한 뒤 백업·롤백 보장을 두고 일괄 교체한다 (#692).
pub(crate) fn write_files_atomically(entries: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    let pid = std::process::id();
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(entries.len());

    // 1) 모든 임시 파일 준비 — 실패 시 기존 파일은 전혀 건드리지 않고 임시 파일만 정리.
    for (idx, (dest, bytes)) in entries.iter().enumerate() {
        if dest.is_dir() {
            for (_, tmp) in &staged {
                let _ = std::fs::remove_file(tmp);
            }
            return Err(format!("대상 경로가 디렉터리임: {}", dest.display()));
        }
        let parent = dest
            .parent()
            .ok_or_else(|| format!("상위 디렉터리가 없는 경로: {}", dest.display()))?;
        if let Err(e) = std::fs::create_dir_all(parent) {
            for (_, tmp) in &staged {
                let _ = std::fs::remove_file(tmp);
            }
            return Err(format!("디렉터리 생성 실패 ({}): {e}", parent.display()));
        }
        let file_name = dest
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("잘못된 파일 이름: {}", dest.display()))?;
        let tmp_path = parent.join(format!(".{file_name}.atomic_tmp.{pid}.{idx}"));
        if let Err(e) = std::fs::write(&tmp_path, bytes) {
            let _ = std::fs::remove_file(&tmp_path);
            for (_, prev_tmp) in &staged {
                let _ = std::fs::remove_file(prev_tmp);
            }
            return Err(format!("임시 파일 쓰기 실패 ({}): {e}", dest.display()));
        }
        staged.push((dest.clone(), tmp_path));
    }

    // 2) 백업 후 순차 교체 — 중간 실패 시 이미 교체한 파일을 백업에서 롤백.
    let mut backups: Vec<(PathBuf, Option<PathBuf>)> = Vec::with_capacity(staged.len());
    let mut commit_err: Option<String> = None;

    for (idx, (dest, tmp_path)) in staged.iter().enumerate() {
        let bak_path = if dest.exists() {
            let parent = dest.parent().unwrap();
            let file_name = dest.file_name().unwrap().to_string_lossy();
            let bak = parent.join(format!(".{file_name}.atomic_bak.{pid}.{idx}"));
            if let Err(e) = std::fs::rename(dest, &bak) {
                commit_err = Some(format!("기존 파일 백업 실패 ({}): {e}", dest.display()));
                break;
            }
            Some(bak)
        } else {
            None
        };
        if let Err(e) = std::fs::rename(tmp_path, dest) {
            // 방금 백업한 현재 항목 복구
            if let Some(ref bak) = bak_path {
                let _ = std::fs::rename(bak, dest);
            }
            commit_err = Some(format!("파일 교체 실패 ({}): {e}", dest.display()));
            break;
        }
        backups.push((dest.clone(), bak_path));
    }

    if let Some(err) = commit_err {
        for (dest, bak_opt) in backups.into_iter().rev() {
            let _ = std::fs::remove_file(&dest);
            if let Some(bak) = bak_opt {
                let _ = std::fs::rename(&bak, &dest);
            }
        }
        for (_, tmp_path) in &staged {
            let _ = std::fs::remove_file(tmp_path);
        }
        return Err(err);
    }

    for (_, bak_opt) in backups {
        if let Some(bak) = bak_opt {
            let _ = std::fs::remove_file(bak);
        }
    }
    Ok(())
}


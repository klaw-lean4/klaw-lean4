//! 원격 코디네이터·CAS·버퍼·매니페스트의 원자적 파일 쓰기 (#911).
//!
//! - 임시 파일 이름은 고유하다(고정 `.tmp` 자리에 심은 링크를 따라 절삭하지 않는다).
//! - `O_EXCL | O_NOFOLLOW` 로 새 파일만 연다.
//! - 기존 대상이 있으면 권한 비트를 이어받는다(운영자가 조여 둔 0600 이 풀리지 않는다).
//! - 파일 fsync → rename → 디렉터리 fsync.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent).map_err(|e| format!("create_dir_all {}: {e}", parent.display()))?;
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("invalid target path: {}", path.display()))?;

    let existing_mode = match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!(
                "refusing to replace symbolic link target: {}",
                path.display()
            ));
        }
        Ok(m) if m.is_file() => Some(m.permissions().mode() & 0o7777),
        _ => None,
    };

    let mut last_open_err = None;
    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp: PathBuf = parent.join(format!(
            ".{fname}.{}.{seq}.tmp",
            std::process::id()
        ));
        let mut f = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_open_err = Some(format!("create temp {}: {e}", tmp.display()));
                continue;
            }
            Err(e) => return Err(format!("create temp {}: {e}", tmp.display())),
        };
        let res = (|| -> Result<(), String> {
            if let Some(mode) = existing_mode {
                f.set_permissions(fs::Permissions::from_mode(mode))
                    .map_err(|e| format!("chmod temp {}: {e}", tmp.display()))?;
            }
            f.write_all(data)
                .map_err(|e| format!("write temp {}: {e}", tmp.display()))?;
            f.sync_all()
                .map_err(|e| format!("fsync temp {}: {e}", tmp.display()))?;
            drop(f);
            fs::rename(&tmp, path)
                .map_err(|e| format!("rename {} -> {}: {e}", tmp.display(), path.display()))?;
            // 디렉터리 엔트리도 fsync 해야 전원 중단 뒤 rename 이 남는다.
            if let Ok(df) = fs::File::open(parent) {
                let _ = df.sync_all();
            }
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        return res;
    }
    Err(last_open_err.unwrap_or_else(|| format!("exhausted temp paths for {}", path.display())))
}

pub fn write_atomic_str(path: &Path, text: &str) -> Result<(), String> {
    write_atomic(path, text.as_bytes())
}

/// EINTR 을 재시도하며 배타적 flock 을 잡는다. 잠금은 파일을 닫을 때 풀린다.
pub fn flock_exclusive(file: &fs::File) -> std::io::Result<()> {
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

pub fn flock_shared(file: &fs::File) -> std::io::Result<()> {
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH) } == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn tmpdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "klaw_remote_fsatom_{tag}_{}_{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_write_does_not_follow_preseeded_tmp_symlink() {
        let dir = tmpdir("symlink");
        let victim = dir.join("victim.txt");
        fs::write(&victim, b"original").unwrap();
        symlink(&victim, dir.join("state.tmp")).unwrap();
        let target = dir.join("state.json");
        write_atomic(&target, b"new").unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"original");
        assert_eq!(fs::read(&target).unwrap(), b"new");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_preserves_existing_permissions() {
        let dir = tmpdir("perms");
        let target = dir.join("state.json");
        fs::write(&target, b"old").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&target, b"new").unwrap();
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(fs::read(&target).unwrap(), b"new");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_rejects_symlink_target() {
        let dir = tmpdir("targetlink");
        let victim = dir.join("victim.txt");
        fs::write(&victim, b"original").unwrap();
        let target = dir.join("state.json");
        symlink(&victim, &target).unwrap();
        assert!(write_atomic(&target, b"new").is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"original");
        let _ = fs::remove_dir_all(&dir);
    }
}

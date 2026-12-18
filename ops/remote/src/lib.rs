//! 원격 빌드 워커 시스템 (#276-#281).
//!
//! - [`cas`]: 결정적 tar.gz 패키징, 내용 주소 저장소(CAS), 이어 올리기, 워커 로컬 버퍼 (#277)
//! - [`pinning`]: 스냅샷 매니페스트, 툴체인 해시, 입력 고정 검증, 증분 동기화 (#279)
//! - [`coordinator`]: 파일 잠금 기반 디스크 영속 코디네이터, 임대·하트비트·재큐, 자원 매칭, 현황판 요약 (#276, #280)
//! - [`worker`]: 입장 조건 점검 및 pull 기반 원격 워커 (#276, #277, #279, #280)
//! - [`dispatch`]: 문장층 조각 위임, 합치기 시한 뒤 본 서버 직접 실행, 늦은 결과 해시 대조 (#278)
//! - [`paths`]: 표현이 겹치지 않는 상대 경로와 대상 밖으로 새지 않는 쓰기 경로 (#711)
//! - [`fsatom`]: 원자적 파일 쓰기와 파일 잠금 (#911)

pub mod cas;
pub mod coordinator;
pub mod dispatch;
#[cfg(unix)]
pub mod fsatom;
/// develop #911 의 `fsatom` 은 Unix 전용 구현이라, 선행 Windows 포팅(#890)을 깨지 않도록
/// Windows에서는 같은 API(원자적 쓰기·배타/공유 잠금)의 대응 모듈을 제공한다.
#[cfg(windows)]
pub mod fsatom {
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        fs::create_dir_all(parent)
            .map_err(|e| format!("create_dir_all {}: {e}", parent.display()))?;
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("invalid target path: {}", path.display()))?;

        let existing_readonly = match fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!(
                    "refusing to replace symbolic link target: {}",
                    path.display()
                ));
            }
            Ok(m) if m.is_file() => Some(m.permissions().readonly()),
            _ => None,
        };

        let mut last_open_err = None;
        for _ in 0..16 {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp: PathBuf =
                parent.join(format!(".{fname}.{}.{seq}.tmp", std::process::id()));
            // create_new(CREATE_NEW)는 자리에 링크가 있어도 따라가지 않고 실패한다.
            let mut f = match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    last_open_err = Some(format!("create temp {}: {e}", tmp.display()));
                    continue;
                }
                Err(e) => return Err(format!("create temp {}: {e}", tmp.display())),
            };
            let res = (|| -> Result<(), String> {
                f.write_all(data)
                    .map_err(|e| format!("write temp {}: {e}", tmp.display()))?;
                f.sync_all()
                    .map_err(|e| format!("fsync temp {}: {e}", tmp.display()))?;
                if existing_readonly == Some(true) {
                    let mut perms = f
                        .metadata()
                        .map_err(|e| format!("stat temp {}: {e}", tmp.display()))?
                        .permissions();
                    perms.set_readonly(true);
                    f.set_permissions(perms)
                        .map_err(|e| format!("set readonly temp {}: {e}", tmp.display()))?;
                }
                drop(f);
                // 읽기 전용 대상은 MoveFileEx 교체가 거부되므로 링크를 따라가지 않는
                // 속성 핸들로 읽기 전용만 먼저 푼다 (#890). 교체 뒤에는 임시 파일의
                // 읽기 전용 속성이 대상에 남는다.
                if existing_readonly == Some(true) {
                    let _ = crate::sys::prepare_removal(path);
                }
                fs::rename(&tmp, path)
                    .map_err(|e| format!("rename {} -> {}: {e}", tmp.display(), path.display()))?;
                // 디렉터리 엔트리도 flush 해야 전원 중단 뒤 rename 이 남는다(최선 노력).
                use std::os::windows::fs::OpenOptionsExt;
                const GENERIC_READ: u32 = 0x8000_0000;
                const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
                if let Ok(df) = OpenOptions::new()
                    .access_mode(GENERIC_READ)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                    .open(parent)
                {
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

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut core::ffi::c_void,
    }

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
    }

    fn lock_file(file: &fs::File, exclusive: bool) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
        let mut ov = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: std::ptr::null_mut(),
        };
        let flags = if exclusive { LOCKFILE_EXCLUSIVE_LOCK } else { 0 };
        // 잠금은 핸들을 닫을 때 풀린다(Unix flock 과 같은 수명).
        let ok = unsafe {
            LockFileEx(file.as_raw_handle(), flags, 0, u32::MAX, u32::MAX, &mut ov)
        };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub fn flock_exclusive(file: &fs::File) -> std::io::Result<()> {
        lock_file(file, true)
    }

    pub fn flock_shared(file: &fs::File) -> std::io::Result<()> {
        lock_file(file, false)
    }
}
pub mod gpu_batch;
pub mod paths;
pub mod pinning;
pub mod serve_client;
pub mod sys;
pub mod worker;

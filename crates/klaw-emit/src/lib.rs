//! `ksem/klawc.py` 4단계(emit)의 Rust 포팅: 구조 Lean 모듈(`Laws/B*.lean`, `Refs/R*.lean`)과
//! 커널 복사본, `lakefile.toml`, `lean-toolchain`, `lake-manifest.json` 을 쓴다.
//!
//! 내용이 같은 파일은 건드리지 않는다(`write_if_changed`: lake 증분 빌드가 기대는 성질).
//! 결정적 코드만 쓴다.

pub mod pyval;
pub mod checks;

use md5::Md5;
use pyval::{divmod1000, json_str, py_cmp, V, R};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const LAW_BUCKETS: u64 = 128;
pub const REF_BUCKETS: u64 = 128;
/// 한 정리가 한꺼번에 닫는 인용 묶음(`RefGroup`) 수 (`#456` GPU-D).
pub const REF_CHUNK_GROUPS: usize = 256;
pub const MAX_LAW_BUCKET_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_REF_BUCKET_BYTES: usize = 2 * 1024 * 1024;
const LEAN_LIST_LEAF: usize = 32;
const WINDOW: usize = 256;
/// emit 이 읽지 않는 큰 값: 건너뛰어 메모리와 시간을 아낀다.
/// 법령 dict 에서 emit 이 읽는 키는 id, context, name, kind, effective, sha256, articles[].{code, deleted, future, paras[].{no, deleted, items[].{no, subs[].no}}}, annexes[].{kind, code} 뿐이다.
const LAW_SKIP: &[&str] = &["text", "title", "fine_text", "addendum", "addendum_date", "file", "org"];
/// 인용에서 emit 이 읽는 키는 status, src, dst, dst_name, src_art, dst_art, dst_para, dst_item, dst_mok 뿐이다.
const REF_SKIP: &[&str] = &["quote", "alts", "src_name"];

const LAKEFILE: &str = "name = \"klawc\"\ndefaultTargets = [\"KLawC\"]\n\n[leanOptions]\nautoImplicit = true\nlinter.all = false\nlinter.constructorNameAsVariable = true\nlinter.deprecated = true\nlinter.missingDocs = false\nlinter.suspiciousUnexpanderPatterns = true\nlinter.unusedVariables = true\nrelaxedAutoImplicit = true\nwarningAsError = false\n\n[[lean_lib]]\nname = \"KLawC\"\ndefaultFacets = [\"leanArts\"]\n";
const TOOLCHAIN: &str = "leanprover/lean4:v4.35.0\n";
const LAKE_MANIFEST: &str = "{\"version\": \"1.3.0\",\n \"packagesDir\": \".lake/packages\",\n \"packages\": [],\n \"name\": \"klawc\",\n \"lakeDir\": \".lake\",\n \"fixedToolchain\": true}\n";

const LAW_HEAD: &str = "import KLawC.Core.Refs\nset_option linter.all false\nset_option maxRecDepth 100000\n\nnamespace KLawC.Laws\nopen KLawC\n";
const LAW_TAIL: &str = "\nend KLawC.Laws\n";
const REF_HEAD_PRE: &str = "import KLawC.Core.Refs";
const REF_HEAD_SUF: &str = "\nset_option linter.all false\nset_option maxRecDepth 100000\n\n/-! 인용과 구조 결함 검증 버킷. 생성됨: 손으로 고치지 말 것. -/\nnamespace KLawC.Refs\nopen KLawC KLawC.Laws\n";
const REF_TAIL: &str = "\nend KLawC.Refs\n";

const FAULT_KEY_FIELDS: [&str; 11] =
    ["kind", "art", "para", "item", "dst", "dst_art", "dst_para", "dst_item", "dst_mok", "annex_kind", "annex_code"];

// ------------------------------------------------------------ 파일 쓰기

/// 파이썬 텍스트 모드 읽기(newline=None): `\r\n`, 홀로 선 `\r` 은 `\n` 이 된다.
pub(crate) fn universal_newlines(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('\r') {
        return s.into();
    }
    s.replace("\r\n", "\n").replace('\r', "\n").into()
}

fn read_text(path: &Path) -> std::io::Result<String> {
    let b = fs::read(path)?;
    let s = String::from_utf8(b).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("UnicodeDecodeError: {}", e)))?;
    Ok(universal_newlines(&s).into_owned())
}

/// `write_if_changed(path, text)`: 기존 일반 파일의 원시 바이트(`b == text.as_bytes()`)가 완전히 같으면 파일을 건드리지 않고 false.
pub fn write_if_changed(path: &Path, text: &str) -> R<bool> {
    use std::sync::atomic::{AtomicUsize, Ordering as AOrd};
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    write_if_changed_from(path, text, SEQ.fetch_add(1, AOrd::Relaxed))
}

/// 임시 이름은 `first_seq` 부터 시작해 이미 있으면 다음 번호로 넘어간다.
/// **이미 있던 임시 파일은 지우지 않는다**(다른 실행·남은 파일일 수 있다).
/// 기존 파일 권한에서 특수 비트(setuid·setgid·sticky)를 떼고 일반 권한 비트만 남긴다 (#875).
fn masked_permissions(p: &fs::Permissions) -> fs::Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::Permissions::from_mode(p.mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        p.clone()
    }
}

/// 출력 자리를 대체할 때 이어받을 권한. 없거나 심볼릭 링크면 None, 디렉터리·FIFO·장치면 오류다.
/// FIFO 를 읽으려다 멈추지 않도록 일반 파일이 아닌 자리는 경계에서 거른다 (#875).
pub(crate) fn replacement_permissions(path: &Path) -> R<Option<fs::Permissions>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Ok(None),
        Ok(m) if m.file_type().is_file() => Ok(Some(masked_permissions(&m.permissions()))),
        Ok(_) => Err(format!("{}: 출력 자리가 일반 파일이 아니다", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {}", path.display(), e)),
    }
}

/// 기존 출력 파일을 바꿀 내용 비교용으로 읽는다. 없거나 심볼릭 링크면 None(새 일반 파일로 교체).
pub(crate) fn read_regular_output(path: &Path) -> R<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Ok(None),
        Ok(m) if m.file_type().is_file() => fs::read(path).map(Some).map_err(|e| format!("{}: {}", path.display(), e)),
        Ok(_) => Err(format!("{}: 출력 자리가 일반 파일이 아니다", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {}", path.display(), e)),
    }
}

/// 임시 파일을 만들고 권한을 내용 쓰기 **전에** 맞춘다(#875).
fn apply_permissions_before_write(f: &fs::File, perms: Option<&fs::Permissions>) -> std::io::Result<()> {
    match perms {
        Some(p) => f.set_permissions(p.clone()),
        None => Ok(()),
    }
}

/// 출력 하나를 바꿀 내용일 때만 형제 임시 파일에 적어 둔다. 같으면 None.
/// 임시 파일은 create_new 로 만들고 기존 파일 권한(특수 비트 제외)을 내용 기록 전에 적용한다.
pub(crate) fn stage_output(dst: &Path, text: &str, tag: &str) -> R<Option<PathBuf>> {
    let ctx = |e: std::io::Error| format!("{}: {}", dst.display(), e);
    let mode = match fs::symlink_metadata(dst) {
        Ok(m) if m.file_type().is_symlink() => None,
        Ok(m) if m.file_type().is_file() => {
            let b = fs::read(dst).map_err(ctx)?;
            if b == text.as_bytes() {
                return Ok(None);
            }
            Some(masked_permissions(&m.permissions()))
        }
        Ok(_) => return Err(format!("{}: 출력 자리가 일반 파일이 아니다", dst.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(ctx(e)),
    };
    if let Some(d) = dst.parent() {
        if !d.as_os_str().is_empty() {
            fs::create_dir_all(d).map_err(ctx)?;
        }
    }
    use std::io::Write as _;
    let tmp = loop {
        let mut t = dst.as_os_str().to_owned();
        t.push(format!(".{}-{}", tag, unique_suffix()));
        let t = PathBuf::from(t);
        match fs::OpenOptions::new().write(true).create_new(true).open(&t) {
            Ok(mut f) => {
                if let Err(e) = apply_permissions_before_write(&f, mode.as_ref()).and_then(|_| f.write_all(text.as_bytes())).and_then(|_| f.sync_all()) {
                    drop(f);
                    let _ = fs::remove_file(&t);
                    return Err(ctx(e));
                }
                break t;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(ctx(e)),
        }
    };
    Ok(Some(tmp))
}

fn write_if_changed_from(path: &Path, text: &str, first_seq: usize) -> R<bool> {
    let ctx = |e: std::io::Error| format!("{}: {}", path.display(), e);
    // 심볼릭 링크는 따라가 읽거나 대상 권한을 이어받지 않고 새 일반 파일로 교체한다(#823).
    // FIFO·장치처럼 일반 파일이 아닌 자리는 읽기에서 멈추지 않고 오류로 거른다(#875).
    let mode = match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => None,
        Ok(m) if m.file_type().is_file() => {
            let b = fs::read(path).map_err(ctx)?;
            if b == text.as_bytes() {
                return Ok(false);
            }
            Some(masked_permissions(&m.permissions()))
        }
        Ok(_) => return Err(format!("{}: 출력 자리가 일반 파일이 아니다", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(ctx(e)),
    };
    if let Some(d) = path.parent() {
        if !d.as_os_str().is_empty() {
            fs::create_dir_all(d).map_err(ctx)?;
        }
    }
    // 예측 가능한 고정 임시 이름은 미리 심어 둔 링크를 따라갈 수 있다.
    // 유일한 이름을 create_new 로 만들어 링크·기존 파일을 따라가지 않는다.
    use std::io::Write as _;
    let mut seq = first_seq;
    let (tmp, mut f) = loop {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".tmp-{}-{}", std::process::id(), seq));
        let tmp = PathBuf::from(tmp);
        match fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && seq - first_seq < 1024 => seq += 1,
            Err(e) => return Err(ctx(e)),
        }
    };
    let cleanup = |tmp: &Path| {
        let _ = fs::remove_file(tmp);
    };
    // 권한을 내용 쓰기 전에 적용한 뒤 내용을 디스크에 내리고 이름을 바꾼다.
    if let Err(e) = apply_permissions_before_write(&f, mode.as_ref()).and_then(|_| f.write_all(text.as_bytes())).and_then(|_| f.sync_all()) {
        drop(f);
        cleanup(&tmp);
        return Err(ctx(e));
    }
    drop(f);
    if let Err(e) = fs::rename(&tmp, path) {
        cleanup(&tmp);
        return Err(ctx(e));
    }
    Ok(true)
}

// ------------------------------------------------------------ 여러 파일 확정(충돌 복구 포함)

/// pid·시각·순번으로 만든 유일 접미사.
pub(crate) fn unique_suffix() -> String {
    use std::sync::atomic::{AtomicUsize, Ordering as AOrd};
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{}-{}", std::process::id(), nanos, SEQ.fetch_add(1, AOrd::Relaxed))
}

/// pid 가 살아 있는가. 살아 있는 다른 프로세스의 저널·백업은 건드리지 않기 위한 판정이다.
/// pid 재사용까지는 가리지 못한다: 재사용된 pid 가 살아 있는 동안 복구는 미뤄지고,
/// 그 프로세스가 끝나면 다음 실행에서 복구된다(데이터를 되돌리지는 않는다).
pub(crate) fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{}", pid)).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        if pid > i32::MAX as u32 {
            return false;
        }
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // 신호 0 은 보내지 않고 존재·권한만 검사한다. EPERM(1)은 살아 있으나
        // 권한이 없는 경우, ESRCH(3)는 없는 경우다.
        unsafe { kill(pid as i32, 0) == 0 }
        || std::io::Error::last_os_error().raw_os_error() == Some(1)
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
            fn CloseHandle(handle: *mut c_void) -> i32;
            fn GetExitCodeProcess(handle: *mut c_void, code: *mut u32) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                // ERROR_ACCESS_DENIED(5)는 살아 있으나 열 수 없는 경우다.
                return std::io::Error::last_os_error().raw_os_error() == Some(5);
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            ok == 0 || code == STILL_ACTIVE
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

/// 디렉터리 항목 변경(이름 변경·삭제)을 디스크에 내린다. 전원 단절 뒤에도
/// 저널·완료 표지·백업의 존재 여부가 파일 내용과 어긋나지 않게 하기 위해서다.
/// Windows 에서는 디렉터리를 같은 방식으로 열 수 없어 강제 종료 복구까지만 보장한다.
pub(crate) fn sync_dir(dir: &Path) -> R<()> {
    #[cfg(unix)]
    {
        if dir.as_os_str().is_empty() {
            return Ok(());
        }
        match fs::File::open(dir) {
            Ok(f) => f
                .sync_all()
                .map_err(|e| format!("{}: 디렉터리 동기화 실패: {}", dir.display(), e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {}", dir.display(), e)),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// 출력 하위 디렉터리가 심볼릭 링크이면 거부한다. 링크를 따라가면 stale 수집과
/// 확정 쓰기가 출력 트리 밖의 `.lean` 을 지우고 덮는다. 출력 루트(`lean`) 자체의
/// 링크는 호출자가 고른 자리로 보고 그 아래 구성 요소만 검사한다.
pub(crate) fn reject_symlink_dir(path: &Path) -> R<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(format!(
            "{}: 출력 하위 디렉터리가 심볼릭 링크다 (출력 트리 밖을 지우거나 덮지 않는다)",
            path.display()
        )),
        Ok(m) if !m.file_type().is_dir() => Err(format!(
            "{}: 출력 하위 자리가 디렉터리가 아니다",
            path.display()
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {}", path.display(), e)),
    }
}

/// 같은 출력 경로로 겹쳐 도는 klaw-emit 실행을 직렬화하는 배타 잠금 (#911, #917).
/// 복구·비교·확정 구간이 서로 섞여 세대가 섞이거나, 실패한 실행의 복원이 다른 실행이
/// 방금 확정한 파일을 되돌리지 않게 한다. 반환된 핸들이 닫히거나 drop 될 때 풀린다.
/// 잠금 파일(`<out>/lean/.klaw-emit.lock`)과 출력 디렉터리는 잠금 획득 시점에
/// 만들어지며, 잠금 파일은 `.gitignore` 로 추적에서 제외한다. 호출자는 입력
/// 검증을 마친 뒤에만 잠금을 잡아 거부될 실행의 부수효과를 줄인다.
pub(crate) struct OutputLock {
    #[cfg(unix)]
    _file: fs::File,
}

#[cfg_attr(not(unix), allow(dead_code))]
fn open_lock_file_no_follow(lock_path: &Path) -> R<fs::File> {
    if let Some(parent) = lock_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    for _ in 0..8 {
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(lock_path)
        {
            Ok(f) => return Ok(f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let sm = match fs::symlink_metadata(lock_path) {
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
                let f = match fs::OpenOptions::new().read(true).write(true).open(lock_path) {
                    Ok(f) => f,
                    Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e2) => return Err(format!("잠금 파일 {} 열기 실패: {e2}", lock_path.display())),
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

/// 출력 트리 루트(`<out>/lean`)의 `.klaw-emit.lock` 에 배타 flock 을 잡는다.
#[cfg(unix)]
pub(crate) fn lock_output(dir: &Path) -> R<OutputLock> {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    let path = dir.join(".klaw-emit.lock");
    let f = open_lock_file_no_follow(&path)?;
    loop {
        if unsafe { flock(f.as_raw_fd(), LOCK_EX) } == 0 {
            return Ok(OutputLock { _file: f });
        }
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(format!("출력 잠금 {} 획득 실패: {e}", path.display()));
    }
}

#[cfg(not(unix))]
pub(crate) fn lock_output(_dir: &Path) -> R<OutputLock> {
    // 침묵 no-op 으로 두지 않는다. 이 플랫폼에서는 동시 실행이 직렬화되지
    // 않으므로 그 사실을 드러낸다 (#917).
    eprintln!(
        "klaw-emit: 경고: 이 플랫폼에서는 출력 잠금을 지원하지 않아 같은 출력 경로의 동시 실행이 직렬화되지 않습니다"
    );
    Ok(OutputLock {})
}

/// 여러 출력 파일을 한 번에 놓거나 지우는 연산. Place 의 src 는 호출자가 만들어 둔 임시 파일이다.
pub(crate) enum TxnOp {
    Place { src: PathBuf, dst: PathBuf },
    Delete { dst: PathBuf },
}

struct JEntry {
    place: bool,
    had: bool,
    src: PathBuf,
    dst: PathBuf,
}

fn path_to_hex(p: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        hex(p.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        hex(p.to_string_lossy().as_bytes())
    }
}

fn path_from_hex(h: &str) -> R<PathBuf> {
    if h.len() % 2 != 0 {
        return Err("journal: 경로 hex 길이가 홀수다".into());
    }
    let mut b = Vec::with_capacity(h.len() / 2);
    let bs = h.as_bytes();
    for i in (0..bs.len()).step_by(2) {
        let s = std::str::from_utf8(&bs[i..i + 2]).map_err(|e| e.to_string())?;
        b.push(u8::from_str_radix(s, 16).map_err(|e| e.to_string())?);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(PathBuf::from(std::ffi::OsString::from_vec(b)))
    }
    #[cfg(not(unix))]
    {
        Ok(PathBuf::from(String::from_utf8_lossy(&b).into_owned()))
    }
}

fn backup_path(dst: &Path, unique: &str, i: usize) -> PathBuf {
    let mut p = dst.as_os_str().to_owned();
    p.push(format!(".bak-{}-{}", unique, i));
    PathBuf::from(p)
}

fn journal_path(dir: &Path, unique: &str) -> PathBuf {
    dir.join(format!(".klaw-txn-{}.journal", unique))
}

fn done_path(dir: &Path, unique: &str) -> PathBuf {
    dir.join(format!(".klaw-txn-{}.done", unique))
}

fn write_atomic_text(path: &Path, text: &str) -> R<()> {
    use std::io::Write as _;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", unique_suffix()));
    let tmp = PathBuf::from(tmp);
    let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    if let Err(e) = f.write_all(text.as_bytes()).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: {}", path.display(), e));
    }
    drop(f);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("{}: {}", path.display(), e)
    })?;
    if let Some(parent) = path.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

fn read_journal(path: &Path) -> R<Vec<JEntry>> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut out = Vec::new();
    for (ln, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 4 {
            return Err(format!("{}:{}: journal 형식 오류", path.display(), ln + 1));
        }
        let place = match parts[0] {
            "P" => true,
            "D" => false,
            _ => return Err(format!("{}:{}: journal 연산 오류", path.display(), ln + 1)),
        };
        let had = match parts[1] {
            "0" => false,
            "1" => true,
            _ => return Err(format!("{}:{}: journal 원본 표시 오류", path.display(), ln + 1)),
        };
        out.push(JEntry { place, had, src: path_from_hex(parts[2])?, dst: path_from_hex(parts[3])? });
    }
    Ok(out)
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

fn rollback_entries(unique: &str, entries: &[JEntry]) -> R<()> {
    let mut errs = Vec::new();
    for (i, e) in entries.iter().enumerate().rev() {
        let bak = backup_path(&e.dst, unique, i);
        if path_present(&bak) {
            if let Err(err) = remove_any(&e.dst) {
                errs.push(format!("{}: {}", e.dst.display(), err));
            }
            if let Err(err) = fs::rename(&bak, &e.dst) {
                errs.push(format!("{}: {}", e.dst.display(), err));
            }
        } else if e.place && !e.had {
            if let Err(err) = remove_any(&e.dst) {
                errs.push(format!("{}: {}", e.dst.display(), err));
            }
        }
        if e.place && path_present(&e.src) {
            if let Err(err) = remove_any(&e.src) {
                errs.push(format!("{}: {}", e.src.display(), err));
            }
        }
    }
    let mut parents: Vec<PathBuf> = Vec::new();
    for e in entries {
        if let Some(p) = e.dst.parent() {
            if !parents.iter().any(|x| x == p) {
                parents.push(p.to_path_buf());
            }
        }
    }
    for p in &parents {
        if let Err(err) = sync_dir(p) {
            errs.push(err);
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

/// 확정 완료 뒤 백업·임시 파일을 지운다. 실패를 침묵하면 남은 백업이 다음 실행의
/// 레거시 복구에 걸려 확정 완료분을 되돌릴 수 있어 오류로 드러낸다.
fn cleanup_committed(unique: &str, entries: &[JEntry]) -> R<()> {
    let mut errs = Vec::new();
    let mut parents: Vec<PathBuf> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let bak = backup_path(&e.dst, unique, i);
        if let Err(err) = remove_any(&bak) {
            errs.push(format!("{}: 백업 정리 실패: {}", bak.display(), err));
        }
        if e.place {
            if let Err(err) = remove_any(&e.src) {
                errs.push(format!("{}: 임시 파일 정리 실패: {}", e.src.display(), err));
            }
        }
        if let Some(p) = e.dst.parent() {
            if !parents.iter().any(|x| x == p) {
                parents.push(p.to_path_buf());
            }
        }
    }
    for p in &parents {
        if let Err(err) = sync_dir(p) {
            errs.push(err);
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

/// 확정 중 강제 종료로 남은 저널을 다음 실행 시작 때 되돌리거나(미완) 정리한다(완료).
/// 결과 표지는 `.done` 파일이다. 살아 있는 다른 프로세스의 저널은 건드리지 않는다.
pub(crate) fn recover_txns(marker_dir: &Path) -> R<()> {
    let rd = match fs::read_dir(marker_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {}", marker_dir.display(), e)),
    };
    let mut names: Vec<String> = Vec::new();
    for e in rd {
        let e = e.map_err(|e| format!("{}: {}", marker_dir.display(), e))?;
        if let Some(n) = e.file_name().to_str() {
            names.push(n.to_string());
        }
    }
    names.sort();
    for name in &names {
        let Some(unique) = name.strip_prefix(".klaw-txn-").and_then(|s| s.strip_suffix(".journal")) else {
            continue;
        };
        let pid = unique.split('-').next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
        if pid != std::process::id() && pid_alive(pid) {
            continue;
        }
        let jp = marker_dir.join(name);
        let entries = read_journal(&jp)?;
        let dp = done_path(marker_dir, unique);
        if path_present(&dp) {
            // 정리 실패 시 저널·완료 표지를 남겨 다음 실행이 다시 정리하게 한다.
            cleanup_committed(unique, &entries)
                .map_err(|e| format!("{:?} 확정 완료분 정리 실패 (저널을 남긴다): {}", jp, e))?;
        } else {
            rollback_entries(unique, &entries).map_err(|e| format!("{:?} 저널 되돌리기 실패: {}", jp, e))?;
        }
        // 저널 삭제 실패를 침묵하면 다음 실행이 이미 끝난 되돌리기를 다시 해
        // 그 사이 놓인 새 파일을 지울 수 있다.
        remove_any(&jp).map_err(|e| format!("{}: 저널 삭제 실패: {}", jp.display(), e))?;
        remove_any(&dp).map_err(|e| format!("{}: 완료 표지 삭제 실패: {}", dp.display(), e))?;
        sync_dir(marker_dir)?;
    }
    // 완료 표지만 남은 경우도 치운다(살아 있는 다른 프로세스의 표지는 건드리지 않는다).
    for name in &names {
        if name.starts_with(".klaw-txn-") && name.ends_with(".done") {
            let unique = name.strip_prefix(".klaw-txn-").and_then(|s| s.strip_suffix(".done")).unwrap_or("");
            let pid = unique.split('-').next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
            if pid != std::process::id() && pid_alive(pid) {
                continue;
            }
            let dp = marker_dir.join(name);
            remove_any(&dp).map_err(|e| format!("{}: 완료 표지 삭제 실패: {}", dp.display(), e))?;
        }
    }
    sync_dir(marker_dir)?;
    Ok(())
}

/// 확정 연산을 저널과 백업으로 감싸 한 번에 놓는다. 중간 실패나 강제 종료 뒤에도
/// 이전 조합으로 돌아가거나 완료된 조합만 남는다 (#875).
pub(crate) fn commit_txn(ops: &[TxnOp], marker_dir: &Path) -> R<()> {
    if ops.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(marker_dir).map_err(|e| format!("{}: {}", marker_dir.display(), e))?;
    // 미리 전부 검사한다: 목적지 중복·디렉터리·임시 파일 누락
    let mut seen: HashMap<PathBuf, PathBuf> = HashMap::new();
    for op in ops {
        let dst = match op {
            TxnOp::Place { dst, .. } | TxnOp::Delete { dst } => dst,
        };
        let key = abs_path(dst);
        if let Some(prev) = seen.get(&key) {
            return Err(format!("확정 목적지가 겹친다: {} 와 {}", prev.display(), dst.display()));
        }
        seen.insert(key, dst.clone());
        match fs::symlink_metadata(dst) {
            Ok(m) if m.file_type().is_dir() => return Err(format!("{}: 확정 대상이 디렉터리다", dst.display())),
            Ok(m) if matches!(op, TxnOp::Place { .. }) && !m.file_type().is_file() && !m.file_type().is_symlink() => {
                return Err(format!("{}: 확정 대상이 일반 파일이 아니다", dst.display()))
            }
            _ => {}
        }
        if let TxnOp::Place { src, .. } = op {
            match fs::symlink_metadata(src) {
                Ok(m) if m.file_type().is_file() => {}
                Ok(_) => return Err(format!("{}: 확정할 임시 파일이 일반 파일이 아니다", src.display())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: 확정할 임시 파일이 없다", src.display()))
                }
                Err(e) => return Err(format!("{}: {}", src.display(), e)),
            }
        }
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {}", parent.display(), e))?;
            }
        }
    }
    let unique = unique_suffix();
    let mut entries: Vec<JEntry> = Vec::with_capacity(ops.len());
    let mut jtext = String::new();
    for op in ops {
        let (place, src, dst) = match op {
            TxnOp::Place { src, dst } => (true, src.clone(), dst.clone()),
            TxnOp::Delete { dst } => (false, PathBuf::new(), dst.clone()),
        };
        let had = path_present(&dst);
        jtext.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            if place { "P" } else { "D" },
            if had { "1" } else { "0" },
            path_to_hex(&src),
            path_to_hex(&dst)
        ));
        entries.push(JEntry { place, had, src, dst });
    }
    let jp = journal_path(marker_dir, &unique);
    write_atomic_text(&jp, &jtext)?;
    let mut err: Option<String> = None;
    for (i, e) in entries.iter().enumerate() {
        let res = (|| -> R<()> {
            if e.had {
                let bak = backup_path(&e.dst, &unique, i);
                fs::rename(&e.dst, &bak).map_err(|er| format!("{}: {}", e.dst.display(), er))?;
            }
            if e.place {
                fs::rename(&e.src, &e.dst).map_err(|er| format!("{}: {}", e.dst.display(), er))?;
            }
            Ok(())
        })();
        if let Err(er) = res {
            err = Some(er);
            break;
        }
    }
    if let Some(mut e) = err {
        let rolled = rollback_entries(&unique, &entries);
        if let Err(re) = rolled {
            e.push_str(&format!("; 되돌리기 실패: {}", re));
            // 되돌리지 못했으면 저널을 남겨 다음 시작 때 다시 복구한다.
            return Err(format!("확정 실패, 되돌리기 실패: {}", e));
        }
        if let Err(re) = remove_any(&jp)
            .map_err(|er| format!("{}: 저널 삭제 실패: {}", jp.display(), er))
            .and_then(|_| sync_dir(marker_dir))
        {
            return Err(format!("확정 실패, 앞 상태로 되돌렸으나 {}", re));
        }
        return Err(format!("확정 실패, 앞 상태로 되돌렸다: {}", e));
    }
    // 배치 이름 변경을 디렉터리에 내린 뒤 완료 표지를 남긴다. 표지만 남고 배치가
    // 유실되면 옛·새 조합이 섞인 채 완료로 판정된다.
    {
        let mut parents: Vec<PathBuf> = Vec::new();
        for e in &entries {
            if let Some(p) = e.dst.parent() {
                if !parents.iter().any(|x| x == p) {
                    parents.push(p.to_path_buf());
                }
            }
        }
        for p in &parents {
            if let Err(se) = sync_dir(p) {
                let rolled = rollback_entries(&unique, &entries);
                if let Err(re) = rolled {
                    return Err(format!("배치 동기화 실패: {}; 되돌리기 실패: {}", se, re));
                }
                if let Err(re) = remove_any(&jp)
                    .map_err(|er| format!("{}: 저널 삭제 실패: {}", jp.display(), er))
                    .and_then(|_| sync_dir(marker_dir))
                {
                    return Err(format!("배치 동기화 실패, 앞 상태로 되돌렸으나 {}", re));
                }
                return Err(format!("배치 동기화 실패, 앞 상태로 되돌렸다: {}", se));
            }
        }
    }
    // 여기까지 오면 새 조합이 전부 놓였다. 완료 표지를 남긴 뒤 백업을 지운다.
    let dp = done_path(marker_dir, &unique);
    if let Err(de) = write_atomic_text(&dp, &unique) {
        let rolled = rollback_entries(&unique, &entries);
        if let Err(re) = rolled {
            return Err(format!("완료 표지 실패: {}; 되돌리기 실패: {}", de, re));
        }
        if let Err(re) = remove_any(&jp)
            .map_err(|er| format!("{}: 저널 삭제 실패: {}", jp.display(), er))
            .and_then(|_| sync_dir(marker_dir))
        {
            return Err(format!("완료 표지 실패, 앞 상태로 되돌렸으나 {}", re));
        }
        return Err(format!("완료 표지 실패, 앞 상태로 되돌렸다: {}", de));
    }
    // 정리 실패 시 저널·완료 표지를 남긴다. 다음 실행의 recover_txns 가 정리를
    // 다시 하고, 남은 백업이 레거시 복구로 확정 완료분을 되돌리지 않는다.
    cleanup_committed(&unique, &entries).map_err(|e| {
        format!(
            "확정은 완료됐으나 백업 정리에 실패했다 (저널을 남긴다): {}",
            e
        )
    })?;
    remove_any(&jp).map_err(|e| format!("{}: 저널 삭제 실패: {}", jp.display(), e))?;
    remove_any(&dp).map_err(|e| format!("{}: 완료 표지 삭제 실패: {}", dp.display(), e))?;
    sync_dir(marker_dir)?;
    Ok(())
}

/// 저널 없이 남은 옛 `.bak-*` 파일(예전 확정 형식)을 원래 자리로 되돌린다.
/// `only_prefix` 가 있으면 그 이름의 백업만 본다(디렉터리 전체를 훑을 때 무관한 파일을 건드리지 않게).
///
/// 새 형식 백업(`dst.bak-<pid>-<시각>-<순번>-<번호>`)도 이 패턴에 걸리므로,
/// 저널·완료 표지가 `marker_dir` 에 있거나 pid 가 살아 있는 백업은 건드리지 않는다.
/// 병렬 실행 중인 확정이나 확정 완료 뒤 정리 실패로 남은 백업을 되돌리면
/// 확정 중인 조합·확정 완료분이 옛것으로 돌아간다. 같은 원본의 백업이 여럿이면
/// 어느 것이 최신인지 알 수 없어 임의로 고르지 않고 오류로 드러낸다.
pub(crate) fn recover_legacy_backups(
    dir: &Path,
    only_prefix: Option<&str>,
    marker_dir: &Path,
) -> R<()> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {}", dir.display(), e)),
    };
    let mut items: Vec<(PathBuf, String)> = Vec::new();
    // 완료 표지가 있는 백업은 확정 완료 뒤 정리만 남은 것이므로 되돌리지 않고 지운다.
    let mut committed: Vec<PathBuf> = Vec::new();
    for e in rd {
        let e = e.map_err(|e| format!("{}: {}", dir.display(), e))?;
        let name = e.file_name();
        let Some(n) = name.to_str() else { continue };
        if let Some(pre) = only_prefix {
            if !n.starts_with(&format!("{}.bak", pre)) {
                continue;
            }
        }
        let Some(pos) = n.rfind(".bak") else { continue };
        let after = &n[pos + 4..];
        if !(after.is_empty() || after.starts_with('-')) {
            continue;
        }
        let orig = &n[..pos];
        if orig.is_empty() {
            continue;
        }
        // 새 형식이면 unique 를 떼어 저널·완료 표지·살아 있는 pid 를 확인한다.
        if let Some(suffix) = after.strip_prefix('-') {
            if let Some((unique, idx)) = suffix.rsplit_once('-') {
                let parts: Vec<&str> = unique.split('-').collect();
                let new_format = parts.len() == 3
                    && parts
                        .iter()
                        .all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()))
                    && !idx.is_empty()
                    && idx.bytes().all(|b| b.is_ascii_digit());
                if new_format {
                    if path_present(&done_path(marker_dir, unique)) {
                        committed.push(e.path());
                        continue;
                    }
                    if path_present(&journal_path(marker_dir, unique)) {
                        continue;
                    }
                    if let Ok(pid) = parts[0].parse::<u32>() {
                        if pid_alive(pid) {
                            continue;
                        }
                    }
                }
            }
        }
        items.push((e.path(), orig.to_string()));
    }
    for bak in &committed {
        remove_any(bak)
            .map_err(|e| format!("{}: 확정 완료분 백업 정리 실패: {}", bak.display(), e))?;
    }
    items.sort();
    // 같은 원본 백업이 여럿이면 정렬 순서 마지막 것만 남는 침묵 소실을 막는다.
    for w in items.windows(2) {
        if w[0].1 == w[1].1 {
            return Err(format!(
                "{}: 같은 원본({})의 백업이 여럿이라 어느 것을 되돌릴지 알 수 없다: {} 와 {}",
                dir.display(),
                w[0].1,
                w[0].0.display(),
                w[1].0.display()
            ));
        }
    }
    for (bak, orig) in items {
        let md = fs::symlink_metadata(&bak).map_err(|e| format!("{}: {}", bak.display(), e))?;
        if md.file_type().is_dir() {
            continue;
        }
        let dst = dir.join(orig);
        if let Ok(dm) = fs::symlink_metadata(&dst) {
            if dm.file_type().is_dir() {
                return Err(format!("{}: 백업을 되돌릴 자리가 디렉터리다", dst.display()));
            }
            remove_any(&dst).map_err(|e| format!("{}: {}", dst.display(), e))?;
        }
        fs::rename(&bak, &dst).map_err(|e| format!("{}: {}", dst.display(), e))?;
    }
    sync_dir(dir)?;
    Ok(())
}

/// 파일이 있는가. 깨진 심볼릭 링크도 "있음"이다(`exists()` 는 따라가서 false 를 낸다).
fn path_present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// `_prune_stale_lean` 이 지울 파일을 먼저 모은다(확정 트랜잭션에 넣기 위해).
/// 하위 디렉터리까지 훑고, 읽기 실패와 `.lean` 이름의 디렉터리는 침묵하지 않고 오류다(#769).
pub(crate) fn scan_stale_lean(dir: &Path, keep: &HashSet<String>) -> R<Vec<PathBuf>> {
    fn walk(dir: &Path, base: &Path, keep: &HashSet<String>, out: &mut Vec<PathBuf>) -> R<()> {
        let rd = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{}: {}", dir.display(), e)),
        };
        for e in rd {
            let e = e.map_err(|e| format!("{}: {}", dir.display(), e))?;
            let path = e.path();
            let ft = e.file_type().map_err(|e| format!("{}: {}", path.display(), e))?;
            let rel = path.strip_prefix(base).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            if ft.is_dir() {
                if rel.ends_with(".lean") {
                    return Err(format!("{}: .lean 이름의 디렉터리가 stale 정리를 막는다", path.display()));
                }
                walk(&path, base, keep, out)?;
            } else if rel.ends_with(".lean") && !keep.contains(&rel) {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, keep, &mut out)?;
    out.sort();
    Ok(out)
}

/// `_prune_stale_lean`: `.lean` 으로 끝나고 keep(디렉터리 기준 상대경로)에 없는 것을 지운다.
#[allow(dead_code)]
pub(crate) fn prune_stale_lean(dir: &Path, keep: &HashSet<String>) -> R<()> {
    for path in scan_stale_lean(dir, keep)? {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: stale 파일 삭제 실패: {}", path.display(), e)),
        }
    }
    Ok(())
}

/// 경로를 절대 경로로 정규화한다(있는 경로는 링크를 풀고, 없는 경로는 부모를 풀어 붙인다).
pub(crate) fn abs_path(path: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(path) {
        return c;
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(path)
    };
    let mut out = PathBuf::new();
    for c in abs.components() {
        use std::path::Component::*;
        match c {
            CurDir => {}
            // `..`는 링크가 풀린 자리에서 올라가야 운영체제 해석과 같다.
            ParentDir => {
                out.pop();
            }
            other => {
                out.push(other.as_os_str());
                // 없는 경로라도 있는 부모가 심볼릭 링크면 풀어 붙인다. 어휘로만
                // 정규화하면 링크를 거친 출력이 입력과 겹치는지 놓친다(#852 리뷰).
                // 깨진 링크는 canonicalize가 실패해 어휘 경로가 남지만, 그 경로는
                // 만들거나 읽을 수 없어 뒤 단계에서 오류로 드러난다.
                if fs::symlink_metadata(&out).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
                    if let Ok(c) = fs::canonicalize(&out) {
                        out = c;
                    }
                }
            }
        }
    }
    out
}

pub(crate) fn path_within(path: &Path, dir: &Path) -> bool {
    abs_path(path).starts_with(abs_path(dir))
}

/// 두 경로가 같은 자리를 가리키는지(없는 파일이라도 부모 링크·`..`·`.` 를 풀어 비교한다).
pub fn same_path(a: &Path, b: &Path) -> bool {
    abs_path(a) == abs_path(b)
}

/// 경로가 디렉터리 안(같은 경로 포함)인지. 링크·`..` 를 푼다.
pub fn path_is_within(path: &Path, dir: &Path) -> bool {
    path_within(path, dir)
}

/// `kernel_tree()`: (상대경로, 내용). Core.lean, Theories.lean, AuditCmd.lean, 그리고 Core/, Theories/ 의 *.lean 이름순.
pub fn kernel_tree(src: &Path) -> R<Vec<(String, String)>> {
    let mut out = Vec::new();
    let rd = |p: &Path| read_text(p).map_err(|e| format!("{}: {}", p.display(), e));
    // 커널 루트의 .lean 중 생성 프로젝트로 복사하기로 한 셋과, 생성 프로젝트가 따로
    // 쓰는 Audit.lean 만 안다. 그 밖의 .lean 은 조용히 빠뜨리지 않고 오류로 드러낸다(#875).
    const ROOT_LEANS: [&str; 4] = ["Core.lean", "Theories.lean", "AuditCmd.lean", "Audit.lean"];
    let mut root_entries: Vec<String> = Vec::new();
    for e in fs::read_dir(src).map_err(|e| format!("{}: {}", src.display(), e))? {
        let e = e.map_err(|e| format!("{}: {}", src.display(), e))?;
        let name = match e.file_name().into_string() {
            Ok(s) => s,
            Err(n) => return Err(format!("{}: 파일 이름이 UTF-8 이 아니다: {:?}", src.display(), n)),
        };
        let ft = e.file_type().map_err(|e| format!("{}: {}", src.display(), e))?;
        let is_dir = if ft.is_symlink() {
            match fs::metadata(e.path()) {
                Ok(m) => m.is_dir(),
                // .lean 과 무관한 깨진 링크 하나로 전체가 실패하지 않게 이름으로 판정한다.
                // .lean 이름의 깨진 링크는 아래 검사·읽기에서 오류로 드러난다.
                // 커널 원본은 신뢰 경계다: .lean 링크가 밖을 가리키면 그 내용을 복사한다.
                Err(er) if er.kind() == std::io::ErrorKind::NotFound => false,
                Err(er) => return Err(format!("{}: {}", src.display(), er)),
            }
        } else {
            ft.is_dir()
        };
        if !is_dir {
            if name.ends_with(".lean") {
                if !ROOT_LEANS.contains(&name.as_str()) {
                    return Err(format!("{}/{}: 커널 루트의 추가 .lean 은 복사 목록에 없다 (침묵 제외 방지)", src.display(), name));
                }
            } else if name.to_ascii_lowercase().ends_with(".lean") {
                return Err(format!("{}/{}: .lean 확장자 표기가 다르다 (침묵 제외 방지)", src.display(), name));
            }
        }
        root_entries.push(name);
    }
    let _ = root_entries;
    for rel in ["Core.lean", "Theories.lean", "AuditCmd.lean"] {
        out.push((rel.to_string(), rd(&src.join(rel))?));
    }
    for sub in ["Core", "Theories"] {
        let d = src.join(sub);
        // 손실 변환(to_string_lossy)은 다른 파일을 읽거나 출력 경로를 망가뜨린다. 이름은 UTF-8 이어야 한다.
        // 항목 읽기 오류를 flatten 으로 버리면 읽지 못한 커널 파일이 침묵 소실된다(#769).
        let mut entries: Vec<(String, bool)> = Vec::new();
        for e in fs::read_dir(&d).map_err(|e| format!("{}: {}", d.display(), e))? {
            let e = e.map_err(|e| format!("{}: {}", d.display(), e))?;
            let name = match e.file_name().into_string() {
                Ok(s) => s,
                Err(n) => return Err(format!("{}: 파일 이름이 UTF-8 이 아니다: {:?}", d.display(), n)),
            };
            let ft = e.file_type().map_err(|e| format!("{}: {}", d.display(), e))?;
            // file_type 은 심볼릭 링크를 따라가지 않는다. 링크 디렉터리도 하위 디렉터리처럼 드러낸다.
            let is_dir = if ft.is_symlink() {
                match fs::metadata(e.path()) {
                    Ok(m) => m.is_dir(),
                    // 깨진 링크는 이름으로 판정한다: .lean 이면 읽기에서 오류, 아니면 무시.
                    Err(er) if er.kind() == std::io::ErrorKind::NotFound => false,
                    Err(er) => return Err(format!("{}: {}", d.display(), er)),
                }
            } else {
                ft.is_dir()
            };
            entries.push((name, is_dir));
        }
        entries.sort();
        for (fname, is_dir) in entries {
            if is_dir {
                // 중첩 디렉터리의 .lean 은 복사 대상이 아니므로 조용히 빼지 않고 드러낸다(#769).
                return Err(format!("{}/{}: 커널 하위 디렉터리는 복사하지 않는다 (중첩 .lean 침묵 소실 방지)", sub, fname));
            }
            if fname.ends_with(".lean") {
                out.push((format!("{}/{}", sub, fname), rd(&d.join(&fname))?));
            } else if fname.to_ascii_lowercase().ends_with(".lean") {
                return Err(format!("{}/{}/{}: .lean 확장자 표기가 다르다 (침묵 제외 방지)", src.display(), sub, fname));
            }
        }
    }
    Ok(out)
}

// ------------------------------------------------------------ 이름과 문서 주석

/// `lean_ident(law_id)`: "L" + str(id), [0-9A-Za-z_] 밖의 글자(코드포인트)는 "_".
/// 정제한 경우에는 `_h{sha256 앞 16자리}` 를 붙여 서로 다른 id 가 같은 이름을 만들지 않게 한다 (#410, #823).
/// 정제되지 않은 id 라도 그 이름이 이미 탈출 표지 꼴(`_h` + 16진 8~16자리로 끝남)이면
/// 정제된 id 의 이름을 그대로 적은 것이므로 함께 탈출한다(그래야 두 id 가 한 이름으로 만나지 않는다).
/// 빈 id 도 탈출해 자기 이름을 갖는다.
pub fn lean_ident(v: &V) -> String {
    let s = v.to_py_str();
    let mut o = String::with_capacity(s.len() + 20);
    let mut sanitized = false;
    o.push('L');
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            o.push(c);
        } else {
            o.push('_');
            sanitized = true;
        }
    }
    if sanitized || s.is_empty() || ends_with_escape_marker(&o[1..]) {
        let h = hex(&Sha256::digest(s.as_bytes()));
        o.push_str("_h");
        o.push_str(&h[..16]);
    }
    o
}

/// 탈출 표지를 붙인 이름의 꼴인가: `_h` 뒤에 16진 8~16자리.
/// 탈출 표지는 16진 16자리로만 붙으므로 더 긴 16진수 꼬리는 해당하지 않는다.
fn ends_with_escape_marker(body: &str) -> bool {
    let b = body.as_bytes();
    let mut i = b.len();
    while i > 0 && b[i - 1].is_ascii_hexdigit() {
        i -= 1;
    }
    (8..=16).contains(&(b.len() - i)) && body[..i].ends_with("_h")
}

/// Lean 문서 주석 안에서 주석을 닫거나 여는 `-/`, `/-` 를 깨뜨린다.
pub(crate) fn lean_doc_text(s: &str) -> String {
    s.replace("/-", "/ -").replace("-/", "- /")
}

/// `lean_doc(t)`: `(t or "").replace("/-", "/ -").replace("-/", "- /")`
pub fn lean_doc(v: Option<&V>) -> R<String> {
    match v {
        None => Err("KeyError".into()),
        Some(v) if !v.truthy() => Ok(String::new()),
        Some(V::Str(s)) => Ok(lean_doc_text(s)),
        Some(v) => Err(format!("AttributeError: '{}' object has no attribute 'replace'", v.type_name())),
    }
}

/// 법령 이름·법종처럼 비어 있으면 정의가 뜻을 잃는 문자열 칸(공백만 있는 문자열도 비어 있는 것으로 본다).
fn lean_doc_nonempty(v: Option<&V>, what: &str) -> R<String> {
    match v {
        Some(V::Str(s)) if !klaw_xml::py::strip(s).is_empty() => Ok(lean_doc_text(s)),
        Some(V::Str(_)) => Err(format!("ValueError: {} 가 비어 있다", what)),
        None => Err(format!("KeyError: '{}' 칸이 없다", what)),
        Some(o) => Err(format!("TypeError: {} 는 문자열이어야 한다 ({})", what, o.type_name())),
    }
}

/// 문서 주석에 들어가는 이름·메시지 칸: 문자열이어야 한다. `null`·0 같은 거짓값을
/// 빈 주석으로 접지 않는다(#769).
fn lean_doc_strict(v: Option<&V>, what: &str) -> R<String> {
    match v {
        None => Err(format!("KeyError: '{}' 칸이 없다", what)),
        Some(V::Str(s)) => Ok(lean_doc_text(s)),
        Some(o) => Err(format!("TypeError: {} 는 문자열이어야 한다 ({})", what, o.type_name())),
    }
}

/// 법령 메타(시행일·원문 해시) 검증: 시행일은 문자열, 해시는 문서에 쓰는 앞 16자리 이상 16진수(#769).
fn check_law_meta(l: &V) -> R<(String, String)> {
    let effective = match l.at("effective")? {
        V::Str(s) if !klaw_xml::py::strip(s).is_empty() => lean_doc_text(s),
        V::Str(_) => return Err("ValueError: effective 가 비어 있다".into()),
        o => return Err(format!("TypeError: effective 는 문자열이어야 한다 ({})", o.type_name())),
    };
    let sha = l.at("sha256")?.as_str().ok_or("TypeError: sha256 is not subscriptable")?;
    if sha.len() < 16 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("ValueError: sha256 이 16자리 이상 16진수가 아니다: {:?}", sha));
    }
    Ok((effective, lean_doc_text(&sha.chars().take(16).collect::<String>())))
}

/// Lean `Nat` 리터럴 자리에 끼워 넣는 값은 10진 비음수 정수 글자만 허용한다.
/// 문자열이 Lean 식(예: `0 ∨ True`)으로 주입되는 것을 막는다.
/// Lean `Nat` 리터럴 자릿수 상한. 현실의 조 코드·기간·금액은 이보다 훨씬 짧고,
/// 상한이 없으면 거대한 수 하나가 파일 크기와 커널 `decide` 비용을 폭증시킨다 (#875).
pub(crate) const MAX_NAT_DIGITS: usize = 64;

pub(crate) fn nat_text(v: &V, what: &str) -> R<String> {
    let t = match v {
        V::Int(s) | V::Str(s) => s.clone(),
        _ => return Err(format!("TypeError: {} 는 Nat 정수가 아니다 ({})", what, v.type_name())),
    };
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("ValueError: {} 는 10진 비음수 정수가 아니다: {:?}", what, t));
    }
    if t.trim_start_matches('0').len() > MAX_NAT_DIGITS {
        return Err(format!("ValueError: {} 자릿수가 상한({})을 넘는다", what, MAX_NAT_DIGITS));
    }
    Ok(t)
}

/// Lean `Span` 생성자(`.days`, `.months`, `.years`)에 허용된 단위만 받는다.
fn span_unit_text(v: &V) -> R<&str> {
    match v {
        V::Str(s) if matches!(s.as_str(), "days" | "months" | "years") => Ok(s.as_str()),
        _ => Err(format!("ValueError: 기간 단위가 days·months·years 가 아니다: {}", v.to_py_str())),
    }
}

/// Nat 으로 읽는 수의 정규형 글자(앞자리 0 없음).
/// 정수 `1` 과 문자열 `"1"`, `"01"` 은 Lean 에서 모두 `nat_lit 1` 이므로 같은 수로 다룬다(#823).
fn nat_canon(v: &V, what: &str) -> R<String> {
    let t = nat_text(v, what)?;
    let t = t.trim_start_matches('0');
    Ok(if t.is_empty() { "0".to_string() } else { t.to_string() })
}

/// 조 코드는 1000 이상의 Nat 이다(1000*조 + 가지번호). 0·999 이하는 `제0조`류의
/// 그럴듯한 표기나 `has 0 = false` 정리를 만들므로 경계에서 거부한다 (#875).
pub(crate) fn art_code_canon(v: &V, what: &str) -> R<String> {
    let c = nat_canon(v, what)?;
    if c == "0" || nat_lt(&c, "1000") {
        return Err(format!("ValueError: {} 가 조 코드(1000 이상)가 아니다: {}", what, c));
    }
    Ok(c)
}

/// 참·거짓 자리의 값. 문자열·숫자·목록·사전은 조용히 접지 않고 오류다
/// (`"false"`·`2`·`0.5` 가 참이 되던 경로, #823·#875).
fn flag(v: Option<&V>, what: &str) -> R<bool> {
    match v {
        None | Some(V::Null) => Ok(false),
        Some(V::Bool(b)) => Ok(*b),
        Some(V::Str(s)) => Err(format!("TypeError: {} 는 참·거짓 값이어야 한다 (문자열 {:?})", what, s)),
        Some(o) => Err(format!("TypeError: {} 는 참·거짓 값이어야 한다 ({})", what, o.type_name())),
    }
}

/// 생산자가 항상 채우는 참·거짓 칸(조·항 `deleted`). 누락·`null` 을 현행으로 접지 않는다(#823).
/// 호·목 `deleted` 는 생산자가 거짓일 때 생략하므로 이 검사를 쓰지 않는다.
fn flag_req(v: Option<&V>, what: &str) -> R<bool> {
    match v {
        None | Some(V::Null) => Err(format!("KeyError: '{}' 칸이 없다 (누락·null 을 거짓으로 읽지 않는다)", what)),
        _ => flag(v, what),
    }
}

/// 조가 시행 전(`future`)인가. 생산자는 참일 때만 칸을 실으므로 누락은 거짓이고,
/// 문자열·숫자 같은 깨진 꼴은 참으로 접지 않고 오류다(#840).
fn art_future(a: &V) -> R<bool> {
    flag(a.get("future"), "future")
}

/// 조문 사본 하나의 시간 판정: `(현행 사본인가, 시행 전 사본인가)`.
/// - 현행 사본: `!deleted && !future` (커널 `Art.live`).
/// - 시행 전 사본: `!deleted && future` — 시행일이 오면 현행이 될 수 있는 삭제되지 않은 사본.
///
/// 삭제된 사본은 `future` 여부와 무관하게 둘 다 거짓이다: 시행일이 와도 `live=false` 그대로라
/// "시행일이 오면 포함된다" 에 해당하지 않는다(#840 nb-1). `art_temporal`·`art_shapes`·`law_sig`
/// 가 모두 이 한 함수로 시간 판정을 한다.
fn art_temporal_bits(a: &V) -> R<(bool, bool)> {
    let deleted = flag_req(a.get("deleted"), "deleted")?;
    let future = art_future(a)?;
    Ok((!deleted && !future, !deleted && future))
}

/// 구조 산출물의 `live`: 시행 중인 조만 참이다(삭제·시행 전 모두 거짓, #840).
/// 인용 정리가 "시행 중인 조문"을 주장하므로 삭제 여부만으로 정하면 거짓 주장이 된다.
fn art_live(a: &V) -> R<bool> {
    Ok(art_temporal_bits(a)?.0)
}

/// 조 코드 정규형 → (현행 사본이 있는가, 시행 전 사본이 있는가).
/// 시행 전 조만 있는 코드를 가려 인용·결함 정리의 거짓 명제를 막는다(#840).
type ArtTemporal = HashMap<String, (bool, bool)>;

fn art_temporal(l: &V) -> R<ArtTemporal> {
    let mut out: ArtTemporal = HashMap::new();
    for a in l.at("articles")?.as_list()? {
        let code = art_code_canon(a.at("code")?, "article.code")?;
        let (live, future) = art_temporal_bits(a)?;
        let e = out.entry(code).or_insert((false, false));
        e.0 |= live;
        e.1 |= future;
    }
    Ok(out)
}

/// 이 코드가 시행 중 사본 없이 시행 전 사본만 있는가.
fn future_only(t: Option<&ArtTemporal>, code: &str) -> bool {
    matches!(t.and_then(|m| m.get(code)), Some((false, true)))
}

/// 조문 사본 하나의 커널 `Art` 구조(항 번호·모두 삭제된 항·호·목 목록).
/// `art_lit` 이 방출하는 `(Art.mk … paras items delParas moks)` 와 같은 규칙으로 만들고,
/// 커널 술어(`lean/KLawC/Core/Refs.lean` 의 `Art.matches`·`Law.has*`)를 방출될 `Laws` 값
/// 그대로 평가하는 데 쓴다(#840 nb-1).
#[derive(Default)]
struct ArtShape {
    /// 비-0 항 번호. 삭제된 항도 들어간다(`Art.paras`).
    paras: HashSet<String>,
    /// 그 번호의 항이 모두 삭제된 항 번호(`Art.delParas`).
    del_paras: HashSet<String>,
    /// 삭제되지 않은 항의 삭제되지 않은 호 `(항, 호)`(`Art.items`).
    items: HashSet<(String, String)>,
    /// 삭제되지 않은 목 `(항, 호, 목)`(`Art.moks`).
    moks: HashSet<(String, String, String)>,
}

/// 조 코드 하나의 사본 요약: 현행 사본(`!deleted && !future`)과 삭제되지 않은 시행 전 사본의
/// 구조, 그리고 삭제 사본까지 포함한 사본 존재 여부(`Law.has`).
#[derive(Default)]
struct ShapeCopies {
    live: Vec<ArtShape>,
    future: Vec<ArtShape>,
    any: bool,
}

/// 조 코드 → 사본 구조. 인용·결함이 대상으로 지목한 코드만 담는다(나머지 코드는
/// `ArtTemporal` 의 두 비트로 충분해 메모리를 아낀다).
type LawShapes = HashMap<String, ShapeCopies>;

/// 조문 dict 하나를 `ArtShape` 로. `art_lit` 과 같은 규칙으로 번호를 정규화한다.
fn art_shape(a: &V) -> R<ArtShape> {
    let mut sh = ArtShape::default();
    let mut plist: Vec<(String, &V, bool)> = Vec::new();
    for p in a.at("paras")?.as_list()? {
        let k = nat_canon(p.at("no")?, "para.no")?;
        let d = flag_req(p.get("deleted"), "deleted")?;
        if k != "0" {
            sh.paras.insert(k.clone());
        }
        plist.push((k, p, d));
    }
    let mut dps_key: HashSet<String> = HashSet::new();
    for (pk, _, _) in &plist {
        if pk == "0" || !dps_key.insert(pk.clone()) {
            continue;
        }
        if plist.iter().filter(|(k, _, _)| k == pk).all(|(_, _, d)| *d) {
            sh.del_paras.insert(pk.clone());
        }
    }
    for (pk, p, pd) in &plist {
        if *pd {
            continue;
        }
        for i in p.at("items")?.as_list()? {
            if flag(i.get("deleted"), "deleted")? {
                continue;
            }
            let ik = nat_canon(i.at("no")?, "item.no")?;
            if ik != "0" {
                sh.items.insert((pk.clone(), ik.clone()));
            }
            if let Some(subs) = i.get("subs") {
                for sb in subs.as_list()? {
                    if flag(sb.get("deleted"), "deleted")? {
                        continue;
                    }
                    let sk = nat_canon(sb.at("no")?, "mok.no")?;
                    if sk != "0" {
                        sh.moks.insert((pk.clone(), ik.clone(), sk));
                    }
                }
            }
        }
    }
    Ok(sh)
}

/// 대상으로 지목된 조 코드의 사본 구조를 모은다. `any` 는 삭제 사본까지 포함한 존재(`Law.has`).
fn art_shapes(l: &V, targets: &HashSet<String>) -> R<LawShapes> {
    let mut out: LawShapes = HashMap::new();
    for a in l.at("articles")?.as_list()? {
        let code = art_code_canon(a.at("code")?, "article.code")?;
        if !targets.contains(&code) {
            continue;
        }
        let (live, future_copy) = art_temporal_bits(a)?;
        let e = out.entry(code).or_default();
        e.any = true;
        // 삭제 사본은 `live`·`future` 어느 쪽에도 넣지 않는다. 삭제된 `future` 사본도
        // `art_temporal_bits` 가 시행 전 사본으로 세지 않으므로 여기서도 빠진다(#840 nb-1).
        if !live && !future_copy {
            continue;
        }
        let sh = art_shape(a)?;
        if future_copy {
            e.future.push(sh);
        } else {
            e.live.push(sh);
        }
    }
    Ok(out)
}

/// `Refs.lean` 의 `Art.matches x r` 에서 `x.code == r.art && x.live` 를 뺀 나머지.
/// `x.live` 를 참으로 놓고 부르므로 시행 전 사본을 "시행일이 온 뒤" 모습으로 평가할 때도 쓴다.
fn shape_matches(x: &ArtShape, para: &str, item: &str, mok: &str) -> bool {
    if para != "0" && !(x.paras.contains(para) && !x.del_paras.contains(para)) {
        return false;
    }
    if item != "0" {
        let ok = if para == "0" {
            x.items.iter().any(|(a, b)| {
                (*a == "0" || x.paras.contains(a)) && !x.del_paras.contains(a) && b == item
            })
        } else {
            x.paras.contains(para)
                && !x.del_paras.contains(para)
                && x.items.contains(&(para.to_string(), item.to_string()))
        };
        if !ok {
            return false;
        }
    }
    if mok != "0" {
        if item == "0" {
            return false;
        }
        let ok = if para == "0" {
            x.moks.iter().any(|(a, b, c)| {
                (*a == "0" || x.paras.contains(a))
                    && !x.del_paras.contains(a)
                    && x.items.contains(&(a.clone(), item.to_string()))
                    && b == item
                    && c == mok
            })
        } else {
            x.paras.contains(para)
                && !x.del_paras.contains(para)
                && x.items.contains(&(para.to_string(), item.to_string()))
                && x.moks.contains(&(para.to_string(), item.to_string(), mok.to_string()))
        };
        if !ok {
            return false;
        }
    }
    true
}

/// `Law.hasPara` (삭제된 항도 포함해 현행 사본에 항 번호가 있는가).
fn shapes_has_para(s: &[ArtShape], p: &str) -> bool {
    s.iter().any(|x| x.paras.contains(p))
}

/// `Law.livePara` (현행 사본에 삭제되지 않은 항 번호가 있는가).
fn shapes_live_para(s: &[ArtShape], p: &str) -> bool {
    s.iter().any(|x| x.paras.contains(p) && !x.del_paras.contains(p))
}

/// `Law.hasItem`.
fn shapes_has_item(s: &[ArtShape], p: &str, i: &str) -> bool {
    s.iter().any(|x| {
        (p == "0" || x.paras.contains(p))
            && !x.del_paras.contains(p)
            && x.items.contains(&(p.to_string(), i.to_string()))
    })
}

/// `Law.hasItemAny`.
fn shapes_has_item_any(s: &[ArtShape], i: &str) -> bool {
    s.iter().any(|x| {
        x.items
            .iter()
            .any(|(a, b)| (*a == "0" || x.paras.contains(a)) && !x.del_paras.contains(a) && b == i)
    })
}

/// `Law.hasMok`.
fn shapes_has_mok(s: &[ArtShape], p: &str, i: &str, m: &str) -> bool {
    s.iter().any(|x| {
        (p == "0" || x.paras.contains(p))
            && !x.del_paras.contains(p)
            && (i == "0" || x.items.contains(&(p.to_string(), i.to_string())))
            && x.moks.contains(&(p.to_string(), i.to_string(), m.to_string()))
    })
}

/// `Law.hasMokAny`.
fn shapes_has_mok_any(s: &[ArtShape], i: &str, m: &str) -> bool {
    s.iter().any(|x| {
        x.moks.iter().any(|(a, b, c)| {
            (*a == "0" || x.paras.contains(a))
                && !x.del_paras.contains(a)
                && (*b == "0" || x.items.contains(&(a.clone(), b.clone())))
                && b == i
                && c == m
        })
    })
}

/// 결함 kind 가 대상 조(`dst_art`)를 쓰는가. 이 kind 들만 시행 전 사본 필터를 거친다.
fn fault_uses_dst_art(kind: &str) -> bool {
    matches!(
        kind,
        "danglingArticle"
            | "addendumDangling"
            | "deletedArticle"
            | "danglingPara"
            | "deletedPara"
            | "danglingItem"
            | "deletedItem"
            | "danglingMok"
            | "deletedMok"
    )
}

/// 방출될 결함 정리의 명제가 방출될 `Laws` 값(=현행 사본 구조)에서 거짓인가(#840 nb-1).
/// `prop` 의 양성 전제(`has*`/`livePara`/`hasItem`/`hasMok`)가 현행 사본에서 거짓이 되는
/// 경우를 그대로 옮긴다. `any` 는 삭제 사본까지 포함한 조 존재(`Law.has`).
fn fault_prop_false(kind: &str, live: &[ArtShape], any: bool, p: &str, i: &str, m: &str) -> bool {
    match kind {
        "danglingArticle" | "addendumDangling" => any,
        "deletedArticle" => !any || !live.is_empty(),
        "danglingPara" => !any || shapes_has_para(live, p),
        "deletedPara" => !shapes_has_para(live, p) || shapes_live_para(live, p),
        "danglingItem" | "deletedItem" => {
            if p != "0" {
                !shapes_live_para(live, p) || shapes_has_item(live, p, i)
            } else {
                !any || shapes_has_item_any(live, i)
            }
        }
        "danglingMok" | "deletedMok" => {
            if i != "0" && p != "0" {
                !shapes_has_item(live, p, i) || shapes_has_mok(live, p, i, m)
            } else if i != "0" {
                !shapes_has_item_any(live, i) || shapes_has_mok_any(live, i, m)
            } else if p != "0" {
                !shapes_live_para(live, p) || shapes_has_mok(live, p, "0", m)
            } else {
                live.is_empty() || shapes_has_mok_any(live, "0", m)
            }
        }
        _ => false,
    }
}

/// 결함의 대상(조·항·호·목)이 현행 사본에 있는가(#840 nb-1).
fn fault_target_live(kind: &str, live: &[ArtShape], p: &str, i: &str, m: &str) -> bool {
    match kind {
        "danglingArticle" | "addendumDangling" | "deletedArticle" => !live.is_empty(),
        "danglingPara" | "deletedPara" => shapes_has_para(live, p),
        "danglingItem" | "deletedItem" => {
            if p != "0" {
                shapes_has_item(live, p, i)
            } else {
                shapes_has_item_any(live, i)
            }
        }
        "danglingMok" | "deletedMok" => {
            if i != "0" && p != "0" {
                shapes_has_mok(live, p, i, m)
            } else if i != "0" {
                shapes_has_mok_any(live, i, m)
            } else if p != "0" {
                shapes_has_mok(live, p, "0", m)
            } else {
                shapes_has_mok_any(live, "0", m)
            }
        }
        _ => true,
    }
}

/// 시행 전 사본(`future`, 삭제되지 않은 `future` 사본만 모은 구조)을 현행으로 볼 때 결함 명제가
/// 성립해 혼합 사본 차이로 결함이 설명되는가(#840 후속 NB-3, #1229 NB-1·NB-2, INV-03).
/// 현행 사본(`live`)과 시행 전 사본(`future`) 어디에서도 성립하지 않는 거짓 A등급 결함(예: 양쪽
/// 사본 모두에 살아 있는 항·호·목을 없다거나 삭제됐다고 하는 결함)은 혼합 사본 탓이 아니므로
/// 제외하지 않고 그대로 방출해 커널(`decide +kernel`)에서 실패하게 둔다.
///
/// 경계는 보수적이다(#1229 NB-1): 여기서 '성립'은 방출될 정리의 명제 전체(양성 전제인
/// `hasPara`·`livePara`·`hasItem`·`hasMok` 까지)가 시행 전 사본을 현행으로 볼 때 참이라는 뜻이다.
/// 따라서 시행 전 사본이 대상을 목록에서 생략하거나(예: `deletedPara` 의 `hasPara` 전제) 상위
/// 호·항을 `deleted:true` 로 삭제해(예: `deletedMok` 의 `hasItem` 전제) 명제가 시행 전 사본에서도
/// 거짓이면 설명되지 않는 것으로 보고 제외하지 않는다. 이 경계는 `crates/klaw-emit/README.md` 와
/// `tests/repro_840.rs::future_omitted_para_or_deleted_parent_is_not_explained_boundary_pinned` 가
/// 양성·음성 대조로 고정한다.
///
/// `future.iter().any(...)` 가 시행 전 사본 존재 확인과 사본별 성립 판정의 단일 진리다(`has_future` 와
/// 같은 `art_temporal_bits` 원천이라 빈 슬라이스면 `false` — #1229 NB-2, #1230 NB-1). 합산 슬라이스가
/// 아니라 개별 시행 전 사본(`std::slice::from_ref(sh)`) 단위로 판정하므로, 단계별 시행 전 사본이 여럿일 때
/// 다른 시행 전 사본의 생존 항·호·목이 유효한 설명을 가리지 않고 두 비설명 사본의 교차 전제 합성도 일어나지 않는다.
fn fault_explained_by_future(
    kind: &str,
    future: &[ArtShape],
    any: bool,
    p: &str,
    i: &str,
    m: &str,
) -> bool {
    future
        .iter()
        .any(|sh| !fault_prop_false(kind, std::slice::from_ref(sh), any, p, i, m))
}

/// `Ref.sort_key` 한 칸(정규형 자연수 글자)을 Nat 글자로. 0 은 빈 글자로 들어 있다.
fn sort_key_canon(k: &(usize, String)) -> &str {
    if k.1.is_empty() {
        "0"
    } else {
        k.1.as_str()
    }
}

/// 10진 비음수 글자끼리의 `<` 비교(자릿수 → 사전순). 빅 정수를 u64 로 줄이지 않는다.
fn nat_lt(a: &str, b: &str) -> bool {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b)) == std::cmp::Ordering::Less
}

/// `artlabel(code)`: 조 코드 `제N조[의M]`. 조 코드는 1000 이상의 10진 정수다.
/// 0·음수·불리언·1000 미만은 조 표기가 아니므로 문서 주석을 그럴듯하게 채우지 않고 오류다(#823).
pub(crate) fn artlabel(v: &V) -> R<String> {
    let t = match v {
        V::Int(s) => s.clone(),
        _ => return Err(format!("TypeError: 조 번호는 정수여야 한다 ({})", v.type_name())),
    };
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("ValueError: 조 번호가 10진 비음수 정수가 아니다: {:?}", t));
    }
    let canon = t.trim_start_matches('0');
    if canon.is_empty() || nat_lt(canon, "1000") {
        return Err(format!("ValueError: 조 번호가 조 코드(1000 이상)가 아니다: {}", t));
    }
    if canon.len() > MAX_NAT_DIGITS {
        return Err(format!("ValueError: 조 번호 자릿수가 상한({})을 넘는다", MAX_NAT_DIGITS));
    }
    let (n, b) = divmod1000(canon);
    Ok(if b != 0 { format!("제{}조의{}", n, b) } else { format!("제{}조", n) })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

/// `fault_key(f, seen)`
fn fault_key(f: &V, seen: &mut HashMap<String, u32>) -> String {
    let vals = V::List(FAULT_KEY_FIELDS.iter().map(|k| f.get(k).cloned().unwrap_or(V::Null)).collect());
    let mut j = String::new();
    vals.json(&mut j);
    let h = hex(&Sha256::digest(j.as_bytes()))[..8].to_string();
    let n = seen.entry(h.clone()).or_insert(0);
    *n += 1;
    if *n == 1 {
        h
    } else {
        format!("{}_{}", h, n)
    }
}

// ------------------------------------------------------------ 목록 리터럴

/// `(cN (nat_lit x0) (cN (nat_lit x1) … nilN))` 꼴. 파이썬은 뒤에서부터 감싸며, 뒤에서 i번째 원소 뒤에 sep(i) 가 온다.
fn leaf_list<T>(xs: &[T], nil: &str, every: usize, nl: &str, head: impl Fn(&mut String, &T) -> R<()>) -> R<String> {
    let n = xs.len();
    let mut s = String::new();
    for (j, x) in xs.iter().enumerate() {
        head(&mut s, x)?;
        let i = n - j;
        if i % every == 0 {
            s.push_str(nl);
        } else {
            s.push(' ');
        }
    }
    s.push_str(nil);
    for _ in 0..n {
        s.push(')');
    }
    Ok(s)
}

fn nat(s: &mut String, v: &V) -> R<()> {
    s.push_str("(nat_lit ");
    s.push_str(&nat_text(v, "nat")?);
    s.push(')');
    Ok(())
}

fn emit_list_n(xs: &[&V]) -> R<String> {
    if xs.is_empty() {
        return Ok("nilN".into());
    }
    if xs.len() <= LEAN_LIST_LEAF {
        return leaf_list(xs, "nilN", 8, "\n      ", |s, x| {
            s.push_str("(cN ");
            nat(s, x)
        });
    }
    let m = xs.len() / 2;
    Ok(format!("(appN\n      {}\n      {})", emit_list_n(&xs[..m])?, emit_list_n(&xs[m..])?))
}

fn emit_list_p2(xs: &[(&V, &V)]) -> R<String> {
    if xs.is_empty() {
        return Ok("nilP2".into());
    }
    if xs.len() <= LEAN_LIST_LEAF {
        return leaf_list(xs, "nilP2", 4, "\n      ", |s, (x, y)| {
            s.push_str("(cP2 ");
            nat(s, x)?;
            s.push(' ');
            nat(s, y)
        });
    }
    let m = xs.len() / 2;
    Ok(format!("(appP2\n      {}\n      {})", emit_list_p2(&xs[..m])?, emit_list_p2(&xs[m..])?))
}

fn emit_list_p3(xs: &[(&V, &V, &V)]) -> R<String> {
    if xs.is_empty() {
        return Ok("nilP3".into());
    }
    if xs.len() <= LEAN_LIST_LEAF {
        return leaf_list(xs, "nilP3", 4, "\n      ", |s, (x, y, z)| {
            s.push_str("(cP3 ");
            nat(s, x)?;
            s.push(' ');
            nat(s, y)?;
            s.push(' ');
            nat(s, z)
        });
    }
    let m = xs.len() / 2;
    Ok(format!("(appP3\n      {}\n      {})", emit_list_p3(&xs[..m])?, emit_list_p3(&xs[m..])?))
}

/// 인용 하나. r5 는 `(nat_lit src_art) (nat_lit dst_art) (nat_lit dst_para) (nat_lit dst_item) (nat_lit dst_mok)` 을
/// 미리 만든 글자(값 다섯 개를 따로 들고 있지 않아 메모리를 아낀다).
/// `sort_key` 는 `(dst_art, src_art, dst_para, dst_item, dst_mok)` 의 정밀 자연수 정렬 키로,
/// `Core/Refs.lean` 의 `mergeTree`(`checkRefsSorted`) 단일 패스 검증을 위해 수신 조문 오름차순으로 정렬하는 데 쓴다.
struct Ref {
    phys: usize,
    dst: V,
    /// 원본·대상 조 코드 정규형. 시행 전 조 인용을 증명 범위에서 가르는 데 쓴다(#840).
    src_art: String,
    dst_art: String,
    sort_key: [(usize, String); 5],
    dst_name: Option<V>,
    canon_key: String,
    r5: String,
}

fn nat_sort_key(v: &V) -> (usize, String) {
    let mut raw = String::new();
    v.py_str(&mut raw);
    let trimmed = raw.trim_start_matches('0');
    (trimmed.len(), trimmed.to_string())
}

fn emit_list_r5(rs: &[&Ref]) -> R<String> {
    if rs.is_empty() {
        return Ok("nilR5".into());
    }
    if rs.len() <= LEAN_LIST_LEAF {
        return leaf_list(rs, "nilR5", 2, "\n    ", |s, r| {
            s.push_str("(cR5 ");
            s.push_str(&r.r5);
            Ok(())
        });
    }
    let m = rs.len() / 2;
    Ok(format!("(appR5\n    {}\n    {})", emit_list_r5(&rs[..m])?, emit_list_r5(&rs[m..])?))
}

fn emit_list_rg(gs: &[&str]) -> String {
    if gs.is_empty() {
        return "nilRG".into();
    }
    if gs.len() <= LEAN_LIST_LEAF {
        let mut s = String::new();
        for g in gs {
            s.push_str("(cRG ");
            s.push_str(g);
            s.push_str("\n    ");
        }
        s.push_str("nilRG");
        for _ in 0..gs.len() {
            s.push(')');
        }
        return s;
    }
    let m = gs.len() / 2;
    format!("(appRG\n    {}\n    {})", emit_list_rg(&gs[..m]), emit_list_rg(&gs[m..]))
}

// ------------------------------------------------------------ 조 리터럴

/// 살아 있는 호의 목록을 정규형 문자열로 모은다(중복 호가 서로 다른 목을 합쳐 없던 구조를 만들지 않게).
fn live_subs_sig(i: &V) -> R<Vec<String>> {
    let mut out = Vec::new();
    if let Some(subs) = i.get("subs") {
        for sb in subs.as_list()? {
            if flag(sb.get("deleted"), "deleted")? {
                continue;
            }
            out.push(nat_canon(sb.at("no")?, "mok.no")?);
        }
    }
    out.sort();
    Ok(out)
}

/// 한 항의 살아 있는 호 구조: (호 번호, 목 번호들) 목록(정렬).
fn live_items_sig(p: &V) -> R<Vec<(String, Vec<String>)>> {
    let mut out = Vec::new();
    for i in p.at("items")?.as_list()? {
        if flag(i.get("deleted"), "deleted")? {
            continue;
        }
        out.push((nat_canon(i.at("no")?, "item.no")?, live_subs_sig(i)?));
    }
    out.sort();
    Ok(out)
}

/// `art_lit(a)`. a 는 조 dict.
/// 항·호·목·별표 번호는 Nat 으로 읽으므로, 자료형(`1` / `"1"` / `"01"`)이 달라도 같은 수면 같은 번호다(#823).
/// 같은 번호가 다시 오면 목록에 두 번 넣지 않는다(처음 자리를 지킨다).
/// 다만 같은 번호의 항·호가 서로 다른 구조를 가지면 합쳐서 없던 구조를 만들지 않고 오류다(#875).
fn art_lit(a: &V) -> R<String> {
    art_code_canon(a.at("code")?, "article.code")?;
    let paras = a.at("paras")?.as_list()?;
    let deleted = flag_req(a.get("deleted"), "deleted")?;
    // live 는 시행 중(!deleted && !future)이다(#840). 중복 구조 충돌 검사는
    // 시행 전 조에서도 구조 오류를 침묵 통과시키지 않게 deleted 기준으로만 가른다.
    let live = !deleted && !art_future(a)?;
    // (정규형 번호, 항 번호, 항 dict, 삭제 여부) — 번호 정규형으로 같은 수를 가른다
    let mut plist: Vec<(String, &V, &V, bool)> = Vec::with_capacity(paras.len());
    let mut ps: Vec<&V> = Vec::new();
    let mut ps_key: HashSet<String> = HashSet::new();
    let mut para_sig: HashMap<String, Vec<(String, Vec<String>)>> = HashMap::new();
    for p in paras {
        let no = p.at("no")?;
        let k = nat_canon(no, "para.no")?;
        let d = flag_req(p.get("deleted"), "deleted")?;
        // 삭제된 조는 Lean 커널(Refs.lean)의 항·호·목 술어가 모두 x.live 를
        // 전제로 하므로 check_law 와 같게 삭제된 조 안의 중복 구조 잔재는 거부하지 않는다.
        // 시행 전 조(live == false)도 구조 충돌은 거부한다: 시행일이 오면 그대로 현행이 된다.
        if !deleted && !d {
            let sig = live_items_sig(p)?;
            if let Some(prev) = para_sig.get(&k) {
                if prev != &sig {
                    return Err(format!("ValueError: 같은 조에 같은 번호의 항 {} 이 서로 다른 호 구조로 중복됐다", k));
                }
            } else {
                para_sig.insert(k.clone(), sig);
            }
        }
        if k != "0" && ps_key.insert(k.clone()) {
            ps.push(no);
        }
        plist.push((k, no, p, d));
    }
    let mut its: Vec<(&V, &V)> = Vec::new();
    let mut its_key: HashSet<(String, String)> = HashSet::new();
    for (pk, pno, p, pd) in &plist {
        if *pd {
            continue;
        }
        // 한 항 안에 같은 호 번호가 서로 다른 목 목록으로 중복된 경우도 합치지 않는다.
        let mut item_sig: HashMap<String, Vec<String>> = HashMap::new();
        for i in p.at("items")?.as_list()? {
            if flag(i.get("deleted"), "deleted")? {
                continue;
            }
            let ino = i.at("no")?;
            // 0번은 항·호·목 모두 "없음" 자리표시다: 목록에는 넣지 않되 그 아래 단위는 남긴다(#769).
            let ik = nat_canon(ino, "item.no")?;
            let s = live_subs_sig(i)?;
            if !deleted {
                if let Some(prev) = item_sig.get(&ik) {
                    if prev != &s {
                        return Err(format!(
                            "ValueError: 제{}항의 같은 호 번호 {} 가 서로 다른 목 구조로 중복됐다",
                            pk, ik
                        ));
                    }
                } else {
                    item_sig.insert(ik.clone(), s);
                }
            }
            if ik != "0" && its_key.insert((pk.clone(), ik)) {
                its.push((*pno, ino));
            }
        }
    }
    // dps: 그 번호의 항이 모두 삭제된 번호 (첫 자리 순서 → 수치 오름차순 정렬)
    let mut dps_pairs: Vec<(&str, &V)> = Vec::new();
    let mut dps_key: HashSet<String> = HashSet::new();
    for (pk, pno, _, _) in &plist {
        if pk == "0" {
            continue;
        }
        let all = plist.iter().filter(|(k, _, _, _)| k == pk).all(|(_, _, _, d)| *d);
        if all && dps_key.insert(pk.clone()) {
            dps_pairs.push((pk.as_str(), *pno));
        }
    }
    dps_pairs.sort_by(|a, b| nat_cmp(a.0, b.0));
    let dps: Vec<&V> = dps_pairs.into_iter().map(|(_, v)| v).collect();
    let mut mks: Vec<(&V, &V, &V)> = Vec::new();
    let mut mks_key: HashSet<(String, String, String)> = HashSet::new();
    for (pk, pno, p, pd) in &plist {
        if *pd {
            continue;
        }
        for i in p.at("items")?.as_list()? {
            if flag(i.get("deleted"), "deleted")? {
                continue;
            }
            let ino = i.at("no")?;
            let ik = nat_canon(ino, "item.no")?;
            if let Some(subs) = i.get("subs") {
                for sb in subs.as_list()? {
                    if flag(sb.get("deleted"), "deleted")? {
                        continue;
                    }
                    let sno = sb.at("no")?;
                    let sk = nat_canon(sno, "mok.no")?;
                    if sk != "0" && mks_key.insert((pk.clone(), ik.clone(), sk)) {
                        mks.push((*pno, ino, sno));
                    }
                }
            }
        }
    }
    let mut s = String::from("(Art.mk ");
    nat(&mut s, a.at("code")?)?;
    s.push_str(if live { " true " } else { " false " });
    s.push_str(&emit_list_n(&ps)?);
    s.push(' ');
    s.push_str(&emit_list_p2(&its)?);
    s.push(' ');
    s.push_str(&emit_list_n(&dps)?);
    s.push(' ');
    s.push_str(&emit_list_p3(&mks)?);
    s.push(')');
    Ok(s)
}

/// 결함 `kind` 의 정본 표기. 표기만 다른(대소문자·구분자) kind 는 날짜·기간 수집에서
/// 조용히 빠지므로 오류로 알린다(#823).
const FAULT_KINDS: [&str; 15] = [
    "invalidDate",
    "validityExpired",
    "provisionExpired",
    "effectiveDate",
    "danglingArticle",
    "addendumDangling",
    "deletedArticle",
    "danglingPara",
    "deletedPara",
    "danglingItem",
    "deletedItem",
    "danglingMok",
    "deletedMok",
    "danglingAnnex",
    "duplicateArticle",
];

fn kind_norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 결함 `kind`: 문자열이어야 하고, 정본 표기와 글자만 다른 변형은 받지 않는다.
fn fault_kind(v: &V) -> R<&str> {
    let s = match v {
        V::Str(s) => s.as_str(),
        o => return Err(format!("TypeError: 결함 kind 는 문자열이어야 한다 ({})", o.type_name())),
    };
    let n = kind_norm(s);
    if let Some(c) = FAULT_KINDS.iter().find(|c| kind_norm(c) == n) {
        if *c != s {
            return Err(format!("ValueError: 결함 kind 표기가 다르다: {:?} (정본 {:?})", s, c));
        }
    }
    Ok(s)
}

/// 10진 비음수 글자끼리의 순서(자릿수 → 사전순).
fn nat_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// `[연, 월, 일]` 을 정규형 10진 글자로. 정수와 숫자 문자열은 같은 수로 읽는다(#823).
fn date_parts(v: &V) -> R<(String, String, String)> {
    let a = v.as_list()?;
    if a.len() != 3 {
        return Err(format!("ValueError: 날짜가 세 수가 아니다: {}", v.to_py_str()));
    }
    Ok((nat_canon(&a[0], "date.year")?, nat_canon(&a[1], "date.month")?, nat_canon(&a[2], "date.day")?))
}

fn leap_year(y: &str) -> bool {
    let d = |k: u64| pyval::int_mod(y, k) == 0;
    d(4) && (!d(100) || d(400))
}

/// `lean/KLawC/Core/Calendar.lean` 의 `Date.valid y m d` 와 같은 판정.
fn date_valid(y: &str, m: &str, d: &str) -> bool {
    let days = match m.parse::<u64>().ok() {
        Some(1) | Some(3) | Some(5) | Some(7) | Some(8) | Some(10) | Some(12) => 31,
        Some(4) | Some(6) | Some(9) | Some(11) => 30,
        Some(2) => {
            if leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    if days == 0 {
        return false;
    }
    // 1 ≤ y, 1 ≤ d ≤ days (연도 0은 없음, #771)
    !nat_lt(y, "1") && !nat_lt(d, "1") && !nat_lt(&days.to_string(), d)
}

/// 생성하지 않는(문맥 전용 등) 법령도 emit 이 읽는 자리의 꼴은 검사한다(#823).
/// `law_chunk` 와 같은 자리를 읽되 생성 글자는 만들지 않는다.
fn check_law(l: &V) -> R<()> {
    lean_doc_nonempty(l.get("name"), "name")?;
    lean_doc_nonempty(l.get("kind"), "kind")?;
    check_law_meta(l)?;
    let arts = l.at("articles")?.as_list()?;
    if arts.is_empty() {
        return Err("ValueError: 법령의 articles 가 비어 있다".into());
    }
    for a in arts {
        art_code_canon(a.at("code")?, "article.code")?;
        let a_del = flag_req(a.get("deleted"), "deleted")?;
        // 생성하지 않는 법령도 future 꼴은 검사한다: 문자열 "true" 가 시행 전 표시로
        // 접히거나 조용히 버려지지 않게 한다(#840).
        art_future(a)?;
        let mut para_sig: HashMap<String, Vec<(String, Vec<String>)>> = HashMap::new();
        for p in a.at("paras")?.as_list()? {
            let pk = nat_canon(p.at("no")?, "para.no")?;
            let p_del = flag_req(p.get("deleted"), "deleted")?;
            let items = match (p_del, p.get("items")) {
                (true, None) => &[][..],
                _ => p.at("items")?.as_list()?,
            };
            let mut item_sig: HashMap<String, Vec<String>> = HashMap::new();
            for i in items {
                let i_del = flag(i.get("deleted"), "deleted")?;
                let ik_opt = match (i_del, i.get("no")) {
                    (true, None) => None,
                    _ => Some(nat_canon(i.at("no")?, "item.no")?),
                };
                if let Some(subs) = i.get("subs") {
                    for sb in subs.as_list()? {
                        let s_del = flag(sb.get("deleted"), "deleted")?;
                        match (s_del, sb.get("no")) {
                            (true, None) => {}
                            _ => {
                                nat_canon(sb.at("no")?, "mok.no")?;
                            }
                        }
                    }
                }
                // 삭제된 조는 생성 대상이 아니므로 그 안의 중복 구조 잔재로 거부하지
                // 않는다. 번호 형식 검사는 위에서 그대로 한다.
                if !a_del && !p_del && !i_del {
                    if let Some(ik) = ik_opt {
                        let s = live_subs_sig(i)?;
                        if let Some(prev) = item_sig.get(&ik) {
                            if prev != &s {
                                return Err(format!(
                                    "ValueError: 제{}항의 같은 호 번호 {} 가 서로 다른 목 구조로 중복됐다",
                                    pk, ik
                                ));
                            }
                        } else {
                            item_sig.insert(ik, s);
                        }
                    }
                }
            }
            if !a_del && !p_del {
                let sig = live_items_sig(p)?;
                if let Some(prev) = para_sig.get(&pk) {
                    if prev != &sig {
                        return Err(format!("ValueError: 같은 조에 같은 번호의 항 {} 이 서로 다른 호 구조로 중복됐다", pk));
                    }
                } else {
                    para_sig.insert(pk, sig);
                }
            }
        }
    }
    if let Some(an) = l.get("annexes") {
        for x in an.as_list()? {
            nat_canon(x.at("kind")?, "annex.kind")?;
            nat_canon(x.at("code")?, "annex.code")?;
        }
    }
    Ok(())
}

/// 안정 정렬, 비교는 파이썬 `<`. 비교 오류는 TypeError 로 돌려준다.
fn sort_by_py<T>(xs: &mut [T], k: impl Fn(&T) -> &V) -> R<()> {
    let mut err = None;
    xs.sort_by(|a, b| match py_cmp(k(a), k(b)) {
        Ok(o) => o,
        Err(e) => {
            err.get_or_insert(e);
            std::cmp::Ordering::Equal
        }
    });
    err.map_or(Ok(()), Err)
}

fn emit_list_art(xs: &[&V]) -> R<String> {
    if xs.is_empty() {
        return Ok("nilA".into());
    }
    if xs.len() <= LEAN_LIST_LEAF {
        let mut s = String::new();
        for a in xs {
            s.push_str("(cA\n    ");
            s.push_str(&art_lit(a)?);
            s.push_str("\n    ");
        }
        s.push_str("nilA");
        for _ in 0..xs.len() {
            s.push(')');
        }
        return Ok(s);
    }
    let m = xs.len() / 2;
    Ok(format!("(appA\n    {}\n    {})", emit_list_art(&xs[..m])?, emit_list_art(&xs[m..])?))
}

fn tree_lit(xs: &[&V]) -> R<String> {
    if xs.is_empty() {
        return Ok("ATree.leaf".into());
    }
    let m = xs.len() / 2;
    Ok(format!("(ATree.node\n    {}\n    {}\n    {})", tree_lit(&xs[..m])?, art_lit(xs[m])?, tree_lit(&xs[m + 1..])?))
}

/// 법령 하나의 `Laws/B??.lean` 조각: 문서 주석 줄 + "\n" + def.
fn law_chunk(l: &V, numeric: &str) -> R<String> {
    let id = l.at("id")?;
    let i_ = lean_ident(id);
    // by_code: 정규형 조 번호별 사본 (번호 처음 나온 순서) → 수치 오름차순 정렬(#823)
    // 문자열·앞자리 0 변형("10000", "01000")이 섞여도 ATree 이진 탐색 순서(code 오름차순)를 지킨다.
    let mut codes: Vec<String> = Vec::new();
    let mut by_code: HashMap<String, Vec<&V>> = HashMap::new();
    let articles = l.at("articles")?.as_list()?;
    if articles.is_empty() {
        return Err("ValueError: 법령의 articles 가 비어 있다".into());
    }
    for a in articles {
        let c = a.at("code")?;
        let k = art_code_canon(c, "article.code")?;
        let e = by_code.entry(k.clone()).or_default();
        if e.is_empty() {
            codes.push(k);
        }
        e.push(a);
    }
    codes.sort_by(|a, b| nat_cmp(a, b));
    let (mut primary, mut dups): (Vec<&V>, Vec<&V>) = (Vec::new(), Vec::new());
    for k in codes {
        let mut cs = by_code.remove(&k).unwrap();
        // key=(not live, -len(paras)), 안정 정렬. 시행 중 사본이 대표(트리)가 되고
        // 삭제·시행 전 사본은 dups 로 간다(#840).
        let mut keyed: Vec<(bool, usize, &V)> = Vec::with_capacity(cs.len());
        for a in cs.drain(..) {
            keyed.push((!art_live(a)?, a.at("paras")?.as_list()?.len(), a));
        }
        keyed.sort_by(|x, y| x.0.cmp(&y.0).then_with(|| y.1.cmp(&x.1)));
        let mut it = keyed.into_iter();
        primary.push(it.next().unwrap().2);
        dups.extend(it.map(|x| x.2));
    }
    let mut ax: Vec<(&V, &V)> = Vec::new();
    let mut ax_key: HashSet<(String, String)> = HashSet::new();
    if let Some(an) = l.get("annexes") {
        for x in an.as_list()? {
            let k = x.at("kind")?;
            let c = x.at("code")?;
            if ax_key.insert((nat_canon(k, "annex.kind")?, nat_canon(c, "annex.code")?)) {
                ax.push((k, c));
            }
        }
    }
    let (effective, sha16) = check_law_meta(l)?;
    Ok(format!(
        "/-- 「{}」 ({}, 시행 {}, 원문 sha256 {}) -/\nnoncomputable def {} : Law := Law.mk (nat_lit {})\n  {}\n  {}\n  {}\n",
        lean_doc_nonempty(l.get("name"), "name")?,
        lean_doc_nonempty(l.get("kind"), "kind")?,
        effective,
        sha16,
        i_,
        numeric,
        tree_lit(&primary)?,
        emit_list_art(&dups)?,
        emit_list_p2(&ax)?
    ))
}

/// 법령 이름 대조 키: 생산자(klaw-resolve)가 쓰는 `name_key` 와 같게 공백을 지우고
/// 가운뎃점 표기(·・‧)를 ㆍ 로 접는다(`norm(s).translate(_DOTS_FOLD)`).
fn law_name_key(s: &str) -> String {
    klaw_xml::py::norm(s)
        .chars()
        .map(|c| match c {
            '\u{00B7}' | '\u{30FB}' | '\u{2027}' => '\u{318D}',
            c => c,
        })
        .collect()
}

/// `status: ok` 인용 하나를 커널 증명 범위에서 뺄 것인가(#840, nb-1).
/// - 코드 단위: 원본·대상 조가 시행 중 사본 없이 시행 전 사본만 있는 코드면 뺀다(기존 규칙).
/// - 사본 단위: 현행 사본이 인용(항·호·목)을 만족하지 못하고, 시행 전 사본을 현행으로 볼 때
///   만족하면 뺀다. 현행 사본이 만족하는 인용은 혼합 사본이어도 `Ref.spec` 이 참이므로
///   그대로 증명한다(현행 사본 고유의 항·호·목을 가리키는 인용도 같은 이유로 남는다).
fn ref_is_future(
    law_shapes: &HashMap<String, Arc<LawShapes>>,
    src_temporal: Option<&ArtTemporal>,
    dst_key: &str,
    dst_temporal: Option<&ArtTemporal>,
    r: &Ref,
) -> bool {
    if future_only(src_temporal, &r.src_art) || future_only(dst_temporal, &r.dst_art) {
        return true;
    }
    let src_live = src_temporal
        .and_then(|t| t.get(&r.src_art))
        .map(|c| c.0)
        .unwrap_or(false);
    let src_any = src_temporal
        .and_then(|t| t.get(&r.src_art))
        .map(|c| c.0 || c.1)
        .unwrap_or(false);
    let p = sort_key_canon(&r.sort_key[2]);
    let i = sort_key_canon(&r.sort_key[3]);
    let m = sort_key_canon(&r.sort_key[4]);
    let copies = law_shapes.get(dst_key).and_then(|m2| m2.get(&r.dst_art));
    let (dst_live, dst_any) = match copies {
        Some(c) => (
            c.live.iter().any(|x| shape_matches(x, p, i, m)),
            c.live
                .iter()
                .chain(c.future.iter())
                .any(|x| shape_matches(x, p, i, m)),
        ),
        None => (false, false),
    };
    !(src_live && dst_live) && (src_any && dst_any)
}

/// 법령 하나의 `Refs/R??.lean` 구성 요소:
/// - `ref_groups`: `(cRG <src> <dst> <sorted_r5> ...)` 에 들어갈 정렬된 `(발신, 수신)` 인용 그룹 조각과 인용 건수 목록
/// - `fault_text`: A 등급 구조 결함 개별 정리(`theorem <law>_fault_<hash>`) 줄 묶음
/// 대상 법령 이름(dst_name)은 최종 법령 표(`law_names`)와 대조한다(#875).
fn ref_chunk(
    refs_path: &Path,
    faults_path: &Path,
    id_str: &str,
    name_raw: &str,
    law_names: &HashMap<String, String>,
    law_temporal: &HashMap<String, Arc<ArtTemporal>>,
    law_shapes: &HashMap<String, Arc<LawShapes>>,
    src_key: &str,
    rs: &[Ref],
    fs: &[(usize, V)],
) -> R<(String, Vec<(String, usize, String)>, String, Vec<String>)> {
    let i_ = lean_ident(&V::Str(id_str.to_string()));
    let name = lean_doc_text(name_raw);
    let mut ref_groups: Vec<(String, usize, String)> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    // 시행 전 조를 원본·대상으로 하는 인용은 "시행 중인 조문" 정리의 범위 밖이다.
    // 거짓 명제를 만들지 않게 증명 그룹에서 빼되, 건수를 경고로 드러낸다(#840).
    // 인용 자체는 refs 입력과 check 판정에 그대로 남는다.
    let src_temporal = law_temporal.get(src_key).map(|t| t.as_ref());
    let mut live_rs: Vec<&Ref> = Vec::with_capacity(rs.len());
    let mut future_refs = 0usize;
    for r in rs {
        let dst_key = r.dst.key()?;
        let dst_temporal = law_temporal.get(&dst_key).map(|t| t.as_ref());
        if ref_is_future(law_shapes, src_temporal, &dst_key, dst_temporal, r) {
            future_refs += 1;
        } else {
            live_rs.push(r);
        }
    }
    if future_refs > 0 {
        warnings.push(format!(
            "법령 {}: 시행 전 조를 원본·대상으로 하는 인용 {}건은 커널 증명 범위에서 제외했다 (시행일이 오면 포함된다)",
            id_str, future_refs
        ));
    }
    if !live_rs.is_empty() {
        let mut order: Vec<&V> = Vec::new();
        let mut by_dst: HashMap<String, Vec<&Ref>> = HashMap::new();
        for r in live_rs {
            let e = by_dst.entry(r.dst.key()?).or_default();
            if e.is_empty() {
                order.push(&r.dst);
            }
            e.push(r);
        }
        sort_by_py(&mut order, |x| *x)?;
        for d in order {
            let dkey = d.key()?;
            let mut group = by_dst.remove(&dkey).unwrap();
            group.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
            let dn = lean_ident(d);
            // 같은 인용 5-튜플이 여러 번 와도(수 표기·dst_name 유무와 무관하게) 목록과 개수는 한 번만 센다(#823).
            let mut uniq: Vec<&Ref> = Vec::new();
            let mut seen_rows: HashSet<&str> = HashSet::new();
            for r in group.iter() {
                if seen_rows.insert(r.canon_key.as_str()) {
                    uniq.push(*r);
                }
            }
            // dst_name 이 실제 대상 법령 이름과 같은지 행마다 대조한다 (#875).
            // 행마다 이름이 다르면 `·` 로 이어 붙이지 않고 오류다.
            let actual = match law_names.get(&dkey) {
                Some(n) => n.as_str(),
                None => {
                    let first_phys = group.first().map(|r| r.phys).unwrap_or(1);
                    return Err(format!(
                        "{}:{}: 인용 대상 법령 {} 의 정의가 없다",
                        refs_path.display(),
                        first_phys,
                        d.to_py_str()
                    ));
                }
            };
            let actual_key = law_name_key(actual);
            let mut has_name = false;
            for r in group.iter() {
                // 이름이 없는 행(누락·null)은 건너뛰고 다른 행의 이름을 쓴다(어느 한 행에만 있어도 된다).
                match r.dst_name.as_ref() {
                    None | Some(V::Null) => {}
                    Some(V::Str(s)) => {
                        // 생산자는 인용문 표기를 그대로 싣기에 공백·가운뎃점 표기가 법령 이름과
                        // 다를 수 있다. 해소기가 쓰는 이름 키로 대조하고, 정말 다른 이름은 거부한다.
                        if actual_key.is_empty() || law_name_key(s) != actual_key {
                            return Err(format!(
                                "{}:{}: ValueError: 인용 대상 이름이 실제 법령 이름과 다르다: dst_name={:?}, 실제={:?}",
                                refs_path.display(),
                                r.phys,
                                s,
                                actual
                            ));
                        }
                        has_name = true;
                    }
                    Some(o) => {
                        return Err(format!(
                            "{}:{}: TypeError: dst_name 은 문자열이어야 한다 ({})",
                            refs_path.display(),
                            r.phys,
                            o.type_name()
                        ))
                    }
                }
            }
            if !has_name {
                let first_phys = group.first().map(|r| r.phys).unwrap_or(1);
                return Err(format!(
                    "{}:{}: 인용 대상 법령 {} 의 이름(dst_name)이 어느 행에도 없다",
                    refs_path.display(),
                    first_phys,
                    d.to_py_str()
                ));
            }
            // 인용 묶음 하나를 `cRG <src> <dst> <정렬된 r5 목록>` 식으로 만든다.
            // 파일 단위에서는 `REF_CHUNK_GROUPS` 묶음마다 `checkRefChunk_sound` 한 정리로 일괄 증명하고,
            // 그룹별 문서 주석(발신·수신 이름과 중복 제거한 인용 수)은 청크 주석에 함께 싣는다.
            let doc = format!(
                "「{}」이 「{}」를 가리키는 인용 {}개가 모두 존재하고 시행 중인 조문(항·호)을 가리킨다. (Ref.ok_sound 로 전체 목록 명세가 따라 나온다)",
                name,
                lean_doc_text(actual),
                uniq.len()
            );
            let expr = format!("{i_} {dn}\n      {}", emit_list_r5(&uniq)?);
            ref_groups.push((expr, uniq.len(), doc));
        }
    }
    let mut lines: Vec<String> = Vec::new();
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut future_faults = 0usize;
    let mut false_faults = 0usize;
    for (phys, f) in fs {
        let at = |e: String| format!("{}:{}: {}", faults_path.display(), phys, e);
        // dst 칸이 있는데 거짓값(0·빈 문자열·null)이면 원본 법령 자신으로 바꾸지 않는다(#769).
        let d_ = match f.get("dst") {
            None => i_.clone(),
            Some(d) if d.truthy() => lean_ident(d),
            Some(d) => return Err(at(format!("ValueError: 결함 dst 가 비어 있다: {}", d.to_py_str()))),
        };
        let q = match f.get("quote") {
            None => String::new(),
            Some(V::Str(s)) => lean_doc_text(s),
            Some(o) => return Err(at(format!("TypeError: quote 는 문자열이어야 한다 ({})", o.type_name()))),
        };
        let art = f.at("art").map_err(&at)?;
        let al = match art {
            V::Int(s) if s == "0" => "부칙".to_string(),
            _ => artlabel(art).map_err(&at)?,
        };
        let doc = format!(
            "[{}] {}: {}\n  원문: …{}… -/",
            lean_doc_text(&f.at("kind").map_err(&at)?.to_py_str()),
            al,
            lean_doc_strict(f.get("msg"), "msg").map_err(&at)?,
            q
        );
        let g = |k: &str| -> R<String> { nat_text(f.at(k).map_err(&at)?, k).map_err(&at) };
        // 수 리터럴 자리 검증은 그대로 하고, 참·거짓 판정은 정규형 수 값으로 한다.
        // 문자열 `"0"` 도 정수 0 과 같은 수로 취급한다 (#875).
        let t = |k: &str| -> R<bool> { Ok(nat_canon(f.at(k).map_err(&at)?, k).map_err(&at)? != "0") };
        let kind = fault_kind(f.at("kind").map_err(&at)?).map_err(&at)?;
        if !FAULT_KINDS.contains(&kind) {
            // 등급 A인 미지 kind 가 주석으로만 남아 커널 검증에서 빠지는 것을 막는다(#769).
            return Err(at(format!("ValueError: 알 수 없는 결함 kind: {:?}", kind)));
        }
        // 결함의 모든 좌표 칸은 명제에 쓰이지 않더라도 형식을 검사한다 (#875).
        // `null` 은 없는 좌표와 같은 뜻으로 본다(결함 키도 둘을 같게 접는다).
        // 명제에 실제로 쓰이는 좌표가 null 이면 아래 g/t 가 오류로 드러낸다.
        for k in ["para", "item", "dst_para", "dst_item", "dst_mok", "annex_kind", "annex_code"] {
            if let Some(v) = f.get(k) {
                if !matches!(v, V::Null) {
                    nat_canon(v, k).map_err(&at)?;
                }
            }
        }
        let uses_dst_art = fault_uses_dst_art(kind);
        if uses_dst_art {
            art_code_canon(f.at("dst_art").map_err(&at)?, "dst_art").map_err(&at)?;
        } else if let Some(v) = f.get("dst_art") {
            if !matches!(v, V::Null) {
                nat_canon(v, "dst_art").map_err(&at)?;
            }
        }
        if kind == "duplicateArticle" {
            art_code_canon(art, "art").map_err(&at)?;
        }
        let prop: Option<String> = match kind {
            "danglingArticle" | "addendumDangling" => Some(format!("{}.has {} = false", d_, g("dst_art")?)),
            "deletedArticle" => Some(format!("{d}.has {a} = true ∧ {d}.live {a} = false", d = d_, a = g("dst_art")?)),
            "danglingPara" => Some(format!("{d}.has {a} = true ∧ {d}.hasPara {a} {p} = false", d = d_, a = g("dst_art")?, p = g("dst_para")?)),
            "deletedPara" => Some(format!("{d}.hasPara {a} {p} = true ∧ {d}.livePara {a} {p} = false", d = d_, a = g("dst_art")?, p = g("dst_para")?)),
            "danglingItem" | "deletedItem" => {
                if t("dst_para")? {
                    Some(format!(
                        "{d}.livePara {a} {p} = true ∧ {d}.hasItem {a} {p} {i} = false",
                        d = d_,
                        a = g("dst_art")?,
                        p = g("dst_para")?,
                        i = g("dst_item")?
                    ))
                } else {
                    Some(format!("{d}.has {a} = true ∧ {d}.hasItemAny {a} {i} = false", d = d_, a = g("dst_art")?, i = g("dst_item")?))
                }
            }
            "danglingMok" | "deletedMok" => {
                if !t("dst_item")? {
                    if t("dst_para")? {
                        Some(format!(
                            "{d}.livePara {a} {p} = true ∧ {d}.hasMok {a} {p} 0 {m} = false",
                            d = d_,
                            a = g("dst_art")?,
                            p = g("dst_para")?,
                            m = g("dst_mok")?
                        ))
                    } else {
                        Some(format!("{d}.live {a} = true ∧ {d}.hasMokAny {a} 0 {m} = false", d = d_, a = g("dst_art")?, m = g("dst_mok")?))
                    }
                } else if t("dst_para")? {
                    Some(format!(
                        "{d}.hasItem {a} {p} {i} = true ∧ {d}.hasMok {a} {p} {i} {m} = false",
                        d = d_,
                        a = g("dst_art")?,
                        p = g("dst_para")?,
                        i = g("dst_item")?,
                        m = g("dst_mok")?
                    ))
                } else {
                    Some(format!(
                        "{d}.hasItemAny {a} {i} = true ∧ {d}.hasMokAny {a} {i} {m} = false",
                        d = d_,
                        a = g("dst_art")?,
                        i = g("dst_item")?,
                        m = g("dst_mok")?
                    ))
                }
            }
            "danglingAnnex" => Some(format!("{}.hasAnnex {} {} = false", d_, g("annex_kind")?, g("annex_code")?)),
            "duplicateArticle" => Some(format!("{}.count {} ≥ 2", i_, g("art")?)),
            _ => None,
        };
        // 결함 정리 제외 판정(#840 nb-1, nb-2, 후속 BLK-1·NB-3, #1229 NB-1·NB-2): 제외는 그 조
        // 코드에 시행 전 사본이 있는 경우에만 한다. 시행 전 사본이 없는 순수 현행 법령의 거짓 A등급
        // 결함 정리는 물론, 혼합 사본 코드라도 현행 사본과 시행 전 사본 어디에서도 성립하지 않는 거짓
        // A등급 결함 정리는 제외하지 않고 그대로 방출해 `decide +kernel` 에서 크게 실패하게 둔다
        // (INV-03 공허 통과 금지).
        // 제외 사유는 둘로 가른다(#840 nb-2).
        // - `Some(true)` 시행 전 사유: 대상 항·호·목이 현행 사본에 없고 그 코드에 시행 전 사본이
        //   있다(`has_future`).
        // - `Some(false)` 거짓 명제 사유: 방출될 명제가 현행 사본 구조(=방출될 `Laws` 값)에서는
        //   거짓이지만 시행 전 사본을 현행으로 볼 때 명제 전체(양성 전제 포함)가 성립한다(시행 전
        //   사본에서 삭제되는 항·호·목을 가리키는 결함 등). 시행 전 사본 존재 확인은 여기서
        //   `fault_explained_by_future` 의 `future.iter().any(...)`(빈 슬라이스면 `false`)가 사본별 판정과 함께 단일 진리로 맡는다 — `has_future`
        //   와 `future` 는 같은 `art_temporal_bits` 원천이라 동치이고, 두 곳에 가드를 겹쳐 두면
        //   동등 변이가 살아남는다(#1229 NB-2). 시행 전 사본이 대상 항을 생략하거나 상위 호·항을
        //   `deleted:true` 로 삭제해 명제의 양성 전제까지 거짓이면 '설명됨'이 아니라 미설명으로 두고
        //   방출한다(#1229 NB-1 보수적 경계). 사유가 시행 전 전용 대상과 다르므로 경고 문구도 섞지
        //   않는다.
        // 어느 쪽이든 정리로 내지 않고 주석으로 남기며 사유별로 건수를 센다. 결함 자체는 faults 입력과
        // findings 에 그대로 남는다.
        let canon0 = |k: &str| -> R<String> {
            match f.get(k) {
                None | Some(V::Null) => Ok("0".to_string()),
                Some(v) => nat_canon(v, k).map_err(&at),
            }
        };
        let excluded: Option<bool> = if uses_dst_art {
            let dst_key = match f.get("dst") {
                None => src_key.to_string(),
                Some(d) => d.key().map_err(&at)?,
            };
            let code = art_code_canon(f.at("dst_art").map_err(&at)?, "dst_art").map_err(&at)?;
            let temporal = law_temporal.get(&dst_key).map(|t| t.as_ref());
            let has_future = temporal.and_then(|m| m.get(&code)).map(|c| c.1).unwrap_or(false);
            let copies = law_shapes.get(&dst_key).and_then(|m| m.get(&code));
            let live: &[ArtShape] = copies.map(|c| c.live.as_slice()).unwrap_or(&[]);
            let future: &[ArtShape] = copies.map(|c| c.future.as_slice()).unwrap_or(&[]);
            let any = copies.map(|c| c.any).unwrap_or(false);
            let (p, i, m) = (canon0("dst_para")?, canon0("dst_item")?, canon0("dst_mok")?);
            if has_future && !fault_target_live(kind, live, &p, &i, &m) {
                Some(true)
            } else if fault_prop_false(kind, live, any, &p, &i, &m)
                && fault_explained_by_future(kind, future, any, &p, &i, &m)
            {
                Some(false)
            } else {
                None
            }
        } else {
            None
        };
        match prop {
            Some(p) if excluded.is_none() => {
                lines.push(format!("/-- {}", doc));
                lines.push(format!("theorem {}_fault_{} : {} := by decide +kernel\n", i_, fault_key(f, &mut seen), p));
            }
            _ => {
                match excluded {
                    Some(true) => future_faults += 1,
                    Some(false) => false_faults += 1,
                    None => {}
                }
                lines.push(format!("/- {}\n", doc));
            }
        }
    }
    if future_faults > 0 {
        warnings.push(format!(
            "법령 {}: 시행 전 조를 대상으로 하는 결함 정리 {}건은 커널 증명 범위에서 제외했다 (시행일이 오면 포함된다)",
            id_str, future_faults
        ));
    }
    if false_faults > 0 {
        warnings.push(format!(
            "법령 {}: 현행 사본에서 명제가 거짓이 되는 결함 정리 {}건은 커널 증명 범위에서 제외했다 (결함 입력에는 그대로 남는다)",
            id_str, false_faults
        ));
    }
    Ok((i_, ref_groups, lines.join("\n"), warnings))
}

// ------------------------------------------------------------ emit

/// `numeric[l["id"]]`: 숫자로만 된 id 는 int(id), 아니면 md5 앞 8자리.
fn numeric_of(id: &V) -> R<String> {
    let s = id.as_str().ok_or_else(|| format!("AttributeError: '{}' object has no attribute 'isdigit'", id.type_name()))?;
    if klaw_xml::py::isdigit(s) {
        let mut d = String::with_capacity(s.len());
        for c in s.chars() {
            match klaw_xml::py::decimal_value(c) {
                Some(v) => d.push(char::from_digit(v, 10).unwrap()),
                None => return Err(format!("ValueError: invalid literal for int() with base 10: '{}'", s)),
            }
        }
        if d.len() > 4300 {
            return Err("ValueError: Exceeds the limit (4300) for integer string conversion".into());
        }
        let t = d.trim_start_matches('0');
        let t = if t.is_empty() { "0" } else { t };
        if t.len() > MAX_NAT_DIGITS {
            return Err(format!("ValueError: 법령 id 숫자(numeric) 자릿수가 상한({})을 넘는다", MAX_NAT_DIGITS));
        }
        Ok(t.into())
    } else {
        let h = Md5::digest(s.as_bytes());
        Ok(u32::from_be_bytes([h[0], h[1], h[2], h[3]]).to_string())
    }
}

/// 빈 줄은 건너뛰되, 콜백에는 빈 줄을 포함한 물리 줄 번호(1부터)를 함께 넘긴다.
pub(crate) fn for_lines(path: &Path, f: impl FnMut(usize, String) -> R<()>) -> R<()> {
    let mut file = fs::File::open(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    for_lines_open(&mut file, path, f)
}

/// 이미 열어 둔 파일을 처음부터 다시 읽는다. 같은 핸들로 여러 번 읽어 한 번의 스냅샷을 본다.
pub(crate) fn for_lines_open(file: &mut fs::File, path: &Path, mut f: impl FnMut(usize, String) -> R<()>) -> R<()> {
    file.seek(SeekFrom::Start(0)).map_err(|e| format!("{}: {}", path.display(), e))?;
    let rd = BufReader::new(&*file);
    for (n, line) in rd.lines().enumerate() {
        let line = line.map_err(|e| format!("{}: {}", path.display(), e))?;
        if line.trim().is_empty() {
            continue;
        }
        f(n + 1, line)?;
    }
    Ok(())
}

/// 읽는 동안 입력 파일이 바뀌었는지 가린다(길이·수정 시각·유닉스 inode·ctime).
#[derive(PartialEq, Eq, Debug)]
struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime: (i64, i64),
}

fn file_stamp(md: &fs::Metadata) -> FileStamp {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        FileStamp { len: md.len(), modified: md.modified().ok(), dev: md.dev(), ino: md.ino(), ctime: (md.ctime(), md.ctime_nsec()) }
    }
    #[cfg(not(unix))]
    {
        FileStamp { len: md.len(), modified: md.modified().ok() }
    }
}

fn check_input_unchanged(file: &fs::File, path: &Path, before: &FileStamp, stage: &str) -> R<()> {
    let fmd = file.metadata().map_err(|e| format!("{}: {}", path.display(), e))?;
    let pmd = fs::metadata(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    if &file_stamp(&fmd) != before || &file_stamp(&pmd) != before {
        return Err(format!("{}: 입력 파일이 emit 실행 중에 바뀌었다 ({})", path.display(), stage));
    }
    Ok(())
}

pub struct Stats {
    pub mods: Vec<String>,
    pub written: usize,
    pub unchanged: usize,
    pub laws: usize,
    /// 호출자가 성공으로만 보지 않도록 남기는 경고(조각 상한 초과, id 분리 귀속 등, #769).
    pub warnings: Vec<String>,
}

struct RefBucketItem {
    /// 법령 하나의 Lean 식별자 접두(`l<id>` 또는 `h<sha>`). 묶음 정의·정리 이름에 쓴다.
    ident: String,
    groups: Vec<(String, usize, String)>,
    fault_text: String,
    deps: Vec<String>,
}

/// 법령 하나의 결과(입력 순서대로 모은다).
struct LawOut {
    key: String,
    id_str: String,
    kind: String,
    /// 법령 이름 원문(인용 dst_name·Periods 귀속 대조에 쓴다, #875)
    name: String,
    is_ctx: bool,
    bucket: u64,
    /// 그때 이미 필요하다고 알면 조각을, 아니면 조 dict 를 들고 있다가 끝에 다시 본다
    chunk: Option<String>,
    pending: Option<V>,
    ref_bucket: u64,
    ref_chunk: Option<RefBucketItem>,
    /// emit 이 읽는 값의 지문과 사람이 읽는 요약(#823)
    fp: String,
    sig: String,
    /// 조 코드별 시행 중·시행 전 사본 유무(#840)
    temporal: Arc<ArtTemporal>,
    /// 인용·결함이 대상으로 지목한 조 코드의 사본 구조(#840 nb-1)
    shapes: Arc<LawShapes>,
}

fn emit_kind_priority(kind: &str) -> u8 {
    match kind.trim() {
        "헌법" | "법률" => 0,
        "대통령령" | "총리령" | "부령" | "헌법기관 규칙" => 1,
        _ => 2,
    }
}

fn disambiguate_emit_id(raw_id: &str, kind: &str, used: &HashSet<String>) -> String {
    let tk = kind.trim();
    if tk.is_empty() {
        let base = format!("{raw_id}_kempty");
        if !used.contains(&base) {
            return base;
        }
    } else {
        let h: String = Sha256::digest(tk.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        for len in (8..=64).step_by(4) {
            let cand = format!("{raw_id}_k{}", &h[..len]);
            if !used.contains(&cand) {
                return cand;
            }
        }
    }
    let mut n = 1usize;
    loop {
        let cand = format!("{raw_id}_k{n}");
        if !used.contains(&cand) {
            return cand;
        }
        n += 1;
    }
}

fn rewrite_law_id(l: &mut V, new_id: &str) {
    if let V::Dict(kv) = l {
        for (k, v) in kv.iter_mut() {
            if k == "id" {
                *v = V::Str(new_id.to_string());
                return;
            }
        }
        kv.push(("id".to_string(), V::Str(new_id.to_string())));
    }
}

/// 법령 키의 MD5 상위 64비트로 결정적 기본 버킷을 배정한다 (#549).
/// `eflaw_*` 처럼 시행일(`YYYYMMDD`, 주로 `...01`)로 끝나는 ID 의 자릿수 나머지 편향을 없앤다.
pub fn hash_bucket(key: &str, buckets: u64) -> u64 {
    // 버킷 수 0 은 나머지 연산이 패닉하는 자리다. 조용히 넘기지 않는다(#823).
    assert!(buckets > 0, "hash_bucket: 버킷 수가 0 이다");
    let h = Md5::digest(key.as_bytes());
    let hi = u64::from_be_bytes([h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]]);
    hi % buckets
}

fn bucket_mod_name(prefix: char, b: u64, part: usize) -> String {
    if part == 0 {
        format!("{}{:03}", prefix, b)
    } else {
        format!("{}{:03}_{:02}", prefix, b, part)
    }
}

fn pack_law_files<'a>(
    lb: &BTreeMap<u64, Vec<(&'a str, &'a str)>>,
    max_bytes: usize,
) -> (Vec<(String, String)>, HashMap<&'a str, Vec<String>>, Vec<String>) {
    let mut law_files: Vec<(String, String)> = Vec::new();
    let mut law_mods_of: HashMap<&'a str, Vec<String>> = HashMap::new();
    // 단일 법령 조각 하나가 상한을 넘어 더 쪼갤 수 없을 때의 경고(조용히 넘기지 않는다).
    let mut warnings: Vec<String> = Vec::new();
    for (&b, entries) in lb {
        let mut part = 0usize;
        let mut mod_name = bucket_mod_name('B', b, part);
        let mut s = String::from(LAW_HEAD);
        let mut in_part = 0usize;
        for &(key, chunk) in entries {
            if in_part > 0 && s.len() + 1 + chunk.len() + LAW_TAIL.len() > max_bytes {
                s.push_str(LAW_TAIL);
                law_files.push((mod_name, s));
                part += 1;
                mod_name = bucket_mod_name('B', b, part);
                s = String::from(LAW_HEAD);
                in_part = 0;
            }
            s.push('\n');
            s.push_str(chunk);
            in_part += 1;
            if in_part == 1 && s.len() + LAW_TAIL.len() > max_bytes {
                warnings.push(format!(
                    "Laws/{}.lean: 법령 {} 조각 하나가 상한 {}바이트를 넘는다 ({}바이트, 조각 분할 불가)",
                    mod_name,
                    key,
                    max_bytes,
                    s.len() + LAW_TAIL.len()
                ));
            }
            let slots = law_mods_of.entry(key).or_default();
            if slots.last().map_or(true, |last| last != &mod_name) {
                slots.push(mod_name.clone());
            }
        }
        if in_part > 0 {
            s.push_str(LAW_TAIL);
            law_files.push((mod_name, s));
        }
    }
    (law_files, law_mods_of, warnings)
}

fn flush_ref_part(
    b: u64,
    part: usize,
    deps: &BTreeSet<&str>,
    chunks: &[String],
) -> (String, String) {
    let mod_name = bucket_mod_name('R', b, part);
    let mut s = String::from(REF_HEAD_PRE);
    for d in deps {
        s.push_str("\nimport KLawC.Laws.");
        s.push_str(d);
    }
    s.push_str(REF_HEAD_SUF);
    for c in chunks {
        s.push('\n');
        s.push_str(c);
    }
    s.push_str(REF_TAIL);
    (mod_name, s)
}

/// 법령 하나의 `Refs` 조각을 Lean 문장으로 만든다.
/// 인용 묶음은 `REF_CHUNK_GROUPS` 개씩 묶어 `checkRefChunk_sound` 한 정리로 닫고(`#456` GPU-D),
/// 구조 결함은 개별 정리로 남긴다.
fn render_ref_item(item: &RefBucketItem) -> String {
    let mut s = String::new();
    if !item.groups.is_empty() {
        for (ci, chunk) in item.groups.chunks(REF_CHUNK_GROUPS).enumerate() {
            let exprs: Vec<&str> = chunk.iter().map(|(g, _, _)| g.as_str()).collect();
            let total_refs: usize = chunk.iter().map(|(_, cnt, _)| *cnt).sum();
            let group_docs: Vec<&str> = chunk.iter().map(|(_, _, d)| d.as_str()).collect();
            s.push_str(&format!(
                "\n/-- 유효 인용 묶음 {ident}#{ci} (법령 쌍 {}개, 인용 {total_refs}건): 정렬-병합 단일 패스(`checkRefChunk_sound`)로 전체 목록 명세(`Ref.spec`)를 일괄 증명한다.\n{} -/\nnoncomputable def {ident}_rg_{ci} : List RefGroup :=\n  {}\ntheorem {ident}_refs_chunk_{ci}_ok : ∀ g ∈ {ident}_rg_{ci}, ∀ r ∈ mkRefs g.src g.dst g.rs, r.spec = true :=\n  checkRefChunk_sound {ident}_rg_{ci} (by decide +kernel)\n",
                chunk.len(),
                group_docs.join("\n"),
                emit_list_rg(&exprs),
                ident = item.ident
            ));
        }
    }
    if !item.fault_text.is_empty() {
        s.push('\n');
        s.push_str(&item.fault_text);
    }
    s
}

fn pack_ref_files<'a>(
    rbk: &BTreeMap<u64, Vec<&'a RefBucketItem>>,
    law_mods_of: &'a HashMap<&'a str, Vec<String>>,
    max_bytes: usize,
) -> (Vec<(String, String)>, Vec<String>) {
    let base_bytes = REF_HEAD_PRE.len() + REF_HEAD_SUF.len() + REF_TAIL.len();
    let import_prefix_len = "\nimport KLawC.Laws.".len();
    let mut ref_files: Vec<(String, String)> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for (&b, items) in rbk {
        let mut part = 0usize;
        let mut cur_deps: BTreeSet<&'a str> = BTreeSet::new();
        let mut cur_chunks: Vec<String> = Vec::new();
        let mut cur_bytes = base_bytes;

        for item in items {
            let mut item_mods: Vec<&'a str> = Vec::new();
            for k in &item.deps {
                if let Some(ms) = law_mods_of.get(k.as_str()) {
                    for m in ms {
                        if !item_mods.contains(&m.as_str()) {
                            item_mods.push(m.as_str());
                        }
                    }
                }
            }
            let added_import_bytes: usize = item_mods
                .iter()
                .filter(|&&m| !cur_deps.contains(m))
                .map(|m| import_prefix_len + m.len())
                .sum();
            let chunk = render_ref_item(item);
            let added_chunk_bytes = 1 + chunk.len();

            if !cur_chunks.is_empty() && cur_bytes + added_import_bytes + added_chunk_bytes > max_bytes {
                let flushed = flush_ref_part(b, part, &cur_deps, &cur_chunks);
                debug_assert_eq!(flushed.1.len(), cur_bytes);
                ref_files.push(flushed);
                part += 1;
                cur_deps.clear();
                cur_chunks.clear();
                cur_bytes = base_bytes;
                let fresh_import_bytes: usize = item_mods
                    .iter()
                    .map(|m| import_prefix_len + m.len())
                    .sum();
                for m in item_mods {
                    cur_deps.insert(m);
                }
                cur_bytes += fresh_import_bytes + added_chunk_bytes;
                cur_chunks.push(chunk);
            } else {
                for m in item_mods {
                    cur_deps.insert(m);
                }
                cur_bytes += added_import_bytes + added_chunk_bytes;
                cur_chunks.push(chunk);
            }
            if cur_chunks.len() == 1 && cur_bytes > max_bytes {
                warnings.push(format!(
                    "Refs/{}.lean: 조각 하나가 상한 {}바이트를 넘는다 ({}바이트, 조각 분할 불가)",
                    bucket_mod_name('R', b, part),
                    max_bytes,
                    cur_bytes
                ));
            }
        }
        if !cur_chunks.is_empty() {
            let flushed = flush_ref_part(b, part, &cur_deps, &cur_chunks);
            debug_assert_eq!(flushed.1.len(), cur_bytes);
            ref_files.push(flushed);
        }
    }
    (ref_files, warnings)
}

/// 법령 한 줄을 읽은 결과(창 안에서 병렬로 만든다).
struct ParsedLaw {
    l: V,
    key: String,
    id_str: String,
    kind: String,
    name: String,
    num: String,
    is_ctx: bool,
    /// emit 이 읽는 값의 지문. 같은 (id, kind) 중복이 정말 같은 내용인지 가른다(#823).
    fp: String,
    /// 다른 점을 사람이 읽을 수 있게 적은 요약(#823).
    sig: String,
    /// 조 코드별 시행 중·시행 전 사본 유무(#840).
    temporal: Arc<ArtTemporal>,
    /// 인용·결함이 대상으로 지목한 조 코드의 사본 구조(#840 nb-1).
    shapes: Arc<LawShapes>,
}

/// emit 이 읽는 값만 순서대로 해시한다(사전 키 순서·건너뛰는 값에 흔들리지 않는다).
/// 읽는 자리의 자료형도 함께 검사한다(문자열 `deleted`·`"01"` 같은 혼합).
fn law_fingerprint(l: &V) -> R<String> {
    // 값마다 종류 표지+길이 접두사를 붙인다. 구분자만으로는 값 안의 `\0` 이나
    // 조/항 경계 이동으로 서로 다른 레코드가 같은 지문이 될 수 있다(#823).
    fn feed(h: &mut Sha256, tag: u8, s: &str) {
        h.update([tag]);
        h.update((s.len() as u64).to_be_bytes());
        h.update(s.as_bytes());
    }
    /// 수는 정규형 글자만 해시한다(할당 없이).
    fn feed_nat(h: &mut Sha256, tag: u8, v: &V, what: &str) -> R<()> {
        let t = nat_text(v, what)?;
        let c = t.trim_start_matches('0');
        feed(h, tag, if c.is_empty() { "0" } else { c });
        Ok(())
    }
    // 머리 칸은 누락·자료형까지 가른다(누락과 빈 문자열, 문자열 "1" 과 정수 1).
    fn feed_head(h: &mut Sha256, tag: u8, v: Option<&V>) {
        match v {
            None => feed(h, tag, "\0missing"),
            Some(x) => {
                feed(h, tag, x.type_name());
                feed(h, tag, &x.to_py_str());
            }
        }
    }
    let mut h = Sha256::new();
    feed_head(&mut h, b'n', l.get("name"));
    feed_head(&mut h, b'k', l.get("kind"));
    feed_head(&mut h, b'e', l.get("effective"));
    feed_head(&mut h, b's', l.get("sha256"));
    feed(&mut h, b'c', if flag(l.get("context"), "context")? { "1" } else { "0" });
    for a in l.at("articles")?.as_list()? {
        feed(&mut h, b'A', "");
        let ac = art_code_canon(a.at("code")?, "article.code")?;
        feed(&mut h, b'a', &ac);
        feed(&mut h, b'd', if flag_req(a.get("deleted"), "deleted")? { "1" } else { "0" });
        // future 만 다른 레코드가 같은 지문으로 접혀 경고 없이 버려지지 않게 한다(#840).
        feed(&mut h, b'f', if art_future(a)? { "1" } else { "0" });
        for p in a.at("paras")?.as_list()? {
            feed(&mut h, b'P', "");
            feed_nat(&mut h, b'p', p.at("no")?, "para.no")?;
            let p_del = flag_req(p.get("deleted"), "deleted")?;
            feed(&mut h, b'd', if p_del { "1" } else { "0" });
            let items = match (p_del, p.get("items")) {
                (true, None) => &[][..],
                _ => p.at("items")?.as_list()?,
            };
            for i in items {
                feed(&mut h, b'I', "");
                let i_del = flag(i.get("deleted"), "deleted")?;
                match (i_del, i.get("no")) {
                    (true, None) => feed(&mut h, b'i', ""),
                    _ => feed_nat(&mut h, b'i', i.at("no")?, "item.no")?,
                }
                feed(&mut h, b'd', if i_del { "1" } else { "0" });
                if let Some(subs) = i.get("subs") {
                    for sb in subs.as_list()? {
                        feed(&mut h, b'S', "");
                        let s_del = flag(sb.get("deleted"), "deleted")?;
                        match (s_del, sb.get("no")) {
                            (true, None) => feed(&mut h, b'm', ""),
                            _ => feed_nat(&mut h, b'm', sb.at("no")?, "mok.no")?,
                        }
                        feed(&mut h, b'd', if s_del { "1" } else { "0" });
                    }
                }
            }
        }
    }
    if let Some(an) = l.get("annexes") {
        for x in an.as_list()? {
            feed(&mut h, b'X', "");
            feed_nat(&mut h, b'x', x.at("kind")?, "annex.kind")?;
            feed_nat(&mut h, b'y', x.at("code")?, "annex.code")?;
        }
    }
    Ok(hex(&h.finalize()))
}
/// 보고용 요약: 어느 필드가 다른지 사람이 읽을 수 있게 적는다.
/// `future` 만 다른 레코드도 요약이 갈리게 한다(#840 nb-2).
/// - `시행전=N(코드,…)`: `art_temporal` 의 시행 전 사본 판정(`!deleted && future`)을 그대로 쓴다.
///   삭제된 `future` 조는 시행 전 조가 아니므로 `삭제예정=M(코드,…)` 로 따로 적는다(#840 nb-1).
fn law_sig(l: &V, temporal: &ArtTemporal) -> R<String> {
    let t = |k: &str| l.get(k).map(|v| v.to_py_str()).unwrap_or_default();
    let arts = l.at("articles")?.as_list()?;
    let n = arts.len();
    // 코드 목록은 수치 오름차순, 앞 8개만 적고 말줄임을 붙인다.
    let fmt_codes = |mut v: Vec<String>| -> String {
        v.sort_by(|a, b| nat_cmp(a, b));
        v.dedup();
        if v.len() > 8 {
            format!("{}({}…)", v.len(), v[..8].join(","))
        } else {
            format!("{}({})", v.len(), v.join(","))
        }
    };
    let futs: Vec<String> = temporal
        .iter()
        .filter(|(_, c)| c.1)
        .map(|(code, _)| code.clone())
        .collect();
    // 삭제된 `future` 사본(시행일이 오면 삭제되는 조)은 시행 전 조와 다른 칸으로 센다.
    let mut del_futs: Vec<String> = Vec::new();
    for a in arts {
        if flag_req(a.get("deleted"), "deleted")? && art_future(a)? {
            del_futs.push(art_code_canon(a.at("code")?, "article.code")?);
        }
    }
    let mut s = format!(
        "name={:?} sha256={} effective={} 조문={} 시행전=",
        t("name"),
        t("sha256"),
        t("effective"),
        n
    );
    if futs.is_empty() {
        s.push('0');
    } else {
        s.push_str(&fmt_codes(futs));
    }
    if !del_futs.is_empty() {
        s.push_str(&format!(" 삭제예정={}", fmt_codes(del_futs)));
    }
    Ok(s)
}

impl ParsedLaw {
    fn read(
        line: &str,
        numerics: &HashMap<String, String>,
        shape_targets: &HashMap<String, HashSet<String>>,
    ) -> R<ParsedLaw> {
        let l = pyval::parse_json_skip(line, LAW_SKIP)?;
        if !matches!(l, V::Dict(_)) {
            return Err(format!("TypeError: 법령 줄이 객체가 아니다 ({})", l.type_name()));
        }
        let id = l.at("id")?;
        let key = id.key()?;
        let id_str = id.to_py_str();
        // `kind` 가 null·숫자·불리언이면 빈 문자열로 접혀 kind 누락과 같은 dedup 키가 된다(#823).
        let kind = match l.get("kind") {
            Some(V::Str(s)) => s.trim().to_string(),
            None => String::new(),
            Some(o) => return Err(format!("TypeError: 법령 kind 는 문자열이어야 한다 ({})", o.type_name())),
        };
        // numeric 충돌은 미리 배정한 유일값으로 갈라 쓴다(#769). 비문자열·범위 초과 오류는 삼키지 않는다.
        let num = match numerics.get(&key) {
            Some(n) => n.clone(),
            None => numeric_of(id)?,
        };
        // `context: "false"` 문자열이 참으로 읽혀 문맥 전용 법령이 되는 것을 막는다(#823).
        let is_ctx = flag(l.get("context"), "context")?;
        let name = match l.get("name") {
            Some(V::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let fp = law_fingerprint(&l)?;
        let temporal = Arc::new(art_temporal(&l)?);
        let sig = law_sig(&l, &temporal)?;
        let shapes = match shape_targets.get(&key) {
            Some(codes) if !codes.is_empty() => Arc::new(art_shapes(&l, codes)?),
            _ => Arc::new(LawShapes::new()),
        };
        Ok(ParsedLaw { l, key, id_str, kind, name, num, is_ctx, fp, sig, temporal, shapes })
    }
}

/// `emit(laws, refs, faults, out)`. 입력은 JSONL 파일 셋(파이썬 dict 를 json.dumps 한 줄들)이다.
pub fn emit(laws: &Path, refs: &Path, faults: &Path, out: &Path, kernel_src: &Path) -> R<Stats> {
    let lean = out.join("lean");
    let klawc_dir = lean.join("KLawC");
    let laws_dir = klawc_dir.join("Laws");
    let refs_dir = klawc_dir.join("Refs");
    // 입력이 출력 트리 안에 있으면 prune·덮어쓰기로 원본이 소실된다(#769).
    for (name, input) in [("laws", laws), ("refs", refs), ("faults", faults)] {
        if path_within(input, &lean) {
            return Err(format!("{} 입력이 출력 디렉터리 안에 있다: {}", name, input.display()));
        }
    }
    if path_within(kernel_src, &lean) || path_within(&lean, kernel_src) {
        return Err(format!("커널 원본과 출력 디렉터리가 겹친다: {}", kernel_src.display()));
    }
    // 출력 하위 디렉터리가 링크면 stale 수집·확정 쓰기가 트리 밖을 지우고 덮는다.
    for d in [
        &klawc_dir,
        &laws_dir,
        &refs_dir,
        &klawc_dir.join("Core"),
        &klawc_dir.join("Theories"),
    ] {
        reject_symlink_dir(d)?;
    }
    // 같은 출력으로 겹친 실행의 복구·비교·확정을 직렬화하는 잠금은 모든 입력 검증을 마친
    // 뒤에 잡는다. 검증 실패가 출력 디렉터리와 잠금 파일을 만들지 않게 하기 위해서다(#873, #917).
    let mut warnings: Vec<String> = Vec::new();
    // numeric 선배정: 같은 numeric 을 만드는 서로 다른 id 는 결정적으로 갈라 유일하게 만든다(#769).
    // 빈 laws 입력은 상류 전건 실패와 구분되지 않으므로 빈 성공으로 내지 않는다.
    // 세 번(선배정·본처리·분리 재읽기) 읽는 동안 같은 스냅샷을 보도록 한 핸들로 읽고,
    // 읽는 사이 파일이 바뀌면 앞 단계 판단과 다른 본문이 섞이지 않게 멈춘다(#875).
    let mut laws_file = fs::File::open(laws).map_err(|e| format!("{}: {}", laws.display(), e))?;
    let laws_stamp = file_stamp(&laws_file.metadata().map_err(|e| format!("{}: {}", laws.display(), e))?);
    let mut numerics: HashMap<String, String> = HashMap::new();
    let mut used_numeric: HashSet<String> = HashSet::new();
    {
        let mut ids: BTreeMap<String, (String, String)> = BTreeMap::new();
        const ID_SKIP: &[&str] = &[
            "text", "title", "fine_text", "addendum", "addendum_date", "file", "org",
            "articles", "annexes", "name", "kind", "effective", "sha256", "context",
        ];
        for_lines_open(&mut laws_file, laws, |phys, line| {
            let at = |e: String| format!("{}:{}: {}", laws.display(), phys, e);
            let l = pyval::parse_json_skip(&line, ID_SKIP).map_err(&at)?;
            if !matches!(l, V::Dict(_)) {
                return Err(at(format!("TypeError: 법령 줄이 객체가 아니다 ({})", l.type_name())));
            }
            let id = l.at("id").map_err(&at)?;
            // id 를 문자열로 강제 변환하지 않고 원본 타입으로 바로 검증한다(#769).
            let base = numeric_of(id).map_err(&at)?;
            let key = id.key().map_err(&at)?;
            ids.entry(key).or_insert_with(|| (id.to_py_str(), base));
            Ok(())
        })?;
        check_input_unchanged(&laws_file, laws, &laws_stamp, "numeric 선배정")?;
        if ids.is_empty() {
            return Err(format!("{}: 법령 입력이 비어 있다 (빈 성공으로 내지 않는다)", laws.display()));
        }
        for (key, (id_str, base)) in &ids {
            let mut cand = base.clone();
            let mut n = 1u32;
            while used_numeric.contains(&cand) {
                let h = Md5::digest(format!("{}#{}", id_str, n).as_bytes());
                cand = u32::from_be_bytes([h[0], h[1], h[2], h[3]]).to_string();
                n += 1;
            }
            if &cand != base {
                warnings.push(format!("법령 {} 의 numeric {} 이 다른 법령과 겹쳐 {} 로 갈랐다", id_str, base, cand));
            }
            used_numeric.insert(cand.clone());
            numerics.insert(key.clone(), cand);
        }
    }
    // 모든 검증을 마친 뒤에만 쓴다: 검증 실패가 부분 갱신된 트리를 남기지 않게(#769).
    let kernel_files = kernel_tree(kernel_src)?;
    let mut outputs: Vec<(PathBuf, String)> = vec![
        (lean.join("lakefile.toml"), LAKEFILE.to_string()),
        (lean.join("lean-toolchain"), TOOLCHAIN.to_string()),
        (lean.join("lake-manifest.json"), LAKE_MANIFEST.to_string()),
    ];
    for (rel, text) in &kernel_files {
        outputs.push((klawc_dir.join(rel), text.clone()));
    }

    // 인용(status ok)과 결함: needed, by_src, fault_by_src
    let mut needed: HashSet<String> = HashSet::new();
    let mut by_src: HashMap<String, Vec<Ref>> = HashMap::new();
    let parse_ref = |(phys, line): &(usize, String)| -> R<Option<(String, Ref)>> {
        let at = |e: String| format!("{}:{}: {}", refs.display(), phys, e);
        let r = pyval::parse_json_skip(line, REF_SKIP).map_err(&at)?;
        // 객체가 아닌 줄은 `status` 가 없다는 이유로 조용히 빠지지 않는다(#823).
        if !matches!(r, V::Dict(_)) {
            return Err(at(format!("TypeError: 인용 줄이 객체가 아니다 ({})", r.type_name())));
        }
        let status = match r.get("status") {
            Some(V::Str(s)) => s.as_str(),
            Some(o) => return Err(at(format!("TypeError: 인용 status 는 문자열이어야 한다 ({})", o.type_name()))),
            None => return Err(at("KeyError: 인용 줄에 status 가 없다".into())),
        };
        // 생산자가 내는 status 만 받는다. 표기 변형("OK"·"ok ")이 침묵 소실되지 않게(#769).
        match status {
            "ok" => {}
            "fault" | "unverifiable" | "external" => return Ok(None),
            other => return Err(at(format!("ValueError: 알 수 없는 인용 status: {:?}", other))),
        }
        let dst = r.at("dst").map_err(&at)?.clone();
        if !dst.truthy() {
            return Err(at(format!("ValueError: 인용 dst 가 비어 있다: {}", dst.to_py_str())));
        }
        dst.key().map_err(&at)?;
        let zero = V::Int("0".into());
        let s_art = r.at("src_art").map_err(&at)?;
        let d_art = r.at("dst_art").map_err(&at)?;
        let d_para = r.at("dst_para").map_err(&at)?;
        let d_item = r.at("dst_item").map_err(&at)?;
        let d_mok = r.get("dst_mok").unwrap_or(&zero);
        let mut r5 = String::new();
        let mut canon_key = String::new();
        for (i, v) in [s_art, d_art, d_para, d_item, d_mok].into_iter().enumerate() {
            if i > 0 {
                r5.push(' ');
                canon_key.push(':');
            }
            // src_art·dst_art 는 조 코드(1000 이상)여야 한다. 0·999 는 `has 0 = false`류 정리가 된다(#875).
            if i < 2 {
                art_code_canon(v, if i == 0 { "src_art" } else { "dst_art" }).map_err(&at)?;
            }
            nat(&mut r5, v).map_err(&at)?;
            canon_key.push_str(&nat_canon(v, "nat").map_err(&at)?);
        }
        let sort_key = [
            nat_sort_key(d_art),
            nat_sort_key(s_art),
            nat_sort_key(d_para),
            nat_sort_key(d_item),
            nat_sort_key(d_mok),
        ];
        let src_key = r.at("src").map_err(&at)?.key().map_err(&at)?;
        let src_art = art_code_canon(s_art, "src_art").map_err(&at)?;
        let dst_art = art_code_canon(d_art, "dst_art").map_err(&at)?;
        Ok(Some((src_key, Ref { phys: *phys, dst, src_art, dst_art, sort_key, dst_name: r.get("dst_name").cloned(), canon_key, r5 })))
    };
    let mut rwin: Vec<(usize, String)> = Vec::with_capacity(WINDOW * 16);
    let mut flush_refs = |rwin: &mut Vec<(usize, String)>, needed: &mut HashSet<String>| -> R<()> {
        let got: Vec<R<Option<(String, Ref)>>> = rwin.par_iter().map(parse_ref).collect();
        for g in got {
            if let Some((src, r)) = g? {
                needed.insert(r.dst.key()?);
                by_src.entry(src).or_default().push(r);
            }
        }
        rwin.clear();
        Ok(())
    };
    for_lines(refs, |phys, line| {
        rwin.push((phys, line));
        if rwin.len() >= WINDOW * 16 {
            flush_refs(&mut rwin, &mut needed)?;
        }
        Ok(())
    })?;
    flush_refs(&mut rwin, &mut needed)?;
    let mut fault_by_src: HashMap<String, Vec<(usize, V)>> = HashMap::new();
    // 달력에 없는 날짜(#142): {tuple(f["date"]) for f in faults if f["kind"] == "invalidDate"}
    let mut dates: Vec<(usize, V)> = Vec::new();
    // 시행일·유효기간(#221)
    let mut pfs: Vec<(usize, V)> = Vec::new();
    for_lines(faults, |phys, line| {
        let at = |e: String| format!("{}:{}: {}", faults.display(), phys, e);
        let f = pyval::parse_json(&line).map_err(&at)?;
        if !matches!(f, V::Dict(_)) {
            return Err(at(format!("TypeError: 결함 줄이 객체가 아니다 ({})", f.type_name())));
        }
        let kind_s = fault_kind(f.at("kind").map_err(&at)?).map_err(&at)?;
        if kind_s == "invalidDate" {
            let d = f.at("date").map_err(&at)?;
            d.as_list().map_err(&at)?;
            dates.push((phys, d.clone()));
        }
        let is_elapsed_eff = kind_s == "effectiveDate" && matches!(f.get("form"), Some(V::Str(fm)) if fm == "elapsed");
        if kind_s == "validityExpired" || kind_s == "provisionExpired" || is_elapsed_eff {
            pfs.push((phys, f.clone()));
        }
        // 등급 표기 변형(`"a"` 등)이 조용히 생성에서 빠지지 않게 허용 집합으로 검사한다(#823).
        let grade_a = match f.at("grade").map_err(&at)? {
            V::Str(s) if matches!(s.as_str(), "A" | "B" | "C" | "M") => s == "A",
            o => return Err(at(format!("ValueError: 결함 grade 는 A·B·C·M 중 하나여야 한다: {}", o.to_py_str()))),
        };
        let generated = grade_a || flag(f.get("kernel"), "kernel").map_err(&at)?;
        if generated && !FAULT_KINDS.contains(&kind_s) {
            return Err(at(format!("ValueError: 알 수 없는 결함 kind: {:?}", kind_s)));
        }
        // invalidDate·validityExpired·provisionExpired 와 elapsed effectiveDate 는 등급과
        // 무관하게 Dates.lean·Periods.lean 전용 정리가 있어 커널 대상이다. 반면 date·prom
        // effectiveDate 는 날짜 계산 명제가 없어 등급 M 신호로만 남으므로, 생성 대상
        // (등급 A·kernel)으로 표시되면 만들 수 없는 정리를 요구하는 입력이라 거부한다(#769).
        if generated && kind_s == "effectiveDate" && !is_elapsed_eff {
            return Err(at("ValueError: form 이 elapsed 가 아닌 effectiveDate 는 커널 정리 대상이 아니다".into()));
        }
        // 생성하지 않는 결함의 dst 까지 `needed` 에 넣으면 쓰지 않는 법령 정의가 늘어난다(#823).
        if generated {
            if let Some(d) = f.get("dst") {
                if !d.truthy() {
                    return Err(at(format!("ValueError: 결함 dst 가 비어 있다: {}", d.to_py_str())));
                }
                needed.insert(d.key().map_err(&at)?);
            }
            let law_key = f.at("law").map_err(&at)?.key().map_err(&at)?;
            fault_by_src.entry(law_key).or_default().push((phys, f));
        }
        Ok(())
    })?;

    // 사본 구조까지 봐야 하는 대상: 인용의 대상 조와 결함 정리의 대상 조(#840 nb-1).
    // 법령 키 → 조 코드 집합. 나머지 조는 유무 두 비트로 충분해 메모리를 아낀다.
    let mut shape_targets: HashMap<String, HashSet<String>> = HashMap::new();
    for rs in by_src.values() {
        for r in rs {
            if let Ok(k) = r.dst.key() {
                shape_targets.entry(k).or_default().insert(r.dst_art.clone());
            }
        }
    }
    for (src_key, fs) in &fault_by_src {
        for (_, f) in fs {
            let Ok(kind) = fault_kind(f.at("kind").unwrap_or(&V::Null)) else {
                continue;
            };
            if !fault_uses_dst_art(kind) {
                continue;
            }
            let dst_key = match f.get("dst") {
                None => Some(src_key.clone()),
                Some(d) if d.truthy() => d.key().ok(),
                Some(_) => None,
            };
            let (Some(dst_key), Ok(art)) = (
                dst_key,
                f.at("dst_art").and_then(|v| art_code_canon(v, "dst_art")),
            ) else {
                continue;
            };
            shape_targets.entry(dst_key).or_default().insert(art);
        }
    }

    // 법령: 창 단위로 병렬 처리, 입력 순서대로 모은다
    let mut outs: Vec<LawOut> = Vec::new();
    let mut win: Vec<(usize, String)> = Vec::with_capacity(WINDOW);
    let empty_r: Vec<Ref> = Vec::new();
    let empty_f: Vec<(usize, V)> = Vec::new();
    let process = |win: &mut Vec<(usize, String)>, needed: &mut HashSet<String>, outs: &mut Vec<LawOut>| -> R<()> {
        // 이 창에서 문맥 전용이 아닌 법령은 먼저 needed 에 넣을 수 없다(파싱 전) → 창 안에서는 파싱 뒤 판단
        let parsed: Vec<R<ParsedLaw>> = win
            .par_iter()
            .map(|(phys, line)| {
                ParsedLaw::read(line, &numerics, &shape_targets)
                    .map_err(|e| format!("{}:{}: {}", laws.display(), phys, e))
            })
            .collect();
        let mut parsed: Vec<ParsedLaw> = parsed.into_iter().collect::<R<_>>()?;
        for p in &parsed {
            if !p.is_ctx {
                needed.insert(p.key.clone());
            }
        }
        let needed_r: &HashSet<String> = needed;
        let res: Vec<R<LawOut>> = parsed
            .par_drain(..)
            .map(|p| {
                let ParsedLaw { l, key, id_str, kind, name, num, is_ctx, fp, sig, temporal, shapes } = p;
                let bucket = hash_bucket(&key, LAW_BUCKETS);
                let ref_bucket = hash_bucket(&key, REF_BUCKETS);
                let (chunk, pending) = if needed_r.contains(&key) {
                    (Some(law_chunk(&l, &num)?), None)
                } else {
                    // 생성하지 않는 법령도 emit 이 읽는 자리의 꼴은 검사한다(#823).
                    check_law(&l)?;
                    (None, Some(strip_law(l, num)))
                };
                Ok(LawOut { key, id_str, kind, name, is_ctx, bucket, chunk, pending, ref_bucket, ref_chunk: None, fp, sig, temporal, shapes })
            })
            .collect();
        for r in res {
            outs.push(r?);
        }
        win.clear();
        Ok(())
    };
    for_lines_open(&mut laws_file, laws, |phys, line| {
        win.push((phys, line));
        if win.len() >= WINDOW {
            process(&mut win, &mut needed, &mut outs)?;
        }
        Ok(())
    })?;
    process(&mut win, &mut needed, &mut outs)?;
    check_input_unchanged(&laws_file, laws, &laws_stamp, "본처리")?;
    // 동일 (id, kind) 중복 입력 정규화: 비문맥(!is_ctx) 우선, 같은 성격이면 후행 레코드 유지 (#535, #631)
    // 내용이 다르면 어느 쪽을 버렸는지 조용히 넘기지 않고 경고한다(#823).
    let mut deduped: Vec<LawOut> = Vec::with_capacity(outs.len());
    let mut seen_pair: HashMap<(String, String), usize> = HashMap::with_capacity(outs.len());
    for o in outs {
        let pk = (o.key.clone(), o.kind.clone());
        if let Some(&idx) = seen_pair.get(&pk) {
            let prev = &deduped[idx];
            // 문맥 전용과 실제 레코드는 원래 다른 내용일 수 있다(그 구분이 이 정규화의 목적이다).
            if prev.fp != o.fp && prev.is_ctx == o.is_ctx {
                let (keep_new, (left, right)) = if !o.is_ctx || prev.is_ctx {
                    (true, (o.sig.as_str(), prev.sig.as_str()))
                } else {
                    (false, (prev.sig.as_str(), o.sig.as_str()))
                };
                warnings.push(format!(
                    "같은 id·법종의 법령 레코드 내용이 다르다: {} ({}) — 남긴 레코드: {} / 버린 레코드: {}",
                    o.key,
                    if o.kind.is_empty() { "kind 없음" } else { o.kind.as_str() },
                    left,
                    right
                ));
                if keep_new {
                    deduped[idx] = o;
                }
            } else if !o.is_ctx || prev.is_ctx {
                deduped[idx] = o;
            }
        } else {
            seen_pair.insert(pk, deduped.len());
            deduped.push(o);
        }
    }
    // 서로 다른 법종(kind)이 같은 id 를 공유하는 경우 덮어쓰지 않고 #410 규칙으로 결정적 분리한다 (#631).
    let mut kinds_by_key: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
    for o in &deduped {
        kinds_by_key
            .entry(o.key.clone())
            .or_insert_with(|| (o.id_str.clone(), BTreeSet::new()))
            .1
            .insert(o.kind.clone());
    }
    let mut used_ids: HashSet<String> = deduped.iter().map(|o| o.id_str.clone()).collect();
    let mut remap: HashMap<(String, String), String> = HashMap::new();
    for (raw_key, (raw_id_str, kinds)) in &kinds_by_key {
        if kinds.len() <= 1 {
            continue;
        }
        let min_p = kinds.iter().map(|k| emit_kind_priority(k)).min().unwrap_or(2);
        let top: Vec<&String> = kinds.iter().filter(|k| emit_kind_priority(k) == min_p).collect();
        let winner: Option<&str> = if min_p < 2 && top.len() == 1 {
            Some(top[0].as_str())
        } else {
            None
        };
        for k in kinds {
            if winner == Some(k.as_str()) {
                continue;
            }
            let new_id = disambiguate_emit_id(raw_id_str, k, &used_ids);
            used_ids.insert(new_id.clone());
            remap.insert((raw_key.clone(), k.clone()), new_id);
        }
    }
    if !remap.is_empty() {
        // 충돌 분리된 레코드만 원본 laws.jsonl 에서 다시 읽어 새 id 로 Lean 정의를 재구성한다.
        let mut raw_by_pair: HashMap<(String, String), (V, bool)> = HashMap::new();
        for_lines_open(&mut laws_file, laws, |phys, line| {
            let p = ParsedLaw::read(&line, &numerics, &shape_targets)
                .map_err(|e| format!("{}:{}: {}", laws.display(), phys, e))?;
            let pk = (p.key, p.kind);
            if remap.contains_key(&pk) {
                if let Some((_, prev_ctx)) = raw_by_pair.get(&pk) {
                    if !p.is_ctx || *prev_ctx {
                        raw_by_pair.insert(pk, (p.l, p.is_ctx));
                    }
                } else {
                    raw_by_pair.insert(pk, (p.l, p.is_ctx));
                }
            }
            Ok(())
        })?;
        check_input_unchanged(&laws_file, laws, &laws_stamp, "분리 재읽기")?;
        for o in &mut deduped {
            let pk = (o.key.clone(), o.kind.clone());
            if let Some(new_id) = remap.get(&pk) {
                let (mut l, _) = raw_by_pair
                    .remove(&pk)
                    .ok_or_else(|| format!("충돌 분리 대상 법령을 다시 읽지 못함: {}:{}", pk.0, pk.1))?;
                rewrite_law_id(&mut l, new_id);
                let new_v = V::Str(new_id.clone());
                let new_key = new_v.key()?;
                let base_num = numeric_of(&new_v)?;
                let mut num = base_num.clone();
                let mut salt = 1u32;
                while used_numeric.contains(&num) {
                    let h = Md5::digest(format!("{}#{}", new_id, salt).as_bytes());
                    num = u32::from_be_bytes([h[0], h[1], h[2], h[3]]).to_string();
                    salt += 1;
                }
                if num != base_num {
                    warnings.push(format!("법령 {} 의 numeric {} 이 다른 법령과 겹쳐 {} 로 갈랐다", new_id, base_num, num));
                }
                used_numeric.insert(num.clone());
                o.id_str = new_id.clone();
                o.key = new_key;
                o.bucket = hash_bucket(&o.key, LAW_BUCKETS);
                o.ref_bucket = hash_bucket(&o.key, REF_BUCKETS);
                if !o.is_ctx {
                    needed.insert(o.key.clone());
                }
                if let Some(n) = l.get("name") {
                    if let V::Str(s) = n {
                        o.name = s.clone();
                    }
                }
                if needed.contains(&o.key) {
                    o.chunk = Some(law_chunk(&l, &num)?);
                    o.pending = None;
                } else {
                    o.chunk = None;
                    o.pending = Some(strip_law(l, num));
                }
            }
        }
    }
    if !remap.is_empty() {
        // 분리된 id 를 가리키는 인용·결함은 어느 법종 것인지 입력만으로 가를 수 없다.
        // 승자 레코드에 임의 귀속하면 잘못된 법령에 대한 Lean 정리가 생성되므로 오류로 거부한다(#769).
        let raw_keys: HashSet<&str> = remap.keys().map(|(k, _)| k.as_str()).collect();
        let mut ambiguous = 0usize;
        for (src, rs) in &by_src {
            if raw_keys.contains(src.as_str()) {
                ambiguous += rs.len();
            }
            for r in rs {
                if raw_keys.contains(r.dst.key().unwrap_or_default().as_str()) {
                    ambiguous += 1;
                }
            }
        }
        for (src, fs) in &fault_by_src {
            if raw_keys.contains(src.as_str()) {
                ambiguous += fs.len();
            }
            for (_, f) in fs {
                if let Some(d) = f.get("dst") {
                    if d.truthy() && raw_keys.contains(d.key().unwrap_or_default().as_str()) {
                        ambiguous += 1;
                    }
                }
            }
        }
        // Periods.lean 수집(pfs)은 등급 M 이라 fault_by_src 에 없지만 정리 이름 접미사와
        // 문서 주석에 law 귀속이 남으므로 같은 검사를 받는다. Dates.lean 은 날짜만으로
        // 정리를 만들어 법령 귀속이 없으므로 검사 대상이 아니다(#769).
        for (_, f) in &pfs {
            if let Some(law) = f.get("law") {
                if law.truthy() && raw_keys.contains(law.key().unwrap_or_default().as_str()) {
                    ambiguous += 1;
                }
            }
        }
        if ambiguous > 0 {
            return Err(format!(
                "ValueError: 같은 id 를 공유하는 서로 다른 법종 분리 대상을 가리키는 인용·결함 {}건의 귀속이 모호하다 (상류에서 id 를 먼저 분리해야 함)",
                ambiguous
            ));
        }
    }
    let seen_keys: HashSet<&str> = deduped.iter().map(|o| o.key.as_str()).collect();
    // HashMap 순회 순서를 그대로 쓰면 빠진 원본 법령이 여럿일 때 어느 키를
    // 오류로 보고할지 실행마다 바뀐다. 정렬된 첫 키를 고른다(#929).
    if let Some(src) = by_src.keys().filter(|k| !seen_keys.contains(k.as_str())).min() {
        return Err(format!("refs 의 원본 법령 정의가 laws 에 없음: {src}"));
    }
    if let Some(src) = fault_by_src.keys().filter(|k| !seen_keys.contains(k.as_str())).min() {
        return Err(format!("faults 의 원본 법령 정의가 laws 에 없음: {src}"));
    }
    // Lean 정의 이름은 한 파일 안에서 유일해야 한다. 두 id 가 같은 이름을 만들면 한쪽이 가리거나
    // 빌드에서야 중복 정의로 드러나므로 여기서 멈춘다(#823).
    let mut ident_by_id: HashMap<String, &str> = HashMap::with_capacity(deduped.len());
    for o in &deduped {
        let ident = lean_ident(&V::Str(o.id_str.clone()));
        if let Some(prev) = ident_by_id.insert(ident.clone(), o.key.as_str()) {
            if prev != o.key {
                return Err(format!(
                    "법령 식별자가 충돌한다: {} 와 {} 가 모두 Lean 이름 {} 를 만든다",
                    prev, o.key, ident
                ));
            }
        }
    }
    let mut outs = deduped;
    // 나중에 필요해진 법령(뒤에 같은 id 의 비문맥 법령이 온 경우)
    outs.par_iter_mut()
        .map(|o| -> R<()> {
            if o.chunk.is_none() {
                let Some(l) = o.pending.take() else { return Ok(()) };
                if needed.contains(&o.key) {
                    let num = match l.get("\u{0}numeric") {
                        Some(V::Int(s)) => s.clone(),
                        _ => unreachable!(),
                    };
                    o.chunk = Some(law_chunk(&l, &num)?);
                } else {
                    // 끝까지 필요해지지 않은 법령(주로 문맥 전용)도 읽는 자리의 꼴은 검사한다(#823).
                    check_law(&l)?;
                }
            }
            o.pending = None;
            Ok(())
        })
        .collect::<R<Vec<()>>>()?;
    // 최종 법령 표: 법령 키 → 실제 이름 원문. 인용 dst_name·Periods 귀속 대조에 쓴다(#875).
    let law_names: HashMap<String, String> = outs.iter().map(|o| (o.key.clone(), o.name.clone())).collect();
    let law_temporal: HashMap<String, Arc<ArtTemporal>> =
        outs.iter().map(|o| (o.key.clone(), Arc::clone(&o.temporal))).collect();
    let law_shapes: HashMap<String, Arc<LawShapes>> =
        outs.iter().map(|o| (o.key.clone(), Arc::clone(&o.shapes))).collect();
    // 인용·결함 정리는 대상 법령 이름을 대조할 수 있게 최종 법령 표가 선 뒤에 만든다.
    for o in &mut outs {
        let rs = by_src.get(&o.key).unwrap_or(&empty_r);
        let fs = fault_by_src.get(&o.key).unwrap_or(&empty_f);
        if !rs.is_empty() || !fs.is_empty() {
            if o.is_ctx {
                return Err(format!("문맥 전용 법령은 원본 인용·결함 정리를 가질 수 없음: {}", o.key));
            }
            let mut deps = vec![o.key.clone()];
            for r in rs {
                deps.push(r.dst.key()?);
            }
            for (_, f) in fs {
                if let Some(d) = f.get("dst") {
                    if d.truthy() {
                        deps.push(d.key()?);
                    }
                }
            }
            let (ident, groups, fault_text, chunk_warnings) =
                ref_chunk(
                    refs,
                    faults,
                    &o.id_str,
                    &o.name,
                    &law_names,
                    &law_temporal,
                    &law_shapes,
                    &o.key,
                    rs,
                    fs,
                )?;
            warnings.extend(chunk_warnings);
            o.ref_chunk = Some(RefBucketItem { ident, groups, fault_text, deps });
        }
    }
    let n_laws = outs.len();

    let mut mods: Vec<String> = vec!["KLawC.Core".into(), "KLawC.Theories".into()];

    // Laws/B*.lean (128 해시 버킷 + 2 MiB 바이트 상한 보조 분할, #549)
    let mut lb: BTreeMap<u64, Vec<(&str, &str)>> = BTreeMap::new();
    for o in &outs {
        if let Some(c) = &o.chunk {
            lb.entry(o.bucket).or_default().push((o.key.as_str(), c.as_str()));
        }
    }
    let (law_files, law_mods_of, law_warnings) = pack_law_files(&lb, MAX_LAW_BUCKET_BYTES);
    warnings.extend(law_warnings);
    // 전부 문맥 전용이면 생성 법령 정의가 0개다. 조용히 성공해 기존 Laws 를 비우지 않는다(#875).
    if law_files.is_empty() {
        return Err("ValueError: 생성할 법령 정의가 0개다 (모든 법령이 문맥 전용이거나 정의가 없다)".into());
    }
    for o in &outs {
        if let Some(rc) = &o.ref_chunk {
            for k in &rc.deps {
                if !law_mods_of.contains_key(k.as_str()) {
                    return Err(format!("참조 대상 법령 정의가 laws 에 없음: {k}"));
                }
            }
        }
    }

    // Refs/R*.lean: 정렬-병합 단일 패스 청크 묶음 정리(`checkRefChunk_sound`, #456 GPU-D)
    // + 실제 참조하는 Laws 하위 모듈만 정밀 import 하고 2 MiB 상한으로 보조 분할한다 (#549).
    let mut rbk: BTreeMap<u64, Vec<&RefBucketItem>> = BTreeMap::new();
    for o in &outs {
        if let Some(rc) = &o.ref_chunk {
            rbk.entry(o.ref_bucket).or_default().push(rc);
        }
    }
    let (ref_files, ref_warnings) = pack_ref_files(&rbk, &law_mods_of, MAX_REF_BUCKET_BYTES);
    warnings.extend(ref_warnings);
    for (n, t) in &law_files {
        outputs.push((laws_dir.join(format!("{}.lean", n)), t.clone()));
    }
    for (n, t) in &ref_files {
        outputs.push((refs_dir.join(format!("{}.lean", n)), t.clone()));
    }
    mods.extend(law_files.iter().map(|(n, _)| format!("KLawC.Laws.{}", n)));
    mods.extend(ref_files.iter().map(|(n, _)| format!("KLawC.Refs.{}", n)));
    let mut removals: Vec<PathBuf> = Vec::new();
    // 잠금 전에는 출력 트리를 만들지 않는다. 제거 후보는 잠금 뒤에 실제 존재를 보고 정한다.
    let mut pending_removals: Vec<PathBuf> = Vec::new();
    // KLawC/Dates.lean: 날짜마다 Calendar.Date.valid 가 false 임을 decide 로 닫는다
    // 날짜는 수로 정규화해 중복을 없애고, 달력에 있는 날짜는 여기서 거절한다(#823).
    let mut ymd: Vec<((String, String, String), usize)> = Vec::with_capacity(dates.len());
    for (phys, d) in &dates {
        let parts = date_parts(d).map_err(|e| format!("{}:{}: {}", faults.display(), phys, e))?;
        ymd.push((parts, *phys));
    }
    ymd.sort_by(|a, b| {
        nat_cmp(&(a.0).0, &(b.0).0)
            .then_with(|| nat_cmp(&(a.0).1, &(b.0).1))
            .then_with(|| nat_cmp(&(a.0).2, &(b.0).2))
            .then_with(|| a.1.cmp(&b.1))
    });
    ymd.dedup_by(|a, b| a.0 == b.0);
    let dpath = klawc_dir.join("Dates.lean");
    if !ymd.is_empty() {
        let mut s = String::from("import KLawC.Core.Calendar\nset_option linter.all false\n\n/-! 원문에 나온, 달력에 없는 날짜. 생성됨: 손으로 고치지 말 것. 어느 조문인지는 faults.jsonl 의 invalidDate. -/\nnamespace KLawC.Dates\nopen KLawC.Calendar\n");
        for ((y, m, dd), phys) in &ymd {
            // 유효한 날짜를 invalidDate 로 넘기면 정리가 빌드에서야 실패한다. 여기서 멈춘다.
            if date_valid(y, m, dd) {
                return Err(format!(
                    "{}:{}: ValueError: invalidDate 결함의 날짜가 달력에 있다: {}-{}-{} (Date.valid 가 참)",
                    faults.display(),
                    phys,
                    y,
                    m,
                    dd
                ));
            }
            s.push_str(&format!("\ntheorem invalid_{y}_{m}_{dd} : Date.valid {y} {m} {dd} = false := by decide +kernel\n"));
        }
        s.push_str("\nend KLawC.Dates\n");
        outputs.push((dpath.clone(), s));
        mods.push("KLawC.Dates".into());
    } else {
        pending_removals.push(dpath.clone());
    }
    // KLawC/Periods.lean (#221)
    let ppath = klawc_dir.join("Periods.lean");
    if !pfs.is_empty() {
        let day = |v: &V| -> R<String> {
            let a = v.as_list()?;
            if a.len() != 3 {
                return Err(format!("ValueError: 날짜가 세 수가 아니다: {}", v.to_py_str()));
            }
            let (y, m, d) = (
                nat_canon(&a[0], "date.year")?,
                nat_canon(&a[1], "date.month")?,
                nat_canon(&a[2], "date.day")?,
            );
            // 달력에 없는 날짜로는 기간 정리가 성립하지 않는다. 여기서 거부한다(#875).
            if !date_valid(&y, &m, &d) {
                return Err(format!("ValueError: 기간 결함의 날짜가 달력에 없다: {}-{}-{}", y, m, d));
            }
            Ok(format!("⟨{}, {}, {}⟩", y, m, d))
        };
        let mut s = String::from(
            "import KLawC.Core.Period\nset_option linter.all false\n\n/-! 부칙 시행일 조항·유효기간 조항의 날짜 계산(민법 제157조·제159조·제160조). 생성됨: 손으로 고치지 말 것.\n    어느 법령인지는 faults.jsonl 의 effectiveDate·validityExpired·provisionExpired. -/\nnamespace KLawC.Periods\nopen KLawC.Period\n",
        );
        let mut seen: HashMap<String, u32> = HashMap::new();
        for (phys, f) in &pfs {
            let at = |e: String| format!("{}:{}: {}", faults.display(), phys, e);
            let lname = lean_doc_strict(f.get("law_name"), "law_name").map_err(&at)?;
            let msg = lean_doc_strict(f.get("msg"), "msg").map_err(&at)?;
            // 기간 결함의 law·law_name 이 실제 법령 표와 맞는지 대조한다(#875).
            let law_v = f.at("law").map_err(&at)?;
            let lkey = law_v.key().map_err(&at)?;
            let actual_name = law_names.get(&lkey).ok_or_else(|| {
                at(format!("ValueError: 기간 결함의 law {} 가 법령 표에 없다", law_v.to_py_str()))
            })?;
            if let Some(V::Str(raw)) = f.get("law_name") {
                let actual_key = law_name_key(actual_name);
                if actual_key.is_empty() || law_name_key(raw) != actual_key {
                    return Err(at(format!(
                        "ValueError: 기간 결함의 law_name {:?} 이 실제 법령 이름 {:?} 과 다르다",
                        raw, actual_name
                    )));
                }
            }
            s.push_str(&format!("\n/-- {}: {} -/", lname, msg));
            let kind_s = match f.at("kind").map_err(&at)? {
                V::Str(k) => k.as_str(),
                _ => "",
            };
            let prop = if kind_s == "effectiveDate" {
                let mut p = format!(
                    "elapsedDay {} {} .{} ≠ {}",
                    day(f.at("prom").map_err(&at)?).map_err(&at)?,
                    nat_text(f.at("n").map_err(&at)?, "n").map_err(&at)?,
                    span_unit_text(f.at("unit").map_err(&at)?).map_err(&at)?,
                    day(f.at("eff").map_err(&at)?).map_err(&at)?
                );
                if flag(f.get("first_day_counted"), "first_day_counted").map_err(&at)? {
                    p.push_str(&format!(
                        " ∧ succ (expiry {} {} .{}) = {}",
                        day(f.at("prom").map_err(&at)?).map_err(&at)?,
                        nat_text(f.at("n").map_err(&at)?, "n").map_err(&at)?,
                        span_unit_text(f.at("unit").map_err(&at)?).map_err(&at)?,
                        day(f.at("eff").map_err(&at)?).map_err(&at)?
                    ));
                }
                p
            } else if kind_s == "provisionExpired" {
                let mut p = format!(
                    "Day.valid {} = true ∧ before {} {} = true",
                    day(f.at("expires").map_err(&at)?).map_err(&at)?,
                    day(f.at("expires").map_err(&at)?).map_err(&at)?,
                    day(f.at("basis").map_err(&at)?).map_err(&at)?
                );
                if let Some(m) = f.get("mark") {
                    // 생산자는 표시가 없을 때 null 을 쓴다. 그 밖의 거짓값(0·""·[]·false)은
                    // 형식 검사 없이 연언을 통째로 건너뛰지 않고 날짜 오류로 거부한다(#875).
                    if !matches!(m, V::Null) {
                        p.push_str(&format!(
                            " ∧ before {} {} = false",
                            day(f.at("prom").map_err(&at)?).map_err(&at)?,
                            day(m).map_err(&at)?
                        ));
                    }
                }
                p
            } else {
                format!(
                    "∀ z : Bool, before (lastDay {} {} .{} z) {} = true",
                    day(f.at("start").map_err(&at)?).map_err(&at)?,
                    nat_text(f.at("n").map_err(&at)?, "n").map_err(&at)?,
                    span_unit_text(f.at("unit").map_err(&at)?).map_err(&at)?,
                    day(f.at("basis").map_err(&at)?).map_err(&at)?
                )
            };
            let law_ident = lean_ident(law_v);
            let law_suf = law_ident
                .strip_prefix('L')
                .filter(|x| !x.is_empty())
                .unwrap_or("0");
            s.push_str(&format!(
                "\ntheorem p_{}_{} : {} := by decide +kernel\n",
                law_suf,
                fault_key(f, &mut seen),
                prop
            ));
        }
        s.push_str("\nend KLawC.Periods\n");
        outputs.push((ppath.clone(), s));
        mods.push("KLawC.Periods".into());
    } else {
        pending_removals.push(ppath.clone());
    }
    // 모든 입력 검증을 마쳤다. 이제 출력 트리를 잠근다: 같은 출력으로 겹친 실행이 복구·비교·확정을
    // 섞지 않도록 여기서부터 직렬화한다 (#911, #917).
    let _out_lock = lock_output(&lean)?;
    // 앞 실행이 확정 중 강제 종료돼 남긴 저널·백업을 먼저 되돌리거나 정리한다(#875).
    recover_txns(&lean)?;
    for p in pending_removals {
        if path_present(&p) {
            removals.push(p);
        }
    }
    // stale 정리 대상: Laws·Refs뿐 아니라 커널 복사본 자리(KLawC 직속·Core·Theories)까지(#769).
    // PenaltyTargets.lean 은 penalty 단계, Caps.lean 은 klaw-num, Delegs·Surcharges·
    // Mirrors·AmendImpact·Quorums·Limitations·HoursChecks.lean 은 klaw-tables 소유라
    // 남긴다. emit 가 그 단계들 뒤에 돌면 지워져 샤드 import 가 깨진다(#852).
    let keep_l: HashSet<String> = law_files.iter().map(|(n, _)| format!("{}.lean", n)).collect();
    let mut deletions: Vec<PathBuf> = removals.clone();
    deletions.extend(scan_stale_lean(&laws_dir, &keep_l)?);
    let keep_r: HashSet<String> = ref_files.iter().map(|(n, _)| format!("{}.lean", n)).collect();
    deletions.extend(scan_stale_lean(&refs_dir, &keep_r)?);
    let mut keep_root: HashSet<String> = [
        "Core.lean",
        "Theories.lean",
        "AuditCmd.lean",
        "PenaltyTargets.lean",
        "Caps.lean",
        "Delegs.lean",
        "Surcharges.lean",
        "Mirrors.lean",
        "AmendImpact.lean",
        "Quorums.lean",
        "Limitations.lean",
        "HoursChecks.lean",
    ]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if outputs.iter().any(|(path, _)| path == &dpath) {
        keep_root.insert("Dates.lean".into());
    }
    if outputs.iter().any(|(path, _)| path == &ppath) {
        keep_root.insert("Periods.lean".into());
    }
    // 직속 파일만 정리한다(하위 디렉터리는 각자 정리).
    match fs::read_dir(&klawc_dir) {
        Ok(rd) => {
            for e in rd {
                let e = e.map_err(|e| format!("{}: {}", klawc_dir.display(), e))?;
                let name = e.file_name().to_string_lossy().into_owned();
                if name.ends_with(".lean") && !keep_root.contains(&name) {
                    let path = e.path();
                    if e.file_type().map_err(|e| format!("{}: {}", path.display(), e))?.is_dir() {
                        return Err(format!("{}: .lean 이름의 디렉터리가 stale 정리를 막는다", path.display()));
                    }
                    deletions.push(path);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {}", klawc_dir.display(), e)),
    }
    for sub in ["Core", "Theories"] {
        let keep: HashSet<String> = kernel_files
            .iter()
            .filter_map(|(rel, _)| rel.strip_prefix(&format!("{}/", sub)).map(|s| s.to_string()))
            .collect();
        deletions.extend(scan_stale_lean(&klawc_dir.join(sub), &keep)?);
    }
    deletions.sort();
    deletions.dedup();
    // 검증 완료 뒤 확정 전에 모든 대상을 미리 검사한다: 없는 디렉터리·FIFO·디렉터리 제거 대상·겹침.
    // Dates·Periods 제거 대상이 디렉터리이면 아무것도 쓰기 전에 여기서 멈춘다(#875).
    let mut dest_keys: HashMap<PathBuf, String> = HashMap::new();
    for (path, _) in &outputs {
        let k = abs_path(path);
        if let Some(prev) = dest_keys.insert(k, path.display().to_string()) {
            return Err(format!("출력 목적지가 겹친다: {} 와 {}", prev, path.display()));
        }
        replacement_permissions(path)?;
    }
    for path in &deletions {
        let k = abs_path(path);
        if let Some(prev) = dest_keys.insert(k, path.display().to_string()) {
            return Err(format!("출력 목적지가 겹친다: {} 와 {}", prev, path.display()));
        }
        match fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_dir() => return Err(format!("{}: 제거 대상이 디렉터리다", path.display())),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {}", path.display(), e)),
        }
    }
    let mk = |d: &Path| fs::create_dir_all(d).map_err(|e| format!("{}: {}", d.display(), e));
    mk(&laws_dir)?;
    mk(&refs_dir)?;
    // 바뀐 파일은 병렬로 임시 파일에 적어 두고, 한 확정 트랜잭션으로 옮긴다.
    let staged: Vec<R<Option<PathBuf>>> = outputs.par_iter().map(|(path, text)| stage_output(path, text, "tmp")).collect();
    let mut written = 0usize;
    let mut unchanged = 0usize;
    let mut ops: Vec<TxnOp> = Vec::new();
    let mut staged_paths: Vec<PathBuf> = Vec::new();
    let mut stage_err: Option<String> = None;
    for ((path, _), r) in outputs.iter().zip(staged) {
        match r {
            Ok(Some(tmp)) => {
                written += 1;
                staged_paths.push(tmp.clone());
                ops.push(TxnOp::Place { src: tmp, dst: path.clone() });
            }
            Ok(None) => unchanged += 1,
            Err(e) => {
                // 첫 오류에서 멈추면 뒤쪽 성공분 임시 파일이 남는다. 전건을 훑어
                // 성공분을 모두 모아 두고 오류 때 함께 지운다.
                if stage_err.is_none() {
                    stage_err = Some(e);
                }
            }
        }
    }
    if let Some(e) = stage_err {
        for t in &staged_paths {
            let _ = fs::remove_file(t);
        }
        return Err(e);
    }
    for path in &deletions {
        if path_present(path) {
            ops.push(TxnOp::Delete { dst: path.clone() });
        }
    }
    if let Err(e) = commit_txn(&ops, &lean) {
        for t in &staged_paths {
            let _ = fs::remove_file(t);
        }
        return Err(format!("검증 완료 뒤 출력 확정에 실패했다: {}", e));
    }
    for w in &warnings {
        eprintln!("klaw-emit: 경고: {}", w);
    }
    Ok(Stats { mods, written, unchanged, laws: n_laws, warnings })
}

/// 아직 필요한지 모르는 법령: (본문을 건너뛰고 읽은) dict 에 numeric 을 붙여 들고 있는다.
fn strip_law(mut l: V, num: String) -> V {
    if let V::Dict(kv) = &mut l {
        kv.push(("\u{0}numeric".into(), V::Int(num)));
    }
    l
}

pub fn mods_json(mods: &[String]) -> String {
    let mut s = String::from("[");
    for (i, m) in mods.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        json_str(&mut s, m);
    }
    s.push(']');
    s
}

// ------------------------------------------------------------ 벌칙이 인용한 조·항의 양상 (#141)

/// 양상 표기. 의무·금지·허용·무권한은 Lean 양상으로, 생산자가 내는 비의무 양상은
/// `none` 으로 옮긴다. 알 수 없는 값(오타·소문자·null·숫자)은 `none` 으로 접지 않는다(#769).
fn lean_mod(m: &V) -> R<&'static str> {
    const NONDUTY: [&str; 16] = [
        "DEF", "DELEG", "DELEG_PERM", "PURPOSE", "ENUM", "EFFECTIVE", "NOAPPLY", "DEEM",
        "PRESUME", "DECL", "EXEMPT", "ESTABLISH", "EFFECT", "HEADING", "ITEM", "ITEMS",
    ];
    match m {
        V::Str(s) => match s.as_str() {
            "OBL" => Ok("some .obl"),
            "PROH" => Ok("some .proh"),
            "PERM" => Ok("some .perm"),
            "NOPOWER" => Ok("some .nopower"),
            other if NONDUTY.contains(&other) => Ok("none"),
            other => Err(format!("ValueError: 알 수 없는 양상: {:?}", other)),
        },
        o => Err(format!("TypeError: 양상은 문자열이어야 한다 ({})", o.type_name())),
    }
}

pub struct PenaltyStats {
    pub mods: Vec<String>,
    pub rows: usize,
    pub written: bool,
}

/// `emit_penalty_targets(rows, out, write_if_changed)`: rows 는 `penalty_targets(...)` 의 첫 반환값을 한 줄에 하나씩 쓴 JSONL.
/// 한 줄씩 읽어 바로 Lean 줄로 바꾼다(행 dict 는 들고 있지 않는다).
pub fn emit_penalty_targets(rows: &Path, out: &Path) -> R<PenaltyStats> {
    let path = out.join("lean").join("KLawC").join("PenaltyTargets.lean");
    reject_symlink_dir(&out.join("lean").join("KLawC"))?;
    // 입력 검증·파싱이 끝나기 전에는 잠금을 잡지 않는다. 거부될 실행이 출력
    // 디렉터리와 잠금 파일을 만드는 부수효과를 남기지 않게 한다 (#917).
    if abs_path(rows) == abs_path(&path) {
        return Err(format!("penalty rows 입력이 출력 파일과 같다: {}", rows.display()));
    }
    let mut s = String::from(
        "import KLawC.Core.Deontic\nset_option linter.all false\n\n/-! 벌칙이 인용한 조·항의 양상 목록. 생성됨: 손으로 고치지 말 것. 어느 조문인지는 penalty_targets.jsonl. -/\nnamespace KLawC.PenaltyTargets\nopen KLawC.Deontic\n\ndef noDuty (ms : List (Option Mod)) : Bool := ms.all (fun m => m != some .obl && m != some .proh)\n",
    );
    let mut n = 0usize;
    for_lines(rows, |phys, line| {
        let at = |e: String| format!("{}:{}: {}", rows.display(), phys, e);
        let r = pyval::parse_json(&line).map_err(&at)?;
        if !matches!(r, V::Dict(_)) {
            return Err(at(format!("TypeError: penalty 줄이 객체가 아니다 ({})", r.type_name())));
        }
        let mods = r.at("target_mods").map_err(&at)?.as_list().map_err(&at)?;
        if mods.is_empty() {
            return Err(at("ValueError: target_mods 가 비어 있다 (대상 없는 행)".into()));
        }
        let ms: Vec<&str> = mods.iter().map(lean_mod).collect::<R<_>>().map_err(&at)?;
        s.push_str(&format!(
            "\n/-- 「{}」 {}: {} -/\ntheorem target_{} : noDuty ([{}] : List (Option Mod)) = true := by decide +kernel\n",
            lean_doc_strict(r.get("law_name"), "law_name").map_err(&at)?,
            artlabel(r.at("art").map_err(&at)?).map_err(&at)?,
            lean_doc_strict(r.get("msg"), "msg").map_err(&at)?,
            n,
            ms.join(", ")
        ));
        n += 1;
        Ok(())
    })?;
    // 삭제·확정 구간만 같은 출력의 다른 실행과 직렬화하고 미완 저널을 먼저 복구한다 (#917, #1018).
    let lean_root = out.join("lean");
    let _out_lock = lock_output(&lean_root)?;
    recover_txns(&lean_root)?;
    if n == 0 {
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_dir() => {
                return Err(format!("{}: 제거 대상이 디렉터리다", path.display()));
            }
            Ok(_) => {
                commit_txn(&[TxnOp::Delete { dst: path.clone() }], &lean_root)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {}", path.display(), e)),
        }
        return Ok(PenaltyStats { mods: vec![], rows: 0, written: false });
    }
    s.push_str("\nend KLawC.PenaltyTargets\n");
    let written = match stage_output(&path, &s, "tmp")? {
        Some(tmp) => {
            if let Err(e) = commit_txn(&[TxnOp::Place { src: tmp.clone(), dst: path.clone() }], &lean_root) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("PenaltyTargets 확정 실패: {}", e));
            }
            true
        }
        None => false,
    };
    Ok(PenaltyStats { mods: vec!["KLawC.PenaltyTargets".into()], rows: n, written })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_921_toolchain_constant_matches_toolchain_files() {
        // 생성 프로젝트 툴체인 상수와 저장소 lean/·pilot/ lean-toolchain 이 갈리면
        // 생성 프로젝트만 다른 Lean 으로 나가거나 릴리스 검사가 pilot/ 변경을 놓친다 (#921).
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let lean = fs::read_to_string(repo.join("lean/lean-toolchain")).unwrap();
        let pilot = fs::read_to_string(repo.join("pilot/lean-toolchain")).unwrap();
        assert_eq!(TOOLCHAIN, lean, "생성 프로젝트 툴체인 상수가 lean/lean-toolchain 과 다름");
        assert_eq!(lean.trim(), pilot.trim(), "lean/ 과 pilot/ 툴체인 표기가 다름");
    }

    #[test]
    fn write_if_changed_does_not_delete_another_runs_tmp_file() {
        // 다른 실행(또는 남은 실행)이 쓰던 임시 파일을 지우면 그쪽 쓰기가 깨진다.
        let dir = std::env::temp_dir().join(format!("klaw_emit_tmp_keep_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.lean");
        fs::write(&path, "이전\n").unwrap();
        let other = PathBuf::from(format!("{}.tmp-{}-7", path.display(), std::process::id()));
        fs::write(&other, "다른 실행\n").unwrap();
        let w = write_if_changed_from(&path, "새 내용\n", 7).unwrap();
        assert!(w, "내용이 다르면 쓴다");
        assert_eq!(fs::read_to_string(&path).unwrap(), "새 내용\n");
        assert_eq!(fs::read_to_string(&other).unwrap(), "다른 실행\n", "다른 임시 파일을 지웠다");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn abs_path_resolves_symlink_parent_of_missing_path() {
        // 없는 출력 경로가 심볼릭 링크 부모를 거치면 실제 자리로 풀려야
        // 입력·출력 겹침 검사가 우회되지 않는다(#852 리뷰 비차단).
        let dir = std::env::temp_dir().join(format!("klaw_emit_abs_link_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let real = dir.join("real");
        fs::create_dir_all(&real).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let missing = link.join("lean").join("KLawC");
        assert_eq!(abs_path(&missing), fs::canonicalize(&real).unwrap().join("lean").join("KLawC"));
        assert!(path_within(&missing, &real));
        // 링크 뒤 `..`는 링크 대상의 부모로 올라간다.
        assert_eq!(abs_path(&link.join("..").join("other")), fs::canonicalize(&dir).unwrap().join("other"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[should_panic(expected = "버킷 수가 0")]
    fn hash_bucket_rejects_zero_buckets_instead_of_dividing_by_zero() {
        let _ = hash_bucket("x", 0);
    }

    #[test]
    fn date_valid_follows_the_generated_calendar() {
        // lean/KLawC/Core/Calendar.lean 의 Date.valid 와 같은 판정
        for (y, m, d) in [
            ("2024", "2", "29"),
            ("2000", "2", "29"),
            ("2026", "1", "31"),
            ("2026", "12", "31"),
        ] {
            assert!(date_valid(y, m, d), "{y}-{m}-{d} 는 달력에 있어야 함");
        }
        for (y, m, d) in [
            ("2023", "2", "29"),
            ("1900", "2", "29"),
            ("2026", "2", "30"),
            ("2026", "13", "1"),
            ("2026", "0", "1"),
            ("2026", "4", "31"),
            ("2026", "1", "0"),
            ("2026", "1", "32"),
            ("0", "2", "29"),
        ] {
            assert!(!date_valid(y, m, d), "{y}-{m}-{d} 는 달력에 없어야 함");
        }
    }

    #[test]
    fn nat_canon_and_date_parts_read_numbers_and_digit_strings_alike() {
        let v = |s: &str| pyval::parse_json(s).unwrap();
        assert_eq!(nat_canon(&v("1"), "x").unwrap(), "1");
        assert_eq!(nat_canon(&v("\"1\""), "x").unwrap(), "1");
        assert_eq!(nat_canon(&v("\"01\""), "x").unwrap(), "1");
        assert_eq!(nat_canon(&v("0"), "x").unwrap(), "0");
        assert_eq!(
            date_parts(&v("[2026,\"01\",1]")).unwrap(),
            ("2026".to_string(), "1".to_string(), "1".to_string())
        );
        // 불리언·실수는 날짜 자리가 아니다.
        assert!(date_parts(&v("[true,1,1]")).is_err());
        assert!(date_parts(&v("[2026,1,1.5]")).is_err());
    }

    #[test]
    fn fault_kind_accepts_canonical_spelling_and_rejects_variants() {
        let v = |s: &str| pyval::parse_json(s).unwrap();
        assert_eq!(fault_kind(&v("\"invalidDate\"")).unwrap(), "invalidDate");
        assert_eq!(fault_kind(&v("\"copySplit\"")).unwrap(), "copySplit");
        for bad in ["\"InvalidDate\"", "\"invalid_date\"", "\"invaliddate\""] {
            let e = fault_kind(&v(bad)).unwrap_err();
            assert!(e.contains("표기"), "{bad}: {e}");
        }
        assert!(fault_kind(&v("1")).is_err());
        assert!(fault_kind(&v("null")).is_err());
    }

    #[test]
    fn lean_ident_keeps_ascii_and_separates_non_ascii_collisions() {
        assert_eq!(lean_ident(&V::Str("001234".into())), "L001234");
        assert_eq!(lean_ident(&V::Str("001234_k1a2b3c4d".into())), "L001234_k1a2b3c4d");
        assert_eq!(lean_ident(&V::Str("DETC123".into())), "LDETC123");

        let a = lean_ident(&V::Str("법률:001234".into()));
        let b = lean_ident(&V::Str("훈령:001234".into()));
        let c = lean_ident(&V::Str("고시:001234".into()));
        assert_ne!(a, b);
        assert_ne!(b, c);
        assert_ne!(a, c);
        assert!(a.starts_with("L___001234_h"));
    }

    #[test]
    fn periods_theorem_ident_normalizes_special_chars_and_preserves_digits() {
        let plain = lean_ident(&V::Str("000091".into()));
        assert_eq!(plain.strip_prefix('L'), Some("000091"));

        let special = lean_ident(&V::Str("SCHOOL:001-2".into()));
        let suf = special.strip_prefix('L').unwrap();
        assert!(suf.starts_with("SCHOOL_001_2_h"));
        assert!(suf.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    }

    #[test]
    fn hash_bucket_distributes_first_of_month_effective_dates_across_mod4_classes() {
        let mut mod4 = [0usize; 4];
        let mut used = HashSet::new();
        for i in 1..=512u32 {
            let key = format!("sEFLAW_{:06}_2026{:02}01", i, (i % 12) + 1);
            let b = hash_bucket(&key, LAW_BUCKETS);
            assert!(b < LAW_BUCKETS);
            mod4[(b % 4) as usize] += 1;
            used.insert(b);
        }
        for c in mod4 {
            assert!(c >= 90, "expected balanced mod-4 residue classes, got {:?}", mod4);
        }
        assert!(used.len() >= 110, "expected wide spread across 128 buckets, got {}", used.len());
    }

    #[test]
    fn pack_buckets_splits_on_byte_cap_and_maps_exact_law_submodule_imports() {
        let c1 = "noncomputable def L1 : Nat := 1\n".repeat(12);
        let c2 = "noncomputable def L2 : Nat := 2\n".repeat(12);
        let c3 = "noncomputable def L3 : Nat := 3\n".repeat(12);
        let mut lb: BTreeMap<u64, Vec<(&str, &str)>> = BTreeMap::new();
        lb.insert(5, vec![("s1", c1.as_str()), ("s2", c2.as_str()), ("s3", c3.as_str())]);

        // c1+c2 는 한 모듈에 들어가고 c3 에서 보조 모듈 B005_01 로 넘어가는 상한 설정
        let cap_law = LAW_HEAD.len() + LAW_TAIL.len() + 2 + c1.len() + c2.len() + 16;
        let (law_files, law_mods_of, law_warnings) = pack_law_files(&lb, cap_law);
        assert!(law_warnings.is_empty(), "정상 분할에서는 경고가 없어야 함: {:?}", law_warnings);
        assert_eq!(law_files.len(), 2);
        assert_eq!(law_files[0].0, "B005");
        assert_eq!(law_files[1].0, "B005_01");
        assert!(law_files[0].1.len() <= cap_law);
        assert!(law_files[1].1.len() <= cap_law);
        assert_eq!(law_mods_of.get("s1").unwrap(), &vec!["B005".to_string()]);
        assert_eq!(law_mods_of.get("s2").unwrap(), &vec!["B005".to_string()]);
        assert_eq!(law_mods_of.get("s3").unwrap(), &vec!["B005_01".to_string()]);

        let r_item1 = RefBucketItem {
            ident: "l1".into(),
            groups: Vec::new(),
            fault_text: "theorem r1 : True := trivial\n".repeat(10),
            deps: vec!["s1".to_string()],
        };
        let r_item2 = RefBucketItem {
            ident: "l3".into(),
            groups: Vec::new(),
            fault_text: "theorem r3 : True := trivial\n".repeat(10),
            deps: vec!["s3".to_string()],
        };
        let mut rbk: BTreeMap<u64, Vec<&RefBucketItem>> = BTreeMap::new();
        rbk.insert(9, vec![&r_item1, &r_item2]);

        let cap_ref = REF_HEAD_PRE.len() + REF_HEAD_SUF.len() + REF_TAIL.len() + 30 + render_ref_item(&r_item1).len();
        let (ref_files, ref_warnings) = pack_ref_files(&rbk, &law_mods_of, cap_ref);
        assert!(ref_warnings.is_empty(), "정상 분할에서는 경고가 없어야 함: {:?}", ref_warnings);
        assert_eq!(ref_files.len(), 2);
        assert_eq!(ref_files[0].0, "R009");
        assert_eq!(ref_files[1].0, "R009_01");
        assert!(ref_files[0].1.contains("\nimport KLawC.Laws.B005\n"));
        assert!(!ref_files[0].1.contains("B005_01"));
        assert!(ref_files[1].1.contains("\nimport KLawC.Laws.B005_01\n"));
        assert!(!ref_files[1].1.contains("\nimport KLawC.Laws.B005\n"));
    }

    #[test]
    fn pack_warns_when_a_single_chunk_exceeds_byte_cap() {
        // 법령 조각 하나만으로 상한을 넘으면 더 쪼갤 수 없으므로 조용히 넘기지 않고 경고한다.
        let big_law = "noncomputable def Lbig : Nat := 0\n".repeat(20);
        let mut lb: BTreeMap<u64, Vec<(&str, &str)>> = BTreeMap::new();
        lb.insert(7, vec![("big-law", big_law.as_str()), ("ok-law", "noncomputable def Lok : Nat := 1\n")]);
        let cap = 300;
        let (law_files, _mods, warnings) = pack_law_files(&lb, cap);
        assert_eq!(warnings.len(), 1, "상한 초과 단일 조각은 경고 한 번: {:?}", warnings);
        assert!(warnings[0].contains("big-law") && warnings[0].contains("B007"), "{}", warnings[0]);
        assert!(law_files[0].1.len() > cap, "분할 불가한 조각은 상한을 넘는다");
        assert_eq!(law_files.len(), 2, "다음 법령은 새 조각으로 간다");

        let big_ref = RefBucketItem {
            ident: "lbig".into(),
            groups: Vec::new(),
            fault_text: "theorem r1 : True := trivial\n".repeat(10),
            deps: Vec::new(),
        };
        let mut rbk: BTreeMap<u64, Vec<&RefBucketItem>> = BTreeMap::new();
        rbk.insert(3, vec![&big_ref]);
        let (ref_files, warnings) = pack_ref_files(&rbk, &HashMap::new(), 64);
        assert_eq!(ref_files.len(), 1);
        assert_eq!(warnings.len(), 1, "상한 초과 단일 인용 조각은 경고: {:?}", warnings);
        assert!(warnings[0].contains("R003") && warnings[0].contains("64"), "{}", warnings[0]);
        assert!(ref_files[0].1.len() > 64);
    }

    #[test]
    fn emit_writes_lake_manifest_matching_kernel_project() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_manifest_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let laws = dir.join("laws.jsonl");
        let refs = dir.join("refs.jsonl");
        let faults = dir.join("faults.jsonl");
        let out = dir.join("out");
        // 빈 법령 입력은 빈 성공이 아니므로(#769) 법령 1건으로 검사한다.
        fs::write(&laws, "{\"id\":\"000001\",\"name\":\"시험법\",\"kind\":\"법률\",\"sha256\":\"1111222233334444\",\"effective\":\"20260101\",\"context\":false,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n").unwrap();
        fs::write(&refs, "").unwrap();
        fs::write(&faults, "").unwrap();
        let kernel = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");
        let st = emit(&laws, &refs, &faults, &out, &kernel).unwrap();
        assert_eq!(&st.mods[..2], ["KLawC.Core", "KLawC.Theories"]);
        let written_manifest = fs::read_to_string(out.join("lean/lake-manifest.json")).unwrap();
        let root_manifest = fs::read_to_string(kernel.parent().unwrap().join("lake-manifest.json")).unwrap();
        assert_eq!(written_manifest.trim(), root_manifest.trim());
        let st2 = emit(&laws, &refs, &faults, &out, &kernel).unwrap();
        assert_eq!(st2.written, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emit_deduplicates_duplicate_law_ids_preferring_non_context() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_dup_id_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let laws_p = dir.join("laws.jsonl");
        let refs_p = dir.join("refs.jsonl");
        let faults_p = dir.join("faults.jsonl");
        let out_dir = dir.join("out");
        let kernel_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");
        fs::write(
            &laws_p,
            concat!(
                r#"{"id":"001234","name":"시험법","kind":"법률","level":1,"sha256":"aaaa1111bbbb2222","effective":"20260101","context":true,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#,
                "\n",
                r#"{"id":"001234","name":"시험법","kind":"법률","level":1,"sha256":"cccc3333dddd4444","effective":"20260101","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]},{"code":2000,"deleted":false,"paras":[]}],"annexes":[]}"#,
                "\n",
                r#"{"id":"001234","name":"시험법","kind":"법률","level":1,"sha256":"cccc3333dddd4444","effective":"20260101","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]},{"code":2000,"deleted":false,"paras":[]}],"annexes":[]}"#,
                "\n"
            ),
        )
        .unwrap();
        fs::write(&refs_p, "").unwrap();
        fs::write(&faults_p, "").unwrap();
        let st = emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).unwrap();
        assert_eq!(st.laws, 1, "동일 ID 법령은 1건으로 정규화되어야 함");
        let b_dir = out_dir.join("lean").join("KLawC").join("Laws");
        let mut def_count = 0usize;
        for ent in fs::read_dir(&b_dir).unwrap().flatten() {
            let txt = fs::read_to_string(ent.path()).unwrap();
            def_count += txt.matches("def L001234 :").count();
            if txt.contains("def L001234 :") {
                assert!(txt.contains("2000"), "비문맥 레코드의 조문(2000)이 유지되어야 함");
            }
        }
        assert_eq!(def_count, 1, "def L001234 는 정확히 1회만 출력되어야 함");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emit_rejects_orphan_src_missing_dst_and_context_src_theorems() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_590_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let laws_p = dir.join("laws.jsonl");
        let refs_p = dir.join("refs.jsonl");
        let faults_p = dir.join("faults.jsonl");
        let out_dir = dir.join("out");
        let kernel_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");

        // 1. 고아 원본 인용 (laws 에 없는 src)
        fs::write(
            &laws_p,
            "{\"id\":\"000001\",\"name\":\"대상법\",\"kind\":\"법률\",\"sha256\":\"1111222233334444\",\"effective\":\"20260101\",\"context\":false,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
        )
        .unwrap();
        fs::write(
            &refs_p,
            "{\"status\":\"ok\",\"src\":\"999999\",\"src_art\":1000,\"dst\":\"000001\",\"dst_name\":\"대상법\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}\n",
        )
        .unwrap();
        fs::write(&faults_p, "").unwrap();
        assert!(emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).is_err());

        // 2. 없는 대상 법령(dst)을 참조하는 인용
        fs::write(
            &refs_p,
            "{\"status\":\"ok\",\"src\":\"000001\",\"src_art\":1000,\"dst\":\"888888\",\"dst_name\":\"없는법\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}\n",
        )
        .unwrap();
        assert!(emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).is_err());

        // 3. 정의 없는 문맥 법령(context: true)을 원본으로 하는 정리
        fs::write(
            &laws_p,
            concat!(
                "{\"id\":\"000001\",\"name\":\"대상법\",\"kind\":\"법률\",\"sha256\":\"1111222233334444\",\"effective\":\"20260101\",\"context\":false,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
                "{\"id\":\"000002\",\"name\":\"문맥원본법\",\"kind\":\"법률\",\"sha256\":\"5555666677778888\",\"effective\":\"20260101\",\"context\":true,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
            ),
        )
        .unwrap();
        fs::write(
            &refs_p,
            "{\"status\":\"ok\",\"src\":\"000002\",\"src_art\":1000,\"dst\":\"000001\",\"dst_name\":\"대상법\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}\n",
        )
        .unwrap();
        assert!(emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emit_separates_same_id_across_different_kinds_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_631_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let laws_p = dir.join("laws.jsonl");
        let refs_p = dir.join("refs.jsonl");
        let faults_p = dir.join("faults.jsonl");
        let out_dir = dir.join("out");
        let kernel_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");

        fs::write(
            &laws_p,
            concat!(
                "{\"id\":\"001234\",\"name\":\"갑법\",\"kind\":\"법률\",\"sha256\":\"1111222233334444\",\"effective\":\"20260101\",\"context\":false,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
                "{\"id\":\"001234\",\"name\":\"갑조례\",\"kind\":\"조례\",\"sha256\":\"5555666677778888\",\"effective\":\"20260101\",\"context\":false,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
            ),
        )
        .unwrap();
        fs::write(&refs_p, "").unwrap();
        fs::write(&faults_p, "").unwrap();

        let st = emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).unwrap();
        assert_eq!(st.laws, 2, "법률과 조례가 같은 id 를 써도 둘 다 보존되어야 함 (#631)");
        let laws_dir = out_dir.join("lean/KLawC/Laws");
        let mut all_text = String::new();
        for ent in fs::read_dir(&laws_dir).unwrap() {
            let p = ent.unwrap().path();
            if p.extension().and_then(|x| x.to_str()) == Some("lean") {
                all_text.push_str(&fs::read_to_string(&p).unwrap());
            }
        }
        assert!(all_text.contains("def L001234 :"), "우선순위 높은 법률은 L001234 유지");
        assert!(all_text.contains("def L001234_k"), "조례는 해시 접미사로 분리 생성");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fault_key_uses_canonical_float_text() {
        let f = |s: &str| pyval::parse_json(s).unwrap();
        let mut seen = HashMap::new();
        let a = f(r#"{"kind":"danglingArticle","dst":1.50,"dst_art":1000}"#);
        let b = f(r#"{"kind":"danglingArticle","dst":1.5,"dst_art":1000}"#);
        let c = f(r#"{"kind":"danglingArticle","dst":1e999,"dst_art":1000}"#);
        let d = f(r#"{"kind":"danglingArticle","dst":Infinity,"dst_art":1000}"#);
        assert_eq!(fault_key(&a, &mut seen), fault_key(&b, &mut HashMap::new()));
        assert_eq!(fault_key(&c, &mut HashMap::new()), fault_key(&d, &mut HashMap::new()));
    }

    #[test]
    fn input_change_between_reads_is_detected() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_stamp_{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("laws.jsonl");
        fs::write(&p, "line1\n").unwrap();
        let f = fs::File::open(&p).unwrap();
        let stamp = file_stamp(&f.metadata().unwrap());
        check_input_unchanged(&f, &p, &stamp, "첫 읽기").unwrap();
        fs::write(&p, "line1\nline2\n").unwrap();
        assert!(check_input_unchanged(&f, &p, &stamp, "둘째 읽기").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recover_txns_rolls_back_an_uncommitted_place_and_cleans_a_committed_one() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_txnrec_{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let dst = dir.join("out.lean");
        fs::write(&dst, "old\n").unwrap();
        let unique = "999999-12345-0";
        let jp = journal_path(&dir, unique);
        let bak = backup_path(&dst, unique, 0);
        fs::rename(&dst, &bak).unwrap();
        fs::write(&dst, "partial-new\n").unwrap();
        let src = dir.join("tmp-src");
        let j = format!("P\t1\t{}\t{}\n", path_to_hex(&src), path_to_hex(&dst));
        write_atomic_text(&jp, &j).unwrap();
        recover_txns(&dir).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "old\n", "미완 확정은 앞 내용으로 되돌아가야 한다");
        assert!(!path_present(&bak), "백업이 남았다");
        assert!(!path_present(&jp), "저널이 남았다");

        // 완료 표지가 있는 확정은 새 파일을 남기고 백업만 지운다.
        fs::rename(&dst, &bak).unwrap();
        fs::write(&dst, "committed-new\n").unwrap();
        write_atomic_text(&jp, &j).unwrap();
        write_atomic_text(&done_path(&dir, unique), unique).unwrap();
        recover_txns(&dir).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "committed-new\n");
        assert!(!path_present(&bak), "완료된 확정의 백업이 남았다");
        assert!(!path_present(&jp) && !path_present(&done_path(&dir, unique)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_txn_rejects_missing_source_and_duplicate_destinations_without_changing_anything() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_txnpre_{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("marker");
        let dst = dir.join("a.lean");
        fs::write(&dst, "old\n").unwrap();
        let src = dir.join("src");
        fs::write(&src, "new\n").unwrap();
        assert!(commit_txn(
            &[
                TxnOp::Place { src: src.clone(), dst: dst.clone() },
                TxnOp::Place { src: dir.join("missing"), dst: dir.join("b.lean") },
            ],
            &marker
        )
        .is_err());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "old\n");
        assert_eq!(fs::read_to_string(&src).unwrap(), "new\n");
        assert!(commit_txn(
            &[
                TxnOp::Place { src: src.clone(), dst: dst.clone() },
                TxnOp::Delete { dst: dst.clone() },
            ],
            &marker
        )
        .is_err());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "old\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn issue_917_output_lock_serializes_concurrent_runs_and_rejects_symlink() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_lock_{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let guard = lock_output(&dir).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let d2 = dir.clone();
        let t = std::thread::spawn(move || {
            let g = lock_output(&d2).unwrap();
            let _ = tx.send(());
            drop(g);
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(250)).is_err(),
            "잠금을 잡은 동안 다른 실행은 대기해야 함"
        );
        drop(guard);
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("잠금 해제 뒤에는 다른 실행이 획득해야 함");
        t.join().unwrap();
        let _ = fs::remove_dir_all(&dir);

        // 잠금 파일 자리에 심볼릭 링크가 있으면 다른 파일을 잠그지 않고 거부한다.
        let dir2 = std::env::temp_dir().join(format!("klaw_emit_lock_sym_{}", unique_suffix()));
        fs::create_dir_all(&dir2).unwrap();
        let target = dir2.join("target");
        fs::write(&target, b"x").unwrap();
        std::os::unix::fs::symlink(&target, dir2.join(".klaw-emit.lock")).unwrap();
        assert!(lock_output(&dir2).is_err(), "심볼릭 링크 잠금 파일은 거부해야 함");
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn issue_917_penalty_rejected_input_creates_no_output_lock() {
        // 입력이 없어 거부되는 실행은 출력 디렉터리·잠금 파일을 만들지 않는다.
        let dir = std::env::temp_dir().join(format!("klaw_emit_penalty_reject_{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out");
        let missing_rows = dir.join("missing.jsonl");
        assert!(emit_penalty_targets(&missing_rows, &out).is_err());
        assert!(
            !out.join("lean").exists(),
            "거부된 실행이 출력 디렉터리를 만들면 안 됨"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1018_all_emit_paths_write_if_changed_b042_isolation_and_stale_cleanup() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_1018_{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out");
        let kernel = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");

        // 128개 법령 버킷(B000..B127) 전부를 1건씩 채우는 법령 ID 집합 생성
        let mut by_bucket: BTreeMap<u64, String> = BTreeMap::new();
        let mut cand = 1u64;
        while by_bucket.len() < LAW_BUCKETS as usize {
            let id = format!("{cand:06}");
            let k = V::Str(id.clone()).key().unwrap();
            let b = hash_bucket(&k, LAW_BUCKETS);
            by_bucket.entry(b).or_insert(id);
            cand += 1;
        }
        let id_b042 = by_bucket[&42].clone();
        let id_b000 = by_bucket[&0].clone();

        let write_corpus = |b042_extra_art: bool, with_dates_periods: bool| {
            let mut laws_buf = String::new();
            for (&b, id) in &by_bucket {
                let arts = if b == 42 && b042_extra_art {
                    "[{\"code\":1000,\"deleted\":false,\"paras\":[]},{\"code\":2000,\"deleted\":false,\"paras\":[]}]"
                } else {
                    "[{\"code\":1000,\"deleted\":false,\"paras\":[]}]"
                };
                laws_buf.push_str(&format!(
                    "{{\"id\":\"{id}\",\"name\":\"버킷법{b:03}\",\"kind\":\"법률\",\"sha256\":\"{b:016x}\",\"effective\":\"20260101\",\"context\":false,\"articles\":{arts},\"annexes\":[]}}\n"
                ));
            }
            fs::write(dir.join("laws.jsonl"), laws_buf).unwrap();
            fs::write(
                dir.join("refs.jsonl"),
                format!(
                    "{{\"status\":\"ok\",\"src\":\"{id_b000}\",\"src_art\":1000,\"dst\":\"{id_b042}\",\"dst_name\":\"버킷법042\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}}\n"
                ),
            )
            .unwrap();
            if with_dates_periods {
                fs::write(
                    dir.join("faults.jsonl"),
                    format!(
                        "{{\"grade\":\"A\",\"kind\":\"invalidDate\",\"law\":\"{id_b000}\",\"art\":1000,\"date\":[2026,2,30],\"msg\":\"없는날\",\"quote\":\"2월 30일\"}}\n                         {{\"grade\":\"B\",\"kind\":\"effectiveDate\",\"form\":\"elapsed\",\"law\":\"{id_b000}\",\"law_name\":\"버킷법000\",\"prom\":[2025,1,1],\"n\":1,\"unit\":\"months\",\"eff\":[2025,3,1],\"first_day_counted\":false,\"msg\":\"시행일오류\"}}\n"
                    ),
                )
                .unwrap();
            } else {
                fs::write(dir.join("faults.jsonl"), "").unwrap();
            }
        };

        write_corpus(false, true);
        let st1 = emit(&dir.join("laws.jsonl"), &dir.join("refs.jsonl"), &dir.join("faults.jsonl"), &out, &kernel).unwrap();
        assert!(st1.written >= 128);

        let chk_in = dir.join("checks_in");
        fs::create_dir_all(&chk_in).unwrap();
        for empty_f in ["conflicts", "certs", "qconf", "typing", "res_pairs", "farkas"] {
            fs::write(chk_in.join(format!("{empty_f}.jsonl")), "").unwrap();
        }
        fs::write(
            chk_in.join("fines.jsonl"),
            "{\"amount\":100,\"cap\":200,\"auths\":[200]}\n",
        )
        .unwrap();
        let cst1 = checks::emit_checks(&chk_in, &out, None).unwrap();
        assert_eq!(cst1.written, 1);

        let pen_rows = dir.join("pen_rows.jsonl");
        fs::write(
            &pen_rows,
            "{\"law_name\":\"버킷법000\",\"art\":1000,\"msg\":\"양상없음\",\"target_mods\":[\"DECL\"]}\n",
        )
        .unwrap();
        let pst1 = emit_penalty_targets(&pen_rows, &out).unwrap();
        assert!(pst1.written);

        let mut all_mods = st1.mods.clone();
        all_mods.extend(pst1.mods.clone());
        all_mods.extend(cst1.mods.clone());
        let (sh1, sh_w1) = checks::shards(&all_mods, &out).unwrap();
        assert!(!sh1.is_empty());
        assert!(sh_w1 >= 2);

        // 모든 방출된 .lean 및 check_symbols.json 의 mtime 을 결정적 과거 시각으로 고정
        let past_t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let collect_mtimes = |root: &Path| -> BTreeMap<String, std::time::SystemTime> {
            let mut m = BTreeMap::new();
            let mut stack = vec![root.to_path_buf()];
            while let Some(d) = stack.pop() {
                for ent in fs::read_dir(&d).unwrap().flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.is_file() {
                        let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace("\\", "/");
                        m.insert(rel, fs::metadata(&p).unwrap().modified().unwrap());
                    }
                }
            }
            m
        };
        let set_all_mtimes = |root: &Path, t: std::time::SystemTime| {
            let mut stack = vec![root.to_path_buf()];
            while let Some(d) = stack.pop() {
                for ent in fs::read_dir(&d).unwrap().flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.is_file() {
                        fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
                    }
                }
            }
        };
        set_all_mtimes(&out, past_t);
        let before_mtimes = collect_mtimes(&out);
        assert!(before_mtimes.contains_key("lean/KLawC/Laws/B042.lean"));
        assert_eq!(
            before_mtimes.keys().filter(|k| k.starts_with("lean/KLawC/Laws/B")).count(),
            128
        );

        // 음성 대조(INV-10): 단일 버킷 KLawC/Laws/B042.lean 만 수정하고 전 경로 재실행
        write_corpus(true, true);
        let st2 = emit(&dir.join("laws.jsonl"), &dir.join("refs.jsonl"), &dir.join("faults.jsonl"), &out, &kernel).unwrap();
        assert_eq!(st2.written, 1, "B042.lean 단 1개만 다시 쓰여야 함");
        let cst2 = checks::emit_checks(&chk_in, &out, None).unwrap();
        assert_eq!(cst2.written, 0, "무변경 Checks/*.lean 은 0건 쓰여야 함");
        let pst2 = emit_penalty_targets(&pen_rows, &out).unwrap();
        assert!(!pst2.written, "무변경 PenaltyTargets.lean 은 덮어쓰지 않아야 함");
        let (_, sh_w2) = checks::shards(&all_mods, &out).unwrap();
        assert_eq!(sh_w2, 0, "모듈 목록이 동일한 Shards/*.lean 및 KLawC.lean 은 0건 쓰여야 함");

        let after_mtimes = collect_mtimes(&out);
        for (rel, &old_mt) in &before_mtimes {
            let new_mt = after_mtimes[rel];
            if rel == "lean/KLawC/Laws/B042.lean" {
                assert!(new_mt > old_mt, "변경된 B042.lean 은 새 mtime 을 가져야 함");
            } else {
                assert_eq!(new_mt, old_mt, "무관한 형제 모듈 {rel} 의 mtime 이 변경되면 안 됨");
            }
        }

        // 바이트 엄격성 검증(INV-06): CRLF 오염 시 write_if_changed 가 치유하고 이후 재실행은 0건 쓰기
        let b042_path = out.join("lean/KLawC/Laws/B042.lean");
        let lf_text = fs::read_to_string(&b042_path).unwrap();
        let crlf_text = lf_text.replace("\n", "\r\n");
        fs::write(&b042_path, crlf_text.as_bytes()).unwrap();
        let st_heal = emit(&dir.join("laws.jsonl"), &dir.join("refs.jsonl"), &dir.join("faults.jsonl"), &out, &kernel).unwrap();
        assert_eq!(st_heal.written, 1, "CRLF 바이트 불일치는 정규 LF 바이트로 다시 쓰여야 함");
        assert_eq!(fs::read(&b042_path).unwrap(), lf_text.as_bytes());
        let st_noop = emit(&dir.join("laws.jsonl"), &dir.join("refs.jsonl"), &dir.join("faults.jsonl"), &out, &kernel).unwrap();
        assert_eq!(st_noop.written, 0);

        // 비-UTF-8 손상 기존 출력 파일의 침묵 오류 없는 원자적 바이트 치유 검증(INV-06/INV-07)
        let sym_path = out.join("check_symbols.json");
        let valid_sym = fs::read(&sym_path).unwrap();
        fs::write(&b042_path, &[0xff, 0xfe, 0x00, 0x80, 0x0a]).unwrap();
        fs::write(&sym_path, &[0xc3, 0x28, 0xff, 0x00]).unwrap();
        let st_non_utf8 = emit(&dir.join("laws.jsonl"), &dir.join("refs.jsonl"), &dir.join("faults.jsonl"), &out, &kernel).unwrap();
        assert_eq!(st_non_utf8.written, 1, "비-UTF-8 손상 .lean 파일은 정규 UTF-8 바이트로 원자적 치유되어야 함");
        assert_eq!(fs::read(&b042_path).unwrap(), lf_text.as_bytes());
        let cst_non_utf8 = checks::emit_checks(&chk_in, &out, None).unwrap();
        assert_eq!(cst_non_utf8.written, 0, "Checks/*.lean 은 그대로이므로 0건 재기록이되 check_symbols.json 은 치유되어야 함");
        assert_eq!(fs::read(&sym_path).unwrap(), valid_sym);

        // 스테일 모듈 정리 검증(INV-07): Dates/Periods/PenaltyTargets 소멸 및 잔재 .lean 원자적 제거
        fs::write(out.join("lean/KLawC/Laws/B999.lean"), "-- stale law\n").unwrap();
        fs::write(out.join("lean/KLawC/Checks/Z9999.lean"), "-- stale check\n").unwrap();
        fs::write(out.join("lean/KLawC/Shards/S999.lean"), "-- stale shard\n").unwrap();
        write_corpus(true, false);
        fs::write(&pen_rows, "").unwrap();
        fs::write(chk_in.join("fines.jsonl"), "").unwrap();

        let st3 = emit(&dir.join("laws.jsonl"), &dir.join("refs.jsonl"), &dir.join("faults.jsonl"), &out, &kernel).unwrap();
        let cst3 = checks::emit_checks(&chk_in, &out, None).unwrap();
        let pst3 = emit_penalty_targets(&pen_rows, &out).unwrap();
        assert!(pst3.mods.is_empty());
        let mut mods3 = st3.mods.clone();
        mods3.extend(cst3.mods.clone());
        let _ = checks::shards(&mods3, &out).unwrap();

        for gone in [
            "lean/KLawC/Dates.lean",
            "lean/KLawC/Periods.lean",
            "lean/KLawC/PenaltyTargets.lean",
            "lean/KLawC/Laws/B999.lean",
            "lean/KLawC/Checks/Z9999.lean",
            "lean/KLawC/Checks/W0000.lean",
            "lean/KLawC/Shards/S999.lean",
        ] {
            assert!(!out.join(gone).exists(), "스테일 모듈 {gone} 이 정리되어야 함");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

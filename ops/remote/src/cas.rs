//! 결과 업로드 · 내용 해시 저장소(CAS) · 워커 로컬 버퍼 (#277).

use crate::paths::{posix_rel, prepare_target};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_ARCHIVE_COMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_ARCHIVE_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRIES: usize = 4096;

pub fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let d = Sha256::digest(data);
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn is_transient_reject_reason(reason: Option<&str>) -> bool {
    matches!(reason, Some("lease_expired" | "not_leased"))
}

fn is_safe_buffer_blob_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name.ends_with(".tar.gz")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CollectedKind {
    File,
    Dir,
}

/// 결과 트리를 결정적 순서(파일 먼저, 디렉터리 뒤)로 모은다.
///
/// 심볼릭 링크는 따라가지 않고 거부한다. 따라가면 순환(`loop -> .`)이 같은 파일의 유령 복사본으로
/// 전개되고, 결과 디렉터리 밖 파일이 결과물처럼 실린다 (#711). 기타 특수 파일도 거부한다.
/// 빈 디렉터리는 [`CollectedKind::Dir`] 항목으로 모아 tar에 남긴다 (#711).
fn collect_entries(
    cur: &Path,
    out: &mut Vec<(PathBuf, CollectedKind)>,
) -> Result<(), String> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for e in fs::read_dir(cur).map_err(|e| format!("read directory {}: {e}", cur.display()))? {
        let e = e.map_err(|e| format!("read directory {}: {e}", cur.display()))?;
        let p = e.path();
        let md = fs::symlink_metadata(&p).map_err(|e| format!("stat {}: {e}", p.display()))?;
        let ft = md.file_type();
        if ft.is_symlink() {
            return Err(format!("symbolic link not allowed in result directory: {}", p.display()));
        }
        if ft.is_dir() {
            dirs.push(p);
        } else if ft.is_file() {
            files.push(p);
        } else {
            return Err(format!(
                "unsupported file type in result directory: {} ({ft:?})",
                p.display()
            ));
        }
    }
    dirs.sort();
    files.sort();
    out.extend(files.into_iter().map(|p| (p, CollectedKind::File)));
    for d in dirs {
        let before = out.len();
        collect_entries(&d, out)?;
        if out.len() == before {
            out.push((d, CollectedKind::Dir));
        }
    }
    Ok(())
}

/// #528 Phase 5C: 아카이브 컨테이너 매직. 현재 쓰기·읽기는 gzip(`1f 8b`)만 지원하고,
/// `.tar.zst`(`28 b5 2f fd`)는 이중 읽기 전환 전까지 명시적으로 거부한다.
pub const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveCompression {
    Gzip,
    Zstd,
    Unknown,
}

/// 선두 매직 바이트로 아카이브 압축 포맷을 판별한다(손상·절단 입력에서 패닉 없음).
pub fn detect_archive_compression(data: &[u8]) -> ArchiveCompression {
    if data.starts_with(&ZSTD_MAGIC) {
        ArchiveCompression::Zstd
    } else if data.starts_with(&GZIP_MAGIC) {
        ArchiveCompression::Gzip
    } else {
        ArchiveCompression::Unknown
    }
}

fn unsupported_zstd_msg() -> String {
    "unsupported archive compression: zstd(.tar.zst)는 아직 지원하지 않음 (gzip만 읽기 지원)".to_string()
}

/// 디렉터리 내용을 결정적 tar.gz 바이트와 sha256 해시로 묶는다.
pub fn pack_result_dir(src_dir: &Path) -> Result<(Vec<u8>, String), String> {
    // 기본 경로는 `Compression::fast()` 로 고정한다(Phase 5C 천장 측정의 기저선, #528).
    pack_result_dir_with_compression(src_dir, Compression::fast())
}

/// 결정적 tar.gz 묶기. 압축 레벨은 호출자가 고정해 같은 입력·같은 레벨에서 항상 같은 바이트를 낸다.
/// (Phase 5C 천장 측정에서 `Compression::best()`를 주입할 수 있도록 분리, #528)
pub fn pack_result_dir_with_compression(
    src_dir: &Path,
    compression: Compression,
) -> Result<(Vec<u8>, String), String> {
    pack_result_dir_with_limits_and_compression(
        src_dir,
        MAX_ARCHIVE_ENTRY_BYTES,
        MAX_ARCHIVE_TOTAL_BYTES,
        MAX_ARCHIVE_ENTRIES,
        compression,
    )
}

/// [`verify_archive_bytes_with_limits`]와 같은 상한으로 묶는다. 묶는 쪽이 푸는 쪽보다 느슨하면
/// 자기 아카이브가 검증에서 거부되어 워커가 결과를 영원히 올리지 못한다 (#711).
/// 실행 비트(`& 0o777`)와 빈 디렉터리도 tar 항목으로 남긴다 (#711).
pub fn pack_result_dir_with_limits(
    src_dir: &Path,
    max_entry_bytes: u64,
    max_total_bytes: u64,
    max_entries: usize,
) -> Result<(Vec<u8>, String), String> {
    pack_result_dir_with_limits_and_compression(
        src_dir,
        max_entry_bytes,
        max_total_bytes,
        max_entries,
        Compression::default(),
    )
}

/// [`pack_result_dir_with_limits`] 의 압축 레벨 지정판.
pub fn pack_result_dir_with_limits_and_compression(
    src_dir: &Path,
    max_entry_bytes: u64,
    max_total_bytes: u64,
    max_entries: usize,
    compression: Compression,
) -> Result<(Vec<u8>, String), String> {
    let mut items = Vec::new();
    collect_entries(src_dir, &mut items)?;
    if items.len() > max_entries {
        return Err(format!(
            "result directory entry count exceeds limit: {} > {max_entries}",
            items.len()
        ));
    }
    // 내용을 읽기 전에 크기 상한을 먼저 본다.
    let mut total = 0u64;
    let mut sizes = Vec::with_capacity(items.len());
    for (p, kind) in &items {
        let md = fs::symlink_metadata(p).map_err(|e| format!("stat {}: {e}", p.display()))?;
        let size = if *kind == CollectedKind::File { md.len() } else { 0 };
        if size > max_entry_bytes {
            return Err(format!(
                "result file exceeds size limit: {} > {max_entry_bytes} ({})",
                size,
                p.display()
            ));
        }
        total = total.saturating_add(size);
        if total > max_total_bytes {
            return Err(format!("result directory exceeds size limit: > {max_total_bytes}"));
        }
        sizes.push((size, crate::sys::file_mode(&md)));
    }

    let mut raw = Vec::new();
    {
        let gz: GzEncoder<&mut Vec<u8>> = GzBuilder::new().mtime(0).write(&mut raw, compression);
        let mut tar = tar::Builder::new(gz);
        for ((p, kind), (size, mode)) in items.iter().zip(sizes) {
            let rel = posix_rel(p.strip_prefix(src_dir).map_err(|e| e.to_string())?)?;
            let mut header = tar::Header::new_gnu();
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            match kind {
                CollectedKind::Dir => {
                    header.set_size(0);
                    header.set_mode(0o755);
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_cksum();
                    tar.append_data(&mut header, format!("{rel}/"), io::empty())
                        .map_err(|e| e.to_string())?;
                }
                CollectedKind::File => {
                    let file = crate::sys::open_no_follow(
                        p,
                        crate::sys::NoFollowOpenOptions::new().read(true),
                    )
                    .map_err(|e| format!("open {}: {e}", p.display()))?;
                    let actual = file
                        .metadata()
                        .map_err(|e| format!("stat {}: {e}", p.display()))?
                        .len();
                    if actual != size {
                        return Err(format!(
                            "result file size changed during pack: {} ({size} -> {actual})",
                            p.display()
                        ));
                    }
                    header.set_size(size);
                    // 결과 아카이브는 내용 주소(CAS)의 단위이므로 읽기·쓰기 권한 비트 차이가 바이트를 바꾸면
                    // 안 된다. 실행 비트만 의미가 있어(#711-5) 정규화한 값으로 싣는다 (#528 Phase 5C).
                    header.set_mode(if mode & 0o111 != 0 { 0o755 } else { 0o644 });
                    header.set_entry_type(tar::EntryType::Regular);
                    header.set_cksum();
                    tar.append_data(&mut header, &rel, file).map_err(|e| e.to_string())?;
                }
            }
        }
        let gz = tar.into_inner().map_err(|e| e.to_string())?;
        gz.finish().map_err(|e| e.to_string())?;
    }
    if raw.len() as u64 > MAX_ARCHIVE_COMPRESSED_BYTES {
        return Err(format!(
            "compressed archive exceeds size limit: {} > {MAX_ARCHIVE_COMPRESSED_BYTES}",
            raw.len()
        ));
    }
    let sha = sha256_hex(&raw);
    Ok((raw, sha))
}

/// 아카이브 항목 경로를 매니페스트와 같은 POSIX 키로 정규화한다. 절대 경로·상위 이동·
/// 비UTF-8·역슬래시 이름은 거부한다. 정규화하지 않으면 `a.txt`와 `./a.txt`, `a/`와 `a`가
/// 서로 다른 항목으로 통과해 풀 때 조용히 덮어쓴다 (#711).
fn archive_key(p: &Path) -> Option<String> {
    posix_rel(p).ok()
}

/// 이미 지나간 항목과 겹치는지 본다 (#711).
///
/// - 조상이 파일 항목이면 그 아래에 쓸 수 없다(예: 파일 `a` 뒤의 `a/b`).
/// - 파일 항목이 이미 지나간 자식이 있으면 그 자리를 덮을 수 없다(예: `a/b` 뒤의 파일 `a`).
fn path_conflict(key: &str, is_dir: bool, files: &BTreeSet<String>, seen: &BTreeSet<String>) -> Option<String> {
    let mut prefix = String::new();
    for part in key.split('/') {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        if prefix != key && files.contains(&prefix) {
            return Some(format!("file/directory conflict at {prefix}"));
        }
    }
    if !is_dir {
        let child_prefix = format!("{key}/");
        if seen
            .range::<str, _>((std::ops::Bound::Included(child_prefix.as_str()), std::ops::Bound::Unbounded))
            .next()
            .is_some_and(|k| k.starts_with(&child_prefix))
        {
            return Some(format!("file/directory conflict at {key}"));
        }
    }
    None
}

/// tar 헤더·PAX 확장·EOF 뒤 잉여 스트림까지 포함해 gzip 해제 총량을 제한하는 리더.
struct CappedReader<R> {
    inner: R,
    read_bytes: u64,
    limit_bytes: u64,
}

impl<R: Read> CappedReader<R> {
    fn new(inner: R, limit_bytes: u64) -> Self {
        Self { inner, read_bytes: 0, limit_bytes }
    }
}

impl<R: Read> Read for CappedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read_bytes = self.read_bytes.saturating_add(n as u64);
        if self.read_bytes > self.limit_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("archive unpacked stream exceeds limit: > {}", self.limit_bytes),
            ));
        }
        Ok(n)
    }
}

/// tar 블록 패딩·헤더·확장 헤더·EOF 블록 여유분 (4,096개 소형 파일 기준 최대 4 MiB).
const TAR_FRAMING_ALLOWANCE: u64 = 4 * 1024 * 1024;

fn is_metadata_entry_type(et: tar::EntryType) -> bool {
    matches!(
        et,
        tar::EntryType::GNULongName
            | tar::EntryType::GNULongLink
            | tar::EntryType::XHeader
            | tar::EntryType::XGlobalHeader
    )
}

fn is_supported_entry_type(et: tar::EntryType) -> bool {
    matches!(et, tar::EntryType::Regular | tar::EntryType::Directory) || is_metadata_entry_type(et)
}

/// 바이트의 sha256과 tar.gz 압축 무결성·경로 안전성·풀린 크기 상한을 함께 확인한다.
pub fn verify_archive_bytes(data: &[u8], expected_sha256: &str) -> (bool, String) {
    verify_archive_bytes_with_limits(
        data,
        expected_sha256,
        MAX_ARCHIVE_ENTRY_BYTES,
        MAX_ARCHIVE_TOTAL_BYTES,
        MAX_ARCHIVE_ENTRIES,
    )
}

/// 바이트의 sha256과 함께 tar.gz 압축 무결성·경로 안전성·항목 중복/충돌·풀린 크기 상한을 본다.
///
/// 풀 때 실패할 수 있는 아카이브는 검증 단계에서 거부한다. 그래야 검증을 통과한 결과만
/// 저장소에 들어가고, 풀기 실패가 뒤늦게 부분 결과로 남지 않는다 (#711).
pub fn verify_archive_bytes_with_limits(
    data: &[u8],
    expected_sha256: &str,
    max_entry_bytes: u64,
    max_total_bytes: u64,
    max_entries: usize,
) -> (bool, String) {
    if data.len() as u64 > MAX_ARCHIVE_COMPRESSED_BYTES {
        return (
            false,
            format!("compressed archive exceeds size limit: {} > {MAX_ARCHIVE_COMPRESSED_BYTES}", data.len()),
        );
    }
    if detect_archive_compression(data) == ArchiveCompression::Zstd {
        return (false, unsupported_zstd_msg());
    }
    let actual = sha256_hex(data);
    if actual != expected_sha256 {
        return (false, format!("sha256 mismatch: expected={expected_sha256} actual={actual}"));
    }
    let stream_cap = max_total_bytes.saturating_add(TAR_FRAMING_ALLOWANCE);
    let gz = CappedReader::new(GzDecoder::new(Cursor::new(data)), stream_cap);
    let mut ar = tar::Archive::new(gz);
    let mut entry_count = 0usize;
    let mut total_unpacked = 0u64;
    let mut chunk = [0u8; 65536];
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut files: BTreeSet<String> = BTreeSet::new();
    {
        let entries = match ar.entries() {
            Ok(e) => e,
            Err(e) => return (false, format!("corrupt archive: {e}")),
        };
        for entry in entries {
            let mut entry = match entry {
                Ok(e) => e,
                Err(e) => return (false, format!("corrupt archive: {e}")),
            };
            entry_count += 1;
            if entry_count > max_entries {
                return (false, format!("archive entry count exceeds limit: > {max_entries}"));
            }
            let et = entry.header().entry_type();
            if !is_supported_entry_type(et) {
                return (false, format!("unsupported archive entry type: {et:?}"));
            }
            if !is_metadata_entry_type(et) {
                let path = match entry.path() {
                    Ok(p) => p.into_owned(),
                    Err(e) => return (false, format!("corrupt archive: {e}")),
                };
                let Some(key) = archive_key(&path) else {
                    return (false, format!("unsafe archive member: {}", path.display()));
                };
                let is_dir = et == tar::EntryType::Directory;
                if !seen.insert(key.clone()) {
                    return (false, format!("duplicate archive member: {key}"));
                }
                if let Some(reason) = path_conflict(&key, is_dir, &files, &seen) {
                    return (false, reason);
                }
                if !is_dir {
                    files.insert(key);
                }
            }
            let declared = match entry.header().size() {
                Ok(sz) => sz,
                Err(e) => return (false, format!("corrupt archive: {e}")),
            };
            if declared > max_entry_bytes {
                return (false, format!("archive entry exceeds size limit: {declared} > {max_entry_bytes}"));
            }
            if total_unpacked.saturating_add(declared) > max_total_bytes {
                return (false, format!("archive unpacked size exceeds limit: > {max_total_bytes}"));
            }
            let mut entry_read = 0u64;
            loop {
                match entry.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        entry_read = entry_read.saturating_add(n as u64);
                        total_unpacked = total_unpacked.saturating_add(n as u64);
                        if entry_read > max_entry_bytes {
                            return (false, format!("archive entry exceeds size limit: > {max_entry_bytes}"));
                        }
                        if total_unpacked > max_total_bytes {
                            return (false, format!("archive unpacked size exceeds limit: > {max_total_bytes}"));
                        }
                    }
                    Err(e) => return (false, format!("corrupt archive: {e}")),
                }
            }
        }
    }
    let mut gz = ar.into_inner();
    loop {
        match gz.read(&mut chunk) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => return (false, format!("corrupt archive: {e}")),
        }
    }
    (true, "ok".to_string())
}

pub fn unpack_result_bytes(data: &[u8], dst_dir: &Path) -> Result<(), String> {
    unpack_result_bytes_with_limits(
        data,
        dst_dir,
        MAX_ARCHIVE_ENTRY_BYTES,
        MAX_ARCHIVE_TOTAL_BYTES,
        MAX_ARCHIVE_ENTRIES,
    )
}

/// 아카이브를 대상 디렉터리에 푼다.
///
/// - 항목 경로는 매니페스트와 같은 POSIX 키로 정규화해 중복·파일/디렉터리 충돌을 거부한다 (#711).
/// - 대상에 이미 있는 심볼릭 링크를 따라 쓰지 않는다. 성분마다 링크가 아닌 디렉터리인지 확인하고,
///   파일은 링크를 따라가지 않고 연다(`sys::open_no_follow`, #711·#890).
/// - 실행 비트를 포함한 권한 비트를 적용한다 (#711).
/// - 도중에 실패하면 이번 호출이 쓴 파일과 만든 디렉터리를 되돌린다 (#711).
pub fn unpack_result_bytes_with_limits(
    data: &[u8],
    dst_dir: &Path,
    max_entry_bytes: u64,
    max_total_bytes: u64,
    max_entries: usize,
) -> Result<(), String> {
    if data.len() as u64 > MAX_ARCHIVE_COMPRESSED_BYTES {
        return Err(format!("compressed archive exceeds size limit: {} > {MAX_ARCHIVE_COMPRESSED_BYTES}", data.len()));
    }
    if detect_archive_compression(data) == ArchiveCompression::Zstd {
        return Err(unsupported_zstd_msg());
    }
    fs::create_dir_all(dst_dir).map_err(|e| e.to_string())?;
    let mut written: Vec<PathBuf> = Vec::new();
    let mut created: Vec<PathBuf> = Vec::new();
    let res = extract_into(data, dst_dir, max_entry_bytes, max_total_bytes, max_entries, &mut written, &mut created);
    if let Err(e) = res {
        for p in written.iter().rev() {
            let _ = fs::remove_file(p);
        }
        for p in created.iter().rev() {
            let _ = fs::remove_dir(p);
        }
        return Err(e);
    }
    Ok(())
}

fn extract_into(
    data: &[u8],
    dst_dir: &Path,
    max_entry_bytes: u64,
    max_total_bytes: u64,
    max_entries: usize,
    written: &mut Vec<PathBuf>,
    created: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let stream_cap = max_total_bytes.saturating_add(TAR_FRAMING_ALLOWANCE);
    let gz = CappedReader::new(GzDecoder::new(Cursor::new(data)), stream_cap);
    let mut ar = tar::Archive::new(gz);
    let mut entry_count = 0usize;
    let mut total_unpacked = 0u64;
    let mut chunk = [0u8; 65536];
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut files: BTreeSet<String> = BTreeSet::new();
    {
        for entry in ar.entries().map_err(|e| e.to_string())? {
            let mut entry = entry.map_err(|e| e.to_string())?;
            entry_count += 1;
            if entry_count > max_entries {
                return Err(format!("archive entry count exceeds limit: > {max_entries}"));
            }
            let et = entry.header().entry_type();
            if !is_supported_entry_type(et) {
                return Err(format!("unsupported archive entry type: {et:?}"));
            }
            let declared = entry.header().size().map_err(|e| e.to_string())?;
            if declared > max_entry_bytes {
                return Err(format!("archive entry exceeds size limit: {declared} > {max_entry_bytes}"));
            }
            if total_unpacked.saturating_add(declared) > max_total_bytes {
                return Err(format!("archive unpacked size exceeds limit: > {max_total_bytes}"));
            }
            if is_metadata_entry_type(et) {
                let mut meta_read = 0u64;
                loop {
                    let n = entry.read(&mut chunk).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    meta_read = meta_read.saturating_add(n as u64);
                    total_unpacked = total_unpacked.saturating_add(n as u64);
                    if meta_read > max_entry_bytes || total_unpacked > max_total_bytes {
                        return Err(format!("archive unpacked size exceeds limit: > {max_total_bytes}"));
                    }
                }
                continue;
            }
            let rel = entry.path().map_err(|e| e.to_string())?.into_owned();
            let Some(key) = archive_key(&rel) else {
                return Err(format!("unsafe archive member: {}", rel.display()));
            };
            let is_dir = et == tar::EntryType::Directory;
            if !seen.insert(key.clone()) {
                return Err(format!("duplicate archive member: {key}"));
            }
            if let Some(reason) = path_conflict(&key, is_dir, &files, &seen) {
                return Err(reason);
            }
            if is_dir {
                let dir = prepare_target(dst_dir, &key, true, false, created)?;
                let mode = entry.header().mode().unwrap_or(0) & 0o777;
                if mode != 0 {
                    crate::sys::set_file_mode_no_follow(&dir, mode)
                        .map_err(|e| format!("set mode on {}: {e}", dir.display()))?;
                }
                continue;
            }
            files.insert(key.clone());
            let target = prepare_target(dst_dir, &key, false, false, created)?;
            let mut out = crate::sys::open_no_follow(
                &target,
                crate::sys::NoFollowOpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true),
            )
            .map_err(|e| format!("create {}: {e}", target.display()))?;
            written.push(target.clone());
            let mut entry_read = 0u64;
            loop {
                let n = match entry.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) => return Err(e.to_string()),
                };
                entry_read = entry_read.saturating_add(n as u64);
                total_unpacked = total_unpacked.saturating_add(n as u64);
                if entry_read > max_entry_bytes {
                    return Err(format!("archive entry exceeds size limit: > {max_entry_bytes}"));
                }
                if total_unpacked > max_total_bytes {
                    return Err(format!("archive unpacked size exceeds limit: > {max_total_bytes}"));
                }
                out.write_all(&chunk[..n]).map_err(|e| e.to_string())?;
            }
            let mode = entry.header().mode().unwrap_or(0) & 0o777;
            let mode = if mode == 0 { 0o644 } else { mode };
            // 연 핸들에 그대로 적용해 경로가 링크로 바뀌어도 대상을 건드리지 않는다 (#890).
            crate::sys::set_file_mode_handle(&out, mode)
                .map_err(|e| format!("set mode on {}: {e}", target.display()))?;
            drop(out);
        }
    }
    let mut gz = ar.into_inner();
    loop {
        match gz.read(&mut chunk) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => return Err(format!("corrupt archive: {e}")),
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShardSource {
    pub worker: String,
    pub sha256: String,
    pub at: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShardRecord {
    pub shard_id: String,
    pub shas: Vec<String>,
    pub status: String,
    pub sources: Vec<ShardSource>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PutResponse {
    pub ok: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default)]
    pub shas: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub struct ContentStore {
    pub root: PathBuf,
    pub blobs: PathBuf,
    pub uploads: PathBuf,
    pub shards: PathBuf,
    pub audit: PathBuf,
}

impl ContentStore {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, String> {
        let root = root.as_ref().to_path_buf();
        let blobs = root.join("blobs");
        let uploads = root.join("uploads");
        let shards = root.join("shards");
        let audit = root.join("audit.jsonl");
        for d in [&blobs, &uploads, &shards] {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        Ok(Self { root, blobs, uploads, shards, audit })
    }

    fn log_audit(&self, event: &str, shard_id: &str, worker: &str, extra: BTreeMap<&str, String>) {
        let mut map = serde_json::Map::new();
        map.insert("at".into(), serde_json::json!(now_secs()));
        map.insert("event".into(), serde_json::json!(event));
        map.insert("shard_id".into(), serde_json::json!(shard_id));
        map.insert("worker".into(), serde_json::json!(worker));
        for (k, v) in extra {
            map.insert(k.into(), serde_json::json!(v));
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.audit) {
            if let Ok(line) = serde_json::to_string(&serde_json::Value::Object(map)) {
                let _ = writeln!(f, "{line}");
            }
        }
    }

    pub fn blob_path(&self, sha256: &str) -> PathBuf {
        if is_valid_sha256(sha256) {
            self.blobs
                .join(format!("{}.tar.gz", sha256.to_ascii_lowercase()))
        } else {
            let safe = &sha256_hex(sha256.as_bytes())[..24];
            self.blobs.join(format!("_invalid_{safe}.tar.gz"))
        }
    }

    pub fn has_blob(&self, sha256: &str) -> bool {
        if !is_valid_sha256(sha256) {
            return false;
        }
        let bp = self.blob_path(sha256);
        fs::symlink_metadata(&bp)
            .ok()
            .filter(|m| m.is_file())
            .and_then(|_| fs::read(&bp).ok())
            .is_some_and(|b| sha256_hex(&b).eq_ignore_ascii_case(sha256))
    }

    pub fn read_blob(&self, sha256: &str) -> Result<Vec<u8>, String> {
        if !is_valid_sha256(sha256) {
            return Err(format!("invalid sha256: {sha256}"));
        }
        let bp = self.blob_path(sha256);
        let meta = fs::symlink_metadata(&bp).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("blob is not a regular file".into());
        }
        let data = fs::read(&bp).map_err(|e| e.to_string())?;
        if !sha256_hex(&data).eq_ignore_ascii_case(sha256) {
            return Err("corrupt blob: sha256 mismatch".into());
        }
        Ok(data)
    }

    fn part_path(&self, upload_id: &str) -> PathBuf {
        let safe = &sha256_hex(upload_id.as_bytes())[..24];
        self.uploads.join(format!("{safe}.part"))
    }

    fn shard_meta_path(&self, shard_id: &str) -> PathBuf {
        let safe = &sha256_hex(shard_id.as_bytes())[..24];
        self.shards.join(format!("{safe}.json"))
    }

    pub fn upload_offset(&self, upload_id: &str) -> u64 {
        fs::metadata(self.part_path(upload_id)).map(|m| m.len()).unwrap_or(0)
    }

    /// 잠근 파일이 아직 경로에 붙어 있는지 본다. finalize 가 지운 뒤 잠금을 잡으면
    /// 링크 해제된 inode 에 쓰게 되므로, 경로의 (dev, ino) 와 대조한다.
    fn still_linked(p: &Path, f: &fs::File) -> bool {
        let Ok(fm) = f.metadata() else { return false };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            match fs::metadata(p) {
                Ok(pm) => pm.dev() == fm.dev() && pm.ino() == fm.ino(),
                Err(_) => false,
            }
        }
        #[cfg(windows)]
        {
            // Windows에는 (dev, ino) 가 없어 길이·생성·수정 시각 대조로 근사한다.
            // finalize 가 지운 뒤면 경로 조회가 실패해 거짓이 되고, 새 파일로 교체된
            // 경우에도 생성 시각이 달라 대부분 걸러진다 (#890).
            match fs::metadata(p) {
                Ok(pm) => {
                    pm.is_file()
                        && pm.len() == fm.len()
                        && pm.created().ok() == fm.created().ok()
                        && pm.modified().ok() == fm.modified().ok()
                }
                Err(_) => false,
            }
        }
    }

    pub fn append_chunk(&self, upload_id: &str, offset: u64, chunk: &[u8]) -> Result<u64, String> {
        let p = self.part_path(upload_id);
        // offset 검사와 append 사이를 잠금으로 묶는다 (#911). finalize 도 같은 잠금을 잡는다.
        // 완료된 upload_id 에 늦은 청크(offset > 0)가 오면 빈 .part 를 만들지 않는다.
        for _ in 0..4 {
            let mut f = match crate::sys::open_no_follow(
                &p,
                crate::sys::NoFollowOpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(offset == 0),
            ) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound && offset > 0 => {
                    return Err(format!("offset mismatch: expected=0 got={offset}"));
                }
                Err(e) => return Err(e.to_string()),
            };
            crate::fsatom::flock_exclusive(&f).map_err(|e| e.to_string())?;
            if !Self::still_linked(&p, &f) {
                // finalize 가 지운 파일이다. offset 0 이면 새 업로드로 다시 열고,
                // 아니면 늦은 청크이므로 오류로 돌려준다(유실된 채 Ok 를 내지 않는다).
                if offset == 0 {
                    continue;
                }
                return Err("upload already finalized".into());
            }
            let cur = f.metadata().map(|m| m.len()).unwrap_or(0);
            if offset != cur {
                // offset 0 재시작이 아닌데 방금 만든 빈 파일이면 남기지 않는다.
                if cur == 0 && offset > 0 {
                    let _ = fs::remove_file(&p);
                }
                return Err(format!("offset mismatch: expected={cur} got={offset}"));
            }
            let next_len = cur
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| "upload size overflow".to_string())?;
            if next_len > MAX_ARCHIVE_COMPRESSED_BYTES {
                return Err(format!(
                    "upload exceeds compressed archive limit: {next_len} > {MAX_ARCHIVE_COMPRESSED_BYTES}"
                ));
            }
            {
                use std::io::{Seek, SeekFrom};
                f.seek(SeekFrom::Start(cur)).map_err(|e| e.to_string())?;
            }
            f.write_all(chunk).map_err(|e| e.to_string())?;
            f.sync_data().map_err(|e| e.to_string())?;
            return Ok(next_len);
        }
        Err("upload file kept being replaced".into())
    }

    pub fn finalize_upload(
        &self,
        upload_id: &str,
        shard_id: &str,
        expected_sha256: &str,
        worker: &str,
    ) -> PutResponse {
        let p = self.part_path(upload_id);
        // append_chunk 와 같은 배타 잠금 아래에서 읽고 지운다. 잠금 없이 읽으면
        // 쓰는 중인 반쪽 파일을 읽어 영구 거절하거나, 지운 뒤 append 가
        // 링크 해제된 inode 에 쓰고 Ok 를 받는 경합이 생긴다.
        let mut locked: Option<fs::File> = None;
        let mut data: Option<Vec<u8>> = None;
        for _ in 0..4 {
            let mut f = match crate::sys::open_no_follow(
                &p,
                crate::sys::NoFollowOpenOptions::new().read(true).write(true),
            ) {
                Ok(f) => f,
                Err(_) => break,
            };
            if crate::fsatom::flock_exclusive(&f).is_err() {
                break;
            }
            if !Self::still_linked(&p, &f) {
                continue;
            }
            use std::io::{Seek, SeekFrom};
            let mut buf = Vec::new();
            let read_ok = f.seek(SeekFrom::Start(0)).is_ok() && f.read_to_end(&mut buf).is_ok();
            if read_ok {
                data = Some(buf);
                locked = Some(f);
            }
            break;
        }
        let Some(data) = data else {
            let mut ex = BTreeMap::new();
            ex.insert("reason", "missing upload".into());
            self.log_audit("reject", shard_id, worker, ex);
            return PutResponse {
                ok: false,
                status: "rejected".into(),
                sha256: None,
                shas: vec![],
                reason: Some("missing upload".into()),
            };
        };
        // 영구 거절(rejected)이나 일시 저장소 I/O 오류(io_error) 시에는 스테이징 파일을 유지한다 (#539, #622).
        let res = self.put_result(shard_id, &data, expected_sha256, worker);
        if res.status != "rejected" && res.status != "io_error" {
            // 잠금을 쥔 채 지운다. 대기 중인 append 는 잠금을 잡은 뒤 링크 해제를 보고 오류를 낸다.
            if let Some(f) = &locked {
                if Self::still_linked(&p, f) {
                    let _ = fs::remove_file(&p);
                }
            }
        }
        res
    }

    pub fn put_result(
        &self,
        shard_id: &str,
        data: &[u8],
        expected_sha256: &str,
        worker: &str,
    ) -> PutResponse {
        if shard_id.trim().is_empty() || !is_valid_sha256(expected_sha256) {
            let reason = "invalid shard_id or sha256".to_string();
            let mut ex = BTreeMap::new();
            ex.insert("expected", expected_sha256.into());
            ex.insert("reason", reason.clone());
            self.log_audit("reject", shard_id, worker, ex);
            return PutResponse {
                ok: false,
                status: "rejected".into(),
                sha256: None,
                shas: vec![],
                reason: Some(reason),
            };
        }
        let expected_norm = expected_sha256.to_ascii_lowercase();
        let (ok, reason) = verify_archive_bytes(data, &expected_norm);
        if !ok {
            let mut ex = BTreeMap::new();
            ex.insert("expected", expected_sha256.into());
            ex.insert("reason", reason.clone());
            self.log_audit("reject", shard_id, worker, ex);
            return PutResponse {
                ok: false,
                status: "rejected".into(),
                sha256: None,
                shas: vec![],
                reason: Some(reason),
            };
        }

        let bp = self.blob_path(&expected_norm);
        let existing_valid = fs::symlink_metadata(&bp)
            .ok()
            .filter(|m| m.is_file())
            .and_then(|_| fs::read(&bp).ok())
            .is_some_and(|b| verify_archive_bytes(&b, &expected_norm).0);
        if !existing_valid {
            if let Err(e) = crate::fsatom::write_atomic(&bp, data) {
                let reason = format!("write blob failed: {e}");
                let mut ex = BTreeMap::new();
                ex.insert("reason", reason.clone());
                self.log_audit("io_error", shard_id, worker, ex);
                return PutResponse {
                    ok: false,
                    status: "io_error".into(),
                    sha256: None,
                    shas: vec![],
                    reason: Some(reason),
                };
            }
        }

        let mp = self.shard_meta_path(shard_id);
        let mut meta: ShardRecord = if fs::symlink_metadata(&mp).is_ok() {
            let parsed = fs::read_to_string(&mp)
                .map_err(|e| format!("read shard meta failed: {e}"))
                .and_then(|s| {
                    serde_json::from_str::<ShardRecord>(&s)
                        .map_err(|e| format!("corrupt shard meta json: {e}"))
                });
            match parsed {
                Ok(rec)
                    if rec.shard_id == shard_id
                        && !rec.shas.is_empty()
                        && rec.shas.iter().all(|h| is_valid_sha256(h))
                        && rec.sources.iter().all(|src| src.at.is_finite()) =>
                {
                    rec
                }
                Ok(_) => {
                    let reason = format!("corrupt shard meta mismatch for '{shard_id}'");
                    let mut ex = BTreeMap::new();
                    ex.insert("reason", reason.clone());
                    self.log_audit("corrupt_shard_meta", shard_id, worker, ex);
                    return PutResponse {
                        ok: false,
                        status: "io_error".into(),
                        sha256: None,
                        shas: vec![],
                        reason: Some(reason),
                    };
                }
                Err(reason) => {
                    let mut ex = BTreeMap::new();
                    ex.insert("reason", reason.clone());
                    self.log_audit("corrupt_shard_meta", shard_id, worker, ex);
                    return PutResponse {
                        ok: false,
                        status: "io_error".into(),
                        sha256: None,
                        shas: vec![],
                        reason: Some(reason),
                    };
                }
            }
        } else {
            ShardRecord {
                shard_id: shard_id.to_string(),
                shas: vec![],
                status: "ok".into(),
                sources: vec![],
            }
        };
        meta.sources.push(ShardSource {
            worker: worker.to_string(),
            sha256: expected_norm.clone(),
            at: now_secs(),
        });

        let status = if meta.shas.is_empty() {
            meta.shas.push(expected_norm.clone());
            meta.status = "ok".into();
            "stored"
        } else if meta.status != "determinism_failed"
            && meta.shas.len() == 1
            && meta.shas[0].eq_ignore_ascii_case(&expected_norm)
        {
            "deduplicated"
        } else {
            if !meta.shas.iter().any(|s| s.eq_ignore_ascii_case(&expected_norm)) {
                meta.shas.push(expected_norm.clone());
            }
            meta.status = "determinism_failed".into();
            "determinism_failed"
        };

        let meta_res = serde_json::to_string(&meta)
            .map_err(|e| format!("serialize shard meta failed: {e}"))
            .and_then(|text| {
                crate::fsatom::write_atomic_str(&mp, &text)
                    .map_err(|e| format!("write shard meta failed: {e}"))
            });
        if let Err(reason) = meta_res {
            let mut ex = BTreeMap::new();
            ex.insert("reason", reason.clone());
            self.log_audit("io_error", shard_id, worker, ex);
            return PutResponse {
                ok: false,
                status: "io_error".into(),
                sha256: None,
                shas: vec![],
                reason: Some(reason),
            };
        }
        let mut ex = BTreeMap::new();
        ex.insert("sha256", expected_sha256.into());
        self.log_audit(status, shard_id, worker, ex);

        PutResponse {
            ok: status != "determinism_failed",
            status: status.into(),
            sha256: Some(expected_sha256.into()),
            shas: meta.shas,
            reason: None,
        }
    }

    pub fn shard_record(&self, shard_id: &str) -> Option<ShardRecord> {
        self.shard_record_checked(shard_id).ok().flatten()
    }

    pub fn shard_record_checked(&self, shard_id: &str) -> Result<Option<ShardRecord>, String> {
        let mp = self.shard_meta_path(shard_id);
        if fs::symlink_metadata(&mp).is_err() {
            return Ok(None);
        }
        let text = fs::read_to_string(&mp).map_err(|e| e.to_string())?;
        let rec: ShardRecord = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        if rec.shard_id != shard_id
            || rec.shas.is_empty()
            || !rec.shas.iter().all(|h| is_valid_sha256(h))
        {
            return Err(format!("corrupt shard metadata for '{shard_id}'"));
        }
        Ok(Some(rec))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BufferedItem {
    pub job_id: String,
    pub shard_id: String,
    #[serde(default)]
    pub token: String,
    pub pin: crate::pinning::InputPin,
    pub sha256: String,
    pub blob: String,
    pub created_at: f64,
}

pub struct ResultBuffer {
    pub root: PathBuf,
}

impl ResultBuffer {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, String> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        Ok(Self { root })
    }

    pub fn enqueue(
        &self,
        job_id: &str,
        shard_id: &str,
        token: &str,
        pin: crate::pinning::InputPin,
        data: &[u8],
        sha256: &str,
    ) -> Result<PathBuf, String> {
        // flush 의 삭제와 겹쳐 새로 넣은 항목을 지우는 일이 없도록 버퍼 전체를 직렬화한다 (#911).
        let _g = self.lock_buffer()?;
        let key = &sha256_hex(format!("{job_id}:{shard_id}:{sha256}").as_bytes())[..24];
        let blob_name = format!("{key}.tar.gz");
        let blob = self.root.join(&blob_name);
        let meta = self.root.join(format!("{key}.json"));
        // 키가 결정적이므로 재enqueue 가 이미 meta 가 참조하는 blob 을 제자리에서 절삭하지 않도록
        // 고유 임시 파일에 fsync 하고 rename 으로 통째로 바꾼다 (#911).
        crate::fsatom::write_atomic(&blob, data)?;
        let item = BufferedItem {
            job_id: job_id.to_string(),
            shard_id: shard_id.to_string(),
            token: token.to_string(),
            pin,
            sha256: sha256.to_string(),
            blob: blob_name,
            created_at: now_secs(),
        };
        let text = serde_json::to_string(&item).map_err(|e| e.to_string())?;
        crate::fsatom::write_atomic_str(&meta, &text)?;
        Ok(meta)
    }

    fn lock_buffer(&self) -> Result<fs::File, String> {
        let p = self.root.join(".buffer.lock");
        let f = crate::sys::open_no_follow_replacing_link(
            &p,
            crate::sys::NoFollowOpenOptions::new()
                .create(true)
                .read(true)
                .write(true),
        )
        .map_err(|e| format!("open {}: {e}", p.display()))?;
        crate::fsatom::flock_exclusive(&f).map_err(|e| format!("flock {}: {e}", p.display()))?;
        Ok(f)
    }

    fn list_meta_files(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Ok(rd) = fs::read_dir(&self.root) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) == Some("json") {
                    paths.push(p);
                }
            }
        }
        paths.sort();
        paths
    }

    fn inspect_entry(&self, mp: &Path) -> Result<(PathBuf, BufferedItem), String> {
        let meta = fs::symlink_metadata(mp).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("buffer metadata is not a regular file".into());
        }
        let s = fs::read_to_string(mp).map_err(|e| format!("read buffer meta failed: {e}"))?;
        let item: BufferedItem =
            serde_json::from_str(&s).map_err(|e| format!("corrupt buffer metadata: {e}"))?;
        if item.job_id.trim().is_empty() || item.shard_id.trim().is_empty() {
            return Err("empty job_id or shard_id in buffer metadata".into());
        }
        if !item.created_at.is_finite() {
            return Err("non-finite created_at in buffer metadata".into());
        }
        if !is_valid_sha256(&item.sha256) {
            return Err(format!("invalid sha256 in buffer metadata: {}", item.sha256));
        }
        if !is_safe_buffer_blob_name(&item.blob) {
            return Err(format!("unsafe buffer blob path: {}", item.blob));
        }
        let bp = self.root.join(&item.blob);
        let bmeta = fs::symlink_metadata(&bp).map_err(|e| format!("missing buffer blob: {e}"))?;
        if !bmeta.is_file() {
            return Err("buffer blob is not a regular file".into());
        }
        let data = fs::read(&bp).map_err(|e| format!("read buffer blob failed: {e}"))?;
        if !sha256_hex(&data).eq_ignore_ascii_case(&item.sha256) {
            return Err("corrupt buffer blob: sha256 mismatch".into());
        }
        Ok((bp, item))
    }

    fn quarantine_entry(&self, mp: &Path, reason: &str) {
        let qdir = self.root.join("quarantine");
        let _ = fs::create_dir_all(&qdir);
        if let Some(fname) = mp.file_name().and_then(|s| s.to_str()) {
            let _ = fs::rename(mp, qdir.join(fname));
        }
        if let Some(stem) = mp.file_stem().and_then(|s| s.to_str()) {
            let local_blob = self.root.join(format!("{stem}.tar.gz"));
            if fs::symlink_metadata(&local_blob).is_ok_and(|m| m.is_file()) {
                let _ = fs::rename(&local_blob, qdir.join(format!("{stem}.tar.gz")));
            }
            let _ = fs::write(qdir.join(format!("{stem}.error.txt")), reason);
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        for mp in self.list_meta_files() {
            if let Err(reason) = self.inspect_entry(&mp) {
                self.quarantine_entry(&mp, &reason);
                return Err(reason);
            }
        }
        Ok(())
    }

    pub fn quarantined_count(&self) -> usize {
        let qdir = self.root.join("quarantine");
        fs::read_dir(&qdir)
            .ok()
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn pending(&self) -> Vec<(PathBuf, PathBuf, BufferedItem)> {
        let mut out = Vec::new();
        for mp in self.list_meta_files() {
            if let Ok((bp, item)) = self.inspect_entry(&mp) {
                out.push((mp, bp, item));
            }
        }
        out
    }

    pub fn count(&self) -> usize {
        self.list_meta_files().len()
    }

    pub fn flush<F>(&self, mut upload_fn: F) -> (usize, usize)
    where
        F: FnMut(&BufferedItem, &[u8]) -> Result<PutResponse, String>,
    {
        let _g = match self.lock_buffer() {
            Ok(f) => f,
            Err(e) => {
                eprintln!("result buffer: flush lock failed: {e}");
                return (0, self.count());
            }
        };
        let mut sent = 0;
        for mp in self.list_meta_files() {
            let (bp, item) = match self.inspect_entry(&mp) {
                Ok(pair) => pair,
                Err(reason) => {
                    self.quarantine_entry(&mp, &reason);
                    continue;
                }
            };
            let Ok(data) = fs::read(&bp) else {
                self.quarantine_entry(&mp, "buffer blob disappeared");
                continue;
            };
            let resp = match upload_fn(&item, &data) {
                Ok(r) => r,
                Err(_) => break,
            };
            let ok_status =
                matches!(resp.status.as_str(), "stored" | "deduplicated" | "determinism_failed");
            if resp
                .sha256
                .as_deref()
                .is_some_and(|h| h.eq_ignore_ascii_case(&item.sha256))
                && ok_status
            {
                let _ = fs::remove_file(&bp);
                let _ = fs::remove_file(&mp);
                sent += 1;
            } else if resp.status == "rejected" {
                if !is_transient_reject_reason(resp.reason.as_deref()) {
                    let _ = fs::remove_file(&bp);
                    let _ = fs::remove_file(&mp);
                }
            } else if resp.status == "io_error" {
                break;
            }
        }
        (sent, self.count())
    }
}

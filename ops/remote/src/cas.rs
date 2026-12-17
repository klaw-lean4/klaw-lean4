//! 결과 업로드 · 내용 해시 저장소(CAS) · 워커 로컬 버퍼 (#277).

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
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

fn collect_files_sorted(root: &Path, cur: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in fs::read_dir(cur)? {
        let entry = entry?;
        let p = entry.path();
        if p.is_dir() {
            dirs.push(p);
        } else if p.is_file() {
            files.push(p);
        }
    }
    dirs.sort();
    files.sort();
    out.extend(files);
    for d in dirs {
        collect_files_sorted(root, &d, out)?;
    }
    Ok(())
}

/// 디렉터리 내용을 결정적 tar.gz 바이트와 sha256 해시로 묶는다.
pub fn pack_result_dir(src_dir: &Path) -> Result<(Vec<u8>, String), String> {
    let mut files = Vec::new();
    collect_files_sorted(src_dir, src_dir, &mut files).map_err(|e| e.to_string())?;
    files.sort();

    let mut raw = Vec::new();
    {
        let gz: GzEncoder<&mut Vec<u8>> = GzBuilder::new().mtime(0).write(&mut raw, Compression::default());
        let mut tar = tar::Builder::new(gz);
        for p in files {
            let rel = p.strip_prefix(src_dir).map_err(|e| e.to_string())?;
            let rel_posix = rel.to_string_lossy().replace('\\', "/");
            let data = fs::read(&p).map_err(|e| e.to_string())?;
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_cksum();
            tar.append_data(&mut header, &rel_posix, Cursor::new(data)).map_err(|e| e.to_string())?;
        }
        let gz = tar.into_inner().map_err(|e| e.to_string())?;
        gz.finish().map_err(|e| e.to_string())?;
    }
    let sha = sha256_hex(&raw);
    Ok((raw, sha))
}

fn is_safe_archive_path(p: &Path) -> bool {
    if p.as_os_str().is_empty() || p.is_absolute() {
        return false;
    }
    let mut has_normal = false;
    for c in p.components() {
        match c {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    has_normal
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
                if !is_safe_archive_path(&path) {
                    return (false, format!("unsafe archive member: {}", path.display()));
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
    fs::create_dir_all(dst_dir).map_err(|e| e.to_string())?;
    let stream_cap = max_total_bytes.saturating_add(TAR_FRAMING_ALLOWANCE);
    let gz = CappedReader::new(GzDecoder::new(Cursor::new(data)), stream_cap);
    let mut ar = tar::Archive::new(gz);
    let mut entry_count = 0usize;
    let mut total_unpacked = 0u64;
    let mut chunk = [0u8; 65536];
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
            if !is_safe_archive_path(&rel) {
                return Err(format!("unsafe archive member: {}", rel.display()));
            }
            if et == tar::EntryType::Directory {
                fs::create_dir_all(dst_dir.join(&rel)).map_err(|e| e.to_string())?;
                continue;
            }
            if et.is_file() {
                let target = dst_dir.join(&rel);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut out = fs::File::create(&target).map_err(|e| e.to_string())?;
                let mut entry_read = 0u64;
                loop {
                    let n = match entry.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(e) => {
                            let _ = fs::remove_file(&target);
                            return Err(e.to_string());
                        }
                    };
                    entry_read = entry_read.saturating_add(n as u64);
                    total_unpacked = total_unpacked.saturating_add(n as u64);
                    if entry_read > max_entry_bytes {
                        let _ = fs::remove_file(&target);
                        return Err(format!("archive entry exceeds size limit: > {max_entry_bytes}"));
                    }
                    if total_unpacked > max_total_bytes {
                        let _ = fs::remove_file(&target);
                        return Err(format!("archive unpacked size exceeds limit: > {max_total_bytes}"));
                    }
                    if let Err(e) = out.write_all(&chunk[..n]) {
                        let _ = fs::remove_file(&target);
                        return Err(e.to_string());
                    }
                }
            }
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

    pub fn append_chunk(&self, upload_id: &str, offset: u64, chunk: &[u8]) -> Result<u64, String> {
        let p = self.part_path(upload_id);
        let cur = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        if offset != cur {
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
        let mut f = OpenOptions::new().create(true).append(true).open(&p).map_err(|e| e.to_string())?;
        f.write_all(chunk).map_err(|e| e.to_string())?;
        Ok(next_len)
    }

    pub fn finalize_upload(
        &self,
        upload_id: &str,
        shard_id: &str,
        expected_sha256: &str,
        worker: &str,
    ) -> PutResponse {
        let p = self.part_path(upload_id);
        let data = match fs::read(&p) {
            Ok(d) => d,
            Err(_) => {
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
            }
        };
        // 영구 거절(rejected)이나 일시 저장소 I/O 오류(io_error) 시에는 스테이징 파일을 유지한다 (#539, #622).
        let res = self.put_result(shard_id, &data, expected_sha256, worker);
        if res.status != "rejected" && res.status != "io_error" {
            let _ = fs::remove_file(&p);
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
            let tmp = bp.with_extension("tmp");
            if let Err(e) = fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, &bp)) {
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

        let tmp_m = mp.with_extension("tmp");
        let meta_res = serde_json::to_string(&meta)
            .map_err(|e| format!("serialize shard meta failed: {e}"))
            .and_then(|text| {
                fs::write(&tmp_m, text)
                    .and_then(|_| fs::rename(&tmp_m, &mp))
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
        let key = &sha256_hex(format!("{job_id}:{shard_id}:{sha256}").as_bytes())[..24];
        let blob_name = format!("{key}.tar.gz");
        let blob = self.root.join(&blob_name);
        let meta = self.root.join(format!("{key}.json"));
        fs::write(&blob, data).map_err(|e| e.to_string())?;
        let item = BufferedItem {
            job_id: job_id.to_string(),
            shard_id: shard_id.to_string(),
            token: token.to_string(),
            pin,
            sha256: sha256.to_string(),
            blob: blob_name,
            created_at: now_secs(),
        };
        let tmp = meta.with_extension("tmp");
        let text = serde_json::to_string(&item).map_err(|e| e.to_string())?;
        fs::write(&tmp, text).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &meta).map_err(|e| e.to_string())?;
        Ok(meta)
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

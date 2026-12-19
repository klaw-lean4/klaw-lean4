//! 256-버킷 2계층(parse_raw_v2 / parse_ctx_v2) AST Pack 캐시 (#1016, PR-1).
//!
//! - 버킷 번호는 xml_sha256 첫 바이트(00..ff).
//! - 주 입력(parse_raw_v2)은 file·future 동적 필드를 분리한 순수 결정적 AST 바이트를
//!   압축 저장하여 --date 기준일 변경·skeleton()/context_view() 수정 시에도 재사용된다.
//! - 압축 코덱 바이트(codec)로 flate2(deflate, 1) 를 기본 사용하고 zstd(2) 확장을 예약한다
//!   (워크스페이스 외부 크레이트 추가 없이 표준 의존성만 유지).
//! - 모든 파일 쓰기는 main.rs cleanup_stale_unique_tmp_files 규격({name}.{pid}.{seq}.{nanos}.tmp)
//!   고유 임시 파일 + sync_all + 원자적 rename 을 따르며(INV-07),
//!   손상·절단된 엔트리는 패닉 없이 None(안전 Miss)을 돌려주고 재기록 시 자기치유된다.

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub const PACK_MAGIC: &[u8; 4] = b"KPK2";
pub const PACK_INDEX_MAGIC: &[u8; 4] = b"KIX2";
pub const CODEC_DEFLATE: u8 = 1;
pub const COMPACT_DEAD_RATIO: f64 = 0.30;
pub const MAX_COMP_RECORD_BYTES: u32 = 64 * 1024 * 1024;
pub const MAX_DECOMP_RECORD_BYTES: u64 = 256 * 1024 * 1024;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// main.rs 의 cleanup_stale_unique_tmp_files 가 인식하는 {name}.{pid}.{seq}.{nanos}.tmp 규격.
pub fn unique_tmp(dst: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = dst.file_name().and_then(|s| s.to_str()).unwrap_or("pack");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dst.with_file_name(format!("{name}.{pid}.{seq}.{nanos}.tmp"))
}

fn sync_parent_dir(_dst: &Path) {
    #[cfg(unix)]
    if let Some(parent) = _dst.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
}

fn atomic_write(dst: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("pack 디렉터리 생성 실패 ({}): {e}", parent.display()))?;
        }
    }
    let tmp = unique_tmp(dst);
    let res = (|| -> Result<(), String> {
        let mut f = match OpenOptions::new().create_new(true).write(true).open(&tmp) {
            Ok(f) => f,
            Err(_) => File::create(&tmp)
                .map_err(|e| format!("pack 임시 파일 생성 실패 ({}): {e}", tmp.display()))?,
        };
        f.write_all(bytes)
            .map_err(|e| format!("pack 임시 파일 쓰기 실패 ({}): {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("pack 임시 파일 sync 실패 ({}): {e}", tmp.display()))?;
        drop(f);
        fs::rename(&tmp, dst)
            .map_err(|e| format!("pack 원자적 교체 실패 ({}): {e}", dst.display()))?;
        sync_parent_dir(dst);
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    let out = h.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

fn parse_valid_sha64(sha_hex: &str) -> Option<String> {
    let s = sha_hex.trim();
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(s.to_ascii_lowercase())
}

/// xml_sha256 64자 16진 문자열에서 버킷 번호(0..=255)를 구한다.
pub fn bucket_of_sha(sha_hex: &str) -> Option<u8> {
    let s = parse_valid_sha64(sha_hex)?;
    u8::from_str_radix(&s[..2], 16).ok()
}

pub fn bucket_filename(bucket: u8) -> String {
    format!("b{bucket:02x}.pack")
}

/// 인덱스 레코드: 원문 SHA-256 -> (offset, compressed_len, raw_sha256)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub offset: u64,
    pub comp_len: u32,
    pub raw_sha: [u8; 32],
}

#[derive(Clone, Debug, Default)]
pub struct BucketIndex {
    pub live: BTreeMap<String, IndexEntry>,
    pub total_records: u64,
    pub dead_records: u64,
}

impl BucketIndex {
    pub fn dead_ratio(&self) -> f64 {
        if self.total_records == 0 {
            return 0.0;
        }
        self.dead_records as f64 / self.total_records as f64
    }

    pub fn needs_compaction(&self) -> bool {
        self.total_records >= 16 && self.dead_ratio() > COMPACT_DEAD_RATIO
    }

    fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(28 + self.live.len() * 112);
        out.extend_from_slice(PACK_INDEX_MAGIC);
        out.extend_from_slice(&self.total_records.to_le_bytes());
        out.extend_from_slice(&self.dead_records.to_le_bytes());
        out.extend_from_slice(&(self.live.len() as u64).to_le_bytes());
        for (k, e) in &self.live {
            let klen = u16::try_from(k.len())
                .map_err(|_| format!("pack 인덱스 키 길이 초과: {}", k.len()))?;
            out.extend_from_slice(&klen.to_le_bytes());
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(&e.offset.to_le_bytes());
            out.extend_from_slice(&e.comp_len.to_le_bytes());
            out.extend_from_slice(&e.raw_sha);
        }
        Ok(out)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 28 || &bytes[0..4] != PACK_INDEX_MAGIC {
            return None;
        }
        let total_records = u64::from_le_bytes(bytes[4..12].try_into().ok()?);
        let dead_records = u64::from_le_bytes(bytes[12..20].try_into().ok()?);
        let count_u64 = u64::from_le_bytes(bytes[20..28].try_into().ok()?);
        let count = usize::try_from(count_u64).ok()?;
        let max_possible = (bytes.len() - 28) / (2 + 8 + 4 + 32);
        if count > max_possible {
            return None;
        }
        let mut pos = 28usize;
        let mut live = BTreeMap::new();
        for _ in 0..count {
            if pos + 2 > bytes.len() {
                return None;
            }
            let klen = u16::from_le_bytes(bytes[pos..pos + 2].try_into().ok()?) as usize;
            pos += 2;
            if pos + klen + 8 + 4 + 32 > bytes.len() {
                return None;
            }
            let key_raw = std::str::from_utf8(&bytes[pos..pos + klen]).ok()?;
            let key = parse_valid_sha64(key_raw)?;
            pos += klen;
            let offset = u64::from_le_bytes(bytes[pos..pos + 8].try_into().ok()?);
            pos += 8;
            let comp_len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?);
            if comp_len > MAX_COMP_RECORD_BYTES {
                return None;
            }
            pos += 4;
            let mut raw_sha = [0u8; 32];
            raw_sha.copy_from_slice(&bytes[pos..pos + 32]);
            pos += 32;
            live.insert(key, IndexEntry { offset, comp_len, raw_sha });
        }
        if pos != bytes.len() {
            return None;
        }
        Some(Self { live, total_records, dead_records })
    }
}

fn compress_bytes(raw: &[u8]) -> Result<Vec<u8>, String> {
    if (raw.len() as u64) > MAX_DECOMP_RECORD_BYTES {
        return Err(format!("pack 원문 레코드 상한 초과: {} bytes", raw.len()));
    }
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(raw).map_err(|e| format!("pack 압축 실패: {e}"))?;
    let comp = enc.finish().map_err(|e| format!("pack 압축 마무리 실패: {e}"))?;
    if u32::try_from(comp.len()).ok().is_none_or(|n| n > MAX_COMP_RECORD_BYTES) {
        return Err(format!("pack 압축 레코드 상한 초과: {} bytes", comp.len()));
    }
    Ok(comp)
}

fn decompress_bytes(codec: u8, comp: &[u8]) -> Option<Vec<u8>> {
    if u32::try_from(comp.len()).ok().is_none_or(|n| n > MAX_COMP_RECORD_BYTES) {
        return None;
    }
    match codec {
        CODEC_DEFLATE => {
            let dec = DeflateDecoder::new(comp);
            let mut limited = dec.take(MAX_DECOMP_RECORD_BYTES + 1);
            let mut out = Vec::new();
            limited.read_to_end(&mut out).ok()?;
            if (out.len() as u64) > MAX_DECOMP_RECORD_BYTES {
                return None;
            }
            Some(out)
        }
        _ => None,
    }
}

fn encode_record(raw: &[u8]) -> Result<(Vec<u8>, u32, [u8; 32]), String> {
    let raw_sha = sha256_bytes(raw);
    let comp = compress_bytes(raw)?;
    let comp_len = u32::try_from(comp.len())
        .map_err(|_| format!("pack 압축 길이 u32 초과: {}", comp.len()))?;
    let mut rec = Vec::with_capacity(5 + comp.len());
    rec.push(CODEC_DEFLATE);
    rec.extend_from_slice(&comp_len.to_le_bytes());
    rec.extend_from_slice(&comp);
    Ok((rec, comp_len, raw_sha))
}

fn record_is_valid_in_blob(blob: &[u8], entry: &IndexEntry) -> bool {
    if blob.len() < 4 || &blob[0..4] != PACK_MAGIC || entry.offset < 4 {
        return false;
    }
    if entry.comp_len > MAX_COMP_RECORD_BYTES {
        return false;
    }
    let Some(start) = usize::try_from(entry.offset).ok() else {
        return false;
    };
    let Some(end) = start.checked_add(5).and_then(|x| x.checked_add(entry.comp_len as usize)) else {
        return false;
    };
    if end > blob.len() {
        return false;
    }
    let codec = blob[start];
    let Ok(hdr_bytes) = blob[start + 1..start + 5].try_into() else {
        return false;
    };
    let hdr_len = u32::from_le_bytes(hdr_bytes);
    if hdr_len != entry.comp_len {
        return false;
    }
    let Some(raw) = decompress_bytes(codec, &blob[start + 5..end]) else {
        return false;
    };
    sha256_bytes(&raw) == entry.raw_sha
}

/// 256-버킷 영속 AST Pack 스토어 (단일 빌드 프로세스 배타 잠금 전제, 버킷별 인덱스 메모리 캐싱).
pub struct ParsePackStore {
    root: PathBuf,
    read_only: bool,
    idx_cache: Mutex<HashMap<u8, BucketIndex>>,
}

impl ParsePackStore {
    #[allow(dead_code)]
    pub fn new(root: PathBuf) -> Self {
        Self::new_with_mode(root, false)
    }

    pub fn new_with_mode(root: PathBuf, read_only: bool) -> Self {
        Self {
            root,
            read_only,
            idx_cache: Mutex::new(HashMap::new()),
        }
    }

    #[allow(dead_code)]
    pub fn root_dir(&self) -> &Path {
        &self.root
    }

    fn bucket_path(&self, bucket: u8) -> PathBuf {
        self.root.join(bucket_filename(bucket))
    }

    fn index_path(&self, bucket: u8) -> PathBuf {
        self.root.join(format!("b{bucket:02x}.idx"))
    }

    fn load_index_strict(&self, bucket: u8) -> Option<BucketIndex> {
        let p = self.index_path(bucket);
        let bytes = match fs::read(&p) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => {
                eprintln!("[주의] parse_pack 인덱스 읽기 실패 ({}): {e} — 미스로 처리합니다", p.display());
                return None;
            }
        };
        match BucketIndex::decode(&bytes) {
            Some(ix) => Some(ix),
            None => {
                eprintln!("[주의] parse_pack 인덱스 포맷 손상 ({}) — 폐기 후 미스로 처리합니다", p.display());
                if !self.read_only {
                    let _ = fs::remove_file(&p);
                    let _ = fs::remove_file(self.bucket_path(bucket));
                }
                None
            }
        }
    }

    pub fn load_index(&self, bucket: u8) -> BucketIndex {
        if let Ok(guard) = self.idx_cache.lock() {
            if let Some(cached) = guard.get(&bucket) {
                return cached.clone();
            }
        }
        let loaded = self.load_index_strict(bucket).unwrap_or_default();
        if let Ok(mut guard) = self.idx_cache.lock() {
            guard.insert(bucket, loaded.clone());
        }
        loaded
    }

    fn quarantine_corrupt_bucket(&self, bucket: u8, reason: &str) {
        eprintln!(
            "[주의] parse_pack 버킷 손상 감지 ({}): {reason} — 캐시를 폐기하고 미스로 처리합니다",
            self.bucket_path(bucket).display()
        );
        if let Ok(mut guard) = self.idx_cache.lock() {
            guard.remove(&bucket);
        }
        if !self.read_only {
            let _ = fs::remove_file(self.bucket_path(bucket));
            let _ = fs::remove_file(self.index_path(bucket));
        }
    }

    /// 단일 엔트리를 조회한다. 손상·절단·해시 불일치는 패닉 없이 None(안전 Miss)을 돌려주며,
    /// 쓰기 가능 모드에서 구조적으로 손상된 캐시 파일은 즉시 정리해 잔류 오염을 막는다.
    pub fn get(&self, sha_hex: &str) -> Option<Vec<u8>> {
        let norm_sha = parse_valid_sha64(sha_hex)?;
        let bucket = bucket_of_sha(&norm_sha)?;
        let idx = self.load_index(bucket);
        let entry = idx.live.get(&norm_sha)?;
        if entry.offset < 4 || entry.comp_len > MAX_COMP_RECORD_BYTES {
            self.quarantine_corrupt_bucket(bucket, "인덱스 오프셋/길이 범위 위반");
            return None;
        }
        let bpath = self.bucket_path(bucket);
        let mut f = match File::open(&bpath) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => {
                eprintln!("[주의] parse_pack 버킷 열기 실패 ({}): {e} — 미스로 처리합니다", bpath.display());
                return None;
            }
        };
        let file_len = match f.metadata() {
            Ok(m) => m.len(),
            Err(e) => {
                eprintln!("[주의] parse_pack 메타데이터 조회 실패 ({}): {e} — 미스로 처리합니다", bpath.display());
                return None;
            }
        };
        let rec_end = entry
            .offset
            .checked_add(5)
            .and_then(|x| x.checked_add(entry.comp_len as u64))?;
        if file_len < 4 || rec_end > file_len {
            self.quarantine_corrupt_bucket(bucket, "버킷 파일 절단 감지");
            return None;
        }
        let mut hdr = [0u8; 4];
        if f.read_exact(&mut hdr).is_err() || &hdr != PACK_MAGIC {
            self.quarantine_corrupt_bucket(bucket, "PACK_MAGIC 헤더 불일치");
            return None;
        }
        if let Err(e) = f.seek(SeekFrom::Start(entry.offset)) {
            self.quarantine_corrupt_bucket(bucket, &format!("오프셋 탐색 실패: {e}"));
            return None;
        }
        let mut rec_hdr = [0u8; 5];
        if f.read_exact(&mut rec_hdr).is_err() {
            self.quarantine_corrupt_bucket(bucket, "레코드 헤더 읽기 실패");
            return None;
        }
        let codec = rec_hdr[0];
        let comp_len = u32::from_le_bytes(rec_hdr[1..5].try_into().ok()?);
        if comp_len != entry.comp_len || comp_len > MAX_COMP_RECORD_BYTES {
            self.quarantine_corrupt_bucket(bucket, "레코드 comp_len 불일치");
            return None;
        }
        let mut comp = vec![0u8; comp_len as usize];
        if f.read_exact(&mut comp).is_err() {
            self.quarantine_corrupt_bucket(bucket, "압축 페이로드 읽기 실패");
            return None;
        }
        let Some(raw) = decompress_bytes(codec, &comp) else {
            eprintln!(
                "[주의] parse_pack 레코드 압축 해제 실패 ({}, key={norm_sha}) — 미스로 처리합니다",
                bpath.display()
            );
            if let Ok(mut guard) = self.idx_cache.lock() {
                guard.remove(&bucket);
            }
            return None;
        };
        if sha256_bytes(&raw) != entry.raw_sha {
            eprintln!(
                "[주의] parse_pack 레코드 SHA-256 불일치 ({}, key={norm_sha}) — 미스로 처리합니다",
                bpath.display()
            );
            if let Ok(mut guard) = self.idx_cache.lock() {
                guard.remove(&bucket);
            }
            return None;
        }
        Some(raw)
    }

    /// 다수 엔트리를 버킷별로 묶어 버킷당 최대 1회 sync_all+rename 으로 원자 저장한다(손상 레코드 자기치유 및 자동 Compaction 포함).
    pub fn put_batch(&self, entries: &[(String, Vec<u8>)]) -> Result<usize, String> {
        if self.read_only {
            return Err("읽기 전용 ParsePackStore 에는 기록할 수 없습니다".to_string());
        }
        if entries.is_empty() {
            return Ok(0);
        }
        fs::create_dir_all(&self.root)
            .map_err(|e| format!("parse_pack 디렉터리 생성 실패 ({}): {e}", self.root.display()))?;

        let mut by_bucket: BTreeMap<u8, Vec<(String, &[u8])>> = BTreeMap::new();
        for (sha, raw) in entries {
            let norm_sha = parse_valid_sha64(sha)
                .ok_or_else(|| format!("parse_pack: 유효하지 않은 64자 SHA-256 키입니다 ({sha:?})"))?;
            let b = bucket_of_sha(&norm_sha)
                .ok_or_else(|| format!("parse_pack: 버킷 계산 실패 ({sha:?})"))?;
            by_bucket.entry(b).or_default().push((norm_sha, raw.as_slice()));
        }

        let mut written = 0usize;
        for (bucket, batch) in by_bucket {
            let bpath = self.bucket_path(bucket);
            let ipath = self.index_path(bucket);
            let (mut idx, mut blob, mut repaired_existing) = match (self.load_index_strict(bucket), fs::read(&bpath)) {
                (Some(ix), Ok(b)) if b.len() >= 4 && &b[0..4] == PACK_MAGIC => (ix, b, false),
                _ => {
                    let had_any = bpath.exists() || ipath.exists();
                    (BucketIndex::default(), PACK_MAGIC.to_vec(), had_any)
                }
            };
            let mut changed = false;
            for (sha, raw) in batch {
                let raw_sha = sha256_bytes(raw);
                if idx
                    .live
                    .get(&sha)
                    .is_some_and(|e| e.raw_sha == raw_sha && record_is_valid_in_blob(&blob, e))
                {
                    continue;
                }
                if idx.live.contains_key(&sha) {
                    idx.dead_records += 1;
                    repaired_existing = true;
                }
                let (rec, comp_len, _) = encode_record(raw)?;
                let offset = blob.len() as u64;
                blob.extend_from_slice(&rec);
                idx.live.insert(sha, IndexEntry { offset, comp_len, raw_sha });
                idx.total_records += 1;
                written += 1;
                changed = true;
            }
            if !changed && !repaired_existing {
                continue;
            }
            let final_idx = if idx.needs_compaction() || repaired_existing {
                let (compacted_blob, compacted_idx) = compact_bucket_bytes(&blob, &idx);
                let idx_bytes = compacted_idx.encode()?;
                atomic_write(&bpath, &compacted_blob)?;
                atomic_write(&ipath, &idx_bytes)?;
                compacted_idx
            } else {
                let idx_bytes = idx.encode()?;
                atomic_write(&bpath, &blob)?;
                atomic_write(&ipath, &idx_bytes)?;
                idx
            };
            if let Ok(mut guard) = self.idx_cache.lock() {
                guard.insert(bucket, final_idx);
            }
        }
        Ok(written)
    }

    /// 테스트·운영용: 검증을 통과한 살아있는 엔트리만 새 버킷 파일로 압축한다.
    #[allow(dead_code)]
    pub fn compact_bucket(&self, bucket: u8) -> Result<bool, String> {
        if self.read_only {
            return Err("읽기 전용 ParsePackStore 는 compact 할 수 없습니다".to_string());
        }
        let bpath = self.bucket_path(bucket);
        let ipath = self.index_path(bucket);
        let Some(idx) = self.load_index_strict(bucket) else {
            return Ok(false);
        };
        if idx.dead_records == 0 {
            return Ok(false);
        }
        let blob = fs::read(&bpath)
            .map_err(|e| format!("pack 읽기 실패 ({}): {e}", bpath.display()))?;
        let (new_blob, new_idx) = compact_bucket_bytes(&blob, &idx);
        let idx_bytes = new_idx.encode()?;
        atomic_write(&bpath, &new_blob)?;
        atomic_write(&ipath, &idx_bytes)?;
        if let Ok(mut guard) = self.idx_cache.lock() {
            guard.insert(bucket, new_idx);
        }
        Ok(true)
    }
}

fn compact_bucket_bytes(old_blob: &[u8], old_idx: &BucketIndex) -> (Vec<u8>, BucketIndex) {
    let mut new_blob = PACK_MAGIC.to_vec();
    let mut new_live = BTreeMap::new();
    for (sha, ent) in &old_idx.live {
        if !record_is_valid_in_blob(old_blob, ent) {
            continue;
        }
        let start = ent.offset as usize;
        let rec_len = 5usize + ent.comp_len as usize;
        let new_off = new_blob.len() as u64;
        new_blob.extend_from_slice(&old_blob[start..start + rec_len]);
        new_live.insert(
            sha.clone(),
            IndexEntry {
                offset: new_off,
                comp_len: ent.comp_len,
                raw_sha: ent.raw_sha,
            },
        );
    }
    let total = new_live.len() as u64;
    (
        new_blob,
        BucketIndex {
            live: new_live,
            total_records: total,
            dead_records: 0,
        },
    )
}

fn ascii_decimal_digits(s: &str) -> String {
    s.chars()
        .filter_map(|c| klaw_xml::py::decimal_value(c).map(|d| char::from(b"0"[0] + d as u8)))
        .collect()
}

/// 동적 필드(file, 조문별 future)를 제거해 원문 결정적 바이트만 남긴다.
fn remove_key_preserve_order(map: &mut Map<String, Value>, target: &str) {
    if !map.contains_key(target) {
        return;
    }
    let old = std::mem::take(map);
    let mut rebuilt = Map::with_capacity(old.len());
    for (k, v) in old {
        if k != target {
            rebuilt.insert(k, v);
        }
    }
    *map = rebuilt;
}

pub fn strip_dynamic_fields(law: &Value) -> Value {
    let mut v = law.clone();
    if let Some(obj) = v.as_object_mut() {
        // serde_json(preserve_order) 의 Map::remove 는 swap_remove 라 마지막 키를 앞으로 끌어오므로
        // 순서 보존 필터로 제거해야 콜드 파싱과 바이트 0-Diff 가 유지된다.
        remove_key_preserve_order(obj, "file");
        if let Some(arts) = obj.get_mut("articles").and_then(|x| x.as_array_mut()) {
            for art in arts.iter_mut() {
                if let Some(am) = art.as_object_mut() {
                    remove_key_preserve_order(am, "future");
                }
            }
        }
    }
    v
}

/// 캐시 히트 시 file(klaw_xml::Law 의 첫 필드 위치 보존)과 기준일(eff_date) 기반 future 플래그를 동적으로 주입한다.
/// eff_date 가 빈 문자열("")이면 모든 조문의 future 표시를 제거한다.
pub fn inject_file_and_future_flags(
    mut law: Value,
    file_basename: &str,
    eff_date: &str,
    is_ctx: bool,
) -> (Value, i64) {
    let mut n_future = 0i64;
    if let Some(obj) = law.as_object_mut() {
        let old = std::mem::take(obj);
        let mut rebuilt = Map::with_capacity(old.len() + 1);
        rebuilt.insert("file".into(), Value::String(file_basename.to_string()));
        for (k, v) in old {
            if k != "file" {
                rebuilt.insert(k, v);
            }
        }
        *obj = rebuilt;

        if let Some(arts) = obj.get_mut("articles").and_then(|x| x.as_array_mut()) {
            for art in arts.iter_mut() {
                let eff = ascii_decimal_digits(
                    art.get("effective").and_then(|x| x.as_str()).unwrap_or(""),
                );
                if let Some(am) = art.as_object_mut() {
                    if !eff_date.is_empty() && eff.len() == 8 && eff.as_str() > eff_date {
                        am.insert("future".into(), Value::Bool(true));
                        n_future += 1;
                    } else {
                        remove_key_preserve_order(am, "future");
                    }
                }
            }
        }
    }
    (law, if is_ctx { 0 } else { n_future })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mk_tmp(tag: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("klaw_parse_pack_{tag}_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn roundtrip_and_dynamic_file_future_injection() {
        let dir = mk_tmp("roundtrip");
        let store = ParsePackStore::new(dir.clone());
        assert_eq!(store.root_dir(), dir.as_path());
        let sha = "a1b2c3d4e5f60708".repeat(4);
        let law = json!({
            "file": "old_name.xml",
            "id": "001",
            "name": "시험법",
            "articles": [
                {"no": "1", "effective": "20260101", "text": "현행"},
                {"no": "2", "effective": "20270601", "text": "시행예정", "future": true}
            ]
        });
        let stripped = serde_json::to_vec(&strip_dynamic_fields(&law)).unwrap();
        assert_eq!(store.put_batch(&[(sha.clone(), stripped)]).unwrap(), 1);

        let hit_bytes = store.get(&sha).expect("pack hit");
        let hit_val: Value = serde_json::from_slice(&hit_bytes).unwrap();
        assert!(hit_val.get("file").is_none());

        // 양성: 기준일 20261219에서는 제2조만 future=true, file 은 첫 번째 키로 치환
        let (p1, n1) = inject_file_and_future_flags(hit_val.clone(), "new_name.xml", "20261219", false);
        assert_eq!(p1["file"], "new_name.xml");
        assert_eq!(p1.as_object().unwrap().keys().next().map(String::as_str), Some("file"));
        assert!(p1["articles"][0].get("future").is_none());
        assert_eq!(p1["articles"][1]["future"], true);
        assert_eq!(n1, 1);

        // 양성: 기준일 20270701로 바뀌면 캐시 재파싱 없이 future 가 제거됨
        let (p2, n2) = inject_file_and_future_flags(hit_val.clone(), "new_name.xml", "20270701", false);
        assert!(p2["articles"][1].get("future").is_none());
        assert_eq!(n2, 0);

        // 양성: 빈 --date("") 일 때도 잔류 future 가 완전히 제거됨
        let mut with_stale_future = hit_val;
        with_stale_future["articles"][1]["future"] = Value::Bool(true);
        let (p3, n3) = inject_file_and_future_flags(with_stale_future, "new_name.xml", "", false);
        assert!(p3["articles"][1].get("future").is_none());
        assert_eq!(n3, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_or_truncated_pack_returns_none_and_quarantines_broken_files() {
        let dir = mk_tmp("corrupt");
        let store = ParsePackStore::new(dir.clone());
        let sha = "0f0f0f0f".repeat(8);
        store.put_batch(&[(sha.clone(), b"{\"id\":\"1\"}".to_vec())]).unwrap();

        let bpath = store.bucket_path(0x0f);
        let mut bytes = fs::read(&bpath).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        fs::write(&bpath, &bytes).unwrap();
        assert!(store.get(&sha).is_none());

        // 파일 절단 시 구조 손상을 감지해 캐시 파일을 즉시 제거하고 None 반환
        fs::write(&bpath, &bytes[..3]).unwrap();
        assert!(store.get(&sha).is_none());
        assert!(!bpath.exists(), "truncated pack file must be quarantined/removed");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_reclaims_dead_records_and_preserves_live_entries() {
        let dir = mk_tmp("compact");
        let store = ParsePackStore::new(dir.clone());
        let sha = "42".repeat(32);
        store.put_batch(&[(sha.clone(), b"v0".to_vec())]).unwrap();
        for i in 1..20 {
            let v = format!("version-{i}").into_bytes();
            store.put_batch(&[(sha.clone(), v)]).unwrap();
        }
        assert_eq!(store.get(&sha).unwrap(), b"version-19");
        let idx_after_auto = store.load_index(0x42);
        assert!(idx_after_auto.total_records < 20, "auto-compaction must have fired");
        let _ = store.compact_bucket(0x42).unwrap();
        let idx = store.load_index(0x42);
        assert_eq!(idx.dead_records, 0, "compaction should reset dead_records");
        assert_eq!(idx.total_records, 1);
        assert_eq!(store.get(&sha).unwrap(), b"version-19");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage0_repro_corrupt_pack_self_heals_on_reput() {
        let dir = mk_tmp("self_heal");
        let store = ParsePackStore::new(dir.clone());
        let sha = "ab".repeat(32);
        let payload = b"{\"id\":\"0001\",\"name\":\"test\"}".to_vec();
        store.put_batch(&[(sha.clone(), payload.clone())]).unwrap();

        let bpath = store.bucket_path(0xab);
        let mut raw = fs::read(&bpath).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        fs::write(&bpath, &raw).unwrap();
        assert!(store.get(&sha).is_none(), "corrupted blob must miss");

        store.put_batch(&[(sha.clone(), payload.clone())]).unwrap();
        let recovered = store.get(&sha);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            recovered.as_deref(),
            Some(payload.as_slice()),
            "put_batch must self-heal a corrupted blob record even when raw_sha matches stale index"
        );
    }

    #[test]
    fn inv10_readonly_rejects_writes_invalid_key_errors_and_partial_corruption_preserves_siblings() {
        let dir = mk_tmp("ro_and_sibling");
        let store = ParsePackStore::new(dir.clone());
        let sha_good = "ab11".repeat(16);
        let sha_bad = "ab22".repeat(16);
        let p_good = b"{\"id\":\"good\"}".to_vec();
        let p_bad = b"{\"id\":\"bad\"}".to_vec();

        // 비정상 키는 조용히 건너뛰지 않고 오류로 거부한다(INV-05).
        assert!(store.put_batch(&[("not-hex".to_string(), p_good.clone())]).is_err());

        assert_eq!(
            store
                .put_batch(&[(sha_good.clone(), p_good.clone()), (sha_bad.clone(), p_bad.clone())])
                .unwrap(),
            2
        );

        // 읽기 전용 스토어는 쓰기·압축도 거부하고, 손상 조회 시 디스크 파일을 지우지 않는다.
        let ro = ParsePackStore::new_with_mode(dir.clone(), true);
        assert!(ro.put_batch(&[(sha_good.clone(), p_good.clone())]).is_err());
        assert!(ro.compact_bucket(0xab).is_err());
        assert_eq!(ro.get(&sha_good).as_deref(), Some(p_good.as_slice()));

        // 두 번째 레코드 바이트만 손상시켰을 때 첫 번째 살아있는 형제 엔트리는 재기록·압축 뒤에도 보존되어야 한다.
        let idx_before = store.load_index(0xab);
        let bad_off = idx_before.live[&sha_bad].offset as usize;
        let bpath = store.bucket_path(0xab);
        let mut blob = fs::read(&bpath).unwrap();
        let flip_pos = bad_off + 5;
        blob[flip_pos] ^= 0xff;
        fs::write(&bpath, &blob).unwrap();

        let fresh_reader = ParsePackStore::new(dir.clone());
        assert!(fresh_reader.get(&sha_bad).is_none(), "damaged sibling must miss");
        assert_eq!(fresh_reader.get(&sha_good).as_deref(), Some(p_good.as_slice()), "healthy sibling must remain intact");

        // 손상된 형제만 재기록하면 자기치유 + compaction 후 두 엔트리 모두 정상 조회된다.
        assert_eq!(fresh_reader.put_batch(&[(sha_bad.clone(), p_bad.clone())]).unwrap(), 1);
        assert_eq!(fresh_reader.get(&sha_good).as_deref(), Some(p_good.as_slice()));
        assert_eq!(fresh_reader.get(&sha_bad).as_deref(), Some(p_bad.as_slice()));

        let _ = fs::remove_dir_all(&dir);
    }
}

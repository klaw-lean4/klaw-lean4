//! 256-버킷 2계층(`parse_raw_v2` / `parse_ctx_v2`) AST Pack 캐시 (#1016, PR-1).
//!
//! - 버킷 번호는 `xml_sha256` 첫 바이트(`00..ff`).
//! - 주 입력(`parse_raw_v2`)은 `file`·`future` 동적 필드를 분리한 순수 결정적 AST 바이트를
//!   압축 저장하여 `--date` 기준일 변경·`skeleton()`/`context_view()` 수정 시에도 재사용된다.
//! - 압축 코덱 바이트(`codec`)로 `flate2`(deflate, 1) 를 기본 사용하고 `zstd`(2) 확장을 예약한다.
//! - 모든 파일 쓰기는 고유 임시 파일 + `sync_all` + 원자적 `rename` 을 따르며(`INV-07`),
//!   손상·절단된 엔트리는 패닉 없이 `None`(안전 `Miss`)을 돌려준다.

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const PACK_MAGIC: &[u8; 4] = b"KPK2";
pub const PACK_INDEX_MAGIC: &[u8; 4] = b"KIX2";
pub const CODEC_DEFLATE: u8 = 1;
pub const COMPACT_DEAD_RATIO: f64 = 0.30;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp(dst: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = dst.file_name().and_then(|s| s.to_str()).unwrap_or("pack");
    dst.with_file_name(format!("{name}.tmp-{pid}-{seq}"))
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
        let mut f = File::create(&tmp)
            .map_err(|e| format!("pack 임시 파일 생성 실패 ({}): {e}", tmp.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("pack 임시 파일 쓰기 실패 ({}): {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("pack 임시 파일 sync 실패 ({}): {e}", tmp.display()))?;
        drop(f);
        fs::rename(&tmp, dst)
            .map_err(|e| format!("pack 원자적 교체 실패 ({}): {e}", dst.display()))?;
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

/// `xml_sha256` 16진 문자열에서 버킷 번호(0..=255)를 구한다.
pub fn bucket_of_sha(sha_hex: &str) -> Option<u8> {
    let s = sha_hex.trim();
    if s.len() < 2 {
        return None;
    }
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

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(28 + self.live.len() * 112);
        out.extend_from_slice(PACK_INDEX_MAGIC);
        out.extend_from_slice(&self.total_records.to_le_bytes());
        out.extend_from_slice(&self.dead_records.to_le_bytes());
        out.extend_from_slice(&(self.live.len() as u64).to_le_bytes());
        for (k, e) in &self.live {
            out.extend_from_slice(&(k.len() as u16).to_le_bytes());
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(&e.offset.to_le_bytes());
            out.extend_from_slice(&e.comp_len.to_le_bytes());
            out.extend_from_slice(&e.raw_sha);
        }
        out
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 28 || &bytes[0..4] != PACK_INDEX_MAGIC {
            return None;
        }
        let total_records = u64::from_le_bytes(bytes[4..12].try_into().ok()?);
        let dead_records = u64::from_le_bytes(bytes[12..20].try_into().ok()?);
        let count = u64::from_le_bytes(bytes[20..28].try_into().ok()?) as usize;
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
            let key = std::str::from_utf8(&bytes[pos..pos + klen]).ok()?.to_string();
            pos += klen;
            let offset = u64::from_le_bytes(bytes[pos..pos + 8].try_into().ok()?);
            pos += 8;
            let comp_len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?);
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
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(raw).map_err(|e| format!("pack 압축 실패: {e}"))?;
    enc.finish().map_err(|e| format!("pack 압축 마무리 실패: {e}"))
}

fn decompress_bytes(codec: u8, comp: &[u8]) -> Option<Vec<u8>> {
    match codec {
        CODEC_DEFLATE => {
            let mut dec = DeflateDecoder::new(comp);
            let mut out = Vec::new();
            dec.read_to_end(&mut out).ok()?;
            Some(out)
        }
        _ => None,
    }
}

fn encode_record(raw: &[u8]) -> Result<(Vec<u8>, [u8; 32]), String> {
    let raw_sha = sha256_bytes(raw);
    let comp = compress_bytes(raw)?;
    let mut rec = Vec::with_capacity(5 + comp.len());
    rec.push(CODEC_DEFLATE);
    rec.extend_from_slice(&(comp.len() as u32).to_le_bytes());
    rec.extend_from_slice(&comp);
    Ok((rec, raw_sha))
}

/// 256-버킷 영속 AST Pack 스토어.
pub struct ParsePackStore {
    root: PathBuf,
}

impl ParsePackStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn bucket_path(&self, bucket: u8) -> PathBuf {
        self.root.join(bucket_filename(bucket))
    }

    fn index_path(&self, bucket: u8) -> PathBuf {
        self.root.join(format!("b{bucket:02x}.idx"))
    }

    pub fn load_index(&self, bucket: u8) -> BucketIndex {
        let p = self.index_path(bucket);
        match fs::read(&p) {
            Ok(bytes) => BucketIndex::decode(&bytes).unwrap_or_default(),
            Err(_) => BucketIndex::default(),
        }
    }

    /// 단일 엔트리를 조회한다. 손상·절단·해시 불일치는 패닉 없이 `None`(안전 `Miss`)을 돌려준다.
    pub fn get(&self, sha_hex: &str) -> Option<Vec<u8>> {
        let bucket = bucket_of_sha(sha_hex)?;
        let idx = self.load_index(bucket);
        let entry = idx.live.get(sha_hex)?;
        let mut f = File::open(self.bucket_path(bucket)).ok()?;
        let mut hdr = [0u8; 4];
        f.read_exact(&mut hdr).ok()?;
        if &hdr != PACK_MAGIC {
            return None;
        }
        f.seek(SeekFrom::Start(entry.offset)).ok()?;
        let mut rec_hdr = [0u8; 5];
        f.read_exact(&mut rec_hdr).ok()?;
        let codec = rec_hdr[0];
        let comp_len = u32::from_le_bytes(rec_hdr[1..5].try_into().ok()?);
        if comp_len != entry.comp_len {
            return None;
        }
        let mut comp = vec![0u8; comp_len as usize];
        f.read_exact(&mut comp).ok()?;
        let raw = decompress_bytes(codec, &comp)?;
        if sha256_bytes(&raw) != entry.raw_sha {
            return None;
        }
        Some(raw)
    }

    /// 다수 엔트리를 버킷별로 묶어 한 번에 원자적으로 저장한다(필요 시 자동 Compaction).
    pub fn put_batch(&self, entries: &[(String, Vec<u8>)]) -> Result<usize, String> {
        if entries.is_empty() {
            return Ok(0);
        }
        fs::create_dir_all(&self.root)
            .map_err(|e| format!("parse_pack 디렉터리 생성 실패 ({}): {e}", self.root.display()))?;

        let mut by_bucket: BTreeMap<u8, Vec<(&str, &[u8])>> = BTreeMap::new();
        for (sha, raw) in entries {
            if let Some(b) = bucket_of_sha(sha) {
                by_bucket.entry(b).or_default().push((sha.as_str(), raw.as_slice()));
            }
        }

        let mut written = 0usize;
        for (bucket, batch) in by_bucket {
            let bpath = self.bucket_path(bucket);
            let ipath = self.index_path(bucket);
            let mut idx = self.load_index(bucket);
            let mut blob = match fs::read(&bpath) {
                Ok(b) if b.len() >= 4 && &b[0..4] == PACK_MAGIC => b,
                _ => {
                    idx = BucketIndex::default();
                    PACK_MAGIC.to_vec()
                }
            };
            let mut changed = false;
            for (sha, raw) in batch {
                let raw_sha = sha256_bytes(raw);
                if idx.live.get(sha).is_some_and(|e| e.raw_sha == raw_sha) {
                    continue;
                }
                if idx.live.contains_key(sha) {
                    idx.dead_records += 1;
                }
                let (rec, _) = encode_record(raw)?;
                let offset = blob.len() as u64;
                let comp_len = (rec.len() - 5) as u32;
                blob.extend_from_slice(&rec);
                idx.live.insert(sha.to_string(), IndexEntry { offset, comp_len, raw_sha });
                idx.total_records += 1;
                written += 1;
                changed = true;
            }
            if !changed {
                continue;
            }
            if idx.needs_compaction() {
                let (compacted_blob, compacted_idx) = compact_bucket_bytes(&blob, &idx);
                atomic_write(&bpath, &compacted_blob)?;
                atomic_write(&ipath, &compacted_idx.encode())?;
            } else {
                atomic_write(&bpath, &blob)?;
                atomic_write(&ipath, &idx.encode())?;
            }
        }
        Ok(written)
    }

    /// 테스트·운영용: 살아있는 엔트리만 새 버킷 파일로 압축한다.
    pub fn compact_bucket(&self, bucket: u8) -> Result<bool, String> {
        let bpath = self.bucket_path(bucket);
        let ipath = self.index_path(bucket);
        let idx = self.load_index(bucket);
        if idx.dead_records == 0 {
            return Ok(false);
        }
        let blob = fs::read(&bpath)
            .map_err(|e| format!("pack 읽기 실패 ({}): {e}", bpath.display()))?;
        let (new_blob, new_idx) = compact_bucket_bytes(&blob, &idx);
        atomic_write(&bpath, &new_blob)?;
        atomic_write(&ipath, &new_idx.encode())?;
        Ok(true)
    }
}

fn compact_bucket_bytes(old_blob: &[u8], old_idx: &BucketIndex) -> (Vec<u8>, BucketIndex) {
    let mut new_blob = PACK_MAGIC.to_vec();
    let mut new_live = BTreeMap::new();
    for (sha, ent) in &old_idx.live {
        let start = ent.offset as usize;
        let rec_len = 5usize + ent.comp_len as usize;
        if start + rec_len <= old_blob.len() {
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

/// 동적 필드(`file`, 조문별 `future`)를 제거해 원문 결정적 바이트만 남긴다.
pub fn strip_dynamic_fields(law: &Value) -> Value {
    let mut v = law.clone();
    if let Some(obj) = v.as_object_mut() {
        obj.remove("file");
        if let Some(arts) = obj.get_mut("articles").and_then(|x| x.as_array_mut()) {
            for art in arts.iter_mut() {
                if let Some(am) = art.as_object_mut() {
                    am.remove("future");
                }
            }
        }
    }
    v
}

/// 캐시 히트 시 `file` 과 기준일(`eff_date`) 기반 `future` 플래그를 동적으로 주입한다.
/// 반환값: `(patched_law, n_future_articles)`
pub fn inject_file_and_future_flags(
    mut law: Value,
    file_basename: &str,
    eff_date: &str,
    is_ctx: bool,
) -> (Value, i64) {
    let mut n_future = 0i64;
    if let Some(obj) = law.as_object_mut() {
        obj.insert("file".into(), Value::String(file_basename.to_string()));
        if !eff_date.is_empty() {
            if let Some(arts) = obj.get_mut("articles").and_then(|x| x.as_array_mut()) {
                for art in arts.iter_mut() {
                    let eff: String = art
                        .get("effective")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .chars()
                        .filter(|c| c.is_ascii_digit())
                        .collect();
                    if let Some(am) = art.as_object_mut() {
                        if eff.len() == 8 && eff.as_str() > eff_date {
                            am.insert("future".into(), Value::Bool(true));
                            n_future += 1;
                        } else {
                            am.remove("future");
                        }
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
        let sha = "a1b2c3d4e5f60708".repeat(4);
        let law = json!({
            "id": "001",
            "name": "시험법",
            "file": "old_name.xml",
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

        // 양성: 기준일 20261219에서는 제2조만 future=true, file 은 새 파일명으로 치환
        let (p1, n1) = inject_file_and_future_flags(hit_val.clone(), "new_name.xml", "20261219", false);
        assert_eq!(p1["file"], "new_name.xml");
        assert!(p1["articles"][0].get("future").is_none());
        assert_eq!(p1["articles"][1]["future"], true);
        assert_eq!(n1, 1);

        // 양성: 기준일 20270701로 바뀌면 캐시 재파싱 없이 future 가 false/제거됨
        let (p2, n2) = inject_file_and_future_flags(hit_val, "new_name.xml", "20270701", false);
        assert!(p2["articles"][1].get("future").is_none());
        assert_eq!(n2, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_or_truncated_pack_returns_none_without_panic() {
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

        // 파일 절단
        fs::write(&bpath, &bytes[..3]).unwrap();
        assert!(store.get(&sha).is_none());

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
        // i=16 시점에 자동 compaction 이 발동해 total=1, dead=0 으로 줄었고,
        // 이후 i=17..19 3회 덮어쓰기가 남아 있으므로 수동 compact_bucket 호출로 0건이 된다.
        assert!(idx_after_auto.total_records < 20, "auto-compaction must have fired");
        assert!(store.compact_bucket(0x42).unwrap());
        let idx = store.load_index(0x42);
        assert_eq!(idx.dead_records, 0, "compaction should reset dead_records");
        assert_eq!(idx.total_records, 1);
        assert_eq!(store.get(&sha).unwrap(), b"version-19");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage0_repro_corrupt_pack_self_heals_on_reput() {
        // 반례 (검증자 A Blocking 3): blob 이 깨져 get 이 None(Miss)인 엔트리를 같은 바이트로 다시 put_batch 했을 때
        // raw_sha 가 같다는 이유로 기록을 건너뛰어 영구 손상 상태로 남으면 안 됨.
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

        // 재파싱 후 동일 payload 재기록 시 자기치유되어 get 이 복구되어야 함
        store.put_batch(&[(sha.clone(), payload.clone())]).unwrap();
        let recovered = store.get(&sha);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            recovered.as_deref(),
            Some(payload.as_slice()),
            "put_batch must self-heal a corrupted blob record even when raw_sha matches stale index"
        );
    }
}

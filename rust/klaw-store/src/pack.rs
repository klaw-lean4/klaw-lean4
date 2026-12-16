//! 2-모드(`Text`/`Item`) 내용주소 Unit IR 압축 Packfile(`KLWP`/`KLWI` v1) 및
//! 12B 고정 프로비넌스 바이너리(`KLWPROV1`) 직렬화 (`#388` Part 2, G0 확정 백엔드).

use crate::key::{Provenance12, UnitIrKey};
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;

pub const PACK_MAGIC: &[u8; 8] = b"KLWP\x01\x00\x00\x00";
pub const IDX_MAGIC: &[u8; 4] = b"KLWI";
pub const IDX_VERSION: u32 = 1;
pub const IDX_ENTRY_BYTES: usize = 29; // mode(1) + digest(16) + offset(8) + comp_len(4)
pub const PROV_BIN_MAGIC: &[u8; 8] = b"KLWPROV1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackIndexEntry {
    pub mode_bit: u8,
    pub digest: [u8; 16],
    pub offset: u64,
    pub comp_len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackBuildStats {
    pub total_submitted: usize,
    pub unique_stored: usize,
    pub pack_file: String,
    pub pack_sha256: String,
    pub idx_file: String,
    pub idx_sha256: String,
}

fn sha256_file_streaming(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).map_err(|e| format!("{}: {e}", path.display()))?;
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    Ok(s)
}

/// 내용주소 Unit IR 묶음을 중복 제거(1x 쓰기 증폭)하여 불변 `.pack` + 정렬 `.idx` 세대 파일로 기록한다.
pub fn write_unit_packfile<'a, I>(
    store_dir: &Path,
    gen_prefix: &str,
    items: I,
) -> Result<PackBuildStats, String>
where
    I: IntoIterator<Item = (u8, [u8; 16], &'a [u8])>,
{
    fs::create_dir_all(store_dir).map_err(|e| e.to_string())?;
    let mut deduped: BTreeMap<(u8, [u8; 16]), &'a [u8]> = BTreeMap::new();
    let mut total_submitted = 0usize;
    for (mode_bit, digest, payload) in items {
        total_submitted += 1;
        deduped.entry((mode_bit, digest)).or_insert(payload);
    }

    let pack_file = format!("units.{gen_prefix}.pack");
    let idx_file = format!("units.{gen_prefix}.idx");
    let pack_path = store_dir.join(&pack_file);
    let idx_path = store_dir.join(&idx_file);

    let raw_pf = File::create(&pack_path).map_err(|e| format!("{}: {e}", pack_path.display()))?;
    let mut pf = std::io::BufWriter::with_capacity(1 << 20, raw_pf);
    pf.write_all(PACK_MAGIC).map_err(|e| e.to_string())?;
    let mut offset = PACK_MAGIC.len() as u64;
    let mut entries = Vec::with_capacity(deduped.len());

    for ((mode_bit, digest), payload) in &deduped {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(payload).map_err(|e| e.to_string())?;
        let comp = enc.finish().map_err(|e| e.to_string())?;
        let comp_len = u32::try_from(comp.len()).map_err(|_| "Unit IR 압축 블록 > 4GiB".to_string())?;
        pf.write_all(&comp).map_err(|e| e.to_string())?;
        entries.push(PackIndexEntry {
            mode_bit: *mode_bit,
            digest: *digest,
            offset,
            comp_len,
        });
        offset = offset
            .checked_add(comp_len as u64)
            .ok_or_else(|| String::from("packfile 오프셋 오버플로"))?;
    }
    pf.flush().map_err(|e| e.to_string())?;
    let pf_inner = pf.into_inner().map_err(|e| e.error().to_string())?;
    pf_inner.sync_all().map_err(|e| e.to_string())?;

    let n_entries = u32::try_from(entries.len()).map_err(|_| "Unit IR 개수 > u32::MAX".to_string())?;
    let mut idx_buf = Vec::with_capacity(12 + entries.len() * IDX_ENTRY_BYTES);
    idx_buf.extend_from_slice(IDX_MAGIC);
    idx_buf.extend_from_slice(&IDX_VERSION.to_le_bytes());
    idx_buf.extend_from_slice(&n_entries.to_le_bytes());
    for e in &entries {
        idx_buf.push(e.mode_bit);
        idx_buf.extend_from_slice(&e.digest);
        idx_buf.extend_from_slice(&e.offset.to_le_bytes());
        idx_buf.extend_from_slice(&e.comp_len.to_le_bytes());
    }
    {
        let mut idx_f = File::create(&idx_path).map_err(|e| format!("{}: {e}", idx_path.display()))?;
        idx_f.write_all(&idx_buf).map_err(|e| e.to_string())?;
        idx_f.sync_all().map_err(|e| e.to_string())?;
    }

    let pack_sha256 = sha256_file_streaming(&pack_path)?;
    let idx_sha256 = sha256_file_streaming(&idx_path)?;
    Ok(PackBuildStats {
        total_submitted,
        unique_stored: entries.len(),
        pack_file,
        pack_sha256,
        idx_file,
        idx_sha256,
    })
}

/// Zero-copy `units.v{N}.idx` 인덱스 리더 (`Arc<[u8]>` 백킹, 전체 엔트리 테이블 힙 디코딩 없이 이진 탐색).
pub struct UnitPackReader {
    pack_file: File,
    pack_len: u64,
    idx_bytes: Arc<[u8]>,
    count: usize,
}

pub struct PackIndexIter<'a> {
    chunks: std::slice::ChunksExact<'a, u8>,
}

impl<'a> Iterator for PackIndexIter<'a> {
    type Item = PackIndexEntry;

    fn next(&mut self) -> Option<Self::Item> {
        self.chunks.next().map(decode_packed_entry)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.chunks.size_hint()
    }
}

impl<'a> ExactSizeIterator for PackIndexIter<'a> {}

#[inline]
fn decode_packed_entry(chunk: &[u8]) -> PackIndexEntry {
    let mode_bit = chunk[0];
    let mut digest = [0u8; 16];
    digest.copy_from_slice(&chunk[1..17]);
    let offset = u64::from_le_bytes(chunk[17..25].try_into().unwrap());
    let comp_len = u32::from_le_bytes(chunk[25..29].try_into().unwrap());
    PackIndexEntry {
        mode_bit,
        digest,
        offset,
        comp_len,
    }
}

impl UnitPackReader {
    pub fn open(pack_path: &Path, idx_path: &Path) -> Result<Self, String> {
        let mut pack_file = File::open(pack_path).map_err(|e| format!("{}: {e}", pack_path.display()))?;
        let pack_len = pack_file.metadata().map_err(|e| e.to_string())?.len();
        if pack_len < PACK_MAGIC.len() as u64 {
            return Err("units.pack 헤더 크기 미달".into());
        }
        let mut hdr = [0u8; 8];
        pack_file.read_exact(&mut hdr).map_err(|e| e.to_string())?;
        if &hdr != PACK_MAGIC {
            return Err("units.pack 매직 헤더 불일치".into());
        }

        let raw_idx = fs::read(idx_path).map_err(|e| format!("{}: {e}", idx_path.display()))?;
        let idx_bytes: Arc<[u8]> = Arc::from(raw_idx);
        if idx_bytes.len() < 12 || &idx_bytes[0..4] != IDX_MAGIC {
            return Err("units.idx 매직 헤더 불일치".into());
        }
        let ver = u32::from_le_bytes([idx_bytes[4], idx_bytes[5], idx_bytes[6], idx_bytes[7]]);
        if ver != IDX_VERSION {
            return Err(format!("지원하지 않는 units.idx 버전: {ver}"));
        }
        let count = u32::from_le_bytes([idx_bytes[8], idx_bytes[9], idx_bytes[10], idx_bytes[11]]) as usize;
        let expected_len = count
            .checked_mul(IDX_ENTRY_BYTES)
            .and_then(|b| b.checked_add(12))
            .ok_or_else(|| String::from("units.idx 크기 오버플로"))?;
        if idx_bytes.len() != expected_len {
            return Err(format!(
                "units.idx 바이트 길이 불일치: {} != {}",
                idx_bytes.len(),
                expected_len
            ));
        }

        // 전체 Vec<PackIndexEntry> 할당 없이 packed 바이트 슬라이스를 직접 순회 검증한다.
        let mut prev_key: Option<(u8, &[u8])> = None;
        for chunk in idx_bytes[12..].chunks_exact(IDX_ENTRY_BYTES) {
            let mode_bit = chunk[0];
            let digest_slice = &chunk[1..17];
            let offset = u64::from_le_bytes(chunk[17..25].try_into().unwrap());
            let comp_len = u32::from_le_bytes(chunk[25..29].try_into().unwrap());

            let end_off = offset
                .checked_add(comp_len as u64)
                .ok_or_else(|| String::from("units.idx 블록 오프셋 오버플로"))?;
            if offset < PACK_MAGIC.len() as u64 || end_off > pack_len {
                return Err("units.idx 블록 범위가 units.pack 파일 크기를 벗어남".into());
            }
            let key = (mode_bit, digest_slice);
            if let Some(pk) = prev_key {
                if pk >= key {
                    return Err("units.idx 키가 순증가 정렬되어 있지 않음".into());
                }
            }
            prev_key = Some(key);
        }

        Ok(Self {
            pack_file,
            pack_len,
            idx_bytes,
            count,
        })
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn pack_bytes_len(&self) -> u64 {
        self.pack_len
    }

    pub fn idx_bytes_len(&self) -> usize {
        self.idx_bytes.len()
    }

    pub fn iter_entries(&self) -> PackIndexIter<'_> {
        PackIndexIter {
            chunks: self.idx_bytes[12..].chunks_exact(IDX_ENTRY_BYTES),
        }
    }

    #[inline]
    fn entry_at(&self, idx: usize) -> PackIndexEntry {
        let start = 12 + idx * IDX_ENTRY_BYTES;
        decode_packed_entry(&self.idx_bytes[start..start + IDX_ENTRY_BYTES])
    }

    #[inline]
    fn find_entry_pos(&self, mode_bit: u8, digest: &[u8; 16]) -> Option<usize> {
        let mut lo = 0usize;
        let mut hi = self.count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let off = 12 + mid * IDX_ENTRY_BYTES;
            let chunk = &self.idx_bytes[off..off + IDX_ENTRY_BYTES];
            match chunk[0].cmp(&mode_bit).then_with(|| chunk[1..17].cmp(&digest[..])) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    pub fn contains_raw(&self, mode_bit: u8, digest: &[u8; 16]) -> bool {
        self.find_entry_pos(mode_bit, digest).is_some()
    }

    pub fn read_entry_compressed(&mut self, ent: &PackIndexEntry) -> Result<Vec<u8>, String> {
        self.pack_file
            .seek(SeekFrom::Start(ent.offset))
            .map_err(|e| e.to_string())?;
        let mut comp = vec![0u8; ent.comp_len as usize];
        self.pack_file.read_exact(&mut comp).map_err(|e| e.to_string())?;
        Ok(comp)
    }

    pub fn get_compressed_raw(
        &mut self,
        mode_bit: u8,
        digest: &[u8; 16],
    ) -> Result<Option<Vec<u8>>, String> {
        let Some(pos) = self.find_entry_pos(mode_bit, digest) else {
            return Ok(None);
        };
        let ent = self.entry_at(pos);
        self.read_entry_compressed(&ent).map(Some)
    }

    pub fn get_raw(&mut self, mode_bit: u8, digest: &[u8; 16]) -> Result<Option<Vec<u8>>, String> {
        let Some(pos) = self.find_entry_pos(mode_bit, digest) else {
            return Ok(None);
        };
        let ent = self.entry_at(pos);
        self.pack_file
            .seek(SeekFrom::Start(ent.offset))
            .map_err(|e| e.to_string())?;
        let mut comp = vec![0u8; ent.comp_len as usize];
        self.pack_file.read_exact(&mut comp).map_err(|e| e.to_string())?;
        let mut dec = DeflateDecoder::new(&comp[..]);
        let mut out = Vec::new();
        dec.read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(Some(out))
    }

    pub fn get_by_key(&mut self, key: &UnitIrKey) -> Result<Option<Vec<u8>>, String> {
        self.get_raw(key.mode_bit, &key.digest)
    }
}

fn finish_pack_and_index(
    store_dir: &Path,
    pack_file: String,
    idx_file: String,
    total_submitted: usize,
    mut pf: std::io::BufWriter<File>,
    entries: Vec<PackIndexEntry>,
) -> Result<PackBuildStats, String> {
    let pack_path = store_dir.join(&pack_file);
    let idx_path = store_dir.join(&idx_file);
    pf.flush().map_err(|e| e.to_string())?;
    let pf_inner = pf.into_inner().map_err(|e| e.error().to_string())?;
    pf_inner.sync_all().map_err(|e| e.to_string())?;

    let n_entries =
        u32::try_from(entries.len()).map_err(|_| "Unit IR 개수 > u32::MAX".to_string())?;
    let mut idx_buf = Vec::with_capacity(12 + entries.len() * IDX_ENTRY_BYTES);
    idx_buf.extend_from_slice(IDX_MAGIC);
    idx_buf.extend_from_slice(&IDX_VERSION.to_le_bytes());
    idx_buf.extend_from_slice(&n_entries.to_le_bytes());
    for e in &entries {
        idx_buf.push(e.mode_bit);
        idx_buf.extend_from_slice(&e.digest);
        idx_buf.extend_from_slice(&e.offset.to_le_bytes());
        idx_buf.extend_from_slice(&e.comp_len.to_le_bytes());
    }
    {
        let mut idx_f =
            File::create(&idx_path).map_err(|e| format!("{}: {e}", idx_path.display()))?;
        idx_f.write_all(&idx_buf).map_err(|e| e.to_string())?;
        idx_f.sync_all().map_err(|e| e.to_string())?;
    }

    let pack_sha256 = sha256_file_streaming(&pack_path)?;
    let idx_sha256 = sha256_file_streaming(&idx_path)?;
    Ok(PackBuildStats {
        total_submitted,
        unique_stored: entries.len(),
        pack_file,
        pack_sha256,
        idx_file,
        idx_sha256,
    })
}

/// 이전 세대(`prev_reader`)에 이미 존재하는 `(mode_bit, digest)` 블록은 재압축 없이 원시 Deflate 바이트를 그대로 복사하고,
/// 신규 키(`new_payloads`)만 압축하여 결정적 정렬 순서로 새 세대 Packfile 을 기록한다.
pub fn write_unit_packfile_incremental(
    store_dir: &Path,
    gen_prefix: &str,
    total_submitted: usize,
    new_payloads: &BTreeMap<(u8, [u8; 16]), Vec<u8>>,
    mut prev_reader: Option<&mut UnitPackReader>,
    reused_keys: &BTreeSet<(u8, [u8; 16])>,
) -> Result<PackBuildStats, String> {
    fs::create_dir_all(store_dir).map_err(|e| e.to_string())?;
    let pack_file = format!("units.{gen_prefix}.pack");
    let idx_file = format!("units.{gen_prefix}.idx");
    let pack_path = store_dir.join(&pack_file);

    let mut all_keys: BTreeSet<(u8, [u8; 16])> = reused_keys.clone();
    for &k in new_payloads.keys() {
        all_keys.insert(k);
    }

    let raw_pf = File::create(&pack_path).map_err(|e| format!("{}: {e}", pack_path.display()))?;
    let mut pf = std::io::BufWriter::with_capacity(1 << 20, raw_pf);
    pf.write_all(PACK_MAGIC).map_err(|e| e.to_string())?;
    let mut offset = PACK_MAGIC.len() as u64;
    let mut entries = Vec::with_capacity(all_keys.len());

    for (mode_bit, digest) in all_keys {
        let comp = if let Some(payload) = new_payloads.get(&(mode_bit, digest)) {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(payload).map_err(|e| e.to_string())?;
            enc.finish().map_err(|e| e.to_string())?
        } else {
            let rd = prev_reader
                .as_deref_mut()
                .ok_or_else(|| "이전 세대 Packfile 리더가 없습니다".to_string())?;
            rd.get_compressed_raw(mode_bit, &digest)?
                .ok_or_else(|| "이전 세대 Packfile 에서 재사용 키를 찾지 못함".to_string())?
        };
        let comp_len =
            u32::try_from(comp.len()).map_err(|_| "Unit IR 압축 블록 > 4GiB".to_string())?;
        pf.write_all(&comp).map_err(|e| e.to_string())?;
        entries.push(PackIndexEntry {
            mode_bit,
            digest,
            offset,
            comp_len,
        });
        offset = offset
            .checked_add(comp_len as u64)
            .ok_or_else(|| String::from("packfile 오프셋 오버플로"))?;
    }

    finish_pack_and_index(store_dir, pack_file, idx_file, total_submitted, pf, entries)
}

/// 여러 하위 스토어(`readers`)의 Packfile 들을 압축 해제/재압축 없이 원시 블록 복사로 통합 병합한다.
pub fn merge_unit_packfiles(
    store_dir: &Path,
    gen_prefix: &str,
    total_submitted: usize,
    readers: &mut [UnitPackReader],
) -> Result<PackBuildStats, String> {
    fs::create_dir_all(store_dir).map_err(|e| e.to_string())?;
    let mut index_map: BTreeMap<(u8, [u8; 16]), (usize, PackIndexEntry)> = BTreeMap::new();
    for (r_idx, rd) in readers.iter().enumerate() {
        for ent in rd.iter_entries() {
            index_map
                .entry((ent.mode_bit, ent.digest))
                .or_insert((r_idx, ent));
        }
    }

    let pack_file = format!("units.{gen_prefix}.pack");
    let idx_file = format!("units.{gen_prefix}.idx");
    let pack_path = store_dir.join(&pack_file);
    let raw_pf = File::create(&pack_path).map_err(|e| format!("{}: {e}", pack_path.display()))?;
    let mut pf = std::io::BufWriter::with_capacity(1 << 20, raw_pf);
    pf.write_all(PACK_MAGIC).map_err(|e| e.to_string())?;
    let mut offset = PACK_MAGIC.len() as u64;
    let mut entries = Vec::with_capacity(index_map.len());

    for ((mode_bit, digest), (r_idx, src_ent)) in index_map {
        let comp = readers[r_idx].read_entry_compressed(&src_ent)?;
        let comp_len =
            u32::try_from(comp.len()).map_err(|_| "Unit IR 압축 블록 > 4GiB".to_string())?;
        pf.write_all(&comp).map_err(|e| e.to_string())?;
        entries.push(PackIndexEntry {
            mode_bit,
            digest,
            offset,
            comp_len,
        });
        offset = offset
            .checked_add(comp_len as u64)
            .ok_or_else(|| String::from("packfile 오프셋 오버플로"))?;
    }

    finish_pack_and_index(store_dir, pack_file, idx_file, total_submitted, pf, entries)
}

/// 12B 고정 `Provenance12` 슬라이스를 `KLWPROV1` 리틀엔디언 바이너리(레코드당 정확히 12바이트)로 직렬화한다.
pub fn encode_provenance_bin(prov: &[Provenance12]) -> Result<Vec<u8>, String> {
    let count = u32::try_from(prov.len()).map_err(|_| "provenance 개수 > u32::MAX".to_string())?;
    let mut buf = Vec::with_capacity(12 + prov.len() * 12);
    buf.extend_from_slice(PROV_BIN_MAGIC);
    buf.extend_from_slice(&count.to_le_bytes());
    for p in prov {
        buf.extend_from_slice(&p.lattice_term_mask.to_le_bytes());
        buf.extend_from_slice(&p.flags.to_le_bytes());
        buf.extend_from_slice(&p.tail_id.to_le_bytes());
    }
    Ok(buf)
}

/// `KLWPROV1` 바이너리 또는 하위 호환 JSON 바이트에서 `Provenance12` 배열을 안전하게(OOM 경계 검증 후) 복원한다.
pub fn decode_provenance_auto(data: &[u8]) -> Result<Vec<Provenance12>, String> {
    if data.len() >= 12 && &data[0..8] == PROV_BIN_MAGIC {
        let count = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
        let expected = count
            .checked_mul(12)
            .and_then(|b| b.checked_add(12))
            .ok_or_else(|| String::from("provenance.bin 크기 오버플로"))?;
        if data.len() != expected {
            return Err(format!(
                "provenance.bin 길이 불일치: {} != {}",
                data.len(),
                expected
            ));
        }
        let mut out = Vec::with_capacity(count);
        let mut cur = 12usize;
        for _ in 0..count {
            let lattice_term_mask = u32::from_le_bytes(data[cur..cur + 4].try_into().unwrap());
            let flags = u32::from_le_bytes(data[cur + 4..cur + 8].try_into().unwrap());
            let tail_id = u32::from_le_bytes(data[cur + 8..cur + 12].try_into().unwrap());
            cur += 12;
            out.push(Provenance12 {
                lattice_term_mask,
                flags,
                tail_id,
            });
        }
        return Ok(out);
    }
    serde_json::from_slice(data).map_err(|e| format!("provenance 파싱 실패: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_packfile_deduplicates_and_rejects_corrupt_index() {
        let dir = std::env::temp_dir().join(format!("klaw_pack_ut_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let k_text = UnitIrKey::compute(UnitIrKey::MODE_TEXT, "사용자는 기록하여야 한다.", "v1");
        let k_item = UnitIrKey::compute(UnitIrKey::MODE_ITEM, "사용자는 기록하여야 한다.", "v1");
        let p_text = r#"{"mod":"OBL","act":"기록"}"#.as_bytes();
        let p_item = r#"{"mod":"ITEM","np":"기록"}"#.as_bytes();

        let stats = write_unit_packfile(
            &dir,
            "v1",
            vec![
                (k_text.mode_bit, k_text.digest, p_text),
                (k_item.mode_bit, k_item.digest, p_item),
                (k_text.mode_bit, k_text.digest, p_text), // 중복 제출 -> 1회만 저장
            ],
        )
        .unwrap();
        assert_eq!(stats.total_submitted, 3);
        assert_eq!(stats.unique_stored, 2);

        let pack_p = dir.join(&stats.pack_file);
        let idx_p = dir.join(&stats.idx_file);
        let mut rd = UnitPackReader::open(&pack_p, &idx_p).unwrap();
        assert_eq!(rd.len(), 2);
        assert_eq!(rd.idx_bytes_len(), 12 + 2 * IDX_ENTRY_BYTES);
        assert_eq!(rd.iter_entries().count(), 2);
        assert!(rd.contains_raw(k_text.mode_bit, &k_text.digest));
        assert!(!rd.contains_raw(k_text.mode_bit, &[0u8; 16]));
        assert_eq!(rd.get_by_key(&k_text).unwrap().as_deref(), Some(p_text));
        assert_eq!(rd.get_by_key(&k_item).unwrap().as_deref(), Some(p_item));

        let k_miss = UnitIrKey::compute(UnitIrKey::MODE_TEXT, "없는 문장", "v1");
        assert!(rd.get_by_key(&k_miss).unwrap().is_none());

        let mut bad_idx = fs::read(&idx_p).unwrap();
        bad_idx[8..12].copy_from_slice(&999_999u32.to_le_bytes());
        let bad_p = dir.join("bad.idx");
        fs::write(&bad_p, bad_idx).unwrap();
        assert!(UnitPackReader::open(&pack_p, &bad_p).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn provenance_binary_roundtrips_and_checks_length() {
        let prov = vec![
            Provenance12::pack(0x123, true, false, true, false, 0, 11, 1, 0),
            Provenance12::pack(0x456, false, true, false, true, 3, 0, 24, 77),
        ];
        let bin = encode_provenance_bin(&prov).unwrap();
        assert_eq!(bin.len(), 12 + 2 * 12);
        assert_eq!(decode_provenance_auto(&bin).unwrap(), prov);

        // 1바이트 잘린 손상 바이너리 거부
        assert!(decode_provenance_auto(&bin[..bin.len() - 1]).is_err());
    }
}

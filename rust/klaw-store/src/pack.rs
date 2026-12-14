//! 2-모드(`Text`/`Item`) 내용주소 Unit IR 압축 Packfile(`KLWP`/`KLWI` v1) 및
//! 12B 고정 프로비넌스 바이너리(`KLWPROV1`) 직렬화 (`#388` Part 2, G0 확정 백엔드).

use crate::key::{Provenance12, UnitIrKey};
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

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

pub struct UnitPackReader {
    pack_file: File,
    pack_len: u64,
    entries: Vec<PackIndexEntry>,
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

        let idx_bytes = fs::read(idx_path).map_err(|e| format!("{}: {e}", idx_path.display()))?;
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

        let mut entries = Vec::with_capacity(count);
        let mut cur = 12usize;
        let mut prev_key: Option<(u8, [u8; 16])> = None;
        for _ in 0..count {
            let mode_bit = idx_bytes[cur];
            let mut digest = [0u8; 16];
            digest.copy_from_slice(&idx_bytes[cur + 1..cur + 17]);
            let offset = u64::from_le_bytes(idx_bytes[cur + 17..cur + 25].try_into().unwrap());
            let comp_len = u32::from_le_bytes(idx_bytes[cur + 25..cur + 29].try_into().unwrap());
            cur += IDX_ENTRY_BYTES;

            let end_off = offset
                .checked_add(comp_len as u64)
                .ok_or_else(|| String::from("units.idx 블록 오프셋 오버플로"))?;
            if offset < PACK_MAGIC.len() as u64 || end_off > pack_len {
                return Err("units.idx 블록 범위가 units.pack 파일 크기를 벗어남".into());
            }
            let key = (mode_bit, digest);
            if let Some(pk) = prev_key {
                if pk >= key {
                    return Err("units.idx 키가 순증가 정렬되어 있지 않음".into());
                }
            }
            prev_key = Some(key);
            entries.push(PackIndexEntry {
                mode_bit,
                digest,
                offset,
                comp_len,
            });
        }

        Ok(Self {
            pack_file,
            pack_len,
            entries,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn pack_bytes_len(&self) -> u64 {
        self.pack_len
    }

    pub fn get_raw(&mut self, mode_bit: u8, digest: &[u8; 16]) -> Result<Option<Vec<u8>>, String> {
        let target = (mode_bit, *digest);
        let Ok(pos) = self
            .entries
            .binary_search_by(|e| (e.mode_bit, e.digest).cmp(&target))
        else {
            return Ok(None);
        };
        let ent = self.entries[pos];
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

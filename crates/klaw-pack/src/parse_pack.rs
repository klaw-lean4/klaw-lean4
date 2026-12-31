//! 256-버킷 2계층(parse_raw_v2 / parse_ctx_v2) AST Pack 캐시 (#1016, PR-1; #249, #264, #267, #291).
//!
//! - 버킷 번호는 xml_sha256 첫 바이트(00..ff).
//! - 주 입력(parse_raw_v2)은 file·future 동적 필드를 분리한 순수 결정적 AST 바이트를
//!   압축 저장하여 --date 기준일 변경·skeleton()/context_view() 수정 시에도 재사용된다.
//! - 신규 기록은 자기서술형 KPK3(zstd(2), `CODEC_ZSTD`) 단일 파일 Pack 이다.
//!   [파일 헤더][레코드들][Footer Index(KIX2)][Footer trailer(KEND)] 순서이며 파일 전체를
//!   고유 임시 파일 + rename 으로 한 번에 원자 교체한다. 버킷 파일군은 INV-07 등급 C 다:
//!   파일별 sync 없이 전체 버킷 flush+close+rename -> Linux `syncfs` + 부모 디렉터리
//!   `sync_all` 배치 장벽 -> `_manifest.json` 등급 A(파일 sync_all+close+rename+디렉터리
//!   sync_all) 원자 커밋 순서를 엄격히 지킨다(#1163). 장벽 실패 시 매니페스트를 커밋하지
//!   않으므로(fail-closed) 미증명 버킷은 재개 시 해시 불일치로 재빌드·자가치유된다.
//! - 레코드 헤더는 코덱·레벨·스키마 버전·청크 크기·프레임 수·원본 길이·원본 SHA-256·
//!   키 SHA-256·원본 CRC32·전체 길이·헤더 CRC32 를 자기서술형으로 기록하고, 해제 후
//!   체크섬과 SHA-256 을 다시 검증한다(불일치 시 경고 후 안전 Miss → 재파싱·재기록, 침묵 사용 금지).
//! - 압축은 레코드×고정 청크(`ZSTD_CHUNK_SIZE` = 2MiB) 평탄 병렬이다. 각 프레임은
//!   `zstd::bulk::Compressor`(ChecksumFlag=true, 단일 스레드, zstdmt 미사용)로 독립 압축되고,
//!   순서 보존 collect 로 조립되어 스레드 수·완료 순서와 무관하게 결정적 동일 바이트를 낸다.
//! - 기존 KPK2(deflate(1), `CODEC_DEFLATE`) Pack + `.idx` 도 무손실 읽기 호환을 유지한다.
//!   기존 버킷에 변경이 생기면 그 버킷을 KPK3 로 재압축해 옮긴다.
//! - 버킷 완료는 `_manifest.json` 에 단일 파일 SHA-256 으로 기록한다. 재개 시 완료 버킷은
//!   요청 키 집합이 모두 검증된 live 키에 포함되고 매니페스트 해시가 일치할 때만 건너뛰며,
//!   차집합(새 키·변경 키)만 인코딩해 덧붙인다. 매니페스트와 불일치/미기록 KPK3 버킷은 완료로
//!   인정하지 않고, 요청 배치가 기존 키 전체를 덮으면 배치 순서로 통째 재빌드(콜드와 0-Diff),
//!   일부만 덮으면 검증된 형제 레코드만 보존해 병합한다.
//! - 손상·절단된 엔트리는 패닉 없이 None(안전 Miss)을 돌려주고 재기록 시 자기치유된다.

use flate2::read::DeflateDecoder;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// 기존 deflate(1) Pack 의 매직(읽기 호환 전용).
pub const PACK_MAGIC_LEGACY: &[u8; 4] = b"KPK2";
/// 자기서술형 zstd 단일 파일 Pack(KPK3) 의 매직.
pub const PACK_MAGIC: &[u8; 4] = b"KPK3";
pub const PACK_INDEX_MAGIC: &[u8; 4] = b"KIX2";
pub const FOOTER_MAGIC: &[u8; 4] = b"KEND";
/// 기존 Pack 읽기 호환용 deflate 코덱(#1016 PR-1).
pub const CODEC_DEFLATE: u8 = 1;
/// 신규 기록용 zstd 코덱(#249, #1016 완료조건 3).
pub const CODEC_ZSTD: u8 = 2;
/// 신규 zstd 레코드 압축 레벨. 양수 고정 상수이며 모든 청크에 같은 레벨을 쓴다.
pub const ZSTD_LEVEL: i32 = 3;
/// 레코드×고정 청크 평탄 병렬 압축의 청크 크기(2MiB). 스레드 수와 무관하게 같은 프레임 경계다.
pub const ZSTD_CHUNK_SIZE: usize = 2 * 1024 * 1024;
/// 레코드 하나의 청크 크기 상한(악의적 헤더의 디코더 윈도 폭주 방지).
pub const MAX_ZSTD_CHUNK_SIZE: usize = 16 * 1024 * 1024;
pub const PACK_HDR_FMT_VERSION: u8 = 1;
pub const PACK_SCHEMA_VER: u32 = 1;
/// Pack 의 AST 의미 버전. 압축 구현·파라미터·레코드 포맷을 바꿔도 AST 바이트 의미가 같으면
/// 유지한다. `parse_raw_ver` 는 이 상수 + AST 의미 함수만 해싱한다(BLK-2).
#[allow(dead_code)] // build.rs(buildsig)가 소스에서 추출해 parse_raw_ver 에 해싱한다(BLK-2).
pub const PACK_SEMANTIC_VER: &str = "pack-ast-v1";
pub const COMPACT_DEAD_RATIO: f64 = 0.30;
pub const MAX_COMP_RECORD_BYTES: u32 = 288 * 1024 * 1024;
pub const MAX_DECOMP_RECORD_BYTES: u64 = 256 * 1024 * 1024;
pub const MANIFEST_FILE: &str = "_manifest.json";
pub const MANIFEST_SCHEMA: u32 = 3;

/// KPK3 파일 헤더: [magic 4][fmt_ver 1][codec 1][level i8 1][flags 1][chunk_size u32][header_crc32 u32]
pub const PACK_HDR_LEN: usize = 16;
/// KPK3 레코드 헤더:
/// [0 codec 1][1 level i8 1][2 flags 1][3 schema_ver 1][4 chunk_size u32][8 frame_count u32]
/// [12 orig_len u64][20 raw_sha256 32][52 key_sha256 32][84 raw_crc32 u32][88 comp_len u64]
/// [96 hdr_crc32 u32]
pub const REC_HDR_LEN: usize = 100;
/// Footer trailer: [index_offset u64][index_len u32][schema_ver u32][crc32 u32][magic 4]
pub const FOOTER_TRAILER_LEN: usize = 28;
const ZSTD_FRAME_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const ZSTD_WINDOW_LOG_MAX: u32 = 25; // 32MiB — 최대 청크 16MiB 보다 크게

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn crc32(data: &[u8]) -> u32 {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        t
    });
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn is_canonical_lower_sha64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 열린 파일 전체(기대 길이 `len`)를 64KiB 스택 버퍼로 무할당 스트리밍 해시한다(버킷 파일 SHA-256 검증용).
/// 읽는 도중 파일이 절단되거나 `len` 뒤에 바이트가 추가된 경우 오류로 거부한다.
fn sha256_hex_of_file(f: &mut File, len: u64) -> std::io::Result<String> {
    f.seek(SeekFrom::Start(0))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65_536];
    let mut left = len;
    while left > 0 {
        let want = (left as usize).min(buf.len());
        let n = f.read(&mut buf[..want])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "해시 계산 중 파일 길이가 줄어들었습니다",
            ));
        }
        h.update(&buf[..n]);
        left -= n as u64;
    }
    let mut extra = [0u8; 1];
    if f.read(&mut extra)? != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "해시 계산 중 파일 길이가 늘어났습니다",
        ));
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    let out = h.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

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

/// INV-07 동기화 등급별 실측 카운터(#1163). 스토어 인스턴스 단위라 병렬 테스트에서도
/// 결정적으로 셀 수 있다. `file_sync_all` 은 등급 A 매니페스트와 syncfs 폴백에서만,
/// `dir_sync_all` 은 실제 디렉터리 `sync_all` 이 수행된 등급 C 장벽과 등급 A 커밋에서만
/// 증가한다(디렉터리 fsync 개념이 없는 비-Unix 타깃에서는 `0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub tier_c_bucket_writes: u64,
    pub file_sync_all: u64,
    pub dir_sync_all: u64,
    pub syncfs_calls: u64,
    pub syncfs_fallbacks: u64,
}

/// 테스트 전용 syncfs 장벽 실패 주입(#1163). 장벽은 `put_batch` 호출 스레드에서
/// 순차 실행되므로 thread_local 로 충분하고 병렬 테스트와 간섭하지 않는다.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum SyncfsInject {
    /// syncfs 만 실패시켜 파일별 sync_all 폴백 경로를 강제한다.
    FailSyncfsOnly,
    /// syncfs 와 폴백 파일 sync 를 모두 실패시켜 fail-closed 를 강제한다.
    FailAllBarrierSyncs,
}

#[cfg(test)]
thread_local! {
    static SYNCFS_INJECT: std::cell::Cell<Option<SyncfsInject>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn syncfs_inject() -> Option<SyncfsInject> {
    SYNCFS_INJECT.with(|c| c.get())
}

// 테스트 전용 디렉터리 sync 실패 주입(#1163 validNB-1). 카운트다운이 `Some(0)`이면
// 이번 `sync_dir_strict` 호출이 실패하고, `Some(n)`이면 n회를 통과시킨 뒤 실패한다.
// 장벽 디렉터리 sync(1번째, n=0)와 등급 A 매니페스트 디렉터리 sync(2번째, n=1)를
// 구분해 각각의 오류 전파를 음성 대조할 수 있다. syncfs 주입과 독립이라
// "syncfs 성공 + 디렉터리 sync 실패" 경로를 만들 수 있다.
#[cfg(test)]
thread_local! {
    static DIR_SYNC_FAIL_COUNTDOWN: std::cell::Cell<Option<u32>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn dir_sync_should_fail() -> bool {
    DIR_SYNC_FAIL_COUNTDOWN.with(|c| match c.get() {
        Some(0) => true,
        Some(n) => {
            c.set(Some(n - 1));
            false
        }
        None => false,
    })
}

/// 고유 임시 파일을 `create_new` 로만 만든다. 이름 충돌(`AlreadyExists`)이면 새 고유
/// 이름으로 재시도할 뿐, 기존 파일을 절단하는 `File::create` 폴백은 절대 쓰지 않는다
/// (#1163: 절단 폴백은 다른 라이터의 임시 파일·스테일 잔재를 침묵 파괴할 수 있다).
fn create_new_tmp_with<F: FnMut() -> PathBuf>(mut next_candidate: F) -> Result<(PathBuf, File), String> {
    let mut last_collision: Option<PathBuf> = None;
    for _ in 0..32 {
        let tmp = next_candidate();
        match OpenOptions::new().create_new(true).write(true).open(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_collision = Some(tmp);
            }
            Err(e) => {
                return Err(format!("pack 임시 파일 생성 실패 ({}): {e}", tmp.display()));
            }
        }
    }
    Err(format!(
        "pack 임시 파일 create_new 재시도 소진 (마지막 충돌: {})",
        last_collision.map(|p| p.display().to_string()).unwrap_or_default()
    ))
}

fn create_unique_tmp_file(dst: &Path) -> Result<(PathBuf, File), String> {
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("pack 디렉터리 생성 실패 ({}): {e}", parent.display()))?;
        }
    }
    create_new_tmp_with(|| unique_tmp(dst))
}

/// 디렉터리 항목(rename·삭제)의 내구성을 강제한다. 실패를 침묵 무시하지 않고
/// 호출자에게 전파해 매니페스트 커밋을 fail-closed 로 막는다(INV-07 등급 A/C 장벽).
/// 실제 디렉터리 `sync_all` 을 수행한 Unix 에서는 `Ok(true)`, 디렉터리 핸들 fsync 가
/// 없는 비-Unix 타깃에서는 `Ok(false)` 를 반환해 `dir_sync_all` 통계가 실수행과 일치하게 한다.
fn sync_dir_strict(dir: &Path) -> Result<bool, String> {
    #[cfg(test)]
    if dir_sync_should_fail() {
        return Err(format!(
            "pack 디렉터리 sync 실패 ({}): 주입된 디렉터리 sync 실패 (#1163 테스트)",
            dir.display()
        ));
    }
    #[cfg(unix)]
    {
        let d = File::open(dir)
            .map_err(|e| format!("pack 디렉터리 열기 실패 ({}): {e}", dir.display()))?;
        d.sync_all()
            .map_err(|e| format!("pack 디렉터리 sync 실패 ({}): {e}", dir.display()))?;
        Ok(true)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(false)
    }
}

/// 등급 C `syncfs` 폴백에서 기존 버킷 파일을 `sync_all()` 하기 위한 핸들을 연다(#1163).
/// Windows `FlushFileBuffers`(`File::sync_all`)는 `GENERIC_WRITE` 권한이 없는 읽기 전용
/// 핸들(`File::open`)에 `ERROR_ACCESS_DENIED` 로 실패하므로 절단 없이 쓰기 가능 핸들로 연다.
fn open_bucket_for_barrier_sync(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().read(true).write(true).open(path)
}

/// Linux `syncfs(2)`: 디렉터리가 속한 파일시스템 전체의 더티 데이터를 한 번에
/// 내구화한다. 신규 의존성 없이 libc 심볼을 직접 선언한다(공급망 고정 INV-08).
/// 비-Linux 에서는 `Unsupported` 를 돌려 호출자가 파일별 sync 폴백을 타게 한다.
fn syncfs_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if syncfs_inject().is_some() {
        return Err(std::io::Error::other("주입된 syncfs 실패 (#1163 테스트)"));
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn syncfs(fd: std::os::raw::c_int) -> std::os::raw::c_int;
        }
        let d = File::open(dir)?;
        // SAFETY: fd 는 열린 디렉터리 핸들이며 호출 동안 유효하다. syncfs 는
        // fd 가 속한 파일시스템을 동기화할 뿐 메모리를 건드리지 않는다.
        let rc = unsafe { syncfs(d.as_raw_fd()) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dir;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "syncfs 는 Linux 전용",
        ))
    }
}

fn parse_valid_sha64(sha_hex: &str) -> Option<String> {
    let s = sha_hex.trim();
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(s.to_ascii_lowercase())
}

fn sha_hex_bytes(sha_hex: &str) -> Option<[u8; 32]> {
    let s = parse_valid_sha64(sha_hex)?;
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// xml_sha256 64자 16진 문자열에서 버킷 번호(0..=255)를 구한다.
pub fn bucket_of_sha(sha_hex: &str) -> Option<u8> {
    let s = parse_valid_sha64(sha_hex)?;
    u8::from_str_radix(&s[..2], 16).ok()
}

pub fn bucket_filename(bucket: u8) -> String {
    format!("b{bucket:02x}.pack")
}

/// 버킷/레거시 인덱스 파일명 규격(`b??.pack`, `b??.idx`)인지 판정한다.
fn is_bucket_or_index_file_name(name: &str) -> bool {
    (name.len() == 8 && name.starts_with('b') && name.ends_with(".pack")
        && name.as_bytes()[1..3].iter().all(|b| b.is_ascii_hexdigit()))
        || (name.len() == 7 && name.starts_with('b') && name.ends_with(".idx")
            && name.as_bytes()[1..3].iter().all(|b| b.is_ascii_hexdigit()))
}

/// 인덱스 레코드: 원문 SHA-256 -> (offset, comp_len, raw_sha256)
/// - KPK2(legacy): offset 은 레코드 시작, comp_len 은 압축 바이트 길이(5바이트 레코드 헤더 제외).
/// - KPK3: offset 은 레코드 시작, comp_len 은 레코드 전체 바이트 길이(자기서술형 헤더 포함).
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

fn empty_bucket_index() -> Arc<BucketIndex> {
    static EMPTY: OnceLock<Arc<BucketIndex>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(BucketIndex::default())))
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

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PackKind {
    LegacyDeflate,
    V3Zstd,
    Unknown,
}

fn classify_pack(blob: &[u8]) -> PackKind {
    if blob.len() >= 4 && &blob[0..4] == PACK_MAGIC_LEGACY {
        PackKind::LegacyDeflate
    } else if blob.len() >= 4 && &blob[0..4] == PACK_MAGIC {
        PackKind::V3Zstd
    } else {
        PackKind::Unknown
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PackHeader {
    codec: u8,
    level: i32,
    chunk_size: u32,
}

fn encode_pack_header(codec: u8, level: i32, chunk_size: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(PACK_HDR_LEN);
    h.extend_from_slice(PACK_MAGIC);
    h.push(PACK_HDR_FMT_VERSION);
    h.push(codec);
    h.push(level as i8 as u8);
    h.push(0u8);
    h.extend_from_slice(&chunk_size.to_le_bytes());
    let c = crc32(&h[0..12]);
    h.extend_from_slice(&c.to_le_bytes());
    debug_assert_eq!(h.len(), PACK_HDR_LEN);
    h
}

fn default_pack_header() -> Vec<u8> {
    encode_pack_header(CODEC_ZSTD, ZSTD_LEVEL, ZSTD_CHUNK_SIZE as u32)
}

fn parse_v3_pack_header(blob: &[u8]) -> Result<PackHeader, String> {
    if blob.len() < PACK_HDR_LEN {
        return Err(format!("pack 헤더가 짧습니다 ({} bytes)", blob.len()));
    }
    if &blob[0..4] != PACK_MAGIC {
        return Err("PACK_MAGIC 불일치".into());
    }
    if blob[4] != PACK_HDR_FMT_VERSION {
        return Err(format!("지원하지 않는 pack 포맷 버전 {}", blob[4]));
    }
    let codec = blob[5];
    if codec != CODEC_ZSTD {
        return Err(format!("지원하지 않는 pack 코덱 {codec}"));
    }
    let level = blob[6] as i8 as i32;
    if blob[7] != 0 {
        return Err(format!("알 수 없는 pack 플래그 {}", blob[7]));
    }
    let chunk_size = u32::from_le_bytes(blob[8..12].try_into().unwrap());
    if chunk_size == 0 {
        return Err("pack chunk_size 가 0".into());
    }
    let stored_crc = u32::from_le_bytes(blob[12..16].try_into().unwrap());
    if crc32(&blob[0..12]) != stored_crc {
        return Err("pack 헤더 체크섬 불일치".into());
    }
    Ok(PackHeader { codec, level, chunk_size })
}

/// 자기서술형 Pack 헤더 + Footer Index + Footer trailer 로 단일 KPK3 파일을 조립한다(BLK-7).
fn wrap_v3_file(records_area: &[u8], idx: &BucketIndex) -> Result<Vec<u8>, String> {
    let idx_bytes = idx.encode()?;
    let index_len =
        u32::try_from(idx_bytes.len()).map_err(|_| "pack 인덱스 길이 초과".to_string())?;
    let mut out = Vec::with_capacity(records_area.len() + idx_bytes.len() + FOOTER_TRAILER_LEN);
    out.extend_from_slice(records_area);
    let index_offset = out.len() as u64;
    out.extend_from_slice(&idx_bytes);
    let mut trailer = [0u8; FOOTER_TRAILER_LEN];
    trailer[0..8].copy_from_slice(&index_offset.to_le_bytes());
    trailer[8..12].copy_from_slice(&index_len.to_le_bytes());
    trailer[12..16].copy_from_slice(&PACK_SCHEMA_VER.to_le_bytes());
    let crc = crc32(&trailer[0..16]);
    trailer[16..20].copy_from_slice(&crc.to_le_bytes());
    trailer[24..28].copy_from_slice(FOOTER_MAGIC);
    out.extend_from_slice(&trailer);
    Ok(out)
}

fn parse_trailer(trailer: &[u8], file_len: u64) -> Result<(u64, u32), String> {
    if trailer.len() != FOOTER_TRAILER_LEN {
        return Err("footer trailer 길이 불일치".into());
    }
    if &trailer[24..28] != FOOTER_MAGIC {
        return Err("footer 매직(KEND) 불일치".into());
    }
    let index_offset = u64::from_le_bytes(trailer[0..8].try_into().unwrap());
    let index_len = u32::from_le_bytes(trailer[8..12].try_into().unwrap());
    let schema = u32::from_le_bytes(trailer[12..16].try_into().unwrap());
    let stored_crc = u32::from_le_bytes(trailer[16..20].try_into().unwrap());
    if crc32(&trailer[0..16]) != stored_crc {
        return Err("footer trailer 체크섬 불일치".into());
    }
    if schema != PACK_SCHEMA_VER {
        return Err(format!("footer 스키마 버전 불일치 ({schema})"));
    }
    let end = index_offset
        .checked_add(index_len as u64)
        .and_then(|x| x.checked_add(FOOTER_TRAILER_LEN as u64))
        .ok_or_else(|| "footer 범위 오버플로".to_string())?;
    if end != file_len {
        return Err(format!("footer 길이 불일치 ({end} != {file_len})"));
    }
    if index_offset < PACK_HDR_LEN as u64 {
        return Err("footer index_offset 범위 위반".into());
    }
    Ok((index_offset, index_len))
}

fn validate_index_entries(idx: &BucketIndex, records_end: u64) -> Result<(), String> {
    for (k, e) in &idx.live {
        if e.comp_len > MAX_COMP_RECORD_BYTES {
            return Err(format!("인덱스 항목 comp_len 범위 위반 ({k})"));
        }
        if e.offset < PACK_HDR_LEN as u64 {
            return Err(format!("인덱스 항목 offset 범위 위반 ({k})"));
        }
        let end = e
            .offset
            .checked_add(e.comp_len as u64)
            .ok_or_else(|| format!("인덱스 항목 offset 오버플로 ({k})"))?;
        if end > records_end {
            return Err(format!("인덱스 항목이 레코드 영역을 넘습니다 ({k})"));
        }
    }
    Ok(())
}

pub(crate) fn split_v3_file(bytes: &[u8]) -> Result<(Vec<u8>, BucketIndex), String> {
    let hdr = parse_v3_pack_header(bytes)?;
    let _ = hdr;
    if bytes.len() < PACK_HDR_LEN + FOOTER_TRAILER_LEN {
        return Err("KPK3 파일이 너무 짧습니다".into());
    }
    let tr = &bytes[bytes.len() - FOOTER_TRAILER_LEN..];
    let (index_offset, index_len) = parse_trailer(tr, bytes.len() as u64)?;
    let i0 = index_offset as usize;
    let i1 = i0 + index_len as usize;
    let idx = BucketIndex::decode(&bytes[i0..i1])
        .ok_or_else(|| "footer index 디코드 실패".to_string())?;
    validate_index_entries(&idx, index_offset)?;
    Ok((bytes[..i0].to_vec(), idx))
}

/// 파일에서 footer 로 인덱스만 골라 읽는다(전체 파일을 읽지 않는다).
fn read_v3_index_from_file(f: &mut File, file_len: u64) -> Result<BucketIndex, String> {
    if file_len < (PACK_HDR_LEN + FOOTER_TRAILER_LEN) as u64 {
        return Err("KPK3 파일이 너무 짧습니다".into());
    }
    let mut hdr = [0u8; PACK_HDR_LEN];
    f.seek(SeekFrom::Start(0)).map_err(|e| format!("pack 헤더 탐색 실패: {e}"))?;
    f.read_exact(&mut hdr).map_err(|e| format!("pack 헤더 읽기 실패: {e}"))?;
    parse_v3_pack_header(&hdr)?;
    let mut tr = [0u8; FOOTER_TRAILER_LEN];
    f.seek(SeekFrom::End(-(FOOTER_TRAILER_LEN as i64)))
        .map_err(|e| format!("footer 탐색 실패: {e}"))?;
    f.read_exact(&mut tr).map_err(|e| format!("footer 읽기 실패: {e}"))?;
    let (index_offset, index_len) = parse_trailer(&tr, file_len)?;
    let len_usize = usize::try_from(index_len).map_err(|_| "footer index 길이 초과".to_string())?;
    f.seek(SeekFrom::Start(index_offset))
        .map_err(|e| format!("footer index 탐색 실패: {e}"))?;
    let mut idx_bytes = vec![0u8; len_usize];
    f.read_exact(&mut idx_bytes).map_err(|e| format!("footer index 읽기 실패: {e}"))?;
    let idx = BucketIndex::decode(&idx_bytes).ok_or_else(|| "footer index 디코드 실패".to_string())?;
    validate_index_entries(&idx, index_offset)?;
    Ok(idx)
}

fn new_compressor(level: i32) -> Result<zstd::bulk::Compressor<'static>, String> {
    if level <= 0 {
        return Err(format!("zstd 압축 레벨은 양수 상수여야 합니다 ({level})"));
    }
    let mut c = zstd::bulk::Compressor::new(level)
        .map_err(|e| format!("zstd 압축기 초기화 실패: {e}"))?;
    // BLK-5: zstd 프레임 XXH64 체크섬을 켠다(헤더의 raw CRC32·SHA-256 검증과 별개로 프레임 무결성).
    c.set_parameter(zstd::zstd_safe::CParameter::ChecksumFlag(true))
        .map_err(|e| format!("zstd 체크섬 파라미터 설정 실패: {e}"))?;
    Ok(c)
}

struct EncodeTask {
    rec: usize,
    start: usize,
    end: usize,
}

struct RecMeta {
    key_sha: [u8; 32],
    raw_sha: [u8; 32],
    raw_checksum: u32,
    orig_len: usize,
    frame_count: u32,
}

/// 여러 레코드의 (레코드×고정청크)를 하나의 평탄 작업 목록으로 펼쳐 rayon 병렬 압축한다(BLK-5).
/// 각 프레임은 스레드별 `zstd::bulk::Compressor`(단일 스레드, 체크섬 켬)로 독립 압축하며,
/// 순서 보존 collect 후 레코드 순서·청크 순서대로 조립하므로 스레드 수와 무관하게 결정적이다.
fn encode_records_flat(
    items: &[(&str, &[u8])],
    level: i32,
    chunk_size: usize,
) -> Result<Vec<(Vec<u8>, u32, [u8; 32])>, String> {
    if level <= 0 {
        return Err(format!("zstd 압축 레벨은 양수 상수여야 합니다 ({level})"));
    }
    if chunk_size == 0 || chunk_size > MAX_ZSTD_CHUNK_SIZE {
        return Err(format!("잘못된 zstd 청크 크기: {chunk_size}"));
    }
    // 키·길이 검증(가벼움) 후 레코드별 해시·체크섬·프레임 메타를 병렬 계산한다(무변경 구간 재해싱 방지·평탄 병렬).
    let mut key_shas: Vec<[u8; 32]> = Vec::with_capacity(items.len());
    for (key_hex, raw) in items {
        if (raw.len() as u64) > MAX_DECOMP_RECORD_BYTES {
            return Err(format!("pack 원문 레코드 상한 초과: {} bytes", raw.len()));
        }
        key_shas.push(
            sha_hex_bytes(key_hex)
                .ok_or_else(|| format!("parse_pack: 유효하지 않은 64자 SHA-256 키입니다 ({key_hex:?})"))?,
        );
    }
    let meta_results: Vec<Result<RecMeta, String>> = items
        .par_iter()
        .enumerate()
        .map(|(i, (_, raw))| {
            let frame_count = if raw.is_empty() {
                1usize
            } else {
                raw.len().div_ceil(chunk_size)
            };
            let frame_count_u32 =
                u32::try_from(frame_count).map_err(|_| "zstd 프레임 수 초과".to_string())?;
            Ok(RecMeta {
                key_sha: key_shas[i],
                raw_sha: sha256_bytes(raw),
                raw_checksum: crc32(raw),
                orig_len: raw.len(),
                frame_count: frame_count_u32,
            })
        })
        .collect();
    let mut metas: Vec<RecMeta> = Vec::with_capacity(items.len());
    for m in meta_results {
        metas.push(m?);
    }
    let mut tasks: Vec<EncodeTask> = Vec::new();
    for (i, (_, raw)) in items.iter().enumerate() {
        if raw.is_empty() {
            tasks.push(EncodeTask { rec: i, start: 0, end: 0 });
        } else {
            for (ci, c) in raw.chunks(chunk_size).enumerate() {
                let start = ci * chunk_size;
                tasks.push(EncodeTask { rec: i, start, end: start + c.len() });
            }
        }
    }
    let comps: Vec<Result<Vec<u8>, String>> = tasks
        .par_iter()
        .map_init(
            || new_compressor(level),
            |comp, t| {
                let comp = match comp {
                    Ok(c) => c,
                    Err(e) => return Err(e.clone()),
                };
                let raw = &items[t.rec].1[t.start..t.end];
                comp.compress(raw).map_err(|e| format!("pack zstd 압축 실패: {e}"))
            },
        )
        .collect();
    let mut per_rec: Vec<Vec<Vec<u8>>> = metas.iter().map(|_| Vec::new()).collect();
    for (t, c) in tasks.iter().zip(comps) {
        per_rec[t.rec].push(c?);
    }
    let mut out: Vec<(Vec<u8>, u32, [u8; 32])> = Vec::with_capacity(items.len());
    for (meta, frames) in metas.iter().zip(per_rec) {
        if frames.len() != meta.frame_count as usize {
            return Err("zstd 프레임 조립 수 불일치".into());
        }
        let mut body_len: u64 = 0;
        for c in &frames {
            if c.len() as u64 > MAX_COMP_RECORD_BYTES as u64 {
                return Err(format!("pack 압축 청크 상한 초과: {} bytes", c.len()));
            }
            body_len = body_len
                .checked_add(4 + c.len() as u64)
                .ok_or_else(|| "pack 압축 레코드 길이 초과".to_string())?;
        }
        let rec_len_u64 = (REC_HDR_LEN as u64)
            .checked_add(body_len)
            .ok_or_else(|| "pack 압축 레코드 길이 초과".to_string())?;
        if rec_len_u64 > MAX_COMP_RECORD_BYTES as u64 {
            return Err(format!("pack 압축 레코드 상한 초과: {rec_len_u64} bytes"));
        }
        let rec_len = rec_len_u64 as u32;
        let mut rec = Vec::with_capacity(rec_len as usize);
        rec.push(CODEC_ZSTD);
        rec.push(level as i8 as u8);
        rec.push(0u8); // flags
        rec.push(PACK_SCHEMA_VER as u8);
        rec.extend_from_slice(&(chunk_size as u32).to_le_bytes());
        rec.extend_from_slice(&meta.frame_count.to_le_bytes());
        rec.extend_from_slice(&(meta.orig_len as u64).to_le_bytes());
        rec.extend_from_slice(&meta.raw_sha);
        rec.extend_from_slice(&meta.key_sha);
        rec.extend_from_slice(&meta.raw_checksum.to_le_bytes());
        rec.extend_from_slice(&(rec_len as u64).to_le_bytes());
        let hcrc = crc32(&rec);
        rec.extend_from_slice(&hcrc.to_le_bytes());
        debug_assert_eq!(rec.len(), REC_HDR_LEN);
        for c in &frames {
            rec.extend_from_slice(&(c.len() as u32).to_le_bytes());
        }
        for c in &frames {
            rec.extend_from_slice(c);
        }
        debug_assert_eq!(rec.len(), rec_len as usize);
        out.push((rec, rec_len, meta.raw_sha));
    }
    Ok(out)
}

#[cfg(test)]
fn encode_record_with_chunk_size(
    key_hex: &str,
    raw: &[u8],
    level: i32,
    chunk_size: usize,
) -> Result<(Vec<u8>, u32, [u8; 32]), String> {
    let mut v = encode_records_flat(&[(key_hex, raw)], level, chunk_size)?;
    Ok(v.pop().unwrap())
}

fn record_disk_len(kind: PackKind, entry: &IndexEntry) -> Option<usize> {
    if entry.comp_len > MAX_COMP_RECORD_BYTES {
        return None;
    }
    match kind {
        PackKind::LegacyDeflate => 5usize.checked_add(entry.comp_len as usize),
        PackKind::V3Zstd => Some(entry.comp_len as usize),
        PackKind::Unknown => None,
    }
}

fn decode_legacy_deflate_record(rec: &[u8], entry: &IndexEntry) -> Result<Vec<u8>, String> {
    if rec.len() != 5usize.checked_add(entry.comp_len as usize).unwrap_or(usize::MAX) {
        return Err("legacy 레코드 길이 불일치".into());
    }
    let codec = rec[0];
    let comp_len = u32::from_le_bytes(rec[1..5].try_into().unwrap());
    if comp_len != entry.comp_len {
        return Err("legacy 레코드 comp_len 불일치".into());
    }
    if codec != CODEC_DEFLATE {
        return Err(format!("legacy pack 에 미지원 코덱 {codec}"));
    }
    let dec = DeflateDecoder::new(&rec[5..]);
    let mut limited = dec.take(MAX_DECOMP_RECORD_BYTES + 1);
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|e| format!("deflate 해제 실패: {e}"))?;
    if out.len() as u64 > MAX_DECOMP_RECORD_BYTES {
        return Err("deflate 해제 길이 상한 초과".into());
    }
    if sha256_bytes(&out) != entry.raw_sha {
        return Err("해제 후 SHA-256 해시 불일치".into());
    }
    Ok(out)
}

/// KPK3 레코드를 해제하고 자기서술형 헤더(코덱·레벨·스키마·청크 크기·프레임 수·원본 길이·
/// 원본 SHA-256·키 SHA-256·체크섬·길이·헤더 CRC32)를 검증한 뒤, 청크별 경계와 전체 체크섬·
/// SHA-256 을 다시 계산해 대조한다.
fn decode_v3_record(
    rec: &[u8],
    key_sha: &[u8; 32],
    entry: &IndexEntry,
) -> Result<Vec<u8>, String> {
    if rec.len() != entry.comp_len as usize {
        return Err(format!(
            "레코드 길이가 인덱스와 다릅니다 ({} != {})",
            rec.len(),
            entry.comp_len
        ));
    }
    if rec.len() < REC_HDR_LEN {
        return Err(format!("레코드 헤더가 짧습니다 ({} bytes)", rec.len()));
    }
    let codec = rec[0];
    if codec != CODEC_ZSTD {
        return Err(format!("레코드 코덱 불일치/미지원: {codec}"));
    }
    let _level = rec[1] as i8 as i32; // 자기서술 메타
    if rec[2] != 0 {
        return Err(format!("레코드 플래그 미지원: {}", rec[2]));
    }
    if rec[3] as u32 != PACK_SCHEMA_VER {
        return Err(format!("레코드 스키마 버전 불일치: {}", rec[3]));
    }
    let chunk_size = u32::from_le_bytes(rec[4..8].try_into().unwrap()) as usize;
    let frame_count = u32::from_le_bytes(rec[8..12].try_into().unwrap()) as usize;
    let orig_len = u64::from_le_bytes(rec[12..20].try_into().unwrap());
    let mut raw_sha = [0u8; 32];
    raw_sha.copy_from_slice(&rec[20..52]);
    let mut hdr_key_sha = [0u8; 32];
    hdr_key_sha.copy_from_slice(&rec[52..84]);
    let raw_checksum = u32::from_le_bytes(rec[84..88].try_into().unwrap());
    let rec_len_hdr = u64::from_le_bytes(rec[88..96].try_into().unwrap());
    let stored_crc = u32::from_le_bytes(rec[96..100].try_into().unwrap());
    if crc32(&rec[0..96]) != stored_crc {
        return Err("레코드 헤더 체크섬 불일치".into());
    }
    if raw_sha != entry.raw_sha {
        return Err("레코드 원본 해시가 인덱스와 다릅니다".into());
    }
    if hdr_key_sha != *key_sha {
        return Err("레코드 키 해시가 요청 키와 다릅니다".into());
    }
    if rec_len_hdr != entry.comp_len as u64 || rec_len_hdr != rec.len() as u64 {
        return Err("레코드 길이 헤더가 실제/인덱스와 다릅니다".into());
    }
    if chunk_size == 0 || chunk_size > MAX_ZSTD_CHUNK_SIZE {
        return Err(format!("레코드 청크 크기 범위 위반: {chunk_size}"));
    }
    if frame_count == 0 {
        return Err("레코드 프레임 수가 0 입니다".into());
    }
    if orig_len > MAX_DECOMP_RECORD_BYTES {
        return Err("원본 길이 상한 초과".into());
    }
    // raw_len·청크 수 정합성을 할당 전에 먼저 검증한다(BLK-6 OOM 방지).
    let expected_frames: u64 = if orig_len == 0 {
        1
    } else {
        orig_len.div_ceil(chunk_size as u64)
    };
    if expected_frames != frame_count as u64 {
        return Err(format!(
            "원본 길이와 프레임 수 불일치 ({orig_len} bytes / {chunk_size} chunk != {frame_count} frames)"
        ));
    }
    let table_len = frame_count
        .checked_mul(4)
        .ok_or_else(|| "청크 표 크기 초과".to_string())?;
    let table_end = REC_HDR_LEN
        .checked_add(table_len)
        .ok_or_else(|| "청크 표 오프셋 초과".to_string())?;
    if table_end > rec.len() {
        return Err("청크 표가 레코드 경계를 넘습니다".into());
    }
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(frame_count);
    let mut pos = table_end;
    for i in 0..frame_count {
        let at = REC_HDR_LEN + i * 4;
        let clen = u32::from_le_bytes(rec[at..at + 4].try_into().unwrap()) as usize;
        if clen == 0 || clen > MAX_COMP_RECORD_BYTES as usize {
            return Err(format!("청크 압축 길이 범위 위반 (frame {i})"));
        }
        let end = pos
            .checked_add(clen)
            .ok_or_else(|| "청크 오프셋 초과".to_string())?;
        if end > rec.len() {
            return Err(format!("청크 데이터 절단 (frame {i})"));
        }
        spans.push((pos, end));
        pos = end;
    }
    if pos != rec.len() {
        return Err("레코드 뒤 잉여 바이트가 있습니다".into());
    }
    // orig_len 상한은 위에서 확인했고, 할당은 작은 초기 용량에서 시작해 청크마다 상한 검증하며 자란다.
    let mut out: Vec<u8> = Vec::with_capacity(
        usize::try_from(orig_len)
            .unwrap_or(0)
            .min(16 * 1024 * 1024),
    );
    for (i, &(s, e)) in spans.iter().enumerate() {
        let frame = &rec[s..e];
        if frame.len() < 4 || frame[0..4] != ZSTD_FRAME_MAGIC {
            return Err(format!("zstd 프레임 매직 불일치 (frame {i})"));
        }
        let mut dec = zstd::stream::read::Decoder::new(frame)
            .map_err(|x| format!("zstd 디코더 초기화 실패 (frame {i}): {x}"))?;
        dec.window_log_max(ZSTD_WINDOW_LOG_MAX)
            .map_err(|x| format!("zstd 윈도 상한 설정 실패 (frame {i}): {x}"))?;
        let mut limited = dec.take(chunk_size as u64 + 1);
        let mut chunk_out = Vec::new();
        limited
            .read_to_end(&mut chunk_out)
            .map_err(|x| format!("zstd 해제 실패 (frame {i}): {x}"))?;
        let is_last = i + 1 == frame_count;
        let expected_len = if orig_len == 0 {
            0usize
        } else if is_last {
            let before = (frame_count as u64 - 1)
                .checked_mul(chunk_size as u64)
                .ok_or_else(|| "원본 길이 계산 초과".to_string())?;
            (orig_len - before) as usize
        } else {
            chunk_size
        };
        if chunk_out.len() != expected_len {
            return Err(format!(
                "청크 경계 불일치 (frame {i}: {} != {expected_len})",
                chunk_out.len()
            ));
        }
        if (out.len() as u64).saturating_add(chunk_out.len() as u64) > MAX_DECOMP_RECORD_BYTES {
            return Err("해제 누적 길이 상한 초과".into());
        }
        out.extend_from_slice(&chunk_out);
    }
    if out.len() as u64 != orig_len {
        return Err("해제 후 원본 길이 불일치".into());
    }
    if crc32(&out) != raw_checksum {
        return Err("해제 후 체크섬 불일치".into());
    }
    if sha256_bytes(&out) != raw_sha {
        return Err("해제 후 SHA-256 해시 불일치".into());
    }
    Ok(out)
}

fn decode_record(
    rec: &[u8],
    kind: PackKind,
    key_sha: &[u8; 32],
    entry: &IndexEntry,
) -> Result<Vec<u8>, String> {
    match kind {
        PackKind::LegacyDeflate => decode_legacy_deflate_record(rec, entry),
        PackKind::V3Zstd => decode_v3_record(rec, key_sha, entry),
        PackKind::Unknown => Err("pack 매직 불일치".into()),
    }
}

fn decode_entry_from_blob(
    blob: &[u8],
    kind: PackKind,
    key_sha: &[u8; 32],
    entry: &IndexEntry,
) -> Option<Vec<u8>> {
    if kind == PackKind::Unknown {
        return None;
    }
    if kind == PackKind::V3Zstd && parse_v3_pack_header(blob).is_err() {
        return None;
    }
    let len = record_disk_len(kind, entry)?;
    let start = usize::try_from(entry.offset).ok()?;
    let min_off = if kind == PackKind::LegacyDeflate { 4 } else { PACK_HDR_LEN };
    if start < min_off {
        return None;
    }
    let end = start.checked_add(len)?;
    if end > blob.len() {
        return None;
    }
    decode_record(&blob[start..end], kind, key_sha, entry).ok()
}

fn record_is_valid_in_blob(
    blob: &[u8],
    kind: PackKind,
    key_hex: &str,
    entry: &IndexEntry,
) -> bool {
    let Some(key_sha) = sha_hex_bytes(key_hex) else {
        return false;
    };
    if kind == PackKind::V3Zstd
        && entry
            .offset
            .checked_add(entry.comp_len as u64)
            .map(|e| e > blob.len() as u64)
            .unwrap_or(true)
    {
        return false;
    }
    decode_entry_from_blob(blob, kind, &key_sha, entry).is_some()
}

fn compact_bucket_bytes_v3(old_blob: &[u8], old_idx: &BucketIndex) -> (Vec<u8>, BucketIndex) {
    let mut new_blob = default_pack_header();
    let mut new_live = BTreeMap::new();
    for (sha, ent) in &old_idx.live {
        if !record_is_valid_in_blob(old_blob, PackKind::V3Zstd, sha, ent) {
            continue;
        }
        let start = ent.offset as usize;
        let rec_len = ent.comp_len as usize;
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

/// footer(`KIX2`/`KEND`)가 절단·손상돼 `split_v3_file` 이 실패한 KPK3 버킷에서도
/// 앞쪽 자기서술형 레코드 헤더(`REC_HDR_LEN` + 헤더 CRC32 + 해제 후 원본 CRC32/SHA-256)를
/// 선형 스캔해 온전한 형제 레코드를 모두 건진다(BLK-7 / #412 BLK-3).
fn salvage_v3_records_linear(bucket: u8, bytes: &[u8]) -> Option<BTreeMap<String, Vec<u8>>> {
    parse_v3_pack_header(bytes).ok()?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = BTreeMap::new();
    let mut pos = PACK_HDR_LEN;
    while let Some(hdr_end) = pos.checked_add(REC_HDR_LEN) {
        if hdr_end > bytes.len() {
            break;
        }
        let hdr = &bytes[pos..hdr_end];
        if hdr[0] != CODEC_ZSTD || hdr[2] != 0 || hdr[3] as u32 != PACK_SCHEMA_VER {
            break;
        }
        let stored_crc = u32::from_le_bytes(hdr[96..100].try_into().ok()?);
        if crc32(&hdr[0..96]) != stored_crc {
            break;
        }
        let rec_len_u64 = u64::from_le_bytes(hdr[88..96].try_into().ok()?);
        if rec_len_u64 < REC_HDR_LEN as u64 || rec_len_u64 > MAX_COMP_RECORD_BYTES as u64 {
            break;
        }
        let rec_len = rec_len_u64 as usize;
        let Some(rec_end) = pos.checked_add(rec_len) else {
            break;
        };
        if rec_end > bytes.len() {
            break;
        }
        let mut raw_sha = [0u8; 32];
        raw_sha.copy_from_slice(&hdr[20..52]);
        let mut key_sha = [0u8; 32];
        key_sha.copy_from_slice(&hdr[52..84]);
        let mut key_hex = String::with_capacity(64);
        for &b in &key_sha {
            key_hex.push(HEX[(b >> 4) as usize] as char);
            key_hex.push(HEX[(b & 0x0f) as usize] as char);
        }
        if bucket_of_sha(&key_hex) == Some(bucket) {
            let ent = IndexEntry {
                offset: pos as u64,
                comp_len: rec_len as u32,
                raw_sha,
            };
            if let Ok(raw) = decode_v3_record(&bytes[pos..rec_end], &key_sha, &ent) {
                out.insert(key_hex, raw);
            }
        }
        // 헤더 CRC32 와 길이 경계가 검증됐으므로 개별 레코드 페이로드만 손상됐더라도
        // 뒤따르는 온전한 형제 레코드까지 계속 건진다.
        pos = rec_end;
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 레코드 목록(키→원문 바이트)을 키 오름차순 정준 배치로 정렬·중복제거해 KPK3 레코드 영역과 인덱스로 만든다.
/// 입력 배치의 전달 순서(역순·해시맵 순회·다중 flush·재개)와 무관하게 항상 바이트 동일한 0-Diff 레이아웃을 보장한다.
fn build_bucket_v3(items: &[(String, Vec<u8>)]) -> Result<(Vec<u8>, BucketIndex), String> {
    let mut canonical: BTreeMap<&str, &[u8]> = BTreeMap::new();
    for (k, v) in items {
        canonical.insert(k.as_str(), v.as_slice());
    }
    let inputs: Vec<(&str, &[u8])> = canonical.into_iter().collect();
    let encs = encode_records_flat(&inputs, ZSTD_LEVEL, ZSTD_CHUNK_SIZE)?;
    let mut blob = default_pack_header();
    let mut idx = BucketIndex::default();
    for ((key, _), (rec, rec_len, raw_sha)) in inputs.iter().zip(encs) {
        let offset = blob.len() as u64;
        blob.extend_from_slice(&rec);
        idx.live.insert((*key).to_string(), IndexEntry { offset, comp_len: rec_len, raw_sha });
        idx.total_records += 1;
    }
    Ok((blob, idx))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ManifestBucket {
    file_sha256: String,
}

/// Pack 디렉터리 이름에서 기대 의미 버전(16자리 소문자 16진수)을 도출한다.
/// `parse_ctx_v_<ctx_ver>` · `parse_raw_v_<pver>` · `parse_raw_doc_<doc16>_v_<pver>`
/// 규격 디렉터리만 버전 바인딩 대상이며, 그 밖의 이름(테스트 임시 디렉터리 등)은 `None` 이다.
fn expected_pack_semantic_ver(root: &Path) -> Option<String> {
    fn is_lower_hex16(s: &str) -> bool {
        s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }
    let name = root.file_name()?.to_str()?;
    if let Some(v) = name.strip_prefix("parse_ctx_v_") {
        return is_lower_hex16(v).then(|| v.to_string());
    }
    if let Some(v) = name.strip_prefix("parse_raw_v_") {
        return is_lower_hex16(v).then(|| v.to_string());
    }
    if let Some(rest) = name.strip_prefix("parse_raw_doc_") {
        if let Some((doc, v)) = rest.split_once("_v_") {
            if is_lower_hex16(doc) && is_lower_hex16(v) {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// 매니페스트 상태 판정.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ManifestState {
    /// 비버전 이름 디렉터리에서의 파일 부재·읽기 실패·JSON 손상·스키마 불일치. 크래시 복구 salvage 대상.
    /// 버전 규격 디렉터리에서는 이 상태를 쓰지 않고 모두 `Foreign` 으로 판정한다(#1104).
    MissingOrCorrupt,
    /// 스키마·의미 버전이 기대와 일치한다.
    Valid,
    /// 파싱은 되지만 의미 버전(또는 버전 디렉터리의 옛 스키마)이 기대와 다르다.
    /// 다른 의미 버전의 기록이므로 읽기에서 제외하고 절대 salvage 하지 않는다.
    Foreign,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PackManifest {
    #[serde(default)]
    schema: u32,
    /// 이 Pack 디렉터리의 AST 의미 버전(디렉터리 이름의 16자리 소문자 16진수 토큰).
    /// 의미 버전을 모르는 임의 이름 디렉터리(테스트 등)에서는 빈 문자열이다.
    #[serde(default)]
    semantic_ver: String,
    #[serde(default)]
    buckets: BTreeMap<String, ManifestBucket>,
}

impl PackManifest {
    fn new(semantic_ver: String) -> Self {
        Self { schema: MANIFEST_SCHEMA, semantic_ver, buckets: BTreeMap::new() }
    }

    fn encode(&self) -> Result<Vec<u8>, String> {
        let mut b = serde_json::to_vec(self).map_err(|e| format!("pack 매니페스트 직렬화 실패: {e}"))?;
        b.push(b'\n');
        Ok(b)
    }
}

/// 256-버킷 영속 AST Pack 스토어 (단일 빌드 프로세스 배타 잠금 전제, 버킷별 인덱스 메모리 캐싱).
pub struct ParsePackStore {
    root: PathBuf,
    read_only: bool,
    /// 버전 규격 디렉터리 이름에서 도출한 기대 의미 버전(토큰). 임의 이름이면 `None`.
    expected_semantic_ver: Option<String>,
    idx_cache: Mutex<HashMap<u8, Arc<BucketIndex>>>,
    /// `idx_cache` 엔트리가 결박된, 실제 파일 바이트 전체 SHA-256 검증을 통과한 버킷 `file_sha256`(#1104).
    /// 오직 검증된 경로만 기록한다: `open_attested_v3_bucket` 은 해시 일치 확인 후, `write_bucket_file` 은
    /// 방금 계산·기록한 파일 해시로, `put_bucket` 은 매니페스트 해시와 실제 바이트 일치(`committed`)를
    /// 확인한 뒤 pending-empty 일 때만 기록한다. `put_bucket` 의 `verified_cache` 적중 단축 역시
    /// `idx_sha_cache[bucket] == mb.file_sha256` 가 일치할 때만 `idx_cache` 를 신뢰한다(다른 라이터 갱신 후
    /// `get` 으로 `idx_cache` 가 v2 로 바뀐 뒤 v1 바이트·mtime 이 복원되는 flip-back 과소무효화 방지).
    /// `load_index_strict`·`load_index`·`contains_live_bounded` 같은 구조·경계 확인 경로는 절대
    /// 기록하지 않으며(비버전 `load_index` 가 미검증 인덱스를 적재할 때는 기존 `idx_sha_cache` 결박을 지운다),
    /// 매니페스트의 기대 해시가 바뀌거나 검증이 실패하면 함께 무효화되어 옛 인덱스를 절대 재사용하지 않는다.
    idx_sha_cache: Mutex<HashMap<u8, String>>,
    /// 이미 파일 전체 SHA-256 과 매니페스트 일치가 확인된 버킷의 `(파일 길이, mtime_ns, file_sha256, 해제 검증된 키 집합)`.
    /// 동일 프로세스 안의 반복 `put_batch` 에서만 쓰며, 적중 시에도 `put_bucket` 이 실제 파일 바이트 SHA-256 을
    /// 다시 계산해 대조한 뒤에만 압축 해제를 건너뛴다(#1061).
    /// 파일 바이트 SHA-256 을 직접 검증하는 경로는 `get`(버전 규격은 `open_attested_v3_bucket`),
    /// `put_bucket`(committed 판정·검증 캐시 재대조), 버전 규격 `compact_bucket` 뿐이다. 이들은 Windows 비-Unix
    /// 메타 공백이나 Linux coarse clock 동일 틱 제자리 덮어쓰기+`set_modified` 지문 충돌에 의존하지 않는다.
    /// 반면 `load_index_strict`·`load_index`·`contains_live_bounded` 는 버킷 전체 해시 없이 구조·경계만
    /// 확인하며(버전 규격에서도 `idx_cache`/`idx_sha_cache` 를 채우지 않는다) attestation 을 보장하지 않는다
    /// (#1104, 과소무효화 0 > 재개 가능성 > 속도).
    verified_cache: Mutex<HashMap<u8, (u64, u128, String, HashSet<String>)>>,
    /// 유효한 `_manifest.json` 의 원시 바이트(`fs::read`) → 파싱 결과 캐시(#1104).
    /// 메타데이터 지문(`stat`)에 의존하지 않고 매번 읽은 원시 바이트가 완전히 같을 때만 `serde_json` 재파싱을 생략한다.
    manifest_cache: Mutex<Option<(Vec<u8>, PackManifest)>>,
    /// INV-07 등급별 동기화 실측 카운터(#1163).
    sync_stats: Mutex<SyncStats>,
}

#[derive(Default)]
struct ManifestBatchUpdates {
    dirty: BTreeMap<String, ManifestBucket>,
}

impl ParsePackStore {
    #[allow(dead_code)]
    pub fn new(root: PathBuf) -> Self {
        Self::new_with_mode(root, false)
    }

    pub fn new_with_mode(root: PathBuf, read_only: bool) -> Self {
        let expected_semantic_ver = expected_pack_semantic_ver(&root);
        Self {
            root,
            read_only,
            expected_semantic_ver,
            idx_cache: Mutex::new(HashMap::new()),
            idx_sha_cache: Mutex::new(HashMap::new()),
            verified_cache: Mutex::new(HashMap::new()),
            manifest_cache: Mutex::new(None),
            sync_stats: Mutex::new(SyncStats::default()),
        }
    }

    #[allow(dead_code)]
    pub fn root_dir(&self) -> &Path {
        &self.root
    }

    /// 이 스토어 인스턴스가 수행한 INV-07 동기화 등급별 횟수 스냅샷(#1163 실측).
    pub fn sync_stats(&self) -> SyncStats {
        self.sync_stats.lock().map(|g| *g).unwrap_or_default()
    }

    fn record_sync<F: FnOnce(&mut SyncStats)>(&self, f: F) {
        if let Ok(mut g) = self.sync_stats.lock() {
            f(&mut g);
        }
    }

    /// 등급 A 원자 커밋(INV-07): create_new tmp -> write -> 파일 sync_all -> close ->
    /// rename -> 부모 디렉터리 sync_all. `_manifest.json` 전용이며 어느 단계 실패도
    /// 침묵 통과하지 않는다.
    fn atomic_write_tier_a(&self, dst: &Path, bytes: &[u8]) -> Result<(), String> {
        let (tmp, mut f) = create_unique_tmp_file(dst)?;
        let res = (|| -> Result<(), String> {
            f.write_all(bytes)
                .map_err(|e| format!("pack 임시 파일 쓰기 실패 ({}): {e}", tmp.display()))?;
            f.flush()
                .map_err(|e| format!("pack 임시 파일 flush 실패 ({}): {e}", tmp.display()))?;
            f.sync_all()
                .map_err(|e| format!("pack 임시 파일 sync 실패 ({}): {e}", tmp.display()))?;
            self.record_sync(|st| st.file_sync_all += 1);
            drop(f);
            fs::rename(&tmp, dst)
                .map_err(|e| format!("pack 원자적 교체 실패 ({}): {e}", dst.display()))?;
            let parent = dst.parent().filter(|p| !p.as_os_str().is_empty());
            if let Some(parent) = parent {
                if sync_dir_strict(parent)? {
                    self.record_sync(|st| st.dir_sync_all += 1);
                }
            }
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    /// 등급 C 버킷 쓰기(INV-07, #1163): create_new tmp -> write -> flush -> close ->
    /// rename 만 수행하고 파일·디렉터리 sync 는 하지 않는다. 내구성은 뒤이은
    /// `tier_c_barrier`(syncfs + 디렉터리 sync_all)와 등급 A 매니페스트 커밋이
    /// 보장하며, 장벽·커밋 전 크래시 시 버킷은 매니페스트 해시와 불일치해
    /// 재개 경로에서 재빌드된다(과소무효화 0 > 재개 > 속도).
    fn atomic_write_tier_c(&self, dst: &Path, bytes: &[u8]) -> Result<(), String> {
        let (tmp, mut f) = create_unique_tmp_file(dst)?;
        let res = (|| -> Result<(), String> {
            f.write_all(bytes)
                .map_err(|e| format!("pack 임시 파일 쓰기 실패 ({}): {e}", tmp.display()))?;
            f.flush()
                .map_err(|e| format!("pack 임시 파일 flush 실패 ({}): {e}", tmp.display()))?;
            drop(f);
            fs::rename(&tmp, dst)
                .map_err(|e| format!("pack 원자적 교체 실패 ({}): {e}", dst.display()))?;
            self.record_sync(|st| st.tier_c_bucket_writes += 1);
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    /// 더티 버킷 맵의 키(`00`..`ff`, 2자리 소문자 16진수)를 검증해 등급 C 장벽 대상
    /// 버킷 파일 경로 목록을 수집한다. 비정규 키나 개수 불일치가 있으면 오류를 반환해
    /// 매니페스트 커밋을 중단한다(fail-closed, INV-07).
    fn collect_dirty_bucket_paths(
        &self,
        dirty: &BTreeMap<String, ManifestBucket>,
    ) -> Result<Vec<PathBuf>, String> {
        let mut paths = Vec::with_capacity(dirty.len());
        for k in dirty.keys() {
            if k.len() != 2 || !k.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return Err(format!(
                    "pack 더티 버킷 키 형식 오류 (`{k}`: 2자리 소문자 16진수 필요) — 매니페스트 커밋을 중단합니다"
                ));
            }
            let b = u8::from_str_radix(k, 16).map_err(|e| {
                format!("pack 더티 버킷 키 파싱 실패 (`{k}`): {e} — 매니페스트 커밋을 중단합니다")
            })?;
            paths.push(self.bucket_path(b));
        }
        if paths.len() != dirty.len() {
            return Err(
                "pack 더티 버킷 경로 수집 개수 불일치 — 매니페스트 커밋을 중단합니다".to_string(),
            );
        }
        Ok(paths)
    }

    /// 등급 C 배치 장벽(INV-07, #1163): 전체 버킷 rename 완료 후, 등급 A 매니페스트
    /// 커밋 전에 Linux `syncfs` + 부모 디렉터리 `sync_all` 을 수행한다.
    /// syncfs 오류(미지원 파일시스템·비-Linux 포함) 시 버킷 파일별 `sync_all`
    /// 폴백으로 내구성을 회복하고, 폴백까지 실패하면 오류를 반환해 매니페스트
    /// 커밋을 막는다(fail-closed). 버킷 수가 늘어도 장벽 sync 횟수는 상수다.
    fn tier_c_barrier(&self, bucket_paths: &[PathBuf]) -> Result<(), String> {
        if bucket_paths.is_empty() {
            return Err(
                "pack 등급 C 장벽 대상 버킷 목록이 비어 있어 매니페스트 커밋을 중단합니다"
                    .to_string(),
            );
        }
        match syncfs_dir(&self.root) {
            Ok(()) => {
                self.record_sync(|st| st.syncfs_calls += 1);
            }
            Err(e) => {
                self.record_sync(|st| {
                    st.syncfs_calls += 1;
                    st.syncfs_fallbacks += 1;
                });
                eprintln!(
                    "[주의] parse_pack syncfs 장벽 실패 ({}): {e} — 버킷 파일별 sync 폴백으로 전환합니다",
                    self.root.display()
                );
                for path in bucket_paths {
                    #[cfg(test)]
                    if syncfs_inject() == Some(SyncfsInject::FailAllBarrierSyncs) {
                        return Err(
                            "pack syncfs 장벽과 파일별 sync 폴백이 모두 실패해 매니페스트 커밋을 중단합니다"
                                .to_string(),
                        );
                    }
                    let f = open_bucket_for_barrier_sync(path).map_err(|err| {
                        format!("pack 버킷 쓰기 가능 열기 실패 ({}): {err}", path.display())
                    })?;
                    f.sync_all().map_err(|err| {
                        format!("pack 버킷 sync 폴백 실패 ({}): {err}", path.display())
                    })?;
                    self.record_sync(|st| st.file_sync_all += 1);
                }
            }
        }
        if sync_dir_strict(&self.root)? {
            self.record_sync(|st| st.dir_sync_all += 1);
        }
        Ok(())
    }

    fn bucket_path(&self, bucket: u8) -> PathBuf {
        self.root.join(bucket_filename(bucket))
    }

    fn index_path(&self, bucket: u8) -> PathBuf {
        self.root.join(format!("b{bucket:02x}.idx"))
    }

    fn manifest_path(&self) -> PathBuf {
        self.root.join(MANIFEST_FILE)
    }

    fn fresh_manifest(&self) -> PackManifest {
        PackManifest::new(self.expected_semantic_ver.clone().unwrap_or_default())
    }

    fn has_any_bucket_files(&self) -> bool {
        let Ok(rd) = fs::read_dir(&self.root) else { return false };
        rd.flatten().any(|ent| {
            ent.file_name()
                .to_str()
                .is_some_and(|name| is_bucket_or_index_file_name(name))
        })
    }

    fn clear_manifest_cache(&self) {
        if let Ok(mut g) = self.manifest_cache.lock() {
            *g = None;
        }
    }

    fn cache_valid_manifest(&self, raw_bytes: Vec<u8>, m: &PackManifest) {
        if let Ok(mut g) = self.manifest_cache.lock() {
            *g = Some((raw_bytes, m.clone()));
        }
    }

    fn evict_bucket_caches(&self, bucket: u8) {
        if let Ok(mut guard) = self.idx_cache.lock() {
            guard.remove(&bucket);
        }
        if let Ok(mut guard) = self.idx_sha_cache.lock() {
            guard.remove(&bucket);
        }
        if let Ok(mut guard) = self.verified_cache.lock() {
            guard.remove(&bucket);
        }
    }

    /// 매니페스트를 읽어 스키마·의미 버전을 판정한다.
    /// 버전 규격 디렉터리에서는 매니페스트 부재·손상도 "의미 버전을 확인할 수 없는 외부 Pack"
    /// (`Foreign`)으로 판정하여 조회·salvage 를 모두 금지한다(#1104). 다만 버킷 파일이 하나도 없는
    /// 빈/신규 디렉터리는 빈 상태(`MissingOrCorrupt`, salvage 대상 없음)로 조용히 처리한다.
    /// 비버전 이름 디렉터리만 기존 크래시 복구 salvage 를 위해 `MissingOrCorrupt` 를 돌려준다.
    /// 유효 매니페스트는 실제 읽은 원시 바이트가 이전과 완전히 같을 때만 JSON 재파싱을 생략한다(메타 신뢰 확장 0).
    fn manifest_state(&self) -> (ManifestState, PackManifest) {
        let p = self.manifest_path();
        let versioned = self.expected_semantic_ver.is_some();
        let versioned_unattested = |reason: &str| -> (ManifestState, PackManifest) {
            self.clear_manifest_cache();
            if !self.has_any_bucket_files() {
                return (ManifestState::MissingOrCorrupt, PackManifest::default());
            }
            eprintln!(
                "[주의] parse_pack 매니페스트 {reason} ({}): 의미 버전을 확인할 수 없어 다른 의미 버전 Pack 으로 간주해 폐기합니다",
                p.display()
            );
            (ManifestState::Foreign, PackManifest::default())
        };
        let bytes = match fs::read(&p) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if versioned {
                    return versioned_unattested("부재");
                }
                self.clear_manifest_cache();
                return (ManifestState::MissingOrCorrupt, PackManifest::default());
            }
            Err(e) => {
                if versioned {
                    return versioned_unattested(&format!("읽기 실패: {e}"));
                }
                self.clear_manifest_cache();
                eprintln!("[주의] parse_pack 매니페스트 읽기 실패 ({}): {e} — 완료 버킷으로 인정하지 않습니다", p.display());
                return (ManifestState::MissingOrCorrupt, PackManifest::default());
            }
        };
        if let Ok(g) = self.manifest_cache.lock() {
            if let Some((cached_raw, cached_manifest)) = g.as_ref() {
                if cached_raw.as_slice() == bytes.as_slice() {
                    return (ManifestState::Valid, cached_manifest.clone());
                }
            }
        }
        match serde_json::from_slice::<PackManifest>(&bytes) {
            Ok(m) if m.schema != MANIFEST_SCHEMA => {
                self.clear_manifest_cache();
                if versioned {
                    eprintln!(
                        "[주의] parse_pack 매니페스트 스키마 구버전 ({}: {}) — 다른 의미 버전 Pack 으로 간주해 폐기합니다",
                        p.display(), m.schema
                    );
                    (ManifestState::Foreign, PackManifest::default())
                } else {
                    eprintln!("[주의] parse_pack 매니페스트 스키마 불일치 ({}: {}) — 완료 버킷으로 인정하지 않습니다", p.display(), m.schema);
                    (ManifestState::MissingOrCorrupt, PackManifest::default())
                }
            }
            Ok(m) => match &self.expected_semantic_ver {
                Some(expected) if &m.semantic_ver != expected => {
                    self.clear_manifest_cache();
                    eprintln!(
                        "[주의] parse_pack 매니페스트 의미 버전 불일치 ({}: {:?} != {:?}) — 다른 버전 Pack 을 사용하지 않습니다",
                        p.display(), m.semantic_ver, expected
                    );
                    (ManifestState::Foreign, PackManifest::default())
                }
                _ => {
                    self.cache_valid_manifest(bytes, &m);
                    (ManifestState::Valid, m)
                }
            },
            Err(e) => {
                if versioned {
                    versioned_unattested(&format!("손상: {e}"))
                } else {
                    self.clear_manifest_cache();
                    eprintln!("[주의] parse_pack 매니페스트 손상 ({}): {e} — 완료 버킷으로 인정하지 않습니다", p.display());
                    (ManifestState::MissingOrCorrupt, PackManifest::default())
                }
            }
        }
    }

    /// 다른 의미 버전의 Pack 으로 판명된 디렉터리의 버킷 파일을 제거한다.
    /// `_manifest.json` 은 새 매니페스트로 원자 교체될 때까지 외부 버전 표식으로 남겨 둔다.
    fn purge_foreign_buckets(&self) {
        let rd = match fs::read_dir(&self.root) {
            Ok(rd) => rd,
            Err(_) => return,
        };
        for ent in rd.flatten() {
            let p = ent.path();
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else { continue };
            if is_bucket_or_index_file_name(name) {
                let _ = fs::remove_file(&p);
            }
        }
        if let Ok(mut g) = self.idx_cache.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.idx_sha_cache.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.verified_cache.lock() {
            g.clear();
        }
        self.clear_manifest_cache();
    }

    fn commit_manifest_updates(
        &self,
        updates: &BTreeMap<String, ManifestBucket>,
    ) -> Result<(), String> {
        if updates.is_empty() {
            return Ok(());
        }
        // 디스크의 현재 매니페스트를 다시 읽어 병합한다. 스냅샷으로 덮으면 다른
        // 프로세스/배치가 완료한 버킷 기록이 증발한다.
        let (state, mut disk) = self.manifest_state();
        let mp = self.manifest_path();
        if state != ManifestState::Valid {
            // 손상·구버전·외부 의미 버전 매니페스트를 덮기 전에 증거로 보존한다.
            if let Ok(existing) = fs::read(&mp) {
                let aside = mp.with_extension(format!("json.stale-{}", &sha256_hex(&existing)[..12]));
                let _ = fs::rename(&mp, &aside);
                eprintln!("[주의] 유효하지 않은 parse_pack 매니페스트를 {} 로 보존하고 재작성합니다", aside.display());
            }
            disk = self.fresh_manifest();
        } else {
            disk.schema = MANIFEST_SCHEMA;
            if let Some(expected) = &self.expected_semantic_ver {
                disk.semantic_ver = expected.clone();
            }
        }
        for (k, v) in updates {
            disk.buckets.insert(k.clone(), v.clone());
        }
        let bytes = disk.encode()?;
        self.clear_manifest_cache();
        self.atomic_write_tier_a(&mp, &bytes)?;
        self.cache_valid_manifest(bytes, &disk);
        Ok(())
    }

    fn load_legacy_index_from_disk(&self, bucket: u8) -> Option<BucketIndex> {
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
                // 조회 경로는 파일을 지우지 않는다. put 재빌드 salvage 기회를 보존한다.
                eprintln!("[주의] parse_pack 인덱스 포맷 손상 ({}) — 보존하고 미스로 처리합니다", p.display());
                None
            }
        }
    }

    /// 버전 규격 디렉터리에서 매니페스트 유효성·버킷 등재·정준 64자 소문자 `file_sha256` 를 확인하고,
    /// 단일 열린 `File` 핸들에 대해 전체 스트리밍 SHA-256 일치와 KPK3 헤더를 검증한 뒤 해시에 결박된
    /// `BucketIndex` 를 돌려준다(#1104).
    /// - 메타데이터(`mtime`/`ctime`/`ino`) 메모로 해시를 건너뛰지 않으므로 Windows(`not(unix)`)나
    ///   Linux coarse clock 동일 틱 제자리 덮어쓰기+`set_modified` 교체도 100% 탐지한다.
    /// - 매니페스트 읽기 1회(원시 바이트 동일 시 JSON 재파싱 0회) + 버킷 `open` 1회 + 스트리밍 해시 1회로
    ///   인덱스 조회와 `get` 레코드 읽기를 같은 파일 디스크립터에서 처리해 이중 열기·TOCTOU 를 없앤다.
    fn open_attested_v3_bucket(&self, bucket: u8) -> Option<(File, u64, Arc<BucketIndex>)> {
        let (st, m) = self.manifest_state();
        if st != ManifestState::Valid {
            self.evict_bucket_caches(bucket);
            return None;
        }
        let Some(mb) = m.buckets.get(&format!("{bucket:02x}")) else {
            self.evict_bucket_caches(bucket);
            return None;
        };
        let expected_sha = mb.file_sha256.as_str();
        if !is_canonical_lower_sha64(expected_sha) {
            self.quarantine_corrupt_bucket(
                bucket,
                &format!("매니페스트 file_sha256 형식 불일치 ({expected_sha:?})"),
            );
            return None;
        }
        let bpath = self.bucket_path(bucket);
        let mut f = match File::open(&bpath) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.evict_bucket_caches(bucket);
                return None;
            }
            Err(e) => {
                eprintln!("[주의] parse_pack 버킷 열기 실패 ({}): {e} — 미스로 처리합니다", bpath.display());
                self.evict_bucket_caches(bucket);
                return None;
            }
        };
        let file_len = match f.metadata() {
            Ok(md) => md.len(),
            Err(e) => {
                eprintln!("[주의] parse_pack 메타데이터 조회 실패 ({}): {e} — 미스로 처리합니다", bpath.display());
                self.evict_bucket_caches(bucket);
                return None;
            }
        };
        let actual = match sha256_hex_of_file(&mut f, file_len) {
            Ok(s) => s,
            Err(e) => {
                eprintln!(
                    "[주의] parse_pack 버킷 해시 읽기 실패 ({}): {e} — 미스로 처리합니다",
                    bpath.display()
                );
                self.evict_bucket_caches(bucket);
                return None;
            }
        };
        if actual != expected_sha {
            self.quarantine_corrupt_bucket(
                bucket,
                &format!("매니페스트 file_sha256 불일치 (실제 {actual}, 기대 {expected_sha})"),
            );
            return None;
        }
        if f.seek(SeekFrom::Start(0)).is_err() {
            return None;
        }
        let mut hdr_buf = [0u8; PACK_HDR_LEN];
        let hdr_len = (file_len as usize).min(PACK_HDR_LEN);
        if hdr_len < 4 || f.read_exact(&mut hdr_buf[..hdr_len]).is_err() {
            self.quarantine_corrupt_bucket(bucket, "버킷 파일 절단 감지");
            return None;
        }
        match classify_pack(&hdr_buf[..hdr_len]) {
            PackKind::LegacyDeflate => {
                self.quarantine_corrupt_bucket(bucket, "버전 규격 디렉터리의 legacy KPK2 버킷");
                return None;
            }
            PackKind::Unknown => {
                self.quarantine_corrupt_bucket(bucket, "PACK_MAGIC 헤더 불일치");
                return None;
            }
            PackKind::V3Zstd => {
                if let Err(e) = parse_v3_pack_header(&hdr_buf[..hdr_len]) {
                    self.quarantine_corrupt_bucket(bucket, &format!("pack 헤더 손상: {e}"));
                    return None;
                }
            }
        }
        if let (Ok(idx_guard), Ok(sha_guard)) = (self.idx_cache.lock(), self.idx_sha_cache.lock()) {
            if sha_guard.get(&bucket).is_some_and(|s| s == &actual) {
                if let Some(cached) = idx_guard.get(&bucket) {
                    return Some((f, file_len, Arc::clone(cached)));
                }
            }
        }
        match read_v3_index_from_file(&mut f, file_len) {
            Ok(ix) => {
                let ix = Arc::new(ix);
                if let (Ok(mut idx_guard), Ok(mut sha_guard)) =
                    (self.idx_cache.lock(), self.idx_sha_cache.lock())
                {
                    idx_guard.insert(bucket, Arc::clone(&ix));
                    sha_guard.insert(bucket, actual);
                }
                Some((f, file_len, ix))
            }
            Err(e) => {
                self.quarantine_corrupt_bucket(bucket, &format!("단일 파일 footer/헤더 손상: {e}"));
                None
            }
        }
    }

    /// 버전 규격 디렉터리의 O(1) 구조·경계 확인용 매니페스트 등재 해시 조회.
    /// 매니페스트가 유효하고 해당 버킷이 정준 64자 소문자 `file_sha256` 으로 등재된 경우에만
    /// 기대 해시를 돌려주며, 부재·외부 버전·미등재·비정준 해시이면 캐시를 비우고 `None` 을 반환한다.
    fn expected_versioned_bucket_sha(&self, bucket: u8) -> Option<String> {
        let (st, m) = self.manifest_state();
        if st != ManifestState::Valid {
            self.evict_bucket_caches(bucket);
            return None;
        }
        let Some(mb) = m.buckets.get(&format!("{bucket:02x}")) else {
            self.evict_bucket_caches(bucket);
            return None;
        };
        if !is_canonical_lower_sha64(&mb.file_sha256) {
            self.quarantine_corrupt_bucket(
                bucket,
                &format!("매니페스트 file_sha256 형식 불일치 ({:?})", mb.file_sha256),
            );
            return None;
        }
        Some(mb.file_sha256.clone())
    }

    fn load_index_strict(&self, bucket: u8) -> Option<BucketIndex> {
        // 의미 버전 디렉터리는 매니페스트가 현재 스키마·의미 버전과 일치하고 해당 버킷이 정준 64자 소문자
        // `file_sha256` 으로 등재된 KPK3 버킷일 때만 인덱스를 읽는다(#1104).
        // 주의: `contains_live_bounded` 의 O(1) 경계 검사 계약을 보존하기 위해 여기서는 버킷 전체 바이트
        // SHA-256 을 해시하지 않으며, 실제 바이트 해시 증명은 `get` 과 `compact_bucket` 에서 강제한다.
        // 그러므로 이 경로에서 읽은 미검증 인덱스를 `idx_cache`/`idx_sha_cache` 에 기대 해시로 결박하면
        // 해시 불일치 기간 중 stale/dead 레코드 인덱스가 이후 attested `get`/`put_bucket` 에 재사용된다.
        // 여기서는 버전 규격 디렉터리의 캐시를 절대 채우지 않고(구조 확인용 footer 재읽기 O(index) 허용),
        // 캐시 결박은 버킷 바이트를 실제 검증한 경로(`open_attested_v3_bucket`, `write_bucket_file`,
        // committed `put_bucket` pending-empty)만 수행한다.
        let versioned_expected_sha = if self.expected_semantic_ver.is_some() {
            Some(self.expected_versioned_bucket_sha(bucket)?)
        } else {
            None
        };
        let versioned = versioned_expected_sha.is_some();
        let bpath = self.bucket_path(bucket);
        let mut f = match File::open(&bpath) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if versioned {
                    self.evict_bucket_caches(bucket);
                    return None;
                }
                return self.load_legacy_index_from_disk(bucket);
            }
            Err(e) => {
                eprintln!("[주의] parse_pack 버킷 열기 실패 ({}): {e} — 미스로 처리합니다", bpath.display());
                return None;
            }
        };
        let mut magic = [0u8; 4];
        if f.read_exact(&mut magic).is_err() {
            self.quarantine_corrupt_bucket(bucket, "버킷 파일 절단 감지");
            return None;
        }
        match &magic {
            m if m == PACK_MAGIC_LEGACY => {
                if versioned {
                    self.quarantine_corrupt_bucket(bucket, "버전 규격 디렉터리의 legacy KPK2 버킷");
                    return None;
                }
                self.load_legacy_index_from_disk(bucket)
            }
            m if m == PACK_MAGIC => {
                let file_len = match f.metadata() {
                    Ok(m) => m.len(),
                    Err(e) => {
                        eprintln!("[주의] parse_pack 메타데이터 조회 실패 ({}): {e} — 미스로 처리합니다", bpath.display());
                        return None;
                    }
                };
                match read_v3_index_from_file(&mut f, file_len) {
                    // 미검증 인덱스이므로 버전 규격(versioned_expected_sha=Some)에서도 캐시에 결박하지 않는다.
                    Ok(ix) => Some(ix),
                    Err(e) => {
                        self.quarantine_corrupt_bucket(bucket, &format!("단일 파일 footer/헤더 손상: {e}"));
                        None
                    }
                }
            }
            _ => {
                self.quarantine_corrupt_bucket(bucket, "PACK_MAGIC 헤더 불일치");
                None
            }
        }
    }

    /// O(1) 구조·경계 확인용 버킷 인덱스를 조회한다.
    /// 버전 규격 디렉터리에서는 매니페스트 유효성·버킷 등재·정준 64자 소문자 `file_sha256` 형식과
    /// 기대 해시 변경 여부(`idx_sha_cache`)까지는 매번 확인하지만, 버킷 파일 전체 바이트 SHA-256 은
    /// 검증하지 않는다. 이 경로는 미검증 인덱스를 `idx_cache`/`idx_sha_cache` 에 결박하지 않으므로
    /// 기대 해시가 같은 캐시 항목은 오직 실제 바이트를 검증한 경로만 기록한다. 따라서 이 인덱스의 live 키가 실제 증명(attested)되었다는 보장은 없으며,
    /// 레코드 사용과 자가치유 판정은 반드시 해시 증명을 강제하는 `get` 을 거쳐야 한다(#1104).
    pub fn load_index(&self, bucket: u8) -> Arc<BucketIndex> {
        if self.expected_semantic_ver.is_some() {
            let Some(expected_sha) = self.expected_versioned_bucket_sha(bucket) else {
                return empty_bucket_index();
            };
            if let (Ok(idx_guard), Ok(sha_guard)) =
                (self.idx_cache.lock(), self.idx_sha_cache.lock())
            {
                if sha_guard.get(&bucket).is_some_and(|s| s == &expected_sha) {
                    if let Some(cached) = idx_guard.get(&bucket) {
                        return Arc::clone(cached);
                    }
                }
            }
            return self
                .load_index_strict(bucket)
                .map(Arc::new)
                .unwrap_or_else(empty_bucket_index);
        }
        if let Ok(guard) = self.idx_cache.lock() {
            if let Some(cached) = guard.get(&bucket) {
                return Arc::clone(cached);
            }
        }
        let loaded = self
            .load_index_strict(bucket)
            .map(Arc::new)
            .unwrap_or_else(empty_bucket_index);
        if let (Ok(mut idx_guard), Ok(mut sha_guard)) =
            (self.idx_cache.lock(), self.idx_sha_cache.lock())
        {
            idx_guard.insert(bucket, Arc::clone(&loaded));
            sha_guard.remove(&bucket);
        }
        loaded
    }

    fn quarantine_corrupt_bucket(&self, bucket: u8, reason: &str) {
        // 구조 손상이어도 조회에서 버킷을 삭제하지 않는다. 레코드 영역이 멀쩡하면
        // 다음 put salvage 가 형제를 건질 수 있고, 삭제는 재빌드 원자 교체로 충분하다.
        eprintln!(
            "[주의] parse_pack 버킷 손상 감지 ({}): {reason} — 보존하고 미스로 처리합니다",
            self.bucket_path(bucket).display()
        );
        self.evict_bucket_caches(bucket);
    }

    /// 압축 해제 및 전체 파일 해시 없이 버킷 인덱스와 파일 길이·헤더 경계만으로 live 엔트리 존재 여부를 O(1) 확인한다(#1054 A-NB1/B-NB2).
    /// 절단·누락·경계 위반·매니페스트 미등재·비정준 해시·버전 규격 legacy KPK2 엔트리는 `false` 를 돌려준다.
    /// 주의: 이 값은 O(1) 구조·경계 확인일 뿐 매니페스트 `file_sha256` 바이트 일치(attestation)나 payload 무결성을
    /// 뜻하지 않으므로 `true` 여도 `get` 은 `None` 일 수 있다. 이 값 단독으로 쓰기·자가치유를 건너뛰는 것은
    /// 금지되며(#1163 등급 C 가드), 스킵 판정은 `contains_live_attested_in_process` 또는 `get` 기반
    /// 전체 해시 검증을 써야 한다(#1104).
    /// klaw-build 테스트가 크레이트 경계를 넘어 쓰므로 `#[cfg(test)]` 로 가두지 않는다.
    pub fn contains_live_bounded(&self, sha_hex: &str) -> bool {
        let Some(norm_sha) = parse_valid_sha64(sha_hex) else {
            return false;
        };
        let Some(bucket) = bucket_of_sha(&norm_sha) else {
            return false;
        };
        let versioned = self.expected_semantic_ver.is_some();
        let idx = self.load_index(bucket);
        let Some(entry) = idx.live.get(&norm_sha) else {
            return false;
        };
        if entry.comp_len > MAX_COMP_RECORD_BYTES {
            return false;
        }
        let bpath = self.bucket_path(bucket);
        let Ok(mut f) = File::open(&bpath) else {
            return false;
        };
        let Ok(meta) = f.metadata() else {
            return false;
        };
        let file_len = meta.len();
        let mut hdr_buf = [0u8; PACK_HDR_LEN];
        let hdr_len = (file_len as usize).min(PACK_HDR_LEN);
        if hdr_len < 4 || f.read_exact(&mut hdr_buf[..hdr_len]).is_err() {
            return false;
        }
        let kind = classify_pack(&hdr_buf[..hdr_len]);
        let min_off = match kind {
            PackKind::Unknown => return false,
            PackKind::LegacyDeflate if versioned => return false,
            PackKind::V3Zstd => {
                if parse_v3_pack_header(&hdr_buf[..hdr_len]).is_err() {
                    return false;
                }
                PACK_HDR_LEN as u64
            }
            PackKind::LegacyDeflate => 4u64,
        };
        if entry.offset < min_off {
            return false;
        }
        let Some(disk_len) = record_disk_len(kind, entry) else {
            return false;
        };
        entry
            .offset
            .checked_add(disk_len as u64)
            .is_some_and(|end| end <= file_len)
    }

    /// 스킵·자가치유 생략 판정 전용 가드(#1163, INV-07 등급 C).
    /// `contains_live_bounded`(헤더·경계 단독 구조 검사)만으로는 절대 쓰기·치유를
    /// 건너뛰어서는 안 된다. 이 메서드는 구조 검사에 더해, 유효한 매니페스트의
    /// 버킷 `file_sha256` 이 이 프로세스 안에서 실제 파일 바이트 해시 대조로
    /// 검증되어 `idx_sha_cache` 에 결박된 경우에만 `true` 를 돌려준다. 결박은
    /// 해시를 실검증한 경로(`open_attested_v3_bucket`, `write_bucket_file`,
    /// committed `put_bucket`)만 기록하므로, 신선 프로세스·손상된 내부 페이지·
    /// 구세대 버킷 부활 상태에서는 구조 검사가 통과해도 `false` 다.
    /// 검증 후 외부 변조까지 막지는 못하므로 페이로드 사용은 여전히 `get` 의
    /// 전체 해시 재대조를 거쳐야 한다(과소무효화 0 > 재개 > 속도).
    pub fn contains_live_attested_in_process(&self, sha_hex: &str) -> bool {
        let Some(norm_sha) = parse_valid_sha64(sha_hex) else {
            return false;
        };
        let Some(bucket) = bucket_of_sha(&norm_sha) else {
            return false;
        };
        let (st, m) = self.manifest_state();
        if st != ManifestState::Valid {
            return false;
        }
        let Some(mb) = m.buckets.get(&format!("{bucket:02x}")) else {
            return false;
        };
        if !is_canonical_lower_sha64(&mb.file_sha256) {
            return false;
        }
        let bound = self
            .idx_sha_cache
            .lock()
            .map(|g| g.get(&bucket).is_some_and(|sha| sha == &mb.file_sha256))
            .unwrap_or(false);
        bound && self.contains_live_bounded(&norm_sha)
    }

    /// 단일 엔트리를 조회한다. 손상·절단·헤더 체크섬 불일치·해제 후 해시 불일치는 패닉 없이
    /// None(안전 Miss)을 돌려주며, 레코드 단위 손상은 형제 레코드를 지우지 않는다(BLK-6).
    /// 버전 규격 디렉터리에서는 `open_attested_v3_bucket` 으로 매니페스트 등재·열린 파일 전체
    /// SHA-256 검증·인덱스 해시 결박·레코드 읽기를 단일 파일 핸들에서 일괄 수행한다(#1104).
    pub fn get(&self, sha_hex: &str) -> Option<Vec<u8>> {
        let norm_sha = parse_valid_sha64(sha_hex)?;
        let key_sha = sha_hex_bytes(&norm_sha)?;
        let bucket = bucket_of_sha(&norm_sha)?;
        let bpath = self.bucket_path(bucket);
        let (mut f, file_len, kind, entry) = if self.expected_semantic_ver.is_some() {
            let (f, file_len, idx) = self.open_attested_v3_bucket(bucket)?;
            let entry = idx.live.get(&norm_sha)?.clone();
            (f, file_len, PackKind::V3Zstd, entry)
        } else {
            let idx = self.load_index(bucket);
            let entry = idx.live.get(&norm_sha)?.clone();
            if entry.comp_len > MAX_COMP_RECORD_BYTES {
                eprintln!("[주의] parse_pack 인덱스 길이 범위 위반 (key={norm_sha}) — 미스로 처리합니다");
                return None;
            }
            let mut f = match File::open(&bpath) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
                Err(e) => {
                    eprintln!("[주의] parse_pack 버킷 열기 실패 ({}): {e} — 미스로 처리합니다", bpath.display());
                    return None;
                }
            };
            let md = match f.metadata() {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("[주의] parse_pack 메타데이터 조회 실패 ({}): {e} — 미스로 처리합니다", bpath.display());
                    return None;
                }
            };
            let file_len = md.len();
            let mut hdr_buf = [0u8; PACK_HDR_LEN];
            let hdr_len = (file_len as usize).min(PACK_HDR_LEN);
            if hdr_len < 4 || f.read_exact(&mut hdr_buf[..hdr_len]).is_err() {
                self.quarantine_corrupt_bucket(bucket, "pack 헤더 읽기 실패");
                return None;
            }
            let kind = classify_pack(&hdr_buf[..hdr_len]);
            match kind {
                PackKind::Unknown => {
                    self.quarantine_corrupt_bucket(bucket, "PACK_MAGIC 헤더 불일치");
                    return None;
                }
                PackKind::V3Zstd => {
                    if let Err(e) = parse_v3_pack_header(&hdr_buf[..hdr_len]) {
                        self.quarantine_corrupt_bucket(bucket, &format!("pack 헤더 손상: {e}"));
                        return None;
                    }
                }
                PackKind::LegacyDeflate => {}
            }
            (f, file_len, kind, entry)
        };
        if entry.comp_len > MAX_COMP_RECORD_BYTES {
            eprintln!("[주의] parse_pack 인덱스 길이 범위 위반 (key={norm_sha}) — 미스로 처리합니다");
            return None;
        }
        let Some(disk_len) = record_disk_len(kind, &entry) else {
            eprintln!("[주의] parse_pack 레코드 길이 범위 위반 (key={norm_sha}) — 미스로 처리합니다");
            return None;
        };
        let Some(start) = usize::try_from(entry.offset).ok() else {
            eprintln!("[주의] parse_pack 인덱스 오프셋 범위 위반 (key={norm_sha}) — 미스로 처리합니다");
            return None;
        };
        let min_off = if kind == PackKind::LegacyDeflate { 4 } else { PACK_HDR_LEN };
        if start < min_off {
            eprintln!("[주의] parse_pack 인덱스 오프셋 범위 위반 (key={norm_sha}) — 미스로 처리합니다");
            return None;
        }
        let Some(rec_end) = (start as u64).checked_add(disk_len as u64) else {
            return None;
        };
        if rec_end > file_len {
            eprintln!("[주의] parse_pack 버킷 파일 절단 감지 ({}): 레코드가 파일 끝을 넘습니다 (key={norm_sha}) — 미스로 처리합니다", bpath.display());
            return None;
        }
        if let Err(e) = f.seek(SeekFrom::Start(entry.offset)) {
            eprintln!("[주의] parse_pack 오프셋 탐색 실패 ({}): {e} — 미스로 처리합니다", bpath.display());
            return None;
        }
        let mut rec_buf = vec![0u8; disk_len];
        if f.read_exact(&mut rec_buf).is_err() {
            eprintln!("[주의] parse_pack 레코드 읽기 실패 ({}): — 미스로 처리합니다", bpath.display());
            return None;
        }
        match decode_record(&rec_buf, kind, &key_sha, &entry) {
            Ok(raw) => Some(raw),
            Err(e) => {
                eprintln!(
                    "[주의] parse_pack 레코드 검증 실패 ({}): {e} (key={norm_sha}) — 미스로 처리하고 재파싱으로 재빌드합니다",
                    bpath.display()
                );
                self.evict_bucket_caches(bucket);
                None
            }
        }
    }

    /// 다수 엔트리를 버킷별로 묶어 평탄 병렬 압축·단일 파일 원자 저장한다.
    /// 버킷끼리 rayon 병렬, 버킷 안에서는 레코드×고정청크를 평탄하게 rayon 병렬 압축한다.
    pub fn put_batch(&self, entries: &[(String, Vec<u8>)]) -> Result<usize, String> {
        if self.read_only {
            return Err("읽기 전용 ParsePackStore 에는 기록할 수 없습니다".to_string());
        }
        if entries.is_empty() {
            return Ok(0);
        }
        let mut by_bucket: BTreeMap<u8, Vec<(String, &[u8])>> = BTreeMap::new();
        for (sha, raw) in entries {
            let norm_sha = parse_valid_sha64(sha)
                .ok_or_else(|| format!("parse_pack: 유효하지 않은 64자 SHA-256 키입니다 ({sha:?})"))?;
            let b = bucket_of_sha(&norm_sha)
                .ok_or_else(|| format!("parse_pack: 버킷 계산 실패 ({sha:?})"))?;
            by_bucket.entry(b).or_default().push((norm_sha, raw.as_slice()));
        }
        // 다른 의미 버전의 매니페스트가 남아 있으면 옛 버킷은 절대 salvage 하지 않고 폐기한다.
        let (manifest_state, initial_manifest) = self.manifest_state();
        if manifest_state == ManifestState::Foreign {
            self.purge_foreign_buckets();
        }
        fs::create_dir_all(&self.root)
            .map_err(|e| format!("parse_pack 디렉터리 생성 실패 ({}): {e}", self.root.display()))?;
        let updates = Mutex::new(ManifestBatchUpdates::default());
        let buckets: Vec<(u8, Vec<(String, &[u8])>)> = by_bucket.into_iter().collect();
        let results: Vec<Result<usize, String>> = buckets
            .into_par_iter()
            .map(|(bucket, batch)| self.put_bucket(bucket, &batch, &initial_manifest, &updates))
            .collect();
        let dirty = updates
            .into_inner()
            .map_err(|_| "pack 매니페스트 갱신 잠금 실패".to_string())?
            .dirty;
        // 등급 C 순서(INV-07, #1163): 버킷 rename 전체 완료 -> syncfs+디렉터리
        // sync 장벽 -> 등급 A 매니페스트 커밋. 버킷 하나라도 실패하면 매니페스트를
        // 커밋하지 않는다(fail-closed). 이미 rename 된 버킷은 옛 매니페스트 해시와
        // 불일치하므로 재개 시 재빌드·자가치유되며 침묵 히트하지 않는다.
        let mut written = 0usize;
        for r in results {
            written += r?;
        }
        if !dirty.is_empty() {
            let bucket_paths = self.collect_dirty_bucket_paths(&dirty)?;
            self.tier_c_barrier(&bucket_paths)?;
            self.commit_manifest_updates(&dirty)?;
        }
        Ok(written)
    }

    fn file_meta_key(path: &Path) -> Option<(u64, u128)> {
        let md = fs::metadata(path).ok()?;
        let mtime_ns = md
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos();
        Some((md.len(), mtime_ns))
    }

    fn write_bucket_file(
        &self,
        bucket: u8,
        records_area: &[u8],
        idx: BucketIndex,
        verified_keys: HashSet<String>,
        updates: &Mutex<ManifestBatchUpdates>,
    ) -> Result<(), String> {
        let idx = Arc::new(idx);
        let file_bytes = wrap_v3_file(records_area, &idx)?;
        let file_sha = sha256_hex(&file_bytes);
        let bpath = self.bucket_path(bucket);
        self.atomic_write_tier_c(&bpath, &file_bytes)?;
        // legacy KPK2 시절의 별도 .idx 는 KPK3 이주 후 남기지 않는다.
        let ipath = self.index_path(bucket);
        if ipath.exists() {
            let _ = fs::remove_file(&ipath);
        }
        {
            let mut g = updates
                .lock()
                .map_err(|_| "pack 매니페스트 갱신 잠금 실패".to_string())?;
            g.dirty.insert(
                format!("{bucket:02x}"),
                ManifestBucket { file_sha256: file_sha.clone() },
            );
        }
        if let (Ok(mut idx_guard), Ok(mut sha_guard)) =
            (self.idx_cache.lock(), self.idx_sha_cache.lock())
        {
            idx_guard.insert(bucket, Arc::clone(&idx));
            sha_guard.insert(bucket, file_sha.clone());
        }
        if let Some((len, mtime_ns)) = Self::file_meta_key(&bpath) {
            if let Ok(mut guard) = self.verified_cache.lock() {
                // 이번 호출(또는 동일 파일 해시에서 순수 append 전 이미 검증된 집합)에서
                // 실제 페이로드 해제 검증·신규 인코딩을 통과하고 live 에 남은 키만 기록한다(NB-4).
                let live_verified: HashSet<String> = verified_keys
                    .into_iter()
                    .filter(|k| idx.live.contains_key(k))
                    .collect();
                guard.insert(bucket, (len, mtime_ns, file_sha, live_verified));
            }
        }
        Ok(())
    }

    fn salvage_v3_bucket(&self, bucket: u8, pb: &[u8]) -> Option<BTreeMap<String, Vec<u8>>> {
        if classify_pack(pb) != PackKind::V3Zstd {
            return None;
        }
        if let Ok((records_area, idx)) = split_v3_file(pb) {
            let mut m = BTreeMap::new();
            for (sha, ent) in &idx.live {
                if let Some(key_sha) = sha_hex_bytes(sha) {
                    if let Some(raw) =
                        decode_entry_from_blob(&records_area, PackKind::V3Zstd, &key_sha, ent)
                    {
                        m.insert(sha.clone(), raw);
                    }
                }
            }
            if !m.is_empty() {
                return Some(m);
            }
        }
        salvage_v3_records_linear(bucket, pb)
    }

    fn put_bucket(
        &self,
        bucket: u8,
        batch: &[(String, &[u8])],
        initial_manifest: &PackManifest,
        updates: &Mutex<ManifestBatchUpdates>,
    ) -> Result<usize, String> {
        let bpath = self.bucket_path(bucket);
        let manifest_entry = initial_manifest
            .buckets
            .get(&format!("{bucket:02x}"))
            .cloned();
        // 검증 캐시 적중: 파일 메타·매니페스트 해시가 그대로이고 요청 키가 모두
        // 이미 페이로드 해제 검증을 거친 verified_keys 에 같은 raw_sha 로 있을 때만 건너뛴다.
        // mtime·len 이 같아도 실제 파일 SHA-256 이 매니페스트와 다르면 건너뛰지 않는다(#1061).
        // get 검증 실패는 idx_cache/verified_cache 를 비우므로 이 단축을 타지 않는다.
        let mut pre_read_pack: Option<Option<Vec<u8>>> = None;
        let mut pre_read_committed: Option<bool> = None;
        if let (Some(mb), Some((len, mtime_ns))) = (&manifest_entry, Self::file_meta_key(&bpath)) {
            let verified_hit = self
                .verified_cache
                .lock()
                .map(|g| {
                    g.get(&bucket).is_some_and(|(l, m, sha, vkeys)| {
                        *l == len
                            && *m == mtime_ns
                            && sha == &mb.file_sha256
                            && batch.iter().all(|(k, _)| vkeys.contains(k))
                    })
                })
                .unwrap_or(false);
            if verified_hit {
                // mtime·len 단축만으로는 같은 틱에 같은 길이로 덮어쓴 손상을 못 잡는다(#1061).
                // 실제 파일 바이트의 SHA-256 을 매니페스트 해시와 대조해 디스크 변조를 확인하고,
                // 단축 미적중 시 읽은 버퍼와 해시 판정을 아래 committed/salvage 경로에서 재사용한다.
                let read_pack = fs::read(&bpath).ok();
                let file_ok = is_canonical_lower_sha64(&mb.file_sha256)
                    && read_pack.as_deref().is_some_and(|pb| {
                        (!self.expected_semantic_ver.is_some()
                            || classify_pack(pb) == PackKind::V3Zstd)
                            && sha256_hex(pb) == mb.file_sha256
                    });
                if file_ok {
                    if let (Ok(idx_guard), Ok(sha_guard)) =
                        (self.idx_cache.lock(), self.idx_sha_cache.lock())
                    {
                        if sha_guard.get(&bucket).is_some_and(|s| s == &mb.file_sha256) {
                            if let Some(idx) = idx_guard.get(&bucket) {
                                if batch.iter().all(|(sha, raw)| {
                                    idx.live
                                        .get(sha)
                                        .is_some_and(|e| e.raw_sha == sha256_bytes(raw))
                                }) {
                                    return Ok(0);
                                }
                            }
                        }
                    }
                }
                pre_read_pack = Some(read_pack);
                pre_read_committed = Some(file_ok);
            }
        }
        let fs_pack = pre_read_pack.unwrap_or_else(|| fs::read(&bpath).ok());

        // 완료 판정: 매니페스트의 단일 파일 SHA-256 과 실제 파일 바이트가 일치해야 완료다(BLK-3).
        // legacy KPK2 는 매니페스트 이전 형식이라 비버전 디렉터리에서만 인덱스 검증으로 사용한다.
        // 버전 규격 디렉터리에서는 매니페스트가 없는 legacy 버킷을 완료로 인정하지 않는다(#1104).
        let versioned = self.expected_semantic_ver.is_some();
        if versioned && fs_pack.as_deref().map(classify_pack) == Some(PackKind::LegacyDeflate) {
            // 버전 규격 디렉터리에서는 매니페스트가 legacy KPK2 파일 해시를 가리키더라도
            // 외부 미검증 `.idx` 를 통해 옛 레코드가 KPK3 로 이주·부활하지 못하게 차단한다(#1104).
            pre_read_committed = Some(false);
        }
        let committed = pre_read_committed.unwrap_or_else(|| match (&manifest_entry, &fs_pack) {
            (Some(mb), Some(pb)) => {
                is_canonical_lower_sha64(&mb.file_sha256)
                    && (!versioned || classify_pack(pb) == PackKind::V3Zstd)
                    && sha256_hex(pb) == mb.file_sha256
            }
            (Some(_), None) => false,
            (None, Some(pb)) => !versioned && classify_pack(pb) == PackKind::LegacyDeflate,
            (None, None) => false,
        });

        // KPK2 legacy 버킷(비버전 디렉터리 전용): 변경이 없으면 그대로 두고, 변경이 있으면 KPK3 로 옮긴다.
        if !versioned && committed && fs_pack.as_deref().map(classify_pack) == Some(PackKind::LegacyDeflate) {
            let pb = fs_pack.unwrap();
            let Some(idx) = self.load_legacy_index_from_disk(bucket) else {
                // legacy 인덱스가 없거나 손상: 아래의 KPK3 배치 재빌드로 떨어진다.
                return self.put_kpk3_uncommitted(bucket, batch, updates, None);
            };
            let mut changed = 0usize;
            let mut raws: BTreeMap<String, Vec<u8>> = BTreeMap::new();
            for (sha, ent) in &idx.live {
                if ent.comp_len <= MAX_COMP_RECORD_BYTES {
                    let start = ent.offset as usize;
                    let len = 5usize + ent.comp_len as usize;
                    if start >= 4 && start.checked_add(len).is_some_and(|e| e <= pb.len()) {
                        if let Ok(raw) = decode_legacy_deflate_record(&pb[start..start + len], ent) {
                            raws.insert(sha.clone(), raw);
                        }
                    }
                }
            }
            for (sha, raw) in batch {
                let raw_sha = sha256_bytes(raw);
                let valid_existing = idx.live.get(sha).is_some_and(|e| {
                    e.raw_sha == raw_sha && record_is_valid_in_blob(&pb, PackKind::LegacyDeflate, sha, e)
                });
                if !valid_existing {
                    raws.insert(sha.clone(), raw.to_vec());
                    changed += 1;
                }
            }
            // 변경이 없어도 한 번은 KPK3 로 이주해 매니페스트를 기록한다.
            // 그래야 다음 호출부터 legacy 전 레코드 재해제를 반복하지 않는다.
            let items: Vec<(String, Vec<u8>)> = raws.into_iter().collect();
            let (new_blob, new_idx) = build_bucket_v3(&items)?;
            let all_verified: HashSet<String> = new_idx.live.keys().cloned().collect();
            self.write_bucket_file(bucket, &new_blob, new_idx, all_verified, updates)?;
            return Ok(changed);
        }

        if !committed {
            // 매니페스트 미기록/불일치/footer 손상 KPK3 버킷: footer 인덱스 또는 자기서술형 레코드 헤더
            // 선형 스캔으로 검증된 형제 레코드만 보존용으로 건진다(BLK-7 / #412 BLK-3).
            // 단, 버전 규격 디렉터리에서는 매니페스트가 증명하지 못한 버킷 레코드를 절대 salvage 하지
            // 않는다(#1104). 다른 의미 버전 레코드가 현재 버전으로 부활하는 과소무효화를 막기 위함이다.
            let salvaged = if versioned {
                None
            } else {
                fs_pack
                    .as_deref()
                    .and_then(|pb| self.salvage_v3_bucket(bucket, pb))
            };
            return self.put_kpk3_uncommitted(bucket, batch, updates, salvaged);
        }

        // 완료된 KPK3 버킷: footer 인덱스와 레코드 영역을 불러 차집합만 덧붙인다.
        let prev_verified_keys: HashSet<String> = manifest_entry
            .as_ref()
            .and_then(|mb| {
                let (old_len, old_mtime_ns) = Self::file_meta_key(&bpath)?;
                let g = self.verified_cache.lock().ok()?;
                let (l, m, sha, vkeys) = g.get(&bucket)?;
                if *l == old_len && *m == old_mtime_ns && sha == &mb.file_sha256 {
                    Some(vkeys.clone())
                } else {
                    None
                }
            })
            .unwrap_or_default();
        let pb = fs_pack.ok_or_else(|| "완료 버킷 파일이 사라졌습니다".to_string())?;
        let (mut blob, mut idx) = match split_v3_file(&pb) {
            Ok(x) => x,
            Err(_) => {
                let salvaged = if versioned {
                    None
                } else {
                    self.salvage_v3_bucket(bucket, &pb)
                };
                return self.put_kpk3_uncommitted(bucket, batch, updates, salvaged);
            }
        };
        // 요청 키가 live 에 있고 raw_sha 가 같아도 해제 검증까지 통과해야 인정한다.
        // 매니페스트까지 함께 바뀐 손상 레코드는 여기서 걸러져 강제 재기록으로 자기치유된다.
        // 검증 대상은 요청 배치 키뿐이라 형제 레코드는 재해제하지 않는다.
        let mut pending: Vec<(String, &[u8])> = Vec::new();
        for (sha, raw) in batch {
            let raw_sha = sha256_bytes(raw);
            if idx.live.get(sha).is_some_and(|e| {
                e.raw_sha == raw_sha
                    && record_is_valid_in_blob(&blob, PackKind::V3Zstd, sha, e)
            }) {
                continue;
            }
            if idx.live.contains_key(sha) {
                idx.dead_records += 1;
            }
            pending.push((sha.clone(), raw));
        }
        if pending.is_empty() {
            if let (Ok(mut idx_guard), Ok(mut sha_guard)) =
                (self.idx_cache.lock(), self.idx_sha_cache.lock())
            {
                idx_guard.insert(bucket, Arc::new(idx));
                if let Some(mb) = &manifest_entry {
                    sha_guard.insert(bucket, mb.file_sha256.clone());
                } else {
                    sha_guard.remove(&bucket);
                }
            }
            if let (Some(mb), Some((len, mtime_ns))) =
                (&manifest_entry, Self::file_meta_key(&bpath))
            {
                if let Ok(mut guard) = self.verified_cache.lock() {
                    let entry = guard.entry(bucket).or_insert_with(|| {
                        (len, mtime_ns, mb.file_sha256.clone(), HashSet::new())
                    });
                    if entry.0 != len || entry.1 != mtime_ns || entry.2 != mb.file_sha256 {
                        *entry = (len, mtime_ns, mb.file_sha256.clone(), HashSet::new());
                    }
                    for (sha, _) in batch {
                        entry.3.insert(sha.clone());
                    }
                }
            }
            return Ok(0);
        }
        pending.sort_by(|a, b| a.0.cmp(&b.0));
        let existing_max = idx.live.keys().max().cloned();
        let interleaves = pending.iter().any(|(k, _)| {
            !idx.live.contains_key(k)
                && existing_max.as_ref().is_some_and(|m| k < m)
        });
        let inputs: Vec<(&str, &[u8])> = pending.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let encs = encode_records_flat(&inputs, ZSTD_LEVEL, ZSTD_CHUNK_SIZE)?;
        let mut written = 0usize;
        for ((sha, _), (rec, rec_len, raw_sha)) in pending.iter().zip(encs) {
            let offset = blob.len() as u64;
            blob.extend_from_slice(&rec);
            idx.live.insert(sha.clone(), IndexEntry { offset, comp_len: rec_len, raw_sha });
            idx.total_records += 1;
            written += 1;
        }
        // 다중 flush 순서가 콜드 빌드와 달라지지 않게 정준(키 정렬) 배치를 유지한다.
        // 이미 정준이고 pending 이 전부 뒤에 붙는 경우만 append 를 그대로 쓴다.
        let mut by_offset: Vec<(&String, u64)> =
            idx.live.iter().map(|(k, e)| (k, e.offset)).collect();
        by_offset.sort_by_key(|(_, off)| *off);
        let canonical = by_offset.windows(2).all(|w| w[0].0 < w[1].0);
        let did_compact = idx.needs_compaction() || interleaves || (!canonical && idx.dead_records == 0);
        let (final_blob, final_idx, verified_keys) = if did_compact {
            let (cb, ci) = compact_bucket_bytes_v3(&blob, &idx);
            let all_verified: HashSet<String> = ci.live.keys().cloned().collect();
            (cb, ci, all_verified)
        } else {
            // 순수 append 경로는 형제 레코드를 재해제하지 않으므로, 기존 파일 해시에서 이미 검증된 키와
            // 이번 배치(해제 검증 통과 또는 신규 인코딩 완료) 키만 verified 로 남긴다(NB-4).
            let mut vkeys: HashSet<String> = prev_verified_keys
                .into_iter()
                .filter(|k| idx.live.contains_key(k))
                .collect();
            for (sha, _) in batch {
                if idx.live.contains_key(sha) {
                    vkeys.insert(sha.clone());
                }
            }
            (blob, idx, vkeys)
        };
        self.write_bucket_file(bucket, &final_blob, final_idx, verified_keys, updates)?;
        Ok(written)
    }

    /// 완료로 인정되지 않은 KPK3 버킷을 검증된 형제 레코드(`salvaged`)와 병합해
    /// 정준 키 정렬(0-Diff) 순서로 재빌드한다.
    fn put_kpk3_uncommitted(
        &self,
        bucket: u8,
        batch: &[(String, &[u8])],
        updates: &Mutex<ManifestBatchUpdates>,
        salvaged: Option<BTreeMap<String, Vec<u8>>>,
    ) -> Result<usize, String> {
        let mut merged: BTreeMap<String, Vec<u8>> = salvaged.unwrap_or_default();
        let mut batch_keys: BTreeSet<&str> = BTreeSet::new();
        for (k, raw) in batch {
            batch_keys.insert(k.as_str());
            merged.insert(k.clone(), raw.to_vec());
        }
        let items: Vec<(String, Vec<u8>)> = merged.into_iter().collect();
        let (new_blob, new_idx) = build_bucket_v3(&items)?;
        let all_verified: HashSet<String> = new_idx.live.keys().cloned().collect();
        self.write_bucket_file(bucket, &new_blob, new_idx, all_verified, updates)?;
        Ok(batch_keys.len())
    }

    /// 테스트·운영용: 검증을 통과한 살아있는 엔트리만 새 버킷 파일로 압축한다.
    /// legacy(KPK2) 버킷은 KPK3 로 재압축 이주한다.
    /// 버전 규격 디렉터리에서는 매니페스트 `file_sha256` 일치(attestation)까지 확인된 버킷만
    /// compact 하며, 미검증 버킷은 재기록·재등재하지 않고 `Ok(false)` 로 거부한다(#1104).
    #[allow(dead_code)]
    pub fn compact_bucket(&self, bucket: u8) -> Result<bool, String> {
        if self.read_only {
            return Err("읽기 전용 ParsePackStore 는 compact 할 수 없습니다".to_string());
        }
        let bpath = self.bucket_path(bucket);
        let updates = Mutex::new(ManifestBatchUpdates::default());
        if self.expected_semantic_ver.is_some() {
            // 버전 규격 디렉터리는 compact 대상 `blob` 바이트 자체의 SHA-256 이 매니페스트와
            // 일치할 때만 compact 한다(#1104). 메타 지문 메모나 다중 open 을 거치지 않아
            // 동일 틱 제자리 덮어쓰기+mtime 복원 및 TOCTOU 재등재 우회를 원천 차단한다.
            let (st, m) = self.manifest_state();
            if st != ManifestState::Valid {
                self.evict_bucket_caches(bucket);
                return Ok(false);
            }
            let Some(mb) = m.buckets.get(&format!("{bucket:02x}")) else {
                self.evict_bucket_caches(bucket);
                return Ok(false);
            };
            if !is_canonical_lower_sha64(&mb.file_sha256) {
                self.quarantine_corrupt_bucket(
                    bucket,
                    &format!("매니페스트 file_sha256 형식 불일치 ({:?})", mb.file_sha256),
                );
                return Ok(false);
            }
            let blob = match fs::read(&bpath) {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.evict_bucket_caches(bucket);
                    return Ok(false);
                }
                Err(e) => return Err(format!("pack 읽기 실패 ({}): {e}", bpath.display())),
            };
            let actual = sha256_hex(&blob);
            if actual != mb.file_sha256 {
                self.quarantine_corrupt_bucket(
                    bucket,
                    &format!("매니페스트 file_sha256 불일치 (실제 {actual}, 기대 {})", mb.file_sha256),
                );
                return Ok(false);
            }
            if classify_pack(&blob) != PackKind::V3Zstd {
                self.quarantine_corrupt_bucket(bucket, "버전 규격 디렉터리의 비-KPK3 버킷 compact 거부");
                return Ok(false);
            }
            let (records_area, idx) = match split_v3_file(&blob) {
                Ok(x) => x,
                Err(e) => {
                    self.quarantine_corrupt_bucket(bucket, &format!("단일 파일 footer/헤더 손상: {e}"));
                    return Ok(false);
                }
            };
            if idx.dead_records == 0 {
                return Ok(false);
            }
            let (new_blob, new_idx) = compact_bucket_bytes_v3(&records_area, &idx);
            let all_verified: HashSet<String> = new_idx.live.keys().cloned().collect();
            self.write_bucket_file(bucket, &new_blob, new_idx, all_verified, &updates)?;
        } else {
            let Some(idx) = self.load_index_strict(bucket) else {
                return Ok(false);
            };
            if idx.dead_records == 0 {
                return Ok(false);
            }
            let blob = fs::read(&bpath)
                .map_err(|e| format!("pack 읽기 실패 ({}): {e}", bpath.display()))?;
            match classify_pack(&blob) {
                PackKind::V3Zstd => {
                    let (records_area, _) = split_v3_file(&blob)?;
                    let (new_blob, new_idx) = compact_bucket_bytes_v3(&records_area, &idx);
                    let all_verified: HashSet<String> = new_idx.live.keys().cloned().collect();
                    self.write_bucket_file(bucket, &new_blob, new_idx, all_verified, &updates)?;
                }
                PackKind::LegacyDeflate => {
                    let mut items: Vec<(String, Vec<u8>)> = Vec::new();
                    for (sha, ent) in &idx.live {
                        let len = 5usize + ent.comp_len as usize;
                        let start = ent.offset as usize;
                        if start >= 4 && start.checked_add(len).is_some_and(|e| e <= blob.len()) {
                            if let Ok(raw) = decode_legacy_deflate_record(&blob[start..start + len], ent) {
                                items.push((sha.clone(), raw));
                            }
                        }
                    }
                    items.sort_by(|a, b| a.0.cmp(&b.0));
                    let (new_blob, new_idx) = build_bucket_v3(&items)?;
                    let all_verified: HashSet<String> = new_idx.live.keys().cloned().collect();
                    self.write_bucket_file(bucket, &new_blob, new_idx, all_verified, &updates)?;
                }
                PackKind::Unknown => return Err("알 수 없는 pack 매직 — compact 할 수 없습니다".into()),
            }
        }
        let dirty = updates
            .into_inner()
            .map_err(|_| "pack 매니페스트 갱신 잠금 실패".to_string())?
            .dirty;
        // compact 도 등급 C 버킷 교체이므로 장벽 -> 등급 A 매니페스트 순서를 지킨다.
        if !dirty.is_empty() {
            self.tier_c_barrier(std::slice::from_ref(&bpath))?;
            self.commit_manifest_updates(&dirty)?;
        }
        Ok(true)
    }
}

fn ascii_decimal_digits(s: &str) -> String {
    s.chars()
        .filter_map(|c| klaw_xml::py::decimal_value(c).map(|d| char::from(b"0"[0] + d as u8)))
        .collect()
}

/// 동적 필드(file, 조문별 future, 기준일 파생 expired)를 제거해 원문 결정적 바이트만 남긴다.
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
        // expired 는 expiry+기준일 파생이라 팩에 남기면 옛 기준일 판정이 재사용된다 (#20).
        remove_key_preserve_order(obj, "expired");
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

/// `YYYYMMDD` 가 실제 달력 날짜인지 본다 (윤년 포함, INV-06).
fn valid_ymd8(d: &str) -> bool {
    if d.len() != 8 || !d.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let y: i64 = d[0..4].parse().unwrap_or(0);
    let m: u32 = d[4..6].parse().unwrap_or(0);
    let day: u32 = d[6..8].parse().unwrap_or(0);
    if y < 1 || !(1..=12).contains(&m) || day < 1 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
        [(m - 1) as usize];
    day <= dim
}

/// 시행일 값에서 판정에 쓸 `YYYYMMDD` 를 뽑는다. 실제 날짜가 아니거나
/// `9999` 자리표시(모름)면 None 이다: 문자열 비교만으로 시행 전이라 단정하면
/// 없는 날짜·자리표시 조가 분석에서 통째로 빠진다 (klaw-verify#20).
fn effective_ymd8(v: Option<&Value>) -> Option<String> {
    let d = ascii_decimal_digits(v.and_then(|x| x.as_str()).unwrap_or(""));
    if valid_ymd8(&d) && !d.starts_with("9999") {
        Some(d)
    } else {
        None
    }
}

/// 시행 전 조에 `future` 표시를 달고, 요약 합산 대상 수(문맥 법령은 0)를 돌려준다.
///
/// 조 시행일이 유효하면 그 값이 우선한다(공포일부터 시행되는 조를 법령 일반
/// 시행일로 덮지 않는다). 조 시행일이 없거나 무효·자리표시면 법령 시행일을
/// 전파한다: 시행 전 법령 전체가 현행으로 분석되는 누수를 막기 위해서다.
/// 둘 다 판정 불가면 표시하지 않는다(모름을 시행 전으로 단정 금지).
/// 기준일이 비었거나 무효면 옛 표시를 모두 지운다(재투입된 stale 표시 제거).
pub fn mark_future_articles(law: &mut Value, eff_date: &str, is_ctx: bool) -> i64 {
    // 기준일도 시행일과 같은 정규화(구분자·전각 숫자)를 거친다. 정규화 없이
    // 판정하면 비정규 기준일이 침묵 all-clear 가 된다 (PR #1218 NB-1).
    let basis_digits = ascii_decimal_digits(eff_date);
    let basis = if valid_ymd8(&basis_digits) { Some(basis_digits.as_str()) } else { None };
    let law_eff = effective_ymd8(law.get("effective"));
    let mut n_future = 0i64;
    if let Some(arts) = law.get_mut("articles").and_then(|x| x.as_array_mut()) {
        for art in arts.iter_mut() {
            let eff = effective_ymd8(art.get("effective")).or_else(|| law_eff.clone());
            let future = match (basis, eff.as_deref()) {
                (Some(b), Some(e)) => e > b,
                _ => false,
            };
            if let Some(am) = art.as_object_mut() {
                if future {
                    am.insert("future".into(), Value::Bool(true));
                    n_future += 1;
                } else {
                    remove_key_preserve_order(am, "future");
                }
            }
        }
    }
    if is_ctx { 0 } else { n_future }
}

/// 캐시 히트 시 file(klaw_xml::Law 의 첫 필드 위치 보존)과 기준일(eff_date) 기반 future 플래그를 동적으로 주입한다.
/// eff_date 가 빈 문자열("")이면 모든 조문의 future 표시를 제거한다.
pub fn inject_file_and_future_flags(
    mut law: Value,
    file_basename: &str,
    eff_date: &str,
    is_ctx: bool,
) -> (Value, i64) {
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
    }
    let n_future = mark_future_articles(&mut law, eff_date, is_ctx);
    (law, n_future)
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

    fn key_of(prefix: &str, n: u32) -> String {
        let mut k = format!("{prefix}{n:062x}");
        k.truncate(64);
        k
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

        let (p1, n1) = inject_file_and_future_flags(hit_val.clone(), "new_name.xml", "20261219", false);
        assert_eq!(p1["file"], "new_name.xml");
        assert_eq!(p1.as_object().unwrap().keys().next().map(String::as_str), Some("file"));
        assert!(p1["articles"][0].get("future").is_none());
        assert_eq!(p1["articles"][1]["future"], true);
        assert_eq!(n1, 1);

        let (p2, n2) = inject_file_and_future_flags(hit_val.clone(), "new_name.xml", "20270701", false);
        assert!(p2["articles"][1].get("future").is_none());
        assert_eq!(n2, 0);

        let mut with_stale_future = hit_val;
        with_stale_future["articles"][1]["future"] = Value::Bool(true);
        let (p3, n3) = inject_file_and_future_flags(with_stale_future, "new_name.xml", "", false);
        assert!(p3["articles"][1].get("future").is_none());
        assert_eq!(n3, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn future_flags_reject_placeholder_and_invalid_dates_and_inherit_law_effective() {
        // klaw-verify#20: 9999 자리표시·없는 날짜는 시행 전이 아니고, 조 시행일이
        // 없거나 무효면 법령 시행일을 전파한다. 조 시행일이 유효하면 그 값이 우선한다.
        let law = json!({
            "id": "001", "name": "시험법", "effective": "20270101",
            "articles": [
                {"no": "1", "effective": "99991231", "future": true},
                {"no": "2", "effective": "20261340"},
                {"no": "3"},
                {"no": "4", "effective": "20260101"},
                {"no": "5", "effective": "20280229"},
                {"no": "6", "effective": "20230229"}
            ]
        });
        let (out, n) = inject_file_and_future_flags(law, "x.xml", "20260601", false);
        let fut: Vec<bool> = out["articles"].as_array().unwrap().iter()
            .map(|a| a.get("future").is_some()).collect();
        assert_eq!(fut, vec![true, true, true, false, true, true], "{out}");
        assert_eq!(n, 5);
        // 법령 시행일도 자리표시면 전파하지 않는다(모름을 시행 전으로 단정 금지).
        let law2 = json!({
            "id": "002", "name": "자리표시법", "effective": "99991231",
            "articles": [{"no": "1", "effective": "99991231"}, {"no": "2"}]
        });
        let (out2, n2) = inject_file_and_future_flags(law2, "y.xml", "20260601", false);
        assert!(out2["articles"].as_array().unwrap().iter().all(|a| a.get("future").is_none()), "{out2}");
        assert_eq!(n2, 0);
        // 비정규 기준일(구분자·전각)도 시행일과 같은 정규화로 판정한다 (NB-1).
        for basis in ["2026-06-01", "２０２６０６０１"] {
            let law_b = json!({
                "id": "004", "effective": "20260101",
                "articles": [{"no": "1", "effective": "20270101"}]
            });
            let (out_b, n_b) = inject_file_and_future_flags(law_b, "z.xml", basis, false);
            assert_eq!(out_b["articles"][0]["future"], true, "basis={basis}");
            assert_eq!(n_b, 1);
        }
        // expired 는 기준일 파생 동적 필드라 팩에 남기지 않는다.
        let law3 = json!({"id": "003", "expired": [[1000, 0, 0, [2020, 1, 1], true]], "articles": []});
        assert!(strip_dynamic_fields(&law3).get("expired").is_none());
    }

    #[test]
    fn corrupt_or_truncated_pack_returns_none_and_quarantines_broken_files() {
        let dir = mk_tmp("corrupt");
        let store = ParsePackStore::new(dir.clone());
        let sha = "0f0f0f0f".repeat(8);
        store.put_batch(&[(sha.clone(), b"{\"id\":\"1\"}".to_vec())]).unwrap();

        let bpath = store.bucket_path(0x0f);
        let ent = store.load_index(0x0f).live[&sha].clone();
        let mut bytes = fs::read(&bpath).unwrap();
        let flip_pos = ent.offset as usize + ent.comp_len as usize - 1;
        bytes[flip_pos] ^= 0xff;
        fs::write(&bpath, &bytes).unwrap();
        assert!(store.get(&sha).is_none(), "flipped payload byte must miss safely");

        // 파일 절단 시 구조 손상을 감지해 None 반환하되 파일은 보존한다(salvage 기회 유지)
        fs::write(&bpath, &bytes[..3]).unwrap();
        let fresh = ParsePackStore::new(dir.clone());
        assert!(fresh.get(&sha).is_none());
        assert!(bpath.exists(), "truncated pack file must be preserved for salvage, not deleted on get");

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
        let ent = store.load_index(0xab).live[&sha].clone();
        let mut raw = fs::read(&bpath).unwrap();
        let flip_pos = ent.offset as usize + ent.comp_len as usize - 1;
        raw[flip_pos] ^= 0xff;
        fs::write(&bpath, &raw).unwrap();
        assert!(store.get(&sha).is_none(), "corrupted blob must miss");

        store.put_batch(&[(sha.clone(), payload.clone())]).unwrap();
        let recovered = store.get(&sha);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            recovered.as_deref(),
            Some(payload.as_slice()),
            "put_batch must self-heal a corrupted blob record"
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

        assert!(store.put_batch(&[("not-hex".to_string(), p_good.clone())]).is_err());
        assert_eq!(
            store
                .put_batch(&[(sha_good.clone(), p_good.clone()), (sha_bad.clone(), p_bad.clone())])
                .unwrap(),
            2
        );

        let ro = ParsePackStore::new_with_mode(dir.clone(), true);
        assert!(ro.put_batch(&[(sha_good.clone(), p_good.clone())]).is_err());
        assert!(ro.compact_bucket(0xab).is_err());
        assert_eq!(ro.get(&sha_good).as_deref(), Some(p_good.as_slice()));

        // 단일 레코드(sha_bad)의 zstd 페이로드만 손상: 형제(sha_good) 조회·보존되어야 한다(BLK-6).
        let idx_before = store.load_index(0xab);
        let bad_ent = idx_before.live[&sha_bad].clone();
        let bpath = store.bucket_path(0xab);
        let mut blob = fs::read(&bpath).unwrap();
        let flip_pos = bad_ent.offset as usize + bad_ent.comp_len as usize - 1;
        blob[flip_pos] ^= 0xff;
        fs::write(&bpath, &blob).unwrap();

        let fresh_reader = ParsePackStore::new(dir.clone());
        assert!(fresh_reader.get(&sha_bad).is_none(), "damaged record must miss");
        assert_eq!(fresh_reader.get(&sha_good).as_deref(), Some(p_good.as_slice()), "healthy sibling must remain readable");

        // 손상 레코드만 재기록하면 검증된 형제는 보존되고 두 엔트리 모두 정상 조회된다.
        assert_eq!(fresh_reader.put_batch(&[(sha_bad.clone(), p_bad.clone())]).unwrap(), 1);
        assert_eq!(fresh_reader.get(&sha_good).as_deref(), Some(p_good.as_slice()), "sibling must be preserved on single-record repair");
        assert_eq!(fresh_reader.get(&sha_bad).as_deref(), Some(p_bad.as_slice()));

        let _ = fs::remove_dir_all(&dir);
    }

    /// 구버전(CODEC_DEFLATE=1, KPK2 + 별도 .idx) 레코드로 Pack 파일·인덱스를 직접 조립한다(읽기 호환 시험용).
    fn write_legacy_deflate_pack(dir: &Path, bucket: u8, entries: &[(&str, &[u8])]) {
        use flate2::write::DeflateEncoder;
        use flate2::Compression;
        let mut blob = PACK_MAGIC_LEGACY.to_vec();
        let mut idx = BucketIndex::default();
        for (sha, raw) in entries {
            let norm = parse_valid_sha64(sha).unwrap();
            let raw_sha = sha256_bytes(raw);
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(raw).unwrap();
            let comp = enc.finish().unwrap();
            let comp_len = u32::try_from(comp.len()).unwrap();
            let offset = blob.len() as u64;
            blob.push(CODEC_DEFLATE);
            blob.extend_from_slice(&comp_len.to_le_bytes());
            blob.extend_from_slice(&comp);
            idx.live.insert(norm, IndexEntry { offset, comp_len, raw_sha });
            idx.total_records += 1;
        }
        fs::write(dir.join(bucket_filename(bucket)), &blob).unwrap();
        fs::write(dir.join(format!("b{bucket:02x}.idx")), idx.encode().unwrap()).unwrap();
    }

    fn decode_v3_header(rec: &[u8]) -> (u8, i32, u32, usize, usize, u64, [u8; 32], [u8; 32], u32) {
        let codec = rec[0];
        let level = rec[1] as i8 as i32;
        let schema = rec[3] as u32;
        let chunk_size = u32::from_le_bytes(rec[4..8].try_into().unwrap()) as usize;
        let frame_count = u32::from_le_bytes(rec[8..12].try_into().unwrap()) as usize;
        let orig_len = u64::from_le_bytes(rec[12..20].try_into().unwrap());
        let mut raw_sha = [0u8; 32];
        raw_sha.copy_from_slice(&rec[20..52]);
        let mut key_sha = [0u8; 32];
        key_sha.copy_from_slice(&rec[52..84]);
        let checksum = u32::from_le_bytes(rec[84..88].try_into().unwrap());
        (codec, level, schema, chunk_size, frame_count, orig_len, raw_sha, key_sha, checksum)
    }

    fn v3_chunk_spans(rec: &[u8]) -> Vec<(usize, usize)> {
        let frame_count = u32::from_le_bytes(rec[8..12].try_into().unwrap()) as usize;
        let mut pos = REC_HDR_LEN + frame_count * 4;
        let mut spans = Vec::new();
        for i in 0..frame_count {
            let at = REC_HDR_LEN + i * 4;
            let clen = u32::from_le_bytes(rec[at..at + 4].try_into().unwrap()) as usize;
            spans.push((pos, pos + clen));
            pos += clen;
        }
        spans
    }

    #[test]
    fn zstd_self_describing_record_and_deflate_legacy_read_compat_positive_negative() {
        let dir = mk_tmp("zstd_and_deflate");
        let store = ParsePackStore::new(dir.clone());
        let sha_new = "12".repeat(32);
        let sha_old = "13".repeat(32);
        let payload_new = serde_json::to_vec(&json!({"id": "new", "name": "새 zstd 기록", "text": "가나다라".repeat(50)})).unwrap();
        let payload_old = serde_json::to_vec(&json!({"id": "old", "name": "구 deflate 기록", "text": "마바사".repeat(50)})).unwrap();

        // 양성 1: 구버전 deflate(KPK2 + .idx) Pack 은 변경 없이 그대로 읽힌다.
        write_legacy_deflate_pack(&dir, 0x13, &[(sha_old.as_str(), payload_old.as_slice())]);
        let legacy_blob = fs::read(dir.join(bucket_filename(0x13))).unwrap();
        assert_eq!(&legacy_blob[0..4], PACK_MAGIC_LEGACY);
        let legacy_ent = store.load_index(0x13).live[&sha_old].clone();
        assert_eq!(legacy_blob[legacy_ent.offset as usize], CODEC_DEFLATE);
        assert_eq!(store.get(&sha_old).as_deref(), Some(payload_old.as_slice()));

        // 양성 2: 신규 기록은 단일 KPK3 파일(자기서술형 헤더+footer index)과 CODEC_ZSTD 레코드로 쓰인다.
        assert_eq!(store.put_batch(&[(sha_new.clone(), payload_new.clone())]).unwrap(), 1);
        let new_file = fs::read(dir.join(bucket_filename(0x12))).unwrap();
        assert_eq!(&new_file[0..4], PACK_MAGIC);
        let hdr = parse_v3_pack_header(&new_file).expect("self-describing pack header must validate");
        assert_eq!((hdr.codec, hdr.level, hdr.chunk_size), (CODEC_ZSTD, ZSTD_LEVEL, ZSTD_CHUNK_SIZE as u32));
        assert!(!dir.join("b12.idx").exists(), "KPK3 must keep the index inside the single pack file");
        let (records_area, idx12) = split_v3_file(&new_file).unwrap();
        let ent_new = idx12.live[&sha_new].clone();
        let rec = &records_area[ent_new.offset as usize..ent_new.offset as usize + ent_new.comp_len as usize];
        let (codec, level, schema, chunk_size, frame_count, orig_len, raw_sha, key_sha, checksum) = decode_v3_header(rec);
        assert_eq!(codec, CODEC_ZSTD);
        assert_eq!(level, ZSTD_LEVEL);
        assert_eq!(schema, PACK_SCHEMA_VER);
        assert_eq!(chunk_size, ZSTD_CHUNK_SIZE);
        assert_eq!(frame_count, 1);
        assert_eq!(orig_len as usize, payload_new.len());
        assert_eq!(raw_sha, sha256_bytes(&payload_new));
        assert_eq!(key_sha, sha_hex_bytes(&sha_new).unwrap());
        assert_eq!(checksum, crc32(&payload_new));
        assert_eq!(store.get(&sha_new).as_deref(), Some(payload_new.as_slice()));

        // 양성 3: legacy 버킷에 변경이 생기면 버킷 전체가 KPK3 로 무손실 이주하고 기존 레코드도 읽힌다.
        let sha_old2 = "13".repeat(31) + "34";
        let payload_old2 = b"{\"id\":\"old2\"}".to_vec();
        assert_eq!(store.put_batch(&[(sha_old2.clone(), payload_old2.clone())]).unwrap(), 1);
        let migrated_file = fs::read(dir.join(bucket_filename(0x13))).unwrap();
        assert_eq!(&migrated_file[0..4], PACK_MAGIC, "legacy bucket must migrate to KPK3 on write");
        assert!(!dir.join("b13.idx").exists());
        let mixed = ParsePackStore::new(dir.clone());
        assert_eq!(mixed.get(&sha_old).as_deref(), Some(payload_old.as_slice()), "legacy payload must survive lossless migration");
        assert_eq!(mixed.get(&sha_old2).as_deref(), Some(payload_old2.as_slice()));
        assert_eq!(mixed.put_batch(&[(sha_old2.clone(), payload_old2.clone())]).unwrap(), 0);

        // 음성 1: 알 수 없는 코덱·손상된 zstd 페이로드·헤더 체크섬 변조는 패닉 없이 None(안전 Miss)이다.
        let bad_dir = mk_tmp("zstd_bad_codec");
        let bad_store = ParsePackStore::new(bad_dir.clone());
        let sha_bad = "21".repeat(32);
        bad_store.put_batch(&[(sha_bad.clone(), payload_new.clone())]).unwrap();
        let bpath = bad_dir.join(bucket_filename(0x21));
        let ent = bad_store.load_index(0x21).live[&sha_bad].clone();
        let good_file = fs::read(&bpath).unwrap();
        let mut unknown_codec = good_file.clone();
        unknown_codec[ent.offset as usize] = 3;
        fs::write(&bpath, &unknown_codec).unwrap();
        let fresh1 = ParsePackStore::new(bad_dir.clone());
        assert!(fresh1.get(&sha_bad).is_none(), "unknown codec must miss safely");
        let mut corrupt = good_file.clone();
        let last_pos = ent.offset as usize + ent.comp_len as usize - 1;
        corrupt[last_pos] ^= 0xff;
        fs::write(&bpath, &corrupt).unwrap();
        let fresh2 = ParsePackStore::new(bad_dir.clone());
        assert!(fresh2.get(&sha_bad).is_none(), "corrupt zstd payload must miss safely");
        let mut bad_hdr = good_file.clone();
        bad_hdr[12] ^= 0xff;
        fs::write(&bpath, &bad_hdr).unwrap();
        let fresh3 = ParsePackStore::new(bad_dir.clone());
        assert!(fresh3.get(&sha_bad).is_none(), "bad pack header checksum must miss safely");

        // 음성 2: 해제는 됐지만 원본 체크섬·SHA-256 이 헤더와 다른 레코드는 명시 오류로 거부된다.
        let key = "21".repeat(32);
        let (mut rec, _, _) = encode_record_with_chunk_size(&key, &payload_new, ZSTD_LEVEL, 16).unwrap();
        let entry = IndexEntry { offset: 0, comp_len: rec.len() as u32, raw_sha: sha256_bytes(&payload_new) };
        let key_sha = sha_hex_bytes(&key).unwrap();
        assert_eq!(decode_v3_record(&rec, &key_sha, &entry).unwrap(), payload_new);
        rec[84] ^= 0xff;
        let hcrc = crc32(&rec[0..96]);
        rec[96..100].copy_from_slice(&hcrc.to_le_bytes());
        let err = decode_v3_record(&rec, &key_sha, &entry).unwrap_err();
        assert!(err.contains("체크섬"), "checksum mismatch must be explicit: {err}");
        let (mut rec2, _, _) = encode_record_with_chunk_size(&key, &payload_new, ZSTD_LEVEL, 16).unwrap();
        let wrong_sha = sha256_bytes(b"other");
        rec2[20..52].copy_from_slice(&wrong_sha);
        let hcrc2 = crc32(&rec2[0..96]);
        rec2[96..100].copy_from_slice(&hcrc2.to_le_bytes());
        let entry2 = IndexEntry { offset: 0, comp_len: rec2.len() as u32, raw_sha: wrong_sha };
        let err2 = decode_v3_record(&rec2, &key_sha, &entry2).unwrap_err();
        assert!(err2.contains("SHA-256 해시 불일치"), "post-decompress hash mismatch must be explicit: {err2}");
        // 음성 3: 요청 키와 다른 key_sha256 헤더도 거부된다.
        let wrong_key = sha_hex_bytes(&"22".repeat(32)).unwrap();
        let (rec3, _, _) = encode_record_with_chunk_size(&key, &payload_new, ZSTD_LEVEL, 16).unwrap();
        let e3 = IndexEntry { offset: 0, comp_len: rec3.len() as u32, raw_sha: sha256_bytes(&payload_new) };
        let err3 = decode_v3_record(&rec3, &wrong_key, &e3).unwrap_err();
        assert!(err3.contains("키 해시"), "key hash mismatch must be explicit: {err3}");
        // 음성 4: raw_len 과 프레임 수가 맞지 않는 악성 헤더는 디코딩 전에 거부된다.
        let (mut rec4, _, _) = encode_record_with_chunk_size(&key, &payload_new, ZSTD_LEVEL, 16).unwrap();
        rec4[12..20].copy_from_slice(&(MAX_DECOMP_RECORD_BYTES).to_le_bytes());
        let hcrc4 = crc32(&rec4[0..96]);
        rec4[96..100].copy_from_slice(&hcrc4.to_le_bytes());
        let e4 = IndexEntry { offset: 0, comp_len: rec4.len() as u32, raw_sha: sha256_bytes(&payload_new) };
        let err4 = decode_v3_record(&rec4, &key_sha, &e4).unwrap_err();
        assert!(err4.contains("프레임 수 불일치"), "raw_len/frame_count mismatch must fail before allocation: {err4}");

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&bad_dir);
    }

    #[test]
    fn zstd_chunk_boundaries_and_frame_order_are_deterministic_across_threads() {
        let key = "a1".repeat(32);
        let key_sha = sha_hex_bytes(&key).unwrap();
        // 청크 경계: 10바이트를 4바이트 청크로 나누면 [4,4,2] 3개 독립 zstd 프레임이다.
        let raw: Vec<u8> = b"0123456789".to_vec();
        let (rec, rec_len, sha) = encode_record_with_chunk_size(&key, &raw, ZSTD_LEVEL, 4).unwrap();
        assert_eq!(rec.len() as u32, rec_len);
        let (codec, level, schema, chunk_size, frame_count, orig_len, raw_sha, hdr_key, _) = decode_v3_header(&rec);
        assert_eq!((codec, level, schema, chunk_size, frame_count, orig_len), (CODEC_ZSTD, ZSTD_LEVEL, PACK_SCHEMA_VER, 4, 3, 10));
        assert_eq!(raw_sha, sha);
        assert_eq!(hdr_key, key_sha);
        let spans = v3_chunk_spans(&rec);
        assert_eq!(spans.len(), 3);
        for (i, &(s, e)) in spans.iter().enumerate() {
            assert_eq!(&rec[s..s + 4], &ZSTD_FRAME_MAGIC, "chunk {i} must start with its own zstd frame");
            let mut dec = zstd::stream::read::Decoder::new(&rec[s..e]).unwrap();
            let mut out = Vec::new();
            dec.read_to_end(&mut out).unwrap();
            let expect = &raw[i * 4..(i * 4 + 4).min(raw.len())];
            assert_eq!(out, expect, "chunk {i} boundary mismatch");
        }
        let entry = IndexEntry { offset: 0, comp_len: rec.len() as u32, raw_sha: sha };
        assert_eq!(decode_v3_record(&rec, &key_sha, &entry).unwrap(), raw);

        // 2MiB 상수 경계: 2*ZSTD_CHUNK_SIZE+12345 입력은 정확히 [chunk, chunk, 12345] 3프레임으로 나뉜다.
        let big_len = 2 * ZSTD_CHUNK_SIZE + 12345;
        let mut big = vec![0u8; big_len];
        for (i, slot) in big.iter_mut().enumerate() {
            *slot = (i % 251) as u8;
        }
        let (big_rec, _, big_sha) = encode_record_with_chunk_size(&key, &big, ZSTD_LEVEL, ZSTD_CHUNK_SIZE).unwrap();
        let (_, _, _, b_cs, b_fc, b_ol, _, _, _) = decode_v3_header(&big_rec);
        assert_eq!((b_cs, b_fc, b_ol), (ZSTD_CHUNK_SIZE, 3, big_len as u64));
        let big_spans = v3_chunk_spans(&big_rec);
        let frame_raw_lens: Vec<usize> = big_spans
            .iter()
            .map(|&(s, e)| {
                let mut dec = zstd::stream::read::Decoder::new(&big_rec[s..e]).unwrap();
                let mut out = Vec::new();
                dec.read_to_end(&mut out).unwrap();
                out.len()
            })
            .collect();
        assert_eq!(frame_raw_lens, vec![ZSTD_CHUNK_SIZE, ZSTD_CHUNK_SIZE, 12345]);
        let big_entry = IndexEntry { offset: 0, comp_len: big_rec.len() as u32, raw_sha: big_sha };
        assert_eq!(decode_v3_record(&big_rec, &key_sha, &big_entry).unwrap(), big);

        // 결정론: 스레드 수 1 vs 4 vs 8 과 기본 풀에서 전부 바이트 동일한 레코드가 나온다.
        let mid: Vec<u8> = (0..200_000usize).map(|i| ((i * 31) % 251) as u8).collect();
        let one = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap()
            .install(|| encode_record_with_chunk_size(&key, &mid, ZSTD_LEVEL, 4096).unwrap());
        let four = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap()
            .install(|| encode_record_with_chunk_size(&key, &mid, ZSTD_LEVEL, 4096).unwrap());
        let many = rayon::ThreadPoolBuilder::new().num_threads(8).build().unwrap()
            .install(|| encode_record_with_chunk_size(&key, &mid, ZSTD_LEVEL, 4096).unwrap());
        assert_eq!(one.0, four.0, "thread count must not change record bytes");
        assert_eq!(one.0, many.0, "thread count must not change record bytes");
        assert_eq!(one.1, four.1);
        assert_eq!(one.2, four.2);
        // 프레임 순서 결정론: 청크를 역순으로 압축 완료해도 정방향 인덱스로 조립하면 같은 바이트다.
        let chunks: Vec<&[u8]> = mid.chunks(4096).collect();
        let mut comps: Vec<Option<Vec<u8>>> = vec![None; chunks.len()];
        for idx in (0..chunks.len()).rev() {
            let mut comp = new_compressor(ZSTD_LEVEL).unwrap();
            comps[idx] = Some(comp.compress(chunks[idx]).unwrap());
        }
        let comps: Vec<Vec<u8>> = comps.into_iter().map(Option::unwrap).collect();
        let spans = v3_chunk_spans(&one.0);
        for (i, &(s, e)) in spans.iter().enumerate() {
            assert_eq!(&one.0[s..e], comps[i].as_slice(), "frame {i} must be the chunk-{i} compressed bytes in order");
        }
        // 평탄 병렬: 여러 레코드를 한 번에 압축해도 레코드별 단일 압축과 바이트가 같다.
        let raws: Vec<Vec<u8>> = (0..7u32).map(|i| mid[..(10_000 + i as usize * 777).min(mid.len())].to_vec()).collect();
        let keys: Vec<String> = (0..7u32).map(|i| key_of("ab", i)).collect();
        let inputs: Vec<(&str, &[u8])> = keys.iter().enumerate().map(|(i, k)| (k.as_str(), raws[i].as_slice())).collect();
        let flat = encode_records_flat(&inputs, ZSTD_LEVEL, 4096).unwrap();
        for (i, flat_rec) in flat.iter().enumerate() {
            let solo = encode_record_with_chunk_size(&keys[i], &raws[i], ZSTD_LEVEL, 4096).unwrap();
            assert_eq!(&flat_rec.0, &solo.0, "flat parallel record {i} must match solo encoding");
        }
    }

    #[test]
    fn compaction_threshold_29_30_31_and_overwrite_respects_dead_ratio_gate() {
        let mk = |total: u64, dead: u64| BucketIndex { live: BTreeMap::new(), total_records: total, dead_records: dead };
        assert!(!mk(100, 29).needs_compaction());
        assert!(!mk(100, 30).needs_compaction());
        assert!(mk(100, 31).needs_compaction());
        assert!(!mk(15, 15).needs_compaction());
        assert!(mk(16, 5).needs_compaction());

        let dir = mk_tmp("compact_gate");
        let store = ParsePackStore::new(dir.clone());
        let keys: Vec<String> = (0u32..100).map(|i| key_of("00", i)).collect();
        let entries: Vec<(String, Vec<u8>)> = keys
            .iter()
            .enumerate()
            .map(|(i, k)| (k.clone(), format!("{{\"v\":\"{i}\"}}\n").into_bytes()))
            .collect();
        assert_eq!(store.put_batch(&entries).unwrap(), 100);
        assert_eq!(store.load_index(0x00).total_records, 100);
        let blob_before = fs::read(dir.join("b00.pack")).unwrap().len();

        for i in 0..42usize {
            let v = format!("{{\"v\":\"new-{i}\"}}\n").into_bytes();
            assert_eq!(store.put_batch(&[(keys[i].clone(), v)]).unwrap(), 1);
        }
        let ix = store.load_index(0x00);
        assert_eq!((ix.total_records, ix.dead_records), (142, 42), "overwrite below 30% must not compact");
        assert!(fs::read(dir.join("b00.pack")).unwrap().len() > blob_before, "dead records remain appended");
        assert_eq!(store.get(&keys[41]).unwrap(), b"{\"v\":\"new-41\"}\n".to_vec());
        assert_eq!(store.get(&keys[42]).unwrap(), b"{\"v\":\"42\"}\n".to_vec());

        let v43 = b"{\"v\":\"new-42\"}\n".to_vec();
        assert_eq!(store.put_batch(&[(keys[42].clone(), v43.clone())]).unwrap(), 1);
        let ix2 = store.load_index(0x00);
        assert_eq!((ix2.total_records, ix2.dead_records), (100, 0), "dead ratio > 30% must compact");
        assert_eq!(store.get(&keys[42]).unwrap(), v43);
        assert_eq!(store.get(&keys[0]).unwrap(), b"{\"v\":\"new-0\"}\n".to_vec());
        assert_eq!(store.get(&keys[99]).unwrap(), b"{\"v\":\"99\"}\n".to_vec());

        let _ = fs::remove_dir_all(&dir);
    }

    fn snapshot_dir(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut entries: Vec<_> = fs::read_dir(root).unwrap().map(|e| e.unwrap().path()).collect();
        entries.sort();
        for p in entries {
            if p.is_file() {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                out.insert(name, fs::read(&p).unwrap());
            }
        }
        out
    }

    #[test]
    fn resume_after_mid_failure_and_partial_buckets_is_byte_identical_to_full_build() {
        let entries: Vec<(String, Vec<u8>)> = (0u32..96)
            .map(|k| {
                let key = format!("{:02x}{:02x}{:060x}", k & 0xff, k & 0xff, k);
                let body = format!("{{\"k\":{k},\"text\":\"resume-{}\"}}\n", "가나".repeat(20)).into_bytes();
                (key, body)
            })
            .collect();
        // 기준: 한 번에 전부 기록한 콜드 전체 빌드.
        let ref_dir = mk_tmp("resume_ref");
        let ref_store = ParsePackStore::new(ref_dir.clone());
        assert_eq!(ref_store.put_batch(&entries).unwrap(), entries.len());
        let ref_snap = snapshot_dir(&ref_dir);
        assert!(ref_snap.contains_key(MANIFEST_FILE));
        assert!(ref_snap.keys().all(|n| !n.ends_with(".idx")), "single-file pack must not leave .idx files");

        // 재개: 먼저 앞쪽 32버킷(entries 0..32)을 완료한 뒤, 중간 실패를 주입한다.
        let res_dir = mk_tmp("resume_partial");
        let res_store = ParsePackStore::new(res_dir.clone());
        let first = &entries[..32];
        assert_eq!(res_store.put_batch(first).unwrap(), 32);
        let manifest_before: Value = serde_json::from_slice(&fs::read(res_dir.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(manifest_before["buckets"].as_object().unwrap().len(), 32, "completed buckets must be in manifest");

        // (1) 완료 버킷 0x03 은 손대지 않고 메타데이터가 유지돼야 한다(재실행 시 건너뜀 검증).
        let untouched_before = fs::metadata(res_dir.join("b03.pack")).unwrap();
        let untouched_mtime = untouched_before.modified().unwrap();
        #[cfg(unix)]
        let untouched_ino = {
            use std::os::unix::fs::MetadataExt;
            untouched_before.ino()
        };

        // (2) 부분 기록 시뮬레이션 A: 매니페스트에 없는 KPK3 버킷 0x20 은 파일이 반쯤 있어도 완료로 인정하면 안 된다.
        let ref_b20 = fs::read(ref_dir.join("b20.pack")).unwrap();
        fs::write(res_dir.join("b20.pack"), &ref_b20[..ref_b20.len() / 2]).unwrap();
        // (3) 부분 기록 시뮬레이션 B: 매니페스트에 있는 완료 버킷 0x05 의 바이트를 훼손(해시 불일치)한다.
        let mut b05 = fs::read(res_dir.join("b05.pack")).unwrap();
        let l = b05.len() - 1;
        b05[l] ^= 0xff;
        fs::write(res_dir.join("b05.pack"), &b05).unwrap();
        // (4) 임시 파일 잔재(중단된 tmp)도 재개 쓰기가 방해받지 않아야 한다.
        fs::write(res_dir.join("b20.pack.999999.0.123.tmp"), b"partial-tmp").unwrap();

        let written = res_store.put_batch(&entries).unwrap();
        assert_eq!(
            written,
            entries.len() - 32 + 1,
            "only incomplete(0x20) and damaged(0x05) buckets should be rewritten"
        );
        fs::remove_file(res_dir.join("b20.pack.999999.0.123.tmp")).unwrap();
        let res_snap = snapshot_dir(&res_dir);
        assert_eq!(
            res_snap.keys().collect::<Vec<_>>(),
            ref_snap.keys().collect::<Vec<_>>(),
            "resume file set must match cold full build"
        );
        for (name, bytes) in &ref_snap {
            assert_eq!(res_snap.get(name), Some(bytes), "resumed bucket file {name} must be byte-identical to full build");
        }
        // 완료 버킷 0x03 은 재작성되지 않았다(mtime·ino 동일 → 무변경 구간 재압축·재스캔 없음, O(Δ)).
        let untouched_after = fs::metadata(res_dir.join("b03.pack")).unwrap();
        assert_eq!(untouched_mtime, untouched_after.modified().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(untouched_ino, untouched_after.ino());
        }

        // 전체 재실행은 변경이 없으므로 기록 0건이고 파일을 다시 쓰지 않는다.
        let before_noop = fs::metadata(res_dir.join("b20.pack")).unwrap().modified().unwrap();
        assert_eq!(res_store.put_batch(&entries).unwrap(), 0);
        let after_noop = fs::metadata(res_dir.join("b20.pack")).unwrap().modified().unwrap();
        assert_eq!(before_noop, after_noop, "no-op rerun must not rewrite bucket files");

        let _ = fs::remove_dir_all(&ref_dir);
        let _ = fs::remove_dir_all(&res_dir);
    }

    #[test]
    fn inv03_issue1061_same_length_flip_after_put_batch_rewrites_bucket() {
        // 같은 스토어 인스턴스에서 버킷 기록 직후 같은 길이로 마지막 바이트만 뒤집으면
        // mtime 틱이 같아도 verified_cache 단축이 손상을 놓치지 않아야 한다(#1061).
        let dir = mk_tmp("1061_same_len_flip");
        let store = ParsePackStore::new(dir.clone());
        let key = format!("{:02x}{:02x}{:060x}", 0x05u8, 0x05u8, 5u32);
        let body: Vec<u8> = b"{\"k\":5,\"text\":\"1061\"}\n".to_vec();
        let batch: Vec<(String, Vec<u8>)> = vec![(key.clone(), body.clone())];
        assert_eq!(store.put_batch(&batch).unwrap(), 1);
        let bpath = dir.join("b05.pack");
        let good = fs::read(&bpath).unwrap();
        let orig_mtime = fs::metadata(&bpath).unwrap().modified().unwrap();
        let orig_meta =
            ParsePackStore::file_meta_key(&bpath).expect("버킷 파일 메타 키가 존재해야 한다");

        // 음성 대조(INV-10): 파일 바이트와 메타가 무변경이면 verified_cache 단축이 적중해 재작성하지 않는다.
        assert_eq!(store.put_batch(&batch).unwrap(), 0);
        assert_eq!(
            fs::metadata(&bpath).unwrap().modified().unwrap(),
            orig_mtime
        );

        // idx_cache 만 비워 단축 내부에서 하류 경로로 떨어질 때도 선읽기 버퍼를 재사용해 무재작성(0) 및 idx_cache 복구를 보장한다.
        store.idx_cache.lock().unwrap().clear();
        assert_eq!(store.put_batch(&batch).unwrap(), 0);
        assert!(store.idx_cache.lock().unwrap().contains_key(&0x05));
        assert_eq!(
            fs::metadata(&bpath).unwrap().modified().unwrap(),
            orig_mtime
        );

        // 양성 대조(INV-03/INV-10): 마지막 바이트를 뒤집고 mtime 을 원래 값으로 되돌려
        // 파일시스템 틱 타이밍과 무관하게 동일 (len, mtime_ns) 단축 진입을 결정론적으로 강제한다.
        let mut flipped = good.clone();
        let l = flipped.len() - 1;
        flipped[l] ^= 0xff;
        assert_eq!(flipped.len(), good.len());
        fs::write(&bpath, &flipped).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&bpath)
            .unwrap()
            .set_modified(orig_mtime)
            .unwrap();
        assert_eq!(
            ParsePackStore::file_meta_key(&bpath),
            Some(orig_meta),
            "동일 (len, mtime_ns) 조건이 결정론적으로 고정되어야 공허 통과가 아니다"
        );
        {
            let vguard = store.verified_cache.lock().unwrap();
            let (vl, vm, _, vkeys) = vguard
                .get(&0x05)
                .expect("verified_cache 항목이 살아 있어야 한다");
            assert_eq!((*vl, *vm), orig_meta);
            assert!(vkeys.contains(&key));
        }

        assert_eq!(
            store.put_batch(&batch).unwrap(),
            1,
            "손상 버킷은 재작성돼야 한다"
        );
        assert_eq!(
            fs::read(&bpath).unwrap(),
            good,
            "재작성 후 바이트가 원본과 같아야 한다"
        );
        assert_eq!(store.get(&key).as_deref(), Some(body.as_slice()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn perf_271_cold_vs_single_bucket_incremental_and_chunk_parallel_measurement() {
        use std::time::Instant;
        let dir = mk_tmp("perf_271");
        let store = ParsePackStore::new(dir.clone());
        // 64버킷 × 4레코드 × 64KiB = 256레코드(약 16MiB 원문).
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        for b in 0u32..64 {
            for j in 0u32..4 {
                let key = format!("{:02x}{:02x}{:060x}", b, j, b * 10 + j);
                let mut v = Vec::with_capacity(64 * 1024);
                let seed = (b * 131 + j * 17) as u8;
                for i in 0..(64 * 1024) {
                    v.push(((i as u32 * 31 + seed as u32) % 251) as u8);
                }
                entries.push((key, v));
            }
        }
        let cold_t = Instant::now();
        assert_eq!(store.put_batch(&entries).unwrap(), entries.len());
        let cold_ms = cold_t.elapsed().as_secs_f64() * 1000.0;

        // 1버킷(레코드 1개) 증분 갱신: 바뀐 버킷만 다시 쓰고 나머지는 건드리지 않는다.
        let mut changed = entries[42].1.clone();
        changed[0] ^= 0xff;
        let incr_key = entries[42].0.clone();
        let untouched_mtime = fs::metadata(dir.join("b3f.pack")).unwrap().modified().unwrap();
        let incr_t = Instant::now();
        assert_eq!(store.put_batch(&[(incr_key.clone(), changed.clone())]).unwrap(), 1);
        let incr_ms = incr_t.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(store.get(&incr_key).unwrap(), changed);
        assert_eq!(fs::metadata(dir.join("b3f.pack")).unwrap().modified().unwrap(), untouched_mtime);
        // 재실행 0건(무변경 구간 재압축·재쓰기 없음).
        let mut entries_updated = entries.clone();
        entries_updated[42].1 = changed.clone();
        let noop_t = Instant::now();
        assert_eq!(store.put_batch(&entries_updated).unwrap(), 0);
        let noop_ms = noop_t.elapsed().as_secs_f64() * 1000.0;

        // 1버킷 큰 기록(32MiB = 2MiB 청크 16개) 평탄 병렬 압축: 1스레드 vs 4스레드 시간과 바이트 동일성.
        let mut big = Vec::with_capacity(32 * 1024 * 1024);
        for i in 0..(32 * 1024 * 1024usize) {
            big.push(((i * 2654435761usize >> 13) & 0xff) as u8);
        }
        let big_key = "77".repeat(32);
        let inputs: Vec<(&str, &[u8])> = vec![(big_key.as_str(), big.as_slice())];
        let pool1 = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
        let pool4 = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
        let t1 = Instant::now();
        let enc1 = pool1.install(|| encode_records_flat(&inputs, ZSTD_LEVEL, ZSTD_CHUNK_SIZE).unwrap());
        let ms1 = t1.elapsed().as_secs_f64() * 1000.0;
        let t4 = Instant::now();
        let enc4 = pool4.install(|| encode_records_flat(&inputs, ZSTD_LEVEL, ZSTD_CHUNK_SIZE).unwrap());
        let ms4 = t4.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(enc1[0].0, enc4[0].0, "chunk-parallel output must be byte-identical to single-thread output");
        let speedup = if ms4 > 0.0 { ms1 / ms4 } else { 0.0 };

        // 1버킷 다중 레코드(32 × 1MiB) 평탄 병렬: 1스레드 vs 4스레드.
        let recs: Vec<Vec<u8>> = (0..32u32)
            .map(|k| {
                let mut v = Vec::with_capacity(1024 * 1024);
                for i in 0..(1024 * 1024usize) {
                    v.push((((i as u32).wrapping_mul(31).wrapping_add(k * 7)) % 251) as u8);
                }
                v
            })
            .collect();
        let keys: Vec<String> = (0..32u32).map(|k| format!("78{:062x}", k)).collect();
        let multi_inputs: Vec<(&str, &[u8])> = keys.iter().enumerate().map(|(i, k)| (k.as_str(), recs[i].as_slice())).collect();
        let tm1 = Instant::now();
        let men1 = pool1.install(|| encode_records_flat(&multi_inputs, ZSTD_LEVEL, ZSTD_CHUNK_SIZE).unwrap());
        let mms1 = tm1.elapsed().as_secs_f64() * 1000.0;
        let tm4 = Instant::now();
        let men4 = pool4.install(|| encode_records_flat(&multi_inputs, ZSTD_LEVEL, ZSTD_CHUNK_SIZE).unwrap());
        let mms4 = tm4.elapsed().as_secs_f64() * 1000.0;
        for i in 0..men1.len() {
            assert_eq!(men1[i].0, men4[i].0);
        }
        let mspeed = if mms4 > 0.0 { mms1 / mms4 } else { 0.0 };
        println!(
            "[271-perf] cold_full_256rec_16MiB_ms={cold_ms:.3} single_bucket_incremental_ms={incr_ms:.3} noop_rerun_ms={noop_ms:.3} | 32MiB_1rec_(16x2MiB_chunks)_1t_ms={ms1:.3} 4t_ms={ms4:.3} speedup={speedup:.2}x | 32x1MiB_1bucket_1t_ms={mms1:.3} 4t_ms={mms4:.3} speedup={mspeed:.2}x threads={}", rayon::current_num_threads()
        );
        assert!(cold_ms > 0.0 && incr_ms >= 0.0);
        assert!(ms1 > 0.0 && mms1 > 0.0);
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn nb_committed_corrupt_record_self_heals_on_reput() {
        let dir = mk_tmp("nb_self_heal");
        let store = ParsePackStore::new(dir.clone());
        let sha = "3a".to_string() + &"b".repeat(62);
        let sib = "3a".to_string() + &"c".repeat(62);
        let raw = br#"{"id":"heal"}"#.to_vec();
        let sib_raw = br#"{"id":"sib"}"#.to_vec();
        store.put_batch(&[(sha.clone(), raw.clone()), (sib.clone(), sib_raw.clone())]).unwrap();
        // 양성: 건강한 동일 재기록은 건너뛴다.
        assert_eq!(store.put_batch(&[(sha.clone(), raw.clone())]).unwrap(), 0);
        // 음성: 레코드를 깨고 매니페스트 해시까지 맞춘 커밋 손상도 재기록으로 치유된다.
        let bucket = bucket_of_sha(&sha).unwrap();
        let ent = store.load_index(bucket).live[&sha].clone();
        let bpath = store.bucket_path(bucket);
        let mut bytes = fs::read(&bpath).unwrap();
        bytes[ent.offset as usize + ent.comp_len as usize - 1] ^= 0xff;
        fs::write(&bpath, &bytes).unwrap();
        let manifest = json!({"schema": MANIFEST_SCHEMA, "buckets": {format!("{bucket:02x}"): {"file_sha256": sha256_hex(&bytes)}}});
        fs::write(dir.join(MANIFEST_FILE), serde_json::to_vec(&manifest).unwrap()).unwrap();
        let fresh = ParsePackStore::new(dir.clone());
        assert_eq!(fresh.put_batch(&[(sha.clone(), raw.clone())]).unwrap(), 1, "corrupt committed record must be rewritten");
        assert_eq!(fresh.get(&sha).as_deref(), Some(raw.as_slice()));
        assert_eq!(fresh.get(&sib).as_deref(), Some(sib_raw.as_slice()), "sibling must be preserved");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn blk_multi_flush_interleaved_keys_match_cold_layout() {
        let dir_a = mk_tmp("blk_cold");
        let dir_b = mk_tmp("blk_multi");
        let mk = |c: &str| format!("5a{}", c.repeat(62));
        let items: Vec<(String, Vec<u8>)> = ["1", "5", "9"].iter().map(|c| (mk(c), format!("v{c}").into_bytes())).collect();
        let cold = ParsePackStore::new(dir_a.clone());
        cold.put_batch(&items).unwrap();
        let multi = ParsePackStore::new(dir_b.clone());
        multi.put_batch(&items[2..]).unwrap();
        multi.put_batch(&items[..1]).unwrap();
        multi.put_batch(&items[1..2]).unwrap();
        let bucket = bucket_of_sha(&items[0].0).unwrap();
        assert_eq!(
            fs::read(dir_a.join(bucket_filename(bucket))).unwrap(),
            fs::read(dir_b.join(bucket_filename(bucket))).unwrap(),
            "multi-flush interleaved layout must equal cold layout"
        );
        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn inv10_blk2_reverse_cold_vs_multi_flush_and_salvaged_footer_corruption_zero_diff() {
        let dir_sorted = mk_tmp("inv10_blk2_sorted");
        let dir_reverse = mk_tmp("inv10_blk2_reverse");
        let dir_multi = mk_tmp("inv10_blk2_multi");
        let mk = |c: &str| format!("9f{}", c.repeat(62));
        let sorted_items: Vec<(String, Vec<u8>)> = ["1", "5", "9"]
            .iter()
            .map(|c| (mk(c), format!("{{\"id\":\"{c}\"}}").into_bytes()))
            .collect();
        let reverse_items: Vec<(String, Vec<u8>)> = sorted_items.iter().rev().cloned().collect();

        ParsePackStore::new(dir_sorted.clone()).put_batch(&sorted_items).unwrap();
        ParsePackStore::new(dir_reverse.clone()).put_batch(&reverse_items).unwrap();
        let multi = ParsePackStore::new(dir_multi.clone());
        multi.put_batch(&sorted_items[2..]).unwrap();
        multi.put_batch(&sorted_items[..1]).unwrap();
        multi.put_batch(&sorted_items[1..2]).unwrap();

        let b_sorted = fs::read(dir_sorted.join("b9f.pack")).unwrap();
        let b_reverse = fs::read(dir_reverse.join("b9f.pack")).unwrap();
        let b_multi = fs::read(dir_multi.join("b9f.pack")).unwrap();
        assert_eq!(b_sorted, b_reverse, "reverse-order cold build must match canonical key-sorted cold build (0-Diff)");
        assert_eq!(b_sorted, b_multi, "multi-flush interleaved build must match reverse-order cold build (0-Diff)");

        // BLK-7 / #412 BLK-3: footer(KIX2/KEND)가 절단되어 split_v3_file 이 실패하는 손상 버킷에서도
        // 조회는 파일을 지우지 않고(안전 Miss), 다음 단일 키 put_batch 가 앞쪽 자기서술형 형제 레코드를 모두 건진다.
        let dir_sal = mk_tmp("inv10_blk7_footer_salvage");
        let sal_store = ParsePackStore::new(dir_sal.clone());
        let k1 = format!("7e{}", "1".repeat(62));
        let k2 = format!("7e{}", "5".repeat(62));
        let k3 = format!("7e{}", "9".repeat(62));
        let v1 = br#"{"id":"sib1"}"#.to_vec();
        let v2 = br#"{"id":"sib2"}"#.to_vec();
        let v3_old = br#"{"id":"req_old"}"#.to_vec();
        let v3_new = br#"{"id":"req_new"}"#.to_vec();
        assert_eq!(
            sal_store
                .put_batch(&[(k1.clone(), v1.clone()), (k2.clone(), v2.clone()), (k3.clone(), v3_old)])
                .unwrap(),
            3
        );
        let b7e = dir_sal.join("b7e.pack");
        let mut raw_pack = fs::read(&b7e).unwrap();
        // footer trailer(KEND/KIX2) 절단: split_v3_file 이 반드시 실패해야 한다(음성 대조).
        raw_pack.truncate(raw_pack.len() - 10);
        assert!(split_v3_file(&raw_pack).is_err(), "truncated footer must fail split_v3_file");
        fs::write(&b7e, &raw_pack).unwrap();

        let reader = ParsePackStore::new(dir_sal.clone());
        assert!(reader.get(&k1).is_none(), "corrupt footer must miss safely on get");
        assert!(b7e.exists(), "get on corrupt footer must preserve bucket file for linear salvage");

        assert_eq!(reader.put_batch(&[(k3.clone(), v3_new.clone())]).unwrap(), 1);
        assert_eq!(reader.get(&k1).as_deref(), Some(v1.as_slice()), "intact sibling k1 must be salvaged across footer truncation");
        assert_eq!(reader.get(&k2).as_deref(), Some(v2.as_slice()), "intact sibling k2 must be salvaged across footer truncation");
        assert_eq!(reader.get(&k3).as_deref(), Some(v3_new.as_slice()), "rewritten key k3 must reflect new payload");

        // 매니페스트까지 위조된 footer 손상 버킷에서도 선형 스캔 salvage 로 형제가 보존된다.
        let mut raw_pack2 = fs::read(&b7e).unwrap();
        let last = raw_pack2.len() - 1;
        raw_pack2[last] ^= 0xff;
        assert!(split_v3_file(&raw_pack2).is_err());
        fs::write(&b7e, &raw_pack2).unwrap();
        let forged_manifest = json!({
            "schema": MANIFEST_SCHEMA,
            "buckets": { "7e": { "file_sha256": sha256_hex(&raw_pack2) } }
        });
        fs::write(dir_sal.join(MANIFEST_FILE), serde_json::to_vec(&forged_manifest).unwrap()).unwrap();
        let forged_store = ParsePackStore::new(dir_sal.clone());
        let v2_new = br#"{"id":"sib2_updated"}"#.to_vec();
        assert_eq!(forged_store.put_batch(&[(k2.clone(), v2_new.clone())]).unwrap(), 1);
        assert_eq!(forged_store.get(&k1).as_deref(), Some(v1.as_slice()));
        assert_eq!(forged_store.get(&k2).as_deref(), Some(v2_new.as_slice()));
        assert_eq!(forged_store.get(&k3).as_deref(), Some(v3_new.as_slice()));

        let _ = fs::remove_dir_all(&dir_sorted);
        let _ = fs::remove_dir_all(&dir_reverse);
        let _ = fs::remove_dir_all(&dir_multi);
        let _ = fs::remove_dir_all(&dir_sal);
    }

    #[test]
    fn inv10_nb2_verified_cache_per_key_self_heals_corrupt_sibling_on_same_store() {
        let dir = mk_tmp("inv10_nb2_per_key_verified");
        let store = ParsePackStore::new(dir.clone());
        let k_good = format!("3b{}", "1".repeat(62));
        let k_bad = format!("3b{}", "9".repeat(62));
        let v_good = br#"{"id":"good"}"#.to_vec();
        let v_bad = br#"{"id":"bad"}"#.to_vec();
        store
            .put_batch(&[(k_good.clone(), v_good.clone()), (k_bad.clone(), v_bad.clone())])
            .unwrap();

        let bucket = 0x3bu8;
        let bad_ent = store.load_index(bucket).live[&k_bad].clone();
        let bpath = store.bucket_path(bucket);
        let mut bytes = fs::read(&bpath).unwrap();
        bytes[bad_ent.offset as usize + bad_ent.comp_len as usize - 1] ^= 0xff;
        fs::write(&bpath, &bytes).unwrap();
        let forged = json!({
            "schema": MANIFEST_SCHEMA,
            "buckets": { "3b": { "file_sha256": sha256_hex(&bytes) } }
        });
        fs::write(dir.join(MANIFEST_FILE), serde_json::to_vec(&forged).unwrap()).unwrap();

        // 동일 ParsePackStore 인스턴스에서 먼저 건강한 k_good 만 put_batch 해 verified_cache 를 채운 뒤,
        // get(&k_bad) 호출 없이 곧바로 손상된 형제 k_bad 를 put_batch 해도 단축 오적중 없이 자기치유돼야 한다.
        let same_store = ParsePackStore::new(dir.clone());
        assert_eq!(same_store.put_batch(&[(k_good.clone(), v_good.clone())]).unwrap(), 0);
        assert_eq!(same_store.put_batch(&[(k_good.clone(), v_good.clone())]).unwrap(), 0);
        assert_eq!(
            same_store.put_batch(&[(k_bad.clone(), v_bad.clone())]).unwrap(),
            1,
            "unverified corrupt sibling must not hit verified_cache shortcut"
        );
        assert_eq!(same_store.get(&k_good).as_deref(), Some(v_good.as_slice()));
        assert_eq!(same_store.get(&k_bad).as_deref(), Some(v_bad.as_slice()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_nb4_append_path_keeps_unverified_corrupt_sibling_out_of_verified_cache_and_self_heals() {
        let dir = mk_tmp("inv10_nb4_append_self_heal");
        let store = ParsePackStore::new(dir.clone());
        let k1 = format!("3c{}", "1".repeat(62));
        let k2_bad = format!("3c{}", "5".repeat(62));
        let k4_new = format!("3c{}", "9".repeat(62));
        let v1 = br#"{"id":"good_1"}"#.to_vec();
        let v2 = br#"{"id":"corrupt_2"}"#.to_vec();
        let v4 = br#"{"id":"appended_4"}"#.to_vec();

        assert_eq!(
            store.put_batch(&[(k1.clone(), v1.clone()), (k2_bad.clone(), v2.clone())]).unwrap(),
            2
        );

        // Corrupt k2_bad's compressed payload byte and forge manifest.json to match the damaged bucket file.
        let bucket = 0x3cu8;
        let bad_ent = store.load_index(bucket).live[&k2_bad].clone();
        let bpath = store.bucket_path(bucket);
        let mut bytes = fs::read(&bpath).unwrap();
        bytes[bad_ent.offset as usize + bad_ent.comp_len as usize - 1] ^= 0xff;
        fs::write(&bpath, &bytes).unwrap();
        let forged = json!({
            "schema": MANIFEST_SCHEMA,
            "buckets": { "3c": { "file_sha256": sha256_hex(&bytes) } }
        });
        fs::write(dir.join(MANIFEST_FILE), serde_json::to_vec(&forged).unwrap()).unwrap();

        // Same ParsePackStore instance:
        // 1) Pre-verify healthy sibling k1 (`pending.is_empty()` -> `verified_keys = {k1}`).
        // 2) Append larger key `k4_new > k2_bad` (`!interleaves`, `canonical == true`, `dead_records == 0` -> pure append path!).
        // 3) Re-putting `k1` and `k4_new` must hit `verified_cache` (`Ok(0)`, zero disk rewrite),
        //    whereas `put_batch` on unverified corrupt sibling `k2_bad` (without calling `get(&k2_bad)` first)
        //    MUST NOT false-hit `verified_cache` and MUST immediately rewrite & self-heal `k2_bad` (`Ok(1)`)!
        let same_store = ParsePackStore::new(dir.clone());
        assert_eq!(same_store.put_batch(&[(k1.clone(), v1.clone())]).unwrap(), 0);
        assert_eq!(same_store.put_batch(&[(k4_new.clone(), v4.clone())]).unwrap(), 1);
        assert_eq!(
            same_store.load_index(bucket).dead_records,
            0,
            "non-interleaved canonical append must take the non-compacting append path"
        );

        let sha_after_append = sha256_hex(&fs::read(&bpath).unwrap());
        assert_eq!(
            same_store.put_batch(&[(k1.clone(), v1.clone()), (k4_new.clone(), v4.clone())]).unwrap(),
            0,
            "previously verified k1 and newly appended k4_new must hit verified_cache shortcut"
        );
        assert_eq!(
            sha256_hex(&fs::read(&bpath).unwrap()),
            sha_after_append,
            "verified_cache shortcut on healthy keys must not rewrite bucket file"
        );

        assert_eq!(
            same_store.put_batch(&[(k2_bad.clone(), v2.clone())]).unwrap(),
            1,
            "NB-4: pure append of k4_new must NOT mark unverified corrupt sibling k2_bad as verified"
        );

        let reader = ParsePackStore::new(dir.clone());
        assert_eq!(reader.get(&k1).as_deref(), Some(v1.as_slice()));
        assert_eq!(reader.get(&k2_bad).as_deref(), Some(v2.as_slice()));
        assert_eq!(reader.get(&k4_new).as_deref(), Some(v4.as_slice()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1101_manifest_semantic_ver_binding_foreign_purge_and_old_schema_reject() {
        let base = mk_tmp("semver_binding");
        let v1 = "1111111111111111";
        let v2 = "2222222222222222";
        let v3 = "3333333333333333";
        let dir_v1 = base.join(format!("parse_ctx_v_{v1}"));
        let dir_v2 = base.join(format!("parse_ctx_v_{v2}"));
        let dir_v3 = base.join(format!("parse_ctx_v_{v3}"));
        let k1 = format!("4a{}", "1".repeat(62));
        let k2 = format!("4a{}", "2".repeat(62));
        let b1 = br#"{"id":"v1-a"}"#.to_vec();
        let b2 = br#"{"id":"v1-b"}"#.to_vec();

        // 양성: 버전 규격 디렉터리는 semantic_ver 를 기록하고 일치할 때만 읽힌다.
        let s1 = ParsePackStore::new(dir_v1.clone());
        assert_eq!(s1.put_batch(&[(k1.clone(), b1.clone()), (k2.clone(), b2.clone())]).unwrap(), 2);
        let m1: Value = serde_json::from_slice(&fs::read(dir_v1.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(m1["schema"], json!(MANIFEST_SCHEMA));
        assert_eq!(m1["semantic_ver"], json!(v1));
        assert_eq!(s1.get(&k1).as_deref(), Some(b1.as_slice()));

        // 음성: 의미 버전이 다른 디렉터리로 복사된 Pack 은 절대 히트하지 않고, put 시 옛 기록을 salvage 하지 않는다.
        fs::create_dir_all(&dir_v2).unwrap();
        for ent in fs::read_dir(&dir_v1).unwrap().flatten() {
            fs::copy(ent.path(), dir_v2.join(ent.file_name())).unwrap();
        }
        let s2 = ParsePackStore::new(dir_v2.clone());
        assert!(s2.get(&k1).is_none(), "foreign semantic_ver manifest must miss under {v2}");
        let new_b1 = br#"{"id":"v2-a"}"#.to_vec();
        assert_eq!(s2.put_batch(&[(k1.clone(), new_b1.clone())]).unwrap(), 1);
        let m2: Value = serde_json::from_slice(&fs::read(dir_v2.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(m2["semantic_ver"], json!(v2));
        assert_eq!(s2.get(&k1).as_deref(), Some(new_b1.as_slice()));
        assert!(s2.get(&k2).is_none(), "untouched foreign bucket record must not survive under {v2}");

        // 음성: 옛 스키마(의미 버전 없음) 매니페스트는 버전 디렉터리에서 다른 의미 버전으로 간주해 거부한다.
        fs::create_dir_all(&dir_v3).unwrap();
        for ent in fs::read_dir(&dir_v1).unwrap().flatten() {
            let name = ent.file_name();
            if name != MANIFEST_FILE {
                fs::copy(ent.path(), dir_v3.join(&name)).unwrap();
            }
        }
        let mut old_manifest = m1.clone();
        old_manifest["schema"] = json!(2);
        old_manifest.as_object_mut().unwrap().remove("semantic_ver");
        fs::write(dir_v3.join(MANIFEST_FILE), serde_json::to_vec(&old_manifest).unwrap()).unwrap();
        let s3 = ParsePackStore::new(dir_v3.clone());
        assert!(s3.get(&k1).is_none(), "old schema manifest without semantic_ver must be rejected in versioned dir");

        // 양성(대조): 버전 규격이 아닌 임의 이름 디렉터리는 기존처럼 동작한다.
        let custom = base.join("custom_pack");
        let sc = ParsePackStore::new(custom.clone());
        assert_eq!(sc.put_batch(&[(k1.clone(), b1.clone())]).unwrap(), 1);
        let mc: Value = serde_json::from_slice(&fs::read(custom.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(mc["semantic_ver"], json!(""));
        assert_eq!(sc.get(&k1).as_deref(), Some(b1.as_slice()));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1104_versioned_dir_never_reads_or_salvages_unattested_buckets() {
        // INV-10 양성/음성 대조: 버전 규격 디렉터리에서는 매니페스트가 의미 버전과 버킷 해시를
        // 증명할 때만 레코드를 읽고, 증명되지 않는 버킷은 조회·salvage 둘 다 금지한다(#1104).
        // 비버전 이름 디렉터리의 크래시 복구 salvage 는 양성 대조로 유지됨을 함께 확인한다.
        let base = mk_tmp("issue1104_unattested");
        let v1 = "1111111111111111";
        let v2 = "2222222222222222";
        let v3 = "3333333333333333";
        let v4 = "4444444444444444";
        let v5 = "5555555555555555";
        let k = |tail: &str| format!("4a{}", tail.repeat(62));
        let (k1, k2, k3, k4, k5, k6, k7) = (
            k("1"),
            k("2"),
            k("3"),
            k("4"),
            k("5"),
            k("6"),
            k("7"),
        );
        let k_other = format!("5b{}", "a".repeat(62));
        let p = |tag: &str| format!("{{\"id\":\"{tag}\"}}").into_bytes();

        // 양성: 버전 규격 디렉터리 정상 기록·조회, 같은 버킷 추가 기록은 형제를 보존한다.
        let dir_v1 = base.join(format!("parse_ctx_v_{v1}"));
        let s1 = ParsePackStore::new(dir_v1.clone());
        assert_eq!(s1.put_batch(&[(k1.clone(), p("v1-1")), (k2.clone(), p("v1-2"))]).unwrap(), 2);
        assert_eq!(s1.get(&k1).as_deref(), Some(p("v1-1").as_slice()));
        assert_eq!(s1.put_batch(&[(k3.clone(), p("v1-3"))]).unwrap(), 1);
        assert_eq!(s1.get(&k1).as_deref(), Some(p("v1-1").as_slice()));
        assert_eq!(s1.get(&k2).as_deref(), Some(p("v1-2").as_slice()));
        assert_eq!(s1.get(&k3).as_deref(), Some(p("v1-3").as_slice()));
        let bucket_file = dir_v1.join(bucket_filename(0x4a));

        // 음성 1: 매니페스트 부재(버킷만 복사) → 조회 미스, put_batch 후에도 구 레코드 salvage 금지.
        let dir_v2 = base.join(format!("parse_ctx_v_{v2}"));
        fs::create_dir_all(&dir_v2).unwrap();
        fs::copy(&bucket_file, dir_v2.join(bucket_filename(0x4a))).unwrap();
        let s2 = ParsePackStore::new(dir_v2.clone());
        assert!(s2.get(&k1).is_none(), "missing manifest must not serve V1 records under V2");
        assert_eq!(s2.put_batch(&[(k4.clone(), p("v2-4"))]).unwrap(), 1);
        assert!(s2.get(&k1).is_none(), "V1 record must not be salvaged into V2 on missing manifest");
        assert_eq!(s2.get(&k4).as_deref(), Some(p("v2-4").as_slice()));
        let m2: Value = serde_json::from_slice(&fs::read(dir_v2.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(m2["semantic_ver"], json!(v2));
        assert!(m2["buckets"].get("4a").is_some(), "new batch bucket must be recorded: {m2}");

        // 음성 2: 매니페스트 손상 → 조회 미스, put_batch 후 구 레코드 salvage 금지.
        let dir_v3 = base.join(format!("parse_ctx_v_{v3}"));
        fs::create_dir_all(&dir_v3).unwrap();
        for ent in fs::read_dir(&dir_v1).unwrap().flatten() {
            fs::copy(ent.path(), dir_v3.join(ent.file_name())).unwrap();
        }
        fs::write(dir_v3.join(MANIFEST_FILE), b"{\"schema\":3,\"semantic_ver\":\"33").unwrap();
        let s3 = ParsePackStore::new(dir_v3.clone());
        assert!(s3.get(&k1).is_none());
        assert_eq!(s3.put_batch(&[(k5.clone(), p("v3-5"))]).unwrap(), 1);
        assert!(s3.get(&k1).is_none(), "V1 record must not be salvaged into V3 on corrupt manifest");
        assert_eq!(s3.get(&k5).as_deref(), Some(p("v3-5").as_slice()));

        // 음성 3: 유효 매니페스트지만 버킷 파일 SHA-256 불일치 → 조회 미스, put_batch 는 salvage 없이 재구성.
        let dir_v4 = base.join(format!("parse_ctx_v_{v4}"));
        let s4 = ParsePackStore::new(dir_v4.clone());
        assert_eq!(s4.put_batch(&[(k6.clone(), p("v4-6"))]).unwrap(), 1);
        fs::copy(&bucket_file, dir_v4.join(bucket_filename(0x4a))).unwrap();
        let s4_fresh = ParsePackStore::new(dir_v4.clone());
        assert!(s4_fresh.get(&k1).is_none(), "bucket hash mismatch must not serve V1 records");
        assert_eq!(s4_fresh.put_batch(&[(k7.clone(), p("v4-7"))]).unwrap(), 1);
        assert!(s4_fresh.get(&k1).is_none(), "hash-mismatched bucket must not be salvaged");
        assert_eq!(s4_fresh.get(&k7).as_deref(), Some(p("v4-7").as_slice()));

        // 음성 4: 유효 매니페스트에 등재되지 않은 고아 버킷 → 조회 미스.
        let dir_v5 = base.join(format!("parse_ctx_v_{v5}"));
        let s5 = ParsePackStore::new(dir_v5.clone());
        assert_eq!(s5.put_batch(&[(k_other.clone(), p("v5-other"))]).unwrap(), 1);
        fs::copy(&bucket_file, dir_v5.join(bucket_filename(0x4a))).unwrap();
        let s5_fresh = ParsePackStore::new(dir_v5.clone());
        assert!(s5_fresh.get(&k1).is_none(), "orphan bucket not listed in manifest must not be read");
        assert_eq!(s5_fresh.get(&k_other).as_deref(), Some(p("v5-other").as_slice()));

        // 양성(대조): 비버전 이름 디렉터리는 매니페스트가 사라져도 기존 크래시 복구 salvage 가 유지된다.
        let custom = base.join("custom_pack");
        let sc = ParsePackStore::new(custom.clone());
        assert_eq!(sc.put_batch(&[(k1.clone(), p("c-1")), (k2.clone(), p("c-2"))]).unwrap(), 2);
        fs::remove_file(custom.join(MANIFEST_FILE)).unwrap();
        let sc2 = ParsePackStore::new(custom.clone());
        assert_eq!(sc2.put_batch(&[(k3.clone(), p("c-3"))]).unwrap(), 1);
        assert_eq!(sc2.get(&k1).as_deref(), Some(p("c-1").as_slice()), "unversioned crash salvage must stay intact");
        assert_eq!(sc2.get(&k2).as_deref(), Some(p("c-2").as_slice()));
        assert_eq!(sc2.get(&k3).as_deref(), Some(p("c-3").as_slice()));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1104_round2_compact_memo_and_variant_gates() {
        // 리뷰 라운드 1 보강(INV-10): (1) 같은 길이·mtime 복원 교체가 같은 스토어 get 메모를 우회하지
        // 못함(#1061 기준), (2) 버전 규격 디렉터리 compact_bucket 의 미검증 버킷 재등재 금지,
        // (3) 고아 버킷 put_batch salvage 금지, (4) 버전 규격 디렉터리의 legacy KPK2/.idx 거부,
        // (5) 매니페스트 의미 버전 누락·buckets 누락 변형 거부.
        let base = mk_tmp("issue1104_r2");
        let mkkey = |pfx: &str, ch: char| format!("{pfx}{}", ch.to_string().repeat(62));
        let v1 = "1111111111111111";
        let v2 = "2222222222222222";

        // (1) 동일 스토어 메모 경로: put_batch 로 해시 메모를 채운 뒤, 같은 길이의 외국 버킷으로 교체하고
        // mtime 을 원래 값으로 복원해도 지문(ctime·ino·dev)이 달라 재해시되어 미스해야 한다.
        let dir_v1 = base.join(format!("parse_ctx_v_{v1}"));
        let dir_v2 = base.join(format!("parse_ctx_v_{v2}"));
        let k = mkkey("4e", '1');
        let old = br#"{"id":"AAAAAAAAAAAA"}"#.to_vec();
        let new = br#"{"id":"BBBBBBBBBBBB"}"#.to_vec();
        let s1 = ParsePackStore::new(dir_v1.clone());
        s1.put_batch(&[(k.clone(), old.clone())]).unwrap();
        let s2 = ParsePackStore::new(dir_v2.clone());
        s2.put_batch(&[(k.clone(), new.clone())]).unwrap();
        assert_eq!(s2.get(&k).as_deref(), Some(new.as_slice()), "positive: fresh V2 record hits");
        let bname = bucket_filename(0x4e);
        let b1_bytes = fs::read(dir_v1.join(&bname)).unwrap();
        let b2_path = dir_v2.join(&bname);
        let b2_md = fs::metadata(&b2_path).unwrap();
        let orig_len = b2_md.len();
        let orig_mtime = b2_md.modified().unwrap();
        assert_eq!(b1_bytes.len() as u64, orig_len, "fixture: same-length foreign bucket required");
        fs::copy(dir_v1.join(&bname), &b2_path).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&b2_path)
            .unwrap()
            .set_modified(orig_mtime)
            .unwrap();
        let after_md = fs::metadata(&b2_path).unwrap();
        assert_eq!(after_md.len(), orig_len);
        assert_eq!(after_md.modified().unwrap(), orig_mtime, "mtime restoration must be effective");
        assert!(
            s2.get(&k).is_none(),
            "same-store get must re-verify hash when file fingerprint (ctime/ino) changed"
        );
        assert!(
            ParsePackStore::new(dir_v2.clone()).get(&k).is_none(),
            "fresh store must also miss on hash-mismatched bucket"
        );

        // (2) compact_bucket: 유효 매니페스트에 등재된 버킷이지만 file_sha256 이 불일치하고
        // dead_records > 0 인 경우에도 재기록·재등재하지 않고 Ok(false) 로 거부해야 한다.
        let dir_comp_v1 = base.join("parse_ctx_v_4444444444444441");
        let dir_comp_v2 = base.join("parse_ctx_v_4444444444444442");
        let ks: Vec<String> = ['1', '2', '3', '4', '5'].iter().map(|c| mkkey("4f", *c)).collect();
        let comp1 = ParsePackStore::new(dir_comp_v1.clone());
        let entries: Vec<(String, Vec<u8>)> =
            ks.iter().map(|kk| (kk.clone(), br#"{"v":"old"}"#.to_vec())).collect();
        comp1.put_batch(&entries).unwrap();
        comp1.put_batch(&[(ks[0].clone(), br#"{"v":"new"}"#.to_vec())]).unwrap();
        let ix = comp1.load_index(0x4f);
        assert_eq!(ix.dead_records, 1, "fixture: one dead record without auto-compaction");
        let k_other = mkkey("4f", 'a');
        let comp2 = ParsePackStore::new(dir_comp_v2.clone());
        comp2.put_batch(&[(k_other.clone(), br#"{"v":"v2"}"#.to_vec())]).unwrap();
        let manifest_before = fs::read(dir_comp_v2.join(MANIFEST_FILE)).unwrap();
        let comp_bucket = dir_comp_v2.join(bucket_filename(0x4f));
        let foreign_bucket_bytes = fs::read(dir_comp_v1.join(bucket_filename(0x4f))).unwrap();
        fs::copy(dir_comp_v1.join(bucket_filename(0x4f)), &comp_bucket).unwrap();
        let comp2b = ParsePackStore::new(dir_comp_v2.clone());
        assert_eq!(comp2b.compact_bucket(0x4f).unwrap(), false, "compact must refuse unattested bucket");
        assert!(comp2b.get(&ks[0]).is_none());
        assert_eq!(
            fs::read(dir_comp_v2.join(MANIFEST_FILE)).unwrap(),
            manifest_before,
            "refused compact must not rewrite manifest"
        );
        assert_eq!(fs::read(&comp_bucket).unwrap(), foreign_bucket_bytes, "refused compact must not rewrite bucket");

        // (3) 고아 버킷(매니페스트 미등재) 대상 put_batch 도 salvage 하지 않는다.
        let dir_orph = base.join("parse_ctx_v_5555555555555555");
        let so = ParsePackStore::new(dir_orph.clone());
        let k_5c = mkkey("5c", '1');
        so.put_batch(&[(k_5c.clone(), br#"{"v":"5c"}"#.to_vec())]).unwrap();
        let dir_v1b = base.join("parse_ctx_v_1111111111111112");
        let k_4a = mkkey("4a", '1');
        let k_4a_new = mkkey("4a", '9');
        let sv1b = ParsePackStore::new(dir_v1b.clone());
        sv1b.put_batch(&[(k_4a.clone(), br#"{"v":"v1b"}"#.to_vec())]).unwrap();
        fs::copy(dir_v1b.join(bucket_filename(0x4a)), dir_orph.join(bucket_filename(0x4a))).unwrap();
        let so2 = ParsePackStore::new(dir_orph.clone());
        assert_eq!(so2.put_batch(&[(k_4a_new.clone(), br#"{"v":"new"}"#.to_vec())]).unwrap(), 1);
        assert!(so2.get(&k_4a).is_none(), "orphan bucket records must not be salvaged on put_batch");
        assert_eq!(so2.get(&k_4a_new).as_deref(), Some(br#"{"v":"new"}"#.as_slice()));
        assert_eq!(so2.get(&k_5c).as_deref(), Some(br#"{"v":"5c"}"#.as_slice()));

        // (4) 버전 규격 디렉터리의 legacy KPK2 버킷·별도 .idx 는 조회·salvage 모두 금지.
        let dir_legacy = base.join("parse_ctx_v_7777777777777777");
        fs::create_dir_all(&dir_legacy).unwrap();
        let kl = mkkey("4b", '1');
        let kl_new = mkkey("4b", '9');
        let legacy_payload = br#"{"v":"legacy-stale"}"#;
        write_legacy_deflate_pack(&dir_legacy, 0x4b, &[(kl.as_str(), legacy_payload.as_slice())]);
        let dir_idx = base.join("parse_ctx_v_7777777777777778");
        fs::create_dir_all(&dir_idx).unwrap();
        fs::copy(dir_legacy.join("b4b.idx"), dir_idx.join("b4b.idx")).unwrap();
        assert!(
            ParsePackStore::new(dir_idx).get(&kl).is_none(),
            "stray legacy .idx in versioned dir must not be read"
        );
        let sl = ParsePackStore::new(dir_legacy.clone());
        assert!(sl.get(&kl).is_none(), "legacy KPK2 in versioned dir must not be read");
        assert_eq!(sl.put_batch(&[(kl_new.clone(), br#"{"v":"fresh"}"#.to_vec())]).unwrap(), 1);
        assert!(sl.get(&kl).is_none(), "legacy records must not be salvaged in versioned dir");
        assert_eq!(sl.get(&kl_new).as_deref(), Some(br#"{"v":"fresh"}"#.as_slice()));

        // (5) 매니페스트 변형: semantic_ver 누락(schema 3)·buckets 누락 + 버킷 파일 존재 → 조회 미스.
        let dir_msv = base.join("parse_ctx_v_8888888888888881");
        fs::create_dir_all(&dir_msv).unwrap();
        for ent in fs::read_dir(&dir_v1).unwrap().flatten() {
            fs::copy(ent.path(), dir_msv.join(ent.file_name())).unwrap();
        }
        let mut man: Value =
            serde_json::from_slice(&fs::read(dir_msv.join(MANIFEST_FILE)).unwrap()).unwrap();
        man.as_object_mut().unwrap().remove("semantic_ver");
        fs::write(dir_msv.join(MANIFEST_FILE), serde_json::to_vec(&man).unwrap()).unwrap();
        assert!(ParsePackStore::new(dir_msv).get(&k).is_none(), "schema3 manifest without semantic_ver must miss");

        let dir_nob = base.join("parse_ctx_v_8888888888888882");
        fs::create_dir_all(&dir_nob).unwrap();
        for ent in fs::read_dir(&dir_v1).unwrap().flatten() {
            if ent.file_name() != MANIFEST_FILE {
                fs::copy(ent.path(), dir_nob.join(ent.file_name())).unwrap();
            }
        }
        fs::write(
            dir_nob.join(MANIFEST_FILE),
            serde_json::to_vec(&json!({"schema": MANIFEST_SCHEMA, "semantic_ver": "8888888888888882"}))
                .unwrap(),
        )
        .unwrap();
        assert!(
            ParsePackStore::new(dir_nob).get(&k).is_none(),
            "manifest without buckets must treat bucket files as unlisted/orphan"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1106_inplace_mtime_zero_trust_contains_compact_and_manifest_variants() {
        let base = mk_tmp("issue1106_zero_trust");
        let mkkey = |pfx: &str, ch: char| format!("{pfx}{}", ch.to_string().repeat(62));

        let overwrite_in_place_preserving_mtime = |target: &Path, new_bytes: &[u8]| {
            let before = fs::metadata(target).unwrap();
            assert_eq!(before.len(), new_bytes.len() as u64, "fixture requires identical byte length");
            let orig_mtime = before.modified().unwrap();
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(target)
                .unwrap();
            f.write_all(new_bytes).unwrap();
            f.set_modified(orig_mtime).unwrap();
            drop(f);
            let after = fs::metadata(target).unwrap();
            assert_eq!(after.len(), before.len());
            assert_eq!(after.modified().unwrap(), orig_mtime, "mtime restoration must hold");
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                assert_eq!(after.ino(), before.ino(), "in-place overwrite must keep same inode");
                assert_eq!(after.dev(), before.dev(), "in-place overwrite must keep same device");
            }
        };

        // (1) 동일 스토어 인스턴스 제자리(동일 inode·동일 길이·mtime 복원) 교체:
        // 같은 키(k_same)와 다른 키(k_foreign) 모두 get/contains_live_bounded/load_index 에서 미스해야 하며,
        // 원래 바이트 복원 시 다시 정상 히트(양성 대조)해야 한다.
        let dir_a = base.join("parse_ctx_v_aaaa1111aaaa1111");
        let dir_b = base.join("parse_ctx_v_bbbb2222bbbb2222");
        let dir_c = base.join("parse_ctx_v_cccc3333cccc3333");
        let k_same = mkkey("4e", '1');
        let k_foreign = mkkey("4e", '2');
        let payload_a = br#"{"id":"FOREIGN_SAME_KEY"}"#.to_vec();
        let payload_b = br#"{"id":"ATTESTED_CUR_KEY"}"#.to_vec();
        let payload_c = br#"{"id":"FOREIGN_DIFF_KEY"}"#.to_vec();

        ParsePackStore::new(dir_a.clone())
            .put_batch(&[(k_same.clone(), payload_a.clone())])
            .unwrap();
        ParsePackStore::new(dir_c.clone())
            .put_batch(&[(k_foreign.clone(), payload_c.clone())])
            .unwrap();

        let store_b = ParsePackStore::new(dir_b.clone());
        store_b.put_batch(&[(k_same.clone(), payload_b.clone())]).unwrap();
        assert_eq!(store_b.get(&k_same).as_deref(), Some(payload_b.as_slice()), "positive: attested get hits");
        assert!(store_b.contains_live_bounded(&k_same), "positive: attested contains_live_bounded true");
        assert_eq!(store_b.load_index(0x4e).live.len(), 1, "positive: attested load_index has 1 live key");

        let bname = bucket_filename(0x4e);
        let bpath_b = dir_b.join(&bname);
        let attested_b_bytes = fs::read(&bpath_b).unwrap();
        let foreign_same_key_bytes = fs::read(dir_a.join(&bname)).unwrap();
        let foreign_diff_key_bytes = fs::read(dir_c.join(&bname)).unwrap();

        overwrite_in_place_preserving_mtime(&bpath_b, &foreign_same_key_bytes);
        assert!(store_b.get(&k_same).is_none(), "in-place same-key mtime-restored swap must miss on same store");

        overwrite_in_place_preserving_mtime(&bpath_b, &foreign_diff_key_bytes);
        assert!(store_b.get(&k_foreign).is_none(), "in-place foreign-key mtime-restored swap must miss on same store");

        // 양성 복원: 증명된 원래 버킷 바이트를 복원하면 동일 스토어에서 즉시 히트한다.
        overwrite_in_place_preserving_mtime(&bpath_b, &attested_b_bytes);
        assert_eq!(store_b.get(&k_same).as_deref(), Some(payload_b.as_slice()), "restored attested bucket must hit");
        assert!(store_b.contains_live_bounded(&k_same));

        // (2) `_manifest.json` 제자리(동일 길이·동일 inode·mtime 복원) 의미 버전 변조 시에도
        // 원시 바이트 대조 캐시가 즉시 감지해 동일 스토어 조회를 차단해야 한다.
        let mp_b = dir_b.join(MANIFEST_FILE);
        let orig_manifest_bytes = fs::read(&mp_b).unwrap();
        let tampered_manifest_str = String::from_utf8(orig_manifest_bytes.clone())
            .unwrap()
            .replacen("bbbb2222bbbb2222", "bbbb2222bbbb2229", 1);
        overwrite_in_place_preserving_mtime(&mp_b, tampered_manifest_str.as_bytes());
        assert!(store_b.get(&k_same).is_none(), "in-place manifest semantic_ver tamper must miss immediately");
        assert!(!store_b.contains_live_bounded(&k_same));
        overwrite_in_place_preserving_mtime(&mp_b, &orig_manifest_bytes);
        assert_eq!(store_b.get(&k_same).as_deref(), Some(payload_b.as_slice()));

        // (3) 다른 라이터가 유효하게 버킷을 갱신(더 작은 키 삽입으로 정준 재정렬·오프셋 이동 포함)한 경우
        // 동일 리더 스토어의 idx_sha_cache 가 갱신을 감지해 새 키와 오프셋이 이동한 기존 키를 모두 읽는다.
        let k_added_lo = mkkey("4e", '0');
        let k_added = mkkey("4e", '9');
        let payload_added_lo = br#"{"id":"SECOND_WRITER_SMALLER_KEY_SHIFTS_OFFSET"}"#.to_vec();
        let payload_added = br#"{"id":"SECOND_WRITER_NEW"}"#.to_vec();
        ParsePackStore::new(dir_b.clone())
            .put_batch(&[
                (k_added_lo.clone(), payload_added_lo.clone()),
                (k_added.clone(), payload_added.clone()),
            ])
            .unwrap();
        assert_eq!(
            store_b.get(&k_added_lo).as_deref(),
            Some(payload_added_lo.as_slice()),
            "warm reader store must refresh idx_cache on canonical compaction"
        );
        assert_eq!(
            store_b.get(&k_same).as_deref(),
            Some(payload_b.as_slice()),
            "warm reader store must serve existing key at shifted offset after compaction"
        );
        assert_eq!(
            store_b.get(&k_added).as_deref(),
            Some(payload_added.as_slice()),
            "warm reader store must refresh idx_cache when attested manifest file_sha256 advances"
        );

        // (4) compact_bucket: 동일 스토어 제자리(동일 길이·mtime 복원) 외국 버킷(dead_records > 0) 거부(음성) +
        // 증명된 버전 버킷(dead_records > 0) 정상 compact(양성 대조).
        let dir_cf1 = base.join("parse_ctx_v_dddd4444dddd4441");
        let dir_cf2 = base.join("parse_ctx_v_dddd4444dddd4442");
        let ckeys: Vec<String> = ['1', '2', '3', '4', '5'].iter().map(|c| mkkey("4f", *c)).collect();
        let sc1 = ParsePackStore::new(dir_cf1.clone());
        let sc2 = ParsePackStore::new(dir_cf2.clone());
        let init_c1: Vec<(String, Vec<u8>)> =
            ckeys.iter().map(|k| (k.clone(), br#"{"v":"F_OLD_11"}"#.to_vec())).collect();
        let init_c2: Vec<(String, Vec<u8>)> =
            ckeys.iter().map(|k| (k.clone(), br#"{"v":"A_OLD_22"}"#.to_vec())).collect();
        sc1.put_batch(&init_c1).unwrap();
        sc1.put_batch(&[(ckeys[0].clone(), br#"{"v":"F_NEW_11"}"#.to_vec())]).unwrap();
        sc2.put_batch(&init_c2).unwrap();
        sc2.put_batch(&[(ckeys[0].clone(), br#"{"v":"A_NEW_22"}"#.to_vec())]).unwrap();
        assert_eq!(sc2.load_index(0x4f).dead_records, 1);

        let b4f_1 = fs::read(dir_cf1.join(bucket_filename(0x4f))).unwrap();
        let b4f_2_path = dir_cf2.join(bucket_filename(0x4f));
        let b4f_2_attested = fs::read(&b4f_2_path).unwrap();
        let man_cf2_before = fs::read(dir_cf2.join(MANIFEST_FILE)).unwrap();

        overwrite_in_place_preserving_mtime(&b4f_2_path, &b4f_1);
        assert!(
            !sc2.compact_bucket(0x4f).unwrap(),
            "same-store compact_bucket must refuse in-place mtime-restored foreign bucket"
        );
        assert_eq!(fs::read(dir_cf2.join(MANIFEST_FILE)).unwrap(), man_cf2_before);
        assert!(sc2.get(&ckeys[0]).is_none());

        // 양성 대조: 증명된 원래 버킷으로 되돌린 뒤 compact_bucket 은 Ok(true) 로 압축·매니페스트 갱신한다.
        overwrite_in_place_preserving_mtime(&b4f_2_path, &b4f_2_attested);
        assert!(sc2.compact_bucket(0x4f).unwrap(), "positive: attested bucket with dead_records>0 compacts");
        assert_eq!(sc2.load_index(0x4f).dead_records, 0);
        assert_eq!(sc2.get(&ckeys[0]).as_deref(), Some(br#"{"v":"A_NEW_22"}"#.as_slice()));
        assert_eq!(sc2.get(&ckeys[4]).as_deref(), Some(br#"{"v":"A_OLD_22"}"#.as_slice()));

        // (5) 매니페스트 추가 변형(대문자 file_sha256, 비-16진수 file_sha256, schema:2 + 일치 semantic_ver)
        // 및 위조 매니페스트가 붙은 legacy KPK2 + .idx 거부·미salvage·.idx 정리 검증.
        let dir_var = base.join("parse_ctx_v_eeee5555eeee5555");
        let svar = ParsePackStore::new(dir_var.clone());
        let kv = mkkey("5a", '1');
        svar.put_batch(&[(kv.clone(), br#"{"v":"ok"}"#.to_vec())]).unwrap();
        let real_b_sha = sha256_hex(&fs::read(dir_var.join(bucket_filename(0x5a))).unwrap());

        // 5a: 대문자 file_sha256 -> 거부
        fs::write(
            dir_var.join(MANIFEST_FILE),
            serde_json::to_vec(&json!({
                "schema": MANIFEST_SCHEMA,
                "semantic_ver": "eeee5555eeee5555",
                "buckets": { "5a": { "file_sha256": real_b_sha.to_ascii_uppercase() } }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(svar.get(&kv).is_none(), "uppercase file_sha256 must fail closed");
        assert!(!svar.contains_live_bounded(&kv));
        assert!(!svar.compact_bucket(0x5a).unwrap());

        // 5b: 비-16진수 64자 file_sha256 -> 거부
        fs::write(
            dir_var.join(MANIFEST_FILE),
            serde_json::to_vec(&json!({
                "schema": MANIFEST_SCHEMA,
                "semantic_ver": "eeee5555eeee5555",
                "buckets": { "5a": { "file_sha256": "g".repeat(64) } }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(svar.get(&kv).is_none(), "non-hex file_sha256 must fail closed");
        assert!(!svar.contains_live_bounded(&kv));
        assert!(!svar.compact_bucket(0x5a).unwrap());

        // 5c: schema: 2 + 일치 semantic_ver + 버킷 존재 -> Foreign 판정(조회 미스 + put_batch 미salvage 폐기)
        fs::write(
            dir_var.join(MANIFEST_FILE),
            serde_json::to_vec(&json!({
                "schema": 2,
                "semantic_ver": "eeee5555eeee5555",
                "buckets": { "5a": { "file_sha256": real_b_sha } }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(svar.get(&kv).is_none(), "schema 2 manifest with bucket files must miss");
        let kv_fresh = mkkey("5a", '9');
        svar.put_batch(&[(kv_fresh.clone(), br#"{"v":"fresh"}"#.to_vec())]).unwrap();
        assert!(svar.get(&kv).is_none(), "schema 2 bucket must not be salvaged");
        assert_eq!(svar.get(&kv_fresh).as_deref(), Some(br#"{"v":"fresh"}"#.as_slice()));

        // 5d: 위조 매니페스트에 KPK2 파일 해시까지 등재된 legacy KPK2 + .idx -> 조회·compact·put salvage 전부 거부 및 .idx 제거
        let dir_forged_leg = base.join("parse_ctx_v_ffff6666ffff6666");
        fs::create_dir_all(&dir_forged_leg).unwrap();
        let kl1 = mkkey("5b", '1');
        let kl2 = mkkey("5b", '2');
        write_legacy_deflate_pack(&dir_forged_leg, 0x5b, &[(kl1.as_str(), br#"{"v":"leg1"}"#.as_slice())]);
        let leg_sha = sha256_hex(&fs::read(dir_forged_leg.join(bucket_filename(0x5b))).unwrap());
        fs::write(
            dir_forged_leg.join(MANIFEST_FILE),
            serde_json::to_vec(&json!({
                "schema": MANIFEST_SCHEMA,
                "semantic_ver": "ffff6666ffff6666",
                "buckets": { "5b": { "file_sha256": leg_sha } }
            }))
            .unwrap(),
        )
        .unwrap();
        let sfl = ParsePackStore::new(dir_forged_leg.clone());
        assert!(sfl.get(&kl1).is_none(), "forged-manifest legacy KPK2 must not hit");
        assert!(!sfl.contains_live_bounded(&kl1));
        assert!(!sfl.compact_bucket(0x5b).unwrap());
        sfl.put_batch(&[(kl2.clone(), br#"{"v":"kpk3_fresh"}"#.to_vec())]).unwrap();
        assert!(sfl.get(&kl1).is_none(), "forged-manifest legacy KPK2 must not be salvaged via .idx");
        assert_eq!(sfl.get(&kl2).as_deref(), Some(br#"{"v":"kpk3_fresh"}"#.as_slice()));
        assert!(!dir_forged_leg.join("b5b.idx").exists(), "stray legacy .idx must be removed after KPK3 write");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1104_blk1_unverified_index_never_binds_attested_hash() {
        let base = mk_tmp("issue1104_blk1_cache_bind");
        let mkkey = |pfx: &str, ch: char| format!("{pfx}{}", ch.to_string().repeat(62));

        // (1) 같은 버전 디렉터리에서 k: OLD -> NEW 로 갱신해 v2 버킷을 매니페스트가 증명하게 한다.
        let dir = base.join("parse_ctx_v_1212121212121212");
        let k = mkkey("4e", '1');
        let k_foreign = mkkey("4e", '2');
        let payload_old = br#"{"id":"OLD_DEAD"}"#.to_vec();
        let payload_new = br#"{"id":"NEW_ATTESTED"}"#.to_vec();

        let writer = ParsePackStore::new(dir.clone());
        writer.put_batch(&[(k.clone(), payload_old.clone())]).unwrap();
        let bucket_path = dir.join(bucket_filename(0x4e));
        let v1_bytes = fs::read(&bucket_path).unwrap();
        writer.put_batch(&[(k.clone(), payload_new.clone())]).unwrap();
        let attested_v2_bytes = fs::read(&bucket_path).unwrap();
        assert_ne!(v1_bytes, attested_v2_bytes, "fixture: v1/v2 bucket bytes must differ");
        assert_eq!(
            writer.get(&k).as_deref(),
            Some(payload_new.as_slice()),
            "positive control: attested v2 get returns NEW"
        );

        // 같은 버킷(0x4e)의 외국 키만 든 별도 버전 디렉터리 버킷 바이트.
        let dir_foreign = base.join("parse_ctx_v_3434343434343434");
        let payload_foreign = br#"{"id":"FOREIGN_KEY"}"#.to_vec();
        ParsePackStore::new(dir_foreign.clone())
            .put_batch(&[(k_foreign.clone(), payload_foreign)])
            .unwrap();
        let foreign_bytes = fs::read(dir_foreign.join(bucket_filename(0x4e))).unwrap();

        // (2) 해시 불일치 기간 창: 신선 리더 스토어에서 버킷 파일을 v1 바이트로 되돌린 뒤
        //     구조·경계 경로(contains_live_bounded/load_index)를 호출한다.
        //     수정 전에는 이 호출이 미검증 v1 인덱스를 v2 매니페스트 해시 아래 결박했다.
        fs::write(&bucket_path, &v1_bytes).unwrap();
        let reader = ParsePackStore::new(dir.clone());
        assert!(
            reader.contains_live_bounded(&k),
            "structural boundary check is true on the mismatched v1 bucket"
        );
        let mismatched_idx = reader.load_index(0x4e);
        assert!(
            mismatched_idx.live.contains_key(&k),
            "mismatch-window load_index exposes the unverified v1 index"
        );
        assert!(
            !reader.idx_sha_cache.lock().unwrap().contains_key(&0x4e),
            "INV: unverified index must never be bound under the manifest expected file_sha256"
        );

        // (3) 증명된 v2 바이트를 정확히 복원 -> attested get 은 반드시 NEW 를 서빙하고 OLD 를 내면 안 된다.
        fs::write(&bucket_path, &attested_v2_bytes).unwrap();
        assert_eq!(
            reader.get(&k).as_deref(),
            Some(payload_new.as_slice()),
            "attested get after mismatch-window load_index must serve NEW, never stale/dead OLD"
        );

        // (4) 음성 대조(INV-10): 같은 버킷의 외국 키만 든 버킷 바이트로 불일치 기간 창을 연 뒤
        //     attested v2 를 복원하면 외국 키는 반드시 미스여야 한다(외국 인덱스 결박 금지).
        fs::write(&bucket_path, &foreign_bytes).unwrap();
        let reader2 = ParsePackStore::new(dir.clone());
        assert!(
            reader2.contains_live_bounded(&k_foreign),
            "structural boundary check sees foreign key during mismatch window"
        );
        assert!(
            reader2.load_index(0x4e).live.contains_key(&k_foreign),
            "mismatch-window load_index exposes foreign key"
        );
        assert!(
            !reader2.idx_sha_cache.lock().unwrap().contains_key(&0x4e),
            "INV: foreign unverified index must not be bound under the attested hash"
        );

        fs::write(&bucket_path, &attested_v2_bytes).unwrap();
        assert!(
            reader2.get(&k_foreign).is_none(),
            "negative control: foreign-key get must miss on attested v2 bucket"
        );
        assert_eq!(
            reader2.get(&k).as_deref(),
            Some(payload_new.as_slice()),
            "positive control: attested v2 key still hits after foreign-key window"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1104_blk2_put_bucket_verified_hit_requires_matching_idx_sha_on_flip_back() {
        let base = mk_tmp("issue1104_blk2_flip_back");
        let mkkey = |pfx: &str, ch: char| format!("{pfx}{}", ch.to_string().repeat(62));

        let dir = base.join("parse_ctx_v_5656565656565656");
        let k = mkkey("4e", '1');
        let k_sib = mkkey("4e", '2');
        let payload_old = br#"{"id":"OLD_PAYLOAD"}"#.to_vec();
        let payload_new = br#"{"id":"NEW_PAYLOAD"}"#.to_vec();
        let payload_sib = br#"{"id":"SIBLING_PAYLOAD"}"#.to_vec();

        // (1) 원래 store 가 OLD/v1 을 기록해 verified_cache 와 idx_cache/idx_sha_cache 를 v1 에 결박한다.
        let store = ParsePackStore::new(dir.clone());
        assert_eq!(
            store
                .put_batch(&[
                    (k.clone(), payload_old.clone()),
                    (k_sib.clone(), payload_sib.clone()),
                ])
                .unwrap(),
            2
        );
        let bucket_path = dir.join(bucket_filename(0x4e));
        let manifest_path = dir.join(MANIFEST_FILE);
        let v1_bucket_bytes = fs::read(&bucket_path).unwrap();
        let v1_manifest_bytes = fs::read(&manifest_path).unwrap();
        let v1_sha = sha256_hex(&v1_bucket_bytes);
        let v1_mtime = fs::metadata(&bucket_path).unwrap().modified().unwrap();
        let v1_meta = ParsePackStore::file_meta_key(&bucket_path)
            .expect("v1 bucket file_meta_key must exist");

        // 음성 대조 1(INV-10): 무변경 attested v1 버킷에 동일 배치를 넣으면 단축이 적중해 무재작성(Ok(0))한다.
        assert_eq!(
            store
                .put_batch(&[(k.clone(), payload_old.clone())])
                .unwrap(),
            0,
            "negative control: unchanged attested bucket must short-circuit with Ok(0)"
        );
        assert_eq!(
            fs::metadata(&bucket_path).unwrap().modified().unwrap(),
            v1_mtime,
            "negative control: short-circuit must not rewrite bucket file"
        );

        // (2) 별도 writer 가 유효하게 NEW/v2 로 갱신하고, 원래 store 의 get 이 v2 를 attestation 하며
        //     idx_cache/idx_sha_cache 만 v2 로 갱신한다(verified_cache 는 여전히 v1 항목을 보유).
        assert_eq!(
            ParsePackStore::new(dir.clone())
                .put_batch(&[(k.clone(), payload_new.clone())])
                .unwrap(),
            1
        );
        let v2_sha = sha256_hex(&fs::read(&bucket_path).unwrap());
        assert_ne!(v1_sha, v2_sha, "fixture: v1 and v2 hashes must differ");
        assert_eq!(
            store.get(&k).as_deref(),
            Some(payload_new.as_slice()),
            "warm store get must attest v2 and serve NEW"
        );
        assert_eq!(
            store.idx_sha_cache.lock().unwrap().get(&0x4e).map(String::as_str),
            Some(v2_sha.as_str()),
            "precondition: idx_sha_cache must now be bound to v2"
        );
        {
            let vg = store.verified_cache.lock().unwrap();
            let (vl, vm, vsha, vkeys) = vg
                .get(&0x4e)
                .expect("precondition: verified_cache must still hold v1 entry");
            assert_eq!((*vl, *vm), v1_meta);
            assert_eq!(vsha, &v1_sha);
            assert!(vkeys.contains(&k));
        }

        // (3) 버킷+매니페스트를 v1 바이트로 복원하고 버킷 mtime 도 v1 값으로 정확히 보존한다(timestamp-preserving restore).
        fs::write(&bucket_path, &v1_bucket_bytes).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&bucket_path)
            .unwrap()
            .set_modified(v1_mtime)
            .unwrap();
        fs::write(&manifest_path, &v1_manifest_bytes).unwrap();
        assert_eq!(
            ParsePackStore::file_meta_key(&bucket_path),
            Some(v1_meta),
            "precondition: restored v1 bucket must deterministically enter verified_hit"
        );

        // (4) 양성(INV-04/05, INV-10): put_batch(k, NEW) 는 v2 에 결박된 idx_cache 를 v1 매니페스트에 재사용해
        //     건너뛰지 않고 반드시 NEW 를 기록(Ok(1))해야 하며, 직후 attested get 은 NEW 를 반환해야 한다.
        let written = store
            .put_batch(&[(k.clone(), payload_new.clone())])
            .unwrap();
        assert_eq!(
            written, 1,
            "flip-back put_batch(NEW) must not false-hit stale verified_cache + v2 idx_cache"
        );
        assert_eq!(
            store.get(&k).as_deref(),
            Some(payload_new.as_slice()),
            "attested get after flip-back put_batch(NEW) must serve NEW, never OLD"
        );
        assert_eq!(
            ParsePackStore::new(dir.clone()).get(&k).as_deref(),
            Some(payload_new.as_slice()),
            "fresh reader store must also attest and serve NEW"
        );
        assert_eq!(
            store.get(&k_sib).as_deref(),
            Some(payload_sib.as_slice()),
            "sibling key in same bucket must remain intact"
        );

        // (5) 음성 대조 2(INV-10): 복구 기록 이후 해시 결박이 재정렬된 상태에서는 동일 NEW 재기록이 다시 단축된다.
        let post_fix_mtime = fs::metadata(&bucket_path).unwrap().modified().unwrap();
        assert_eq!(
            store
                .put_batch(&[(k.clone(), payload_new.clone())])
                .unwrap(),
            0,
            "negative control: aligned attested bucket after write must short-circuit with Ok(0)"
        );
        assert_eq!(
            fs::metadata(&bucket_path).unwrap().modified().unwrap(),
            post_fix_mtime,
            "negative control: aligned short-circuit must not rewrite bucket file"
        );

        let _ = fs::remove_dir_all(&base);
    }


    /// syncfs 실패 주입을 테스트 종료 시 반드시 해제한다(패닉 시에도).
    struct SyncfsInjectGuard;
    impl SyncfsInjectGuard {
        fn set(v: SyncfsInject) -> Self {
            SYNCFS_INJECT.with(|c| c.set(Some(v)));
            Self
        }
    }
    impl Drop for SyncfsInjectGuard {
        fn drop(&mut self) {
            SYNCFS_INJECT.with(|c| c.set(None));
        }
    }

    /// 디렉터리 sync 실패 주입을 테스트 종료 시 반드시 해제한다(패닉 시에도).
    struct DirSyncInjectGuard;
    impl DirSyncInjectGuard {
        /// `pass`회의 디렉터리 sync를 통과시킨 뒤 다음 호출부터 실패시킨다.
        /// 0 = 등급 C 장벽 디렉터리 sync, 1 = 등급 A 매니페스트 디렉터리 sync.
        fn fail_after(pass: u32) -> Self {
            DIR_SYNC_FAIL_COUNTDOWN.with(|c| c.set(Some(pass)));
            Self
        }
    }
    impl Drop for DirSyncInjectGuard {
        fn drop(&mut self) {
            DIR_SYNC_FAIL_COUNTDOWN.with(|c| c.set(None));
        }
    }

    #[test]
    fn inv10_issue1163_tier_c_256_bucket_sync_counts_are_constant() {
        // 양성: 256버킷 일괄 기록에서 파일별 sync 는 등급 A 매니페스트 1회뿐이고
        // 장벽은 syncfs 1회 + 디렉터리 sync 1회(+매니페스트 디렉터리 sync 1회)로 상수다.
        let dir = mk_tmp("issue1163_256buckets");
        let store = ParsePackStore::new(dir.clone());
        let entries: Vec<(String, Vec<u8>)> = (0u16..=255)
            .map(|b| {
                (
                    format!("{b:02x}{}", "0".repeat(62)),
                    format!(r#"{{"bucket":{b}}}"#).into_bytes(),
                )
            })
            .collect();
        let t0 = std::time::Instant::now();
        assert_eq!(store.put_batch(&entries).unwrap(), 256);
        let elapsed_syncfs = t0.elapsed();
        let stats = store.sync_stats();
        let expected_dir_syncs = if cfg!(unix) { 2 } else { 0 };
        eprintln!(
            "[#1163 실측] 256버킷 put_batch sync 통계: {stats:?} (wall={elapsed_syncfs:?})"
        );
        assert_eq!(stats.tier_c_bucket_writes, 256);
        assert_eq!(stats.syncfs_calls, 1, "장벽 syncfs 는 버킷 수와 무관하게 1회");
        assert_eq!(
            stats.dir_sync_all, expected_dir_syncs,
            "장벽 디렉터리 sync 1회 + 등급 A 매니페스트 디렉터리 sync 1회 (비-Unix 는 0)"
        );
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                stats.syncfs_fallbacks, 0,
                "Linux 타깃에서는 syncfs(2) O(1) 장벽이 폴백 없이 직접 성공해야 한다 ({stats:?})"
            );
            assert_eq!(
                stats.file_sync_all, 1,
                "등급 C 버킷은 파일별 sync 없이 매니페스트 등급 A sync 1회만 수행"
            );
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert_eq!(stats.syncfs_fallbacks, 1);
            assert_eq!(stats.file_sync_all, 257);
        }
        // 양성 대조: 신선 스토어에서 전 버킷 조회 히트(매니페스트 해시 증명 경유).
        let fresh = ParsePackStore::new(dir.clone());
        for (k, v) in &entries {
            assert_eq!(fresh.get(k).as_deref(), Some(v.as_slice()));
        }
        // 음성 대조: 동일 배치 재기록은 해시 검증 후 스킵되어 sync 가 전혀 늘지 않는다.
        assert_eq!(store.put_batch(&entries).unwrap(), 0);
        assert_eq!(store.sync_stats(), stats, "검증된 스킵은 추가 sync 를 만들지 않는다");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1163_syncfs_error_fallback_and_fail_closed() {
        let base = mk_tmp("issue1163_syncfs");
        let entries: Vec<(String, Vec<u8>)> = ["10", "20", "30", "40"]
            .iter()
            .map(|pfx| (format!("{pfx}{}", "1".repeat(62)), br#"{"v":1}"#.to_vec()))
            .collect();

        // 양성: syncfs 만 실패하면 버킷 파일별 sync 폴백으로 커밋까지 완료한다.
        let dir_fb = base.join("parse_ctx_v_1111111111111111");
        let store_fb = ParsePackStore::new(dir_fb.clone());
        {
            let _guard = SyncfsInjectGuard::set(SyncfsInject::FailSyncfsOnly);
            assert_eq!(store_fb.put_batch(&entries).unwrap(), 4);
        }
        let stats = store_fb.sync_stats();
        assert_eq!(stats.syncfs_calls, 1);
        assert_eq!(stats.syncfs_fallbacks, 1);
        assert_eq!(stats.file_sync_all, 5, "폴백 버킷 sync 4회 + 매니페스트 등급 A sync 1회");
        assert_eq!(stats.dir_sync_all, if cfg!(unix) { 2 } else { 0 });
        let fresh_fb = ParsePackStore::new(dir_fb.clone());
        for (k, v) in &entries {
            assert_eq!(fresh_fb.get(k).as_deref(), Some(v.as_slice()), "폴백 커밋 후 조회 히트");
        }

        // 음성: syncfs 와 폴백이 모두 실패하면 매니페스트를 커밋하지 않는다(fail-closed).
        let dir_fc = base.join("parse_ctx_v_2222222222222222");
        let store_fc = ParsePackStore::new(dir_fc.clone());
        {
            let _guard = SyncfsInjectGuard::set(SyncfsInject::FailAllBarrierSyncs);
            assert!(
                store_fc.put_batch(&entries).is_err(),
                "장벽 전체 실패 시 put_batch 는 오류여야 한다"
            );
        }
        assert!(
            !dir_fc.join(MANIFEST_FILE).exists(),
            "fail-closed: 장벽 실패 시 등급 A 매니페스트가 존재하면 안 된다"
        );
        let fresh_fc = ParsePackStore::new(dir_fc.clone());
        for (k, _) in &entries {
            assert!(fresh_fc.get(k).is_none(), "미증명 버킷은 침묵 히트하면 안 된다");
            assert!(!fresh_fc.contains_live_attested_in_process(k));
        }
        // 양성 복구: 장벽이 회복되면 재기록으로 자가치유되고 매니페스트가 커밋된다.
        assert_eq!(store_fc.put_batch(&entries).unwrap(), 4);
        assert!(dir_fc.join(MANIFEST_FILE).exists());
        for (k, v) in &entries {
            assert_eq!(store_fc.get(k).as_deref(), Some(v.as_slice()));
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1163_corrupt_inner_page_and_stale_generation_never_skip_heal() {
        let base = mk_tmp("issue1163_guard");
        let mkkey = |pfx: &str, ch: char| format!("{pfx}{}", ch.to_string().repeat(62));

        // (1) 내부 페이지(레코드 payload) 손상: 구조 검사는 통과해도 attested 가드는
        // false 이고 get 은 미스하며, put_batch 가 스킵 없이 자가치유한다.
        let dir = base.join("parse_ctx_v_3333333333333333");
        let k1 = mkkey("4e", '1');
        let k2 = mkkey("4e", '2');
        let p1 = br#"{"id":"INNER_PAGE_ONE"}"#.to_vec();
        let p2 = br#"{"id":"INNER_PAGE_TWO"}"#.to_vec();
        let store = ParsePackStore::new(dir.clone());
        store
            .put_batch(&[(k1.clone(), p1.clone()), (k2.clone(), p2.clone())])
            .unwrap();
        // 양성: 기록한 프로세스에서는 매니페스트 해시가 결박되어 attested true.
        assert!(store.contains_live_attested_in_process(&k1));
        let ent = store.load_index(0x4e).live[&k1].clone();
        let bpath = dir.join(bucket_filename(0x4e));
        let mut bytes = fs::read(&bpath).unwrap();
        bytes[ent.offset as usize + ent.comp_len as usize - 1] ^= 0xff;
        fs::write(&bpath, &bytes).unwrap();

        let reader = ParsePackStore::new(dir.clone());
        assert!(
            reader.contains_live_bounded(&k1),
            "음성 전제: 헤더·경계 구조 검사는 내부 손상을 통과시킨다"
        );
        assert!(
            !reader.contains_live_attested_in_process(&k1),
            "가드: 프로세스 내 해시 검증 없이는 스킵 판정 true 가 되면 안 된다"
        );
        assert!(reader.get(&k1).is_none(), "손상 레코드는 미스여야 한다");
        reader
            .put_batch(&[(k1.clone(), p1.clone()), (k2.clone(), p2.clone())])
            .unwrap();
        assert_eq!(reader.get(&k1).as_deref(), Some(p1.as_slice()), "자가치유 후 히트");
        assert_eq!(reader.get(&k2).as_deref(), Some(p2.as_slice()), "형제 보존");
        assert!(reader.contains_live_attested_in_process(&k1), "치유·검증 후 attested true");
        // 양성 대조: 신선 스토어도 get(전체 해시 검증) 후에는 attested true 가 된다.
        let fresh = ParsePackStore::new(dir.clone());
        assert!(!fresh.contains_live_attested_in_process(&k1), "검증 전 신선 프로세스는 false");
        assert_eq!(fresh.get(&k1).as_deref(), Some(p1.as_slice()));
        assert!(fresh.contains_live_attested_in_process(&k1), "get 해시 검증 후 true");

        // (2) 구세대 버킷 부활: v2 매니페스트 아래 v1 버킷 바이트를 되돌리면
        // 구조 검사는 통과해도 attested false, get 미스, 재기록 시 v2 바이트 0-Diff 복원.
        let dir_g = base.join("parse_ctx_v_4444444444444444");
        let kg = mkkey("5a", '1');
        let payload_old = br#"{"gen":"OLD"}"#.to_vec();
        let payload_new = br#"{"gen":"NEW"}"#.to_vec();
        let writer = ParsePackStore::new(dir_g.clone());
        writer.put_batch(&[(kg.clone(), payload_old.clone())]).unwrap();
        let bpath_g = dir_g.join(bucket_filename(0x5a));
        let v1_bytes = fs::read(&bpath_g).unwrap();
        writer.put_batch(&[(kg.clone(), payload_new.clone())]).unwrap();
        let v2_bytes = fs::read(&bpath_g).unwrap();
        assert_ne!(v1_bytes, v2_bytes);
        fs::write(&bpath_g, &v1_bytes).unwrap();

        let reader_g = ParsePackStore::new(dir_g.clone());
        assert!(reader_g.contains_live_bounded(&kg), "음성 전제: 구세대 버킷도 구조 검사는 통과");
        assert!(!reader_g.contains_live_attested_in_process(&kg));
        assert!(reader_g.get(&kg).is_none(), "부활한 구세대 레코드를 서빙하면 안 된다");
        reader_g.put_batch(&[(kg.clone(), payload_new.clone())]).unwrap();
        assert_eq!(reader_g.get(&kg).as_deref(), Some(payload_new.as_slice()));
        // append 이력이 있는 v2 바이트가 아니라, 최종 엔트리만으로 콜드 빌드한
        // 정준 버킷 바이트와 0-Diff 여야 한다(재빌드는 dead 레코드를 남기지 않는다).
        let dir_cold = base.join("cold").join("parse_ctx_v_4444444444444444");
        ParsePackStore::new(dir_cold.clone())
            .put_batch(&[(kg.clone(), payload_new.clone())])
            .unwrap();
        assert_eq!(
            fs::read(&bpath_g).unwrap(),
            fs::read(dir_cold.join(bucket_filename(0x5a))).unwrap(),
            "재개 재빌드는 콜드 빌드 버킷 바이트와 0-Diff 여야 한다"
        );
        assert_ne!(fs::read(&bpath_g).unwrap(), v1_bytes, "구세대 바이트로 되돌아가면 안 된다");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1163_crash_before_manifest_commit_resumes_zero_diff() {
        // 크래시 창 재현: 버킷 rename 은 끝났으나 매니페스트 커밋 전(v1 매니페스트 +
        // v2 버킷) 상태에서 재개하면 최종 버킷·매니페스트가 무크래시 참조와 0-Diff 다.
        let base = mk_tmp("issue1163_crash_resume");
        let mkkey = |pfx: &str, ch: char| format!("{pfx}{}", ch.to_string().repeat(62));
        let k_old = mkkey("10", '1');
        let k_new = mkkey("20", '2');
        let v1_entries = vec![(k_old.clone(), br#"{"v":1}"#.to_vec())];
        let v2_entries = vec![
            (k_old.clone(), br#"{"v":1}"#.to_vec()),
            (k_new.clone(), br#"{"v":2}"#.to_vec()),
        ];

        let ref_dir = base.join("ref").join("parse_ctx_v_5555555555555555");
        ParsePackStore::new(ref_dir.clone())
            .put_batch(&v2_entries)
            .unwrap();
        let ref_manifest = fs::read(ref_dir.join(MANIFEST_FILE)).unwrap();
        let ref_b10 = fs::read(ref_dir.join(bucket_filename(0x10))).unwrap();
        let ref_b20 = fs::read(ref_dir.join(bucket_filename(0x20))).unwrap();

        let crash_dir = base.join("crash").join("parse_ctx_v_5555555555555555");
        let crash_store = ParsePackStore::new(crash_dir.clone());
        crash_store.put_batch(&v1_entries).unwrap();
        let v1_manifest = fs::read(crash_dir.join(MANIFEST_FILE)).unwrap();
        crash_store.put_batch(&v2_entries).unwrap();
        // 매니페스트 커밋 전 크래시: v2 버킷은 남고 매니페스트만 v1 로 되돌아간다.
        fs::write(crash_dir.join(MANIFEST_FILE), &v1_manifest).unwrap();

        let resumed = ParsePackStore::new(crash_dir.clone());
        assert!(
            !resumed.contains_live_bounded(&k_new),
            "음성 전제: v1 매니페스트에 미등재된 미커밋 버킷은 구조 검사에서도 미스다"
        );
        assert!(!resumed.contains_live_attested_in_process(&k_new));
        assert!(resumed.get(&k_new).is_none(), "미커밋 버킷은 재개 전 히트하면 안 된다");
        resumed.put_batch(&v2_entries).unwrap();
        assert_eq!(resumed.get(&k_new).as_deref(), Some(br#"{"v":2}"#.as_slice()));
        assert_eq!(fs::read(crash_dir.join(MANIFEST_FILE)).unwrap(), ref_manifest, "매니페스트 0-Diff");
        assert_eq!(fs::read(crash_dir.join(bucket_filename(0x10))).unwrap(), ref_b10, "버킷 0x10 0-Diff");
        assert_eq!(fs::read(crash_dir.join(bucket_filename(0x20))).unwrap(), ref_b20, "버킷 0x20 0-Diff");

        // 양성 대조: 커밋 후 재개(동일 배치 재기록)는 스킵되어 바이트가 변하지 않는다.
        assert_eq!(resumed.put_batch(&v2_entries).unwrap(), 0);
        assert_eq!(fs::read(crash_dir.join(MANIFEST_FILE)).unwrap(), ref_manifest);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1163_create_new_retry_never_truncates_existing_tmp() {
        // 양성: 후보 충돌 시 기존 임시 파일을 절단하지 않고 다음 고유 이름으로 재시도한다.
        let dir = mk_tmp("issue1163_create_new");
        let existing = dir.join("b00.pack.1.0.0.tmp");
        fs::write(&existing, b"sentinel-do-not-truncate").unwrap();
        let fresh = dir.join("b00.pack.1.1.0.tmp");
        let mut candidates = std::collections::VecDeque::from([existing.clone(), fresh.clone()]);
        let (tmp, mut f) =
            create_new_tmp_with(|| candidates.pop_front().expect("후보가 남아 있어야 한다")).unwrap();
        assert_eq!(tmp, fresh);
        f.write_all(b"new-bucket").unwrap();
        drop(f);
        assert_eq!(
            fs::read(&existing).unwrap(),
            b"sentinel-do-not-truncate",
            "충돌한 기존 임시 파일은 절단되면 안 된다"
        );
        assert_eq!(fs::read(&fresh).unwrap(), b"new-bucket");

        // 음성: 모든 후보가 충돌하면 절단 폴백 없이 오류를 반환하고 원본을 보존한다.
        let always_existing = existing.clone();
        assert!(create_new_tmp_with(|| always_existing.clone()).is_err());
        assert_eq!(fs::read(&existing).unwrap(), b"sentinel-do-not-truncate");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1163_fallback_opens_writable_handle_and_dirty_keys_fail_closed() {
        let dir = mk_tmp("issue1163_writable_fb");
        let sample = dir.join("b00.pack");
        let payload = b"KPK3-nontruncated-payload-bytes";
        fs::write(&sample, payload).unwrap();

        // (1) BLK-1 양성·변이 민감 대조: 폴백 핸들은 바이트 절단 없이 쓰기 권한(GENERIC_WRITE / O_RDWR)을 가져야 한다.
        let f = open_bucket_for_barrier_sync(&sample).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            extern "C" {
                fn fcntl(fd: std::os::raw::c_int, cmd: std::os::raw::c_int) -> std::os::raw::c_int;
            }
            const F_GETFL: std::os::raw::c_int = 3;
            const O_ACCMODE: std::os::raw::c_int = 3;
            const O_RDONLY: std::os::raw::c_int = 0;
            // SAFETY: 열린 파일의 유효 fd 에 인자 없는 F_GETFL 플래그 조회만 수행한다.
            let flags = unsafe { fcntl(f.as_raw_fd(), F_GETFL) };
            assert!(flags >= 0, "fcntl(F_GETFL) 실패");
            assert_ne!(
                flags & O_ACCMODE,
                O_RDONLY,
                "Windows FlushFileBuffers 호환을 위해 폴백 sync 핸들은 읽기 전용(O_RDONLY)이면 안 된다"
            );
        }
        f.sync_all().unwrap();
        drop(f);
        assert_eq!(
            fs::read(&sample).unwrap(),
            payload,
            "쓰기 가능 폴백 열기가 기존 버킷 바이트를 절단·변조하면 안 된다"
        );

        // (2) validNB-3 양성·음성 대조: 더티 버킷 키 파싱 및 빈 장벽 호출은 fail-closed 여야 한다.
        let store = ParsePackStore::new(dir.clone());
        let dummy_bucket = ManifestBucket {
            file_sha256: "0".repeat(64),
        };
        let mut good_dirty = BTreeMap::new();
        good_dirty.insert("0a".to_string(), dummy_bucket.clone());
        good_dirty.insert("ff".to_string(), dummy_bucket.clone());
        let collected = store.collect_dirty_bucket_paths(&good_dirty).unwrap();
        assert_eq!(
            collected,
            vec![store.bucket_path(0x0a), store.bucket_path(0xff)]
        );

        for bad_key in ["", "a", "000", "0A", "zz", "g0"] {
            let mut bad_dirty = BTreeMap::new();
            bad_dirty.insert("0a".to_string(), dummy_bucket.clone());
            bad_dirty.insert(bad_key.to_string(), dummy_bucket.clone());
            assert!(
                store.collect_dirty_bucket_paths(&bad_dirty).is_err(),
                "비정규 더티 버킷 키 `{bad_key}` 가 조용히 버려지면 안 된다(fail-closed)"
            );
        }
        assert!(
            store.tier_c_barrier(&[]).is_err(),
            "빈 버킷 목록에 대한 tier_c_barrier 호출은 무음 통과 대신 오류를 반환해야 한다"
        );

        // (3) validNB-4 벽시계 비교 실측: 동일 256버킷 배치에서 syncfs 장벽 vs 256파일 개별 sync_all 폴백 시간 기록
        let entries_256: Vec<(String, Vec<u8>)> = (0u16..=255)
            .map(|b| {
                (
                    format!("{b:02x}{}", "9".repeat(62)),
                    format!(r#"{{"wall_probe":{b}}}"#).into_bytes(),
                )
            })
            .collect();
        let dir_fb256 = dir.join("fb256").join("parse_ctx_v_7777777777777777");
        let store_fb256 = ParsePackStore::new(dir_fb256);
        let t_fb = std::time::Instant::now();
        {
            let _guard = SyncfsInjectGuard::set(SyncfsInject::FailSyncfsOnly);
            assert_eq!(store_fb256.put_batch(&entries_256).unwrap(), 256);
        }
        let wall_fb256 = t_fb.elapsed();
        assert_eq!(store_fb256.sync_stats().file_sync_all, 257);
        eprintln!(
            "[#1163 실측] 256버킷 per-file sync_all 폴백 벽시계: {wall_fb256:?} (stats={:?})",
            store_fb256.sync_stats()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1163_barrier_failure_over_committed_buckets_preserves_manifest_and_resumes_zero_diff() {
        // validNB-2: 이미 등급 A 매니페스트가 커밋된 상태에서 후속 배치가 기존 버킷(0x10)을
        // 덮어쓴 뒤 장벽이 실패하면, 옛 매니페스트는 보존되고 미변경 버킷(0x20)은 유지되며,
        // 덮어써진 버킷(0x10)·신규 버킷(0x30)은 침묵 히트 없이 재개 시 콜드 빌드와 0-Diff 로 복구된다.
        let base = mk_tmp("issue1163_over_committed");
        let mkkey = |pfx: &str, ch: char| format!("{pfx}{}", ch.to_string().repeat(62));
        let k10_a = mkkey("10", 'a');
        let k10_b = mkkey("10", 'b');
        let k20_keep = mkkey("20", 'c');
        let k30_new = mkkey("30", 'd');

        let v1_entries = vec![
            (k10_a.clone(), br#"{"b":"10","seq":1}"#.to_vec()),
            (k20_keep.clone(), br#"{"b":"20","seq":1}"#.to_vec()),
        ];
        let v2_delta_and_new = vec![
            (k10_b.clone(), br#"{"b":"10","seq":2}"#.to_vec()),
            (k30_new.clone(), br#"{"b":"30","seq":2}"#.to_vec()),
        ];
        let full_entries = vec![
            (k10_a.clone(), br#"{"b":"10","seq":1}"#.to_vec()),
            (k10_b.clone(), br#"{"b":"10","seq":2}"#.to_vec()),
            (k20_keep.clone(), br#"{"b":"20","seq":1}"#.to_vec()),
            (k30_new.clone(), br#"{"b":"30","seq":2}"#.to_vec()),
        ];

        let dir_live = base.join("live").join("parse_ctx_v_6666666666666666");
        let store1 = ParsePackStore::new(dir_live.clone());
        assert_eq!(store1.put_batch(&v1_entries).unwrap(), 2);
        let v1_manifest = fs::read(dir_live.join(MANIFEST_FILE)).unwrap();
        let v1_b10 = fs::read(dir_live.join(bucket_filename(0x10))).unwrap();

        {
            let _guard = SyncfsInjectGuard::set(SyncfsInject::FailAllBarrierSyncs);
            assert!(
                store1.put_batch(&v2_delta_and_new).is_err(),
                "장벽 전체 실패 시 기존 매니페스트 위 후속 put_batch 도 오류여야 한다"
            );
        }
        assert_eq!(
            fs::read(dir_live.join(MANIFEST_FILE)).unwrap(),
            v1_manifest,
            "fail-closed: 장벽 실패 시 기존 등급 A 매니페스트가 덮어써지면 안 된다"
        );
        assert_ne!(
            fs::read(dir_live.join(bucket_filename(0x10))).unwrap(),
            v1_b10,
            "음성 전제: 버킷 0x10 은 장벽 전에 이미 새 바이트로 rename 되었다"
        );

        let mid = ParsePackStore::new(dir_live.clone());
        assert_eq!(
            mid.get(&k20_keep).as_deref(),
            Some(br#"{"b":"20","seq":1}"#.as_slice()),
            "미변경 커밋 버킷(0x20)은 그대로 히트해야 한다"
        );
        assert!(mid.contains_live_attested_in_process(&k20_keep));
        for k_uncommitted in [&k10_a, &k10_b, &k30_new] {
            assert!(
                mid.get(k_uncommitted).is_none(),
                "매니페스트 해시와 어긋난 버킷 레코드({k_uncommitted})는 침묵 히트하면 안 된다"
            );
            assert!(!mid.contains_live_attested_in_process(k_uncommitted));
        }

        assert_eq!(mid.put_batch(&full_entries).unwrap(), 3);

        let dir_cold = base.join("cold").join("parse_ctx_v_6666666666666666");
        assert_eq!(
            ParsePackStore::new(dir_cold.clone())
                .put_batch(&full_entries)
                .unwrap(),
            4
        );
        assert_eq!(
            fs::read(dir_live.join(MANIFEST_FILE)).unwrap(),
            fs::read(dir_cold.join(MANIFEST_FILE)).unwrap(),
            "재개 후 매니페스트 0-Diff"
        );
        for b in [0x10u8, 0x20, 0x30] {
            assert_eq!(
                fs::read(dir_live.join(bucket_filename(b))).unwrap(),
                fs::read(dir_cold.join(bucket_filename(b))).unwrap(),
                "재개 후 버킷 0x{b:02x} 콜드 빌드 대비 0-Diff"
            );
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1163_dir_sync_failure_propagates_and_blocks_manifest_commit() {
        // validNB-1: syncfs가 성공해도 디렉터리 sync가 실패하면 오류가 전파돼
        // 매니페스트 커밋이 fail-closed로 막혀야 한다(INV-07/INV-10). 장벽
        // 디렉터리 sync 오류를 삼키는 변이(unwrap_or(false))가 기존 테스트를
        // 전부 통과하던 회귀 공백을 메운다.
        let base = mk_tmp("issue1163_dirsync");
        let mkkey = |pfx: &str, ch: char| format!("{pfx}{}", ch.to_string().repeat(62));
        let k1 = mkkey("10", 'a');
        let k2 = mkkey("20", 'b');
        let v1 = vec![(k1.clone(), br#"{"v":1}"#.to_vec())];
        let v2 = vec![
            (k1.clone(), br#"{"v":2}"#.to_vec()),
            (k2.clone(), br#"{"v":2}"#.to_vec()),
        ];
        let dir = base.join("parse_ctx_v_7777777777777777");
        let store = ParsePackStore::new(dir.clone());

        // 양성 대조: 주입이 없으면 커밋·조회 히트, 디렉터리 sync 2회(장벽+매니페스트).
        assert_eq!(store.put_batch(&v1).unwrap(), 1);
        assert_eq!(store.get(&k1).as_deref(), Some(br#"{"v":1}"#.as_slice()));
        assert_eq!(
            store.sync_stats().dir_sync_all,
            if cfg!(unix) { 2 } else { 0 }
        );
        let v1_manifest = fs::read(dir.join(MANIFEST_FILE)).unwrap();
        let stats_v1 = store.sync_stats();

        // 음성 1(장벽): syncfs 성공 후 장벽 디렉터리 sync만 실패하면 Err가 전파되고
        // 기존 매니페스트가 그대로 보존돼야 한다.
        let err = {
            let _guard = DirSyncInjectGuard::fail_after(0);
            store.put_batch(&v2).unwrap_err()
        };
        assert!(
            err.contains("디렉터리 sync 실패"),
            "장벽 디렉터리 sync 오류가 전파돼야 한다: {err}"
        );
        assert_eq!(
            fs::read(dir.join(MANIFEST_FILE)).unwrap(),
            v1_manifest,
            "fail-closed: 장벽 디렉터리 sync 실패 시 매니페스트가 커밋되면 안 된다"
        );
        let stats = store.sync_stats();
        assert_eq!(
            stats.syncfs_calls,
            stats_v1.syncfs_calls + 1,
            "음성 전제: syncfs 자체는 수행됐고 실패 지점은 디렉터리 sync다"
        );
        assert_eq!(
            stats.dir_sync_all, stats_v1.dir_sync_all,
            "실패한 디렉터리 sync는 성공 횟수에 세지 않는다"
        );
        let mid = ParsePackStore::new(dir.clone());
        assert!(
            mid.get(&k1).is_none(),
            "미커밋 버킷 레코드는 침묵 히트하면 안 된다"
        );
        assert!(
            mid.get(&k2).is_none(),
            "미커밋 신규 버킷 레코드는 침묵 히트하면 안 된다"
        );

        // 양성 복구: 주입 해제 후 재기록하면 커밋되고 조회 히트한다.
        assert_eq!(store.put_batch(&v2).unwrap(), 2);
        assert_eq!(store.get(&k1).as_deref(), Some(br#"{"v":2}"#.as_slice()));
        assert_eq!(store.get(&k2).as_deref(), Some(br#"{"v":2}"#.as_slice()));
        let v2_manifest = fs::read(dir.join(MANIFEST_FILE)).unwrap();
        let stats_v2 = store.sync_stats();

        // 음성 2(등급 A): 장벽 디렉터리 sync는 통과하고 매니페스트 디렉터리 sync만
        // 실패해도 Err가 전파돼야 한다(rename 이후라 매니페스트 바이트는 이미 바뀜).
        let v3 = vec![(k1.clone(), br#"{"v":3}"#.to_vec())];
        let err = {
            let _guard = DirSyncInjectGuard::fail_after(1);
            store.put_batch(&v3).unwrap_err()
        };
        assert!(
            err.contains("디렉터리 sync 실패"),
            "등급 A 매니페스트 디렉터리 sync 오류가 전파돼야 한다: {err}"
        );
        assert_ne!(
            fs::read(dir.join(MANIFEST_FILE)).unwrap(),
            v2_manifest,
            "음성 전제: 실패 지점은 매니페스트 rename 이후 디렉터리 sync다"
        );
        assert_eq!(
            store.sync_stats().dir_sync_all,
            stats_v2.dir_sync_all + if cfg!(unix) { 1 } else { 0 },
            "장벽 디렉터리 sync만 성공으로 계수되고 매니페스트 디렉터리 sync는 세지 않는다"
        );

        // 양성 복구: 주입 해제 후 재기록이 성공하고 조회 히트한다.
        store.put_batch(&v3).unwrap();
        assert_eq!(store.get(&k1).as_deref(), Some(br#"{"v":3}"#.as_slice()));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inv10_issue1156_load_index_shares_arc_and_invalidates_on_update_with_bench() {
        let base = mk_tmp("issue1156_arc_bench");
        let dir_ver = base.join("parse_ctx_v_1156115611561156");
        let store = ParsePackStore::new(dir_ver.clone());

        const ENTRY_COUNT: usize = 4096;
        const BENCH_ITERS: usize = 1000;
        let entries: Vec<(String, Vec<u8>)> = (0..ENTRY_COUNT)
            .map(|i| {
                (
                    format!("4e{i:062x}"),
                    format!(r#"{{"id":{i},"context":true}}"#).into_bytes(),
                )
            })
            .collect();
        assert_eq!(store.put_batch(&entries).unwrap(), ENTRY_COUNT);

        // (1) 양성(버전 규격): attested 캐시 적중은 깊은 복제 없이 동일 Arc<BucketIndex> 를 공유한다.
        let ix1 = store.load_index(0x4e);
        let ix2 = store.load_index(0x4e);
        assert_eq!(ix1.live.len(), ENTRY_COUNT);
        assert!(
            Arc::ptr_eq(&ix1, &ix2),
            "versioned cache hit must share Arc<BucketIndex> without deep clone"
        );
        assert!(
            Arc::ptr_eq(&store.load_index(0x99), &store.load_index(0x99)),
            "empty bucket fallback must share static empty Arc<BucketIndex>"
        );

        // (2) 합성 벤치 실측: 4,096 엔트리 버킷 × 1,000회 조회에서 깊은 복제 vs Arc 공유 비교.
        let t_clone = std::time::Instant::now();
        let mut clone_sum = 0usize;
        for _ in 0..BENCH_ITERS {
            let cloned: BucketIndex = (*ix1).clone();
            clone_sum = clone_sum.wrapping_add(cloned.live.len());
        }
        let elapsed_deep_clone = t_clone.elapsed();

        let t_arc = std::time::Instant::now();
        let mut arc_sum = 0usize;
        for _ in 0..BENCH_ITERS {
            let shared = store.load_index(0x4e);
            arc_sum = arc_sum.wrapping_add(shared.live.len());
        }
        let elapsed_arc_hit = t_arc.elapsed();
        assert_eq!(clone_sum, ENTRY_COUNT * BENCH_ITERS);
        assert_eq!(arc_sum, ENTRY_COUNT * BENCH_ITERS);
        let avoided_key_bytes = ENTRY_COUNT * 64 * BENCH_ITERS;
        eprintln!(
            "[#1156 벤치] entries={ENTRY_COUNT}, iters={BENCH_ITERS}: deep_clone={elapsed_deep_clone:?} vs load_index(Arc)={elapsed_arc_hit:?}, avoided_key_heap_bytes={avoided_key_bytes}"
        );

        // (3) 양성(비버전): 첫 적재 후 후속 캐시 적중은 동일 Arc<BucketIndex> 를 공유한다.
        let ustore = ParsePackStore::new(base.join("legacy_unversioned_pack"));
        assert_eq!(ustore.put_batch(&entries[..32]).unwrap(), 32);
        ustore.idx_cache.lock().unwrap().clear();
        let u1 = ustore.load_index(0x4e);
        let u2 = ustore.load_index(0x4e);
        assert_eq!(u1.live.len(), 32);
        assert!(
            Arc::ptr_eq(&u1, &u2),
            "unversioned cache hit must share Arc<BucketIndex>"
        );
        // (3b) 비버전 load_index 는 미검증 인덱스를 적재할 때 기존 idx_sha_cache 결박을 해제한다(M7).
        assert!(
            !ustore.idx_sha_cache.lock().unwrap().contains_key(&0x4e),
            "unversioned load_index must remove idx_sha_cache binding"
        );
        let ustore_m7 = ParsePackStore::new(base.join("legacy_unversioned_pack_m7"));
        assert_eq!(ustore_m7.put_batch(&entries[..8]).unwrap(), 8);
        assert!(
            ustore_m7.idx_sha_cache.lock().unwrap().contains_key(&0x4e),
            "precondition: fresh unversioned write binds idx_sha_cache"
        );
        ustore_m7.idx_cache.lock().unwrap().clear();
        assert_eq!(ustore_m7.load_index(0x4e).live.len(), 8);
        assert!(
            !ustore_m7.idx_sha_cache.lock().unwrap().contains_key(&0x4e),
            "unversioned load_index must remove idx_sha_cache binding (M7)"
        );

        // (4) 음성 1(갱신·컴팩션 무효화 및 기존 스냅샷 불변성):
        let k_extra = format!("4e{:062x}", ENTRY_COUNT + 1);
        assert_eq!(
            store
                .put_batch(&[(k_extra, br#"{"id":"extra"}"#.to_vec())])
                .unwrap(),
            1
        );
        let ix_after_put = store.load_index(0x4e);
        assert!(
            !Arc::ptr_eq(&ix1, &ix_after_put),
            "put_batch must rotate cached Arc"
        );
        assert_eq!(
            ix1.live.len(),
            ENTRY_COUNT,
            "caller snapshot must remain immutable"
        );
        assert_eq!(ix_after_put.live.len(), ENTRY_COUNT + 1);

        assert_eq!(
            store
                .put_batch(&[(entries[0].0.clone(), br#"{"id":0,"rev":2}"#.to_vec())])
                .unwrap(),
            1
        );
        let ix_dead = store.load_index(0x4e);
        assert_eq!(ix_dead.dead_records, 1);
        assert!(store.compact_bucket(0x4e).unwrap());
        let ix_compact = store.load_index(0x4e);
        assert!(
            !Arc::ptr_eq(&ix_dead, &ix_compact),
            "compact_bucket must rotate cached Arc"
        );
        assert_eq!(ix_compact.dead_records, 0);

        // (5) 음성 2(외부 라이터 매니페스트 전진 시 옛 Arc 미서빙 + 미증명 경로 비결박):
        let k_ext = format!("4e{:062x}", ENTRY_COUNT + 2);
        assert_eq!(
            ParsePackStore::new(dir_ver)
                .put_batch(&[(k_ext.clone(), br#"{"id":"ext"}"#.to_vec())])
                .unwrap(),
            1
        );
        let ix_unver1 = store.load_index(0x4e);
        let ix_unver2 = store.load_index(0x4e);
        assert!(
            !Arc::ptr_eq(&ix_compact, &ix_unver1),
            "stale pre-advance Arc must not be served"
        );
        assert!(ix_unver1.live.contains_key(&k_ext));
        assert!(
            !Arc::ptr_eq(&ix_unver1, &ix_unver2),
            "unverified load_index must not bind Arc into idx_cache"
        );
        assert_eq!(
            store.get(&k_ext).as_deref(),
            Some(br#"{"id":"ext"}"#.as_slice())
        );
        assert!(Arc::ptr_eq(
            &store.load_index(0x4e),
            &store.load_index(0x4e)
        ));

        // (6) open_attested_v3_bucket 캐시 적중 공유(M6): get 직후 직접 호출 2회는 동일 Arc 를 공유한다.
        let att1 = store
            .open_attested_v3_bucket(0x4e)
            .expect("attested open 1")
            .2;
        let att2 = store
            .open_attested_v3_bucket(0x4e)
            .expect("attested open 2")
            .2;
        assert!(
            Arc::ptr_eq(&att1, &att2),
            "open_attested_v3_bucket cache hit must share Arc<BucketIndex>"
        );
        assert!(
            Arc::ptr_eq(&att1, &store.load_index(0x4e)),
            "attested and load_index cache hits must share the same Arc"
        );

        let _ = fs::remove_dir_all(&base);
    }
}

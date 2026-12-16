//! 규범(`norms.v{N}.jsonl`) 지연 적재기 (로드맵 N3).
//!
//! 세대의 규범 파일은 한 줄에 [`StoredNorm`] JSON 하나다. 예전 `klaw-serve` 는 기동할 때
//! 파일 전체를 `BTreeMap<String, Vec<StoredNorm>>` 로 파싱해 상주시켰는데, 실코퍼스
//! 조문 2,788,020건 규모에서는 `norm_key`(64자)·`law_name`·`text` 문자열까지 힙에 펼쳐져
//! 기동 RSS 를 지배한다.
//!
//! [`NormStore`] 는 파일을 한 번 훑어 `law_id -> [(offset, len)]` 색인만 만들고, 조회할 때
//! 그 법령의 줄만 읽어 [`StoredNorm`] 으로 파싱한다. 파싱 결과는 법령 단위 LRU 캐시에
//! 상한(법령 수·바이트)을 두고 담는다. 색인은 세대 파일에 고정되므로 세대가 바뀌면
//! 새 [`NormStore`] 를 열고, 이전 세대 캐시가 새 조회에 섞이지 않는다.
//!
//! `Eager` 모드는 예전 동작(기동 시 전량 파싱)을 그대로 남겨 A/B 측정·되돌리기에 쓴다.

use crate::ingest::StoredNorm;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 규범 적재 방식.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormLoadMode {
    /// 기동 시 파일 전체를 파싱해 상주(예전 동작).
    Eager,
    /// 법령 단위 지연 적재 + LRU 캐시(기본).
    Lazy,
}

impl NormLoadMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "lazy" | "on-demand" | "ondemand" => Some(Self::Lazy),
            "eager" | "full" | "load" => Some(Self::Eager),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lazy => "lazy",
            Self::Eager => "eager",
        }
    }
}

/// 지연 적재 캐시 상한.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NormCacheLimits {
    /// 동시에 담아 두는 법령 수 상한(0 이면 무제한).
    pub max_laws: usize,
    /// 담아 두는 대략 바이트 상한(0 이면 무제한). 문자열 길이 합으로 센다.
    pub max_bytes: usize,
}

impl Default for NormCacheLimits {
    fn default() -> Self {
        Self {
            max_laws: 512,
            max_bytes: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Default)]
struct CacheState {
    entries: HashMap<String, Arc<Vec<StoredNorm>>>,
    order: VecDeque<String>,
    bytes: usize,
}

/// 색인 전용 파서. `law_id` 만 빌려 읽고 나머지 필드는 serde 가 할당 없이 건너뛴다.
#[derive(Deserialize)]
struct NormHead<'a> {
    #[serde(borrow)]
    law_id: &'a str,
}

/// 규범 파일 지연 적재기.
#[derive(Debug)]
pub struct NormStore {
    path: PathBuf,
    /// 색인을 만든 뒤 계속 열어 두는 세대 파일. 조회마다 `File::open` 을 반복하지 않는다.
    file: File,
    /// `law_id` → 그 법령 규범 줄들의 (파일 오프셋, 길이). 파일 순서를 그대로 보존한다.
    index: BTreeMap<String, Vec<(u64, u32)>>,
    total_count: usize,
    limits: NormCacheLimits,
    cache: Mutex<CacheState>,
}

/// 규범 줄에서 `law_id` 값 위치를 찾는다. 세대 파일은 `StoredNorm` 직렬화 순서를 따르고
/// `norm_key`(16진 문자열)가 `law_id` 앞에 오므로, 첫 `"law_id":"` 가 그 필드다.
const LAW_ID_KEY: &[u8] = b"\"law_id\":\"";

fn law_id_from_line(body: &[u8]) -> Option<&str> {
    let start = body
        .windows(LAW_ID_KEY.len())
        .position(|w| w == LAW_ID_KEY)?;
    let rest = &body[start + LAW_ID_KEY.len()..];
    let end = rest.iter().position(|b| *b == b'"')?;
    let value = &rest[..end];
    if value.is_empty() || value.contains(&b'\\') {
        return None;
    }
    std::str::from_utf8(value).ok()
}

impl NormStore {
    /// 세대의 규범 파일을 한 번 훑어 색인을 만든다(파싱 결과는 담지 않는다).
    pub fn open(path: &Path, limits: NormCacheLimits) -> Result<Self, String> {
        let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // 색인은 줄마다 `law_id` 값만 찾는다. 전량 JSON 파싱(StoredNorm)보다 훨씬 싸고,
        // 형식이 예상과 다르면 그 줄만 serde 로 읽어 확인한다.
        let mut reader = BufReader::with_capacity(1 << 20, f);
        let mut index: BTreeMap<String, Vec<(u64, u32)>> = BTreeMap::new();
        let mut total_count = 0usize;
        let mut line: Vec<u8> = Vec::with_capacity(512);
        let mut offset: u64 = 0;
        loop {
            line.clear();
            let n = reader
                .read_until(b'\n', &mut line)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if n == 0 {
                break;
            }
            let start = offset;
            offset += n as u64;
            while matches!(line.last(), Some(b'\n') | Some(b'\r')) {
                line.pop();
            }
            if line.is_empty() {
                continue;
            }
            let law_id = match law_id_from_line(&line) {
                Some(id) => id.to_string(),
                None => {
                    let body = std::str::from_utf8(&line)
                        .map_err(|e| format!("{}:{start}: UTF-8 오류: {e}", path.display()))?;
                    let head: NormHead = serde_json::from_str(body)
                        .map_err(|e| format!("{}:{start}: {e}", path.display()))?;
                    head.law_id.to_string()
                }
            };
            let len = u32::try_from(n).map_err(|_| "규범 줄 > 4GiB".to_string())?;
            index.entry(law_id).or_default().push((start, len));
            total_count += 1;
        }
        Ok(Self {
            path: path.to_path_buf(),
            file: File::open(path).map_err(|e| format!("{}: {e}", path.display()))?,
            index,
            total_count,
            limits,
            cache: Mutex::new(CacheState::default()),
        })
    }

    /// 규범 레코드 총수(메트릭 `ir_units_count`).
    pub fn total_count(&self) -> usize {
        self.total_count
    }

    pub fn law_count(&self) -> usize {
        self.index.len()
    }

    /// 색인이 잡은 규범 파일 경로.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 캐시에 담긴 법령 수·바이트(시험·측정용).
    pub fn cache_stats(&self) -> (usize, usize) {
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        (c.entries.len(), c.bytes)
    }

    /// 한 법령의 규범 목록. 없으면 `None`.
    ///
    /// 캐시에 있으면 그대로 돌려주고, 없으면 그 법령의 줄만 파일에서 읽어 파싱한 뒤
    /// 상한에 맞춰 오래된 항목을 버린다.
    pub fn get_law(&self, law_id: &str) -> Result<Option<Arc<Vec<StoredNorm>>>, String> {
        let Some(ranges) = self.index.get(law_id) else {
            return Ok(None);
        };
        {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = cache.entries.get(law_id).cloned() {
                cache.touch(law_id);
                return Ok(Some(hit));
            }
        }
        let parsed = Arc::new(self.read_ranges(ranges)?);
        let bytes: usize = parsed
            .iter()
            .map(|n| {
                n.norm_key.len() + n.law_id.len() + n.law_name.len() + n.text.len() + 64
            })
            .sum();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(law_id.to_string(), parsed.clone(), bytes, self.limits);
        Ok(Some(parsed))
    }

    fn read_ranges(&self, ranges: &[(u64, u32)]) -> Result<Vec<StoredNorm>, String> {
        // 인접한 줄은 한 번에 읽는다. 세대 파일은 샤드 순서로 쓰이므로 한 법령의 규범이
        // 붙어 있는 경우가 많아 시스템 콜 수가 줄어든다.
        let mut runs: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
        for (off, len) in ranges {
            match runs.last_mut() {
                Some(last) if last.0 + last.1 == *off => last.1 += *len as u64,
                _ => runs.push((*off, *len as u64)),
            }
        }
        let mut out = Vec::with_capacity(ranges.len());
        let mut buf = Vec::new();
        for (off, len) in runs {
            buf.resize(len as usize, 0);
            read_exact_at(&self.file, &mut buf, off)
                .map_err(|e| format!("{}:{off}: {e}", self.path.display()))?;
            for chunk in buf.split(|b| *b == b'\n') {
                let body = std::str::from_utf8(chunk)
                    .map_err(|e| format!("{}:{off}: UTF-8 오류: {e}", self.path.display()))?;
                let body = body.trim_end_matches('\r');
                if body.is_empty() {
                    continue;
                }
                let norm: StoredNorm = serde_json::from_str(body)
                    .map_err(|e| format!("{}:{off}: {e}", self.path.display()))?;
                out.push(norm);
            }
        }
        Ok(out)
    }

    /// 기동 시 전량 파싱(예전 동작). `Eager` 모드와 A/B 시험에 쓴다.
    pub fn load_all(path: &Path) -> Result<Vec<StoredNorm>, String> {
        let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let reader = BufReader::with_capacity(1 << 20, f);
        let mut out = Vec::new();
        for (line_no, line) in reader.lines().enumerate() {
            let line = line.map_err(|e| format!("{}: {e}", path.display()))?;
            let body = line.trim_end_matches(['\n', '\r']);
            if body.is_empty() {
                continue;
            }
            let norm: StoredNorm = serde_json::from_str(body)
                .map_err(|e| format!("{}:{}: {e}", path.display(), line_no + 1))?;
            out.push(norm);
        }
        Ok(out)
    }
}

impl CacheState {
    fn touch(&mut self, law_id: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == law_id) {
            self.order.remove(pos);
        }
        self.order.push_back(law_id.to_string());
    }

    fn insert(&mut self, law_id: String, value: Arc<Vec<StoredNorm>>, bytes: usize, limits: NormCacheLimits) {
        if let Some(old) = self.entries.remove(&law_id) {
            self.bytes = self.bytes.saturating_sub(entry_bytes(&old));
            if let Some(pos) = self.order.iter().position(|k| k == &law_id) {
                self.order.remove(pos);
            }
        }
        // 상한을 넘지 않게 먼저 비운 뒤 넣는다(방금 넣을 항목은 유지).
        while !self.order.is_empty() && self.over_limits(limits, bytes) {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(entry_bytes(&evicted));
            }
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.order.push_back(law_id.clone());
        self.entries.insert(law_id, value);
    }

    fn over_limits(&self, limits: NormCacheLimits, incoming: usize) -> bool {
        let laws_over = limits.max_laws > 0 && self.entries.len() + 1 > limits.max_laws;
        let bytes_over = limits.max_bytes > 0 && self.bytes + incoming > limits.max_bytes;
        laws_over || bytes_over
    }
}

/// 파일 오프셋을 지정해 정확히 읽는다. 열어 둔 핸들을 여러 스레드가 공유해도
/// 커서가 섞이지 않도록 플랫폼별 위치 읽기를 쓴다.
#[cfg(unix)]
fn read_exact_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.read_exact_at(buf, off)
}

#[cfg(windows)]
fn read_exact_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0usize;
    while done < buf.len() {
        let n = f.seek_read(&mut buf[done..], off + done as u64)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "규범 파일이 예상보다 짧습니다",
            ));
        }
        done += n;
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn read_exact_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = f.try_clone()?;
    f.seek(SeekFrom::Start(off))?;
    f.read_exact(buf)
}

fn entry_bytes(v: &[StoredNorm]) -> usize {
    v.iter()
        .map(|n| n.norm_key.len() + n.law_id.len() + n.law_name.len() + n.text.len() + 64)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn norm_line(law: &str, idx: usize, text: &str) -> String {
        serde_json::json!({
            "norm_key": format!("{:0128x}", idx),
            "law_id": law,
            "law_name": "시험법",
            "jo": 1 + idx as u32,
            "jo_br": 0,
            "para": 1,
            "item": 0,
            "rec_kind": "norm",
            "modality": "OBL",
            "subj": "관리자",
            "act": "보존",
            "text": text
        })
        .to_string()
    }

    fn temp_norms(name: &str, lines: &[String]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("klaw_norms_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("norms.v1.jsonl");
        let mut f = File::create(&path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        path
    }

    #[test]
    fn lazy_reader_returns_same_records_as_eager_for_every_law() {
        let mut lines = Vec::new();
        for law in 0..7 {
            for idx in 0..5 {
                // 규범이 없는 법령(law 3)도 섞는다.
                if law == 3 {
                    continue;
                }
                lines.push(norm_line(
                    &format!("law:{law:02}"),
                    law * 10 + idx,
                    &format!("관리자는 기록 {law}-{idx} 을 보존하여야 한다."),
                ));
            }
        }
        let path = temp_norms("lazy_eq", &lines);
        let eager = NormStore::load_all(&path).unwrap();
        let store = NormStore::open(&path, NormCacheLimits::default()).unwrap();
        assert_eq!(store.total_count(), eager.len());
        assert_eq!(store.law_count(), 6);
        for law in 0..8 {
            let lid = format!("law:{law:02}");
            let mut expected: Vec<StoredNorm> =
                eager.iter().filter(|n| n.law_id == lid).cloned().collect();
            let got = store.get_law(&lid).unwrap().map(|v| (*v).clone());
            if expected.is_empty() {
                assert!(got.is_none(), "{lid} 는 규범이 없어야 한다");
                continue;
            }
            let mut got = got.expect("규범이 있어야 한다");
            // 파일 순서 보존 확인.
            assert_eq!(got, expected, "{lid} 레코드 불일치");
            expected.clear();
            got.clear();
        }
        // 두 번째 조회는 캐시에서 나와야 한다(파일을 지워도 결과가 같다).
        let first = store.get_law("law:01").unwrap().unwrap();
        std::fs::remove_file(&path).unwrap();
        let second = store.get_law("law:01").unwrap().unwrap();
        assert_eq!(first, second);
        // 캐시 상한이 1 인 별도 인스턴스에서, 세대 파일이 잘리면 캐시에 없는 법령은 실패하고
        // 캐시에 있는 법령은 그대로 나온다(조용히 빈 목록을 내지 않는다).
        let path2 = temp_norms("lazy_eq2", &lines);
        let small = NormStore::open(
            &path2,
            NormCacheLimits {
                max_laws: 1,
                max_bytes: 0,
            },
        )
        .unwrap();
        let cached = small.get_law("law:01").unwrap().unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path2)
            .unwrap()
            .set_len(0)
            .unwrap();
        assert!(
            small.get_law("law:02").is_err(),
            "세대 파일이 잘렸으면 캐시에 없는 법령은 실패해야 한다"
        );
        assert_eq!(
            small.get_law("law:01").unwrap().unwrap(),
            cached,
            "캐시 적중은 파일 상태와 무관하게 같은 값을 준다"
        );
    }

    #[test]
    fn lru_evicts_by_law_count_and_byte_budget() {
        let lines: Vec<String> = (0..10)
            .map(|i| norm_line("law:01", i, &format!("본문 {i}")))
            .chain((0..10).map(|i| norm_line("law:02", i, &format!("본문 {i}"))))
            .chain((0..10).map(|i| norm_line("law:03", i, &format!("본문 {i}"))))
            .collect();
        let path = temp_norms("lru", &lines);

        // 법령 수 상한 2: 세 번째 조회에서 가장 오래된 항목이 빠진다.
        let store = NormStore::open(
            &path,
            NormCacheLimits {
                max_laws: 2,
                max_bytes: 0,
            },
        )
        .unwrap();
        store.get_law("law:01").unwrap();
        store.get_law("law:02").unwrap();
        assert_eq!(store.cache_stats().0, 2);
        store.get_law("law:03").unwrap();
        let (laws, _) = store.cache_stats();
        assert_eq!(laws, 2, "법령 수 상한 유지");
        // 세대 파일을 비워 캐시 미스가 드러나게 한다(열어 둔 핸들이라 삭제로는 안 드러난다).
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(0)
            .unwrap();
        assert!(store.get_law("law:03").is_ok(), "방금 넣은 항목은 남아야 한다");
        assert!(store.get_law("law:01").is_err(), "가장 오래된 항목은 빠져야 한다");
    }

    #[test]
    fn byte_budget_evicts_and_stats_stay_bounded() {
        // 규범 10건 × 약 300바이트 ≈ 3KB/법령. 상한 4096바이트면 한 법령만 담긴다.
        let lines: Vec<String> = (0..40)
            .map(|i| norm_line(&format!("law:{:02}", i % 8), i, &"가".repeat(100)))
            .collect();
        let path = temp_norms("bytes", &lines);
        let store = NormStore::open(
            &path,
            NormCacheLimits {
                max_laws: 0,
                max_bytes: 4096,
            },
        )
        .unwrap();
        for i in 0..8 {
            assert!(store.get_law(&format!("law:{i:02}")).unwrap().is_some());
            let (_, bytes) = store.cache_stats();
            assert!(bytes <= 4096, "바이트 상한을 넘었다: {bytes}");
        }
        assert_eq!(store.cache_stats().0, 1, "상한이면 한 법령만 남는다");

        // 상한보다 큰 법령 하나는 버리지 않고 그대로 돌려준다(조회 실패가 되면 안 된다).
        let big: Vec<String> = (0..200)
            .map(|i| norm_line("law:99", i, &"가".repeat(1000)))
            .collect();
        let big_path = temp_norms("bytes_big", &big);
        let store = NormStore::open(
            &big_path,
            NormCacheLimits {
                max_laws: 0,
                max_bytes: 4096,
            },
        )
        .unwrap();
        assert_eq!(store.get_law("law:99").unwrap().unwrap().len(), 200);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(&big_path).unwrap();
    }
}

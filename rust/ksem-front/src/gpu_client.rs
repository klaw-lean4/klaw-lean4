//! `klaw-gpu worker` 파이프 클라이언트 및 64-샤드 바운디드 Earley DAG 캐시 (`#456` Step 2).
//!
//! - `KLAW_GPU` / `KLAW_GPU_BACKEND` 가 비활성(`off`)이면 아무 할당·프로세스 기동 없이 즉시 반환.
//! - 캐시 키는 `(start_sym: u8, flat_tags: Vec<u8>)` 이며 어절 경계마다 `0xFF` 구분자를 넣어
//!   서로 다른 분할(`[[1, 2], [3]]` vs `[[1], [2, 3]]`)의 충돌을 원천 차단한다.

use ksem_earley::{Child, Dag};
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::{Child as ProcChild, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

const DAG_SHARDS: usize = 64;
const DAG_SHARD_CAP: usize = 2048;
const EARLEY_CHUNK_CAP: usize = 2048;

static STAT_PREWARM_BATCHES: AtomicU64 = AtomicU64::new(0);
static STAT_PREWARM_SENTENCES: AtomicU64 = AtomicU64::new(0);
static STAT_GPU_EXECUTED: AtomicU64 = AtomicU64::new(0);
static STAT_DAG_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static LAST_BACKEND_CODE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct CachedEarley {
    pub parsed: bool,
    pub best_prefix: usize,
    pub dag: Dag,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GpuEarleyStats {
    pub batches: u64,
    pub sentences: u64,
    pub gpu_executed: u64,
    pub cache_hits: u64,
    pub backend: &'static str,
}

pub fn backend_name(code: u64) -> &'static str {
    match code {
        1 => "cuda",
        2 => "rocm",
        3 => "wgpu",
        _ => "cpu",
    }
}

pub fn gpu_mode_active() -> bool {
    if std::env::var("KLAW_GPU_FORCE_CPU").ok().as_deref() == Some("1") {
        return false;
    }
    let b = std::env::var("KLAW_GPU_BACKEND").unwrap_or_default().trim().to_ascii_lowercase();
    let g = std::env::var("KLAW_GPU").unwrap_or_default().trim().to_ascii_lowercase();
    let chosen = if !b.is_empty() { b.as_str() } else { g.as_str() };
    !chosen.is_empty() && !matches!(chosen, "off" | "0" | "false" | "cpu")
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct DagKey {
    start_sym: u8,
    flat_tags: Vec<u8>,
}

fn encode_dag_key(start_sym: usize, tags: &[Vec<usize>]) -> DagKey {
    let cap: usize = tags.iter().map(|c| c.len() + 1).sum();
    let mut flat = Vec::with_capacity(cap);
    for cell in tags {
        for &t in cell {
            flat.push(t as u8);
        }
        flat.push(0xFF);
    }
    DagKey {
        start_sym: start_sym as u8,
        flat_tags: flat,
    }
}

struct BoundedDagMap {
    map: HashMap<DagKey, Arc<CachedEarley>>,
    order: VecDeque<DagKey>,
}

impl BoundedDagMap {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&self, k: &DagKey) -> Option<Arc<CachedEarley>> {
        self.map.get(k).cloned()
    }

    fn contains(&self, k: &DagKey) -> bool {
        self.map.contains_key(k)
    }

    fn insert(&mut self, k: DagKey, v: Arc<CachedEarley>) {
        if self.map.contains_key(&k) {
            return;
        }
        if self.map.len() >= DAG_SHARD_CAP {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(k.clone());
        self.map.insert(k, v);
    }
}

struct ShardedDagCache {
    shards: [Mutex<BoundedDagMap>; DAG_SHARDS],
}

impl ShardedDagCache {
    fn new() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(BoundedDagMap::new())),
        }
    }

    fn shard_idx(k: &DagKey) -> usize {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        k.hash(&mut h);
        (h.finish() as usize) & (DAG_SHARDS - 1)
    }

    fn get(&self, k: &DagKey) -> Option<Arc<CachedEarley>> {
        self.shards[Self::shard_idx(k)].lock().unwrap().get(k)
    }

    fn contains(&self, k: &DagKey) -> bool {
        self.shards[Self::shard_idx(k)].lock().unwrap().contains(k)
    }

    fn insert(&self, k: DagKey, v: Arc<CachedEarley>) {
        self.shards[Self::shard_idx(&k)].lock().unwrap().insert(k, v);
    }
}

static EARLEY_DAG_CACHE: LazyLock<ShardedDagCache> = LazyLock::new(ShardedDagCache::new);

pub fn lookup_earley_cache(start_sym: usize, tags: &[Vec<usize>]) -> Option<Arc<CachedEarley>> {
    if !gpu_mode_active() || tags.len() < 6 || tags.len() > 63 {
        return None;
    }
    let key = encode_dag_key(start_sym, tags);
    let hit = EARLEY_DAG_CACHE.get(&key);
    if hit.is_some() {
        STAT_DAG_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
    }
    hit
}

fn find_klaw_gpu_bin() -> Option<PathBuf> {
    if let Ok(ov) = std::env::var("KLAW_GPU_BIN") {
        let p = PathBuf::from(ov.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = format!("klaw-gpu{}", std::env::consts::EXE_SUFFIX);
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let sib = dir.join(&exe);
            if sib.is_file() {
                return Some(sib);
            }
        }
        for anc in cur.ancestors().take(6) {
            for prof in ["release", "debug"] {
                let c1 = anc.join("klaw-gpu").join("target").join(prof).join(&exe);
                if c1.is_file() {
                    return Some(c1);
                }
                let c2 = anc.join("rust").join("klaw-gpu").join("target").join(prof).join(&exe);
                if c2.is_file() {
                    return Some(c2);
                }
            }
        }
    }
    None
}

struct GpuWorkerProc {
    child: ProcChild,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl GpuWorkerProc {
    fn spawn() -> Option<Self> {
        let bin = find_klaw_gpu_bin()?;
        let mut child = Command::new(&bin)
            .arg("worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdin = BufWriter::with_capacity(256 * 1024, child.stdin.take()?);
        let stdout = BufReader::with_capacity(256 * 1024, child.stdout.take()?);
        Some(Self {
            child,
            stdin,
            stdout,
        })
    }

    /// `Err(true)` = 프로토콜 응답(`status != 0`, 재기동 불필요), `Err(false)` = 파이프 단절.
    fn roundtrip(&mut self, op: u8, payload: &[u8]) -> Result<Vec<u8>, bool> {
        let mut hdr = [0u8; 9];
        hdr[0..4].copy_from_slice(b"KGW1");
        hdr[4] = op;
        hdr[5..9].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        self.stdin.write_all(&hdr).map_err(|_| false)?;
        self.stdin.write_all(payload).map_err(|_| false)?;
        self.stdin.flush().map_err(|_| false)?;

        let mut rhdr = [0u8; 9];
        self.stdout.read_exact(&mut rhdr).map_err(|_| false)?;
        if &rhdr[0..4] != b"KGR1" {
            return Err(false);
        }
        let rlen = u32::from_le_bytes([rhdr[5], rhdr[6], rhdr[7], rhdr[8]]) as usize;
        if rlen > 64 * 1024 * 1024 {
            return Err(false);
        }
        let mut rbuf = vec![0u8; rlen];
        if rlen > 0 {
            self.stdout.read_exact(&mut rbuf).map_err(|_| false)?;
        }
        if rhdr[4] != 0 {
            return Err(true);
        }
        Ok(rbuf)
    }

    fn shutdown(mut self) {
        let _ = self.stdin.flush();
        drop(self.stdin);
        let _ = self.child.wait();
    }
}

static WORKER_PROC: LazyLock<Mutex<Option<GpuWorkerProc>>> = LazyLock::new(|| Mutex::new(None));

pub fn shutdown_gpu_worker() {
    if let Ok(mut guard) = WORKER_PROC.lock() {
        if let Some(w) = guard.take() {
            w.shutdown();
        }
    }
}

fn send_worker_op(op: u8, payload: &[u8]) -> Option<Vec<u8>> {
    let mut guard = WORKER_PROC.lock().ok()?;
    if guard.is_none() {
        *guard = GpuWorkerProc::spawn();
    }
    let Some(w) = guard.as_mut() else {
        return None;
    };
    match w.roundtrip(op, payload) {
        Ok(resp) => return Some(resp),
        Err(true) => return None,
        Err(false) => {}
    }
    // 워커가 예기치 않게 종료된 경우 1회 재시도
    if let Some(old) = guard.take() {
        old.shutdown();
    }
    *guard = GpuWorkerProc::spawn();
    guard.as_mut()?.roundtrip(op, payload).ok()
}

fn read_u32(b: &[u8], pos: &mut usize) -> Option<u32> {
    if *pos + 4 > b.len() {
        return None;
    }
    let v = u32::from_le_bytes([b[*pos], b[*pos + 1], b[*pos + 2], b[*pos + 3]]);
    *pos += 4;
    Some(v)
}

fn read_u8(b: &[u8], pos: &mut usize) -> Option<u8> {
    if *pos >= b.len() {
        return None;
    }
    let v = b[*pos];
    *pos += 1;
    Some(v)
}

fn decode_ker1(bytes: &[u8]) -> Option<Vec<CachedEarley>> {
    if bytes.len() < 8 + 32 {
        return None;
    }
    let body = &bytes[..bytes.len() - 32];
    if &body[0..4] != b"KER1" {
        return None;
    }
    let mut pos = 4usize;
    let count = read_u32(body, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count.min(65_536));
    for _ in 0..count {
        let parsed = read_u8(body, &mut pos)? != 0;
        let best_prefix = read_u8(body, &mut pos)? as usize;
        if !parsed {
            out.push(CachedEarley {
                parsed: false,
                best_prefix,
                dag: Dag::default(),
            });
            continue;
        }
        let n_sym = read_u32(body, &mut pos)? as usize;
        let mut sym_nodes = Vec::with_capacity(n_sym.min(65_536));
        for _ in 0..n_sym {
            let n_alt = read_u32(body, &mut pos)? as usize;
            let mut alts = Vec::with_capacity(n_alt.min(1024));
            for _ in 0..n_alt {
                let ri = read_u32(body, &mut pos)? as usize;
                let iid_raw = read_u32(body, &mut pos)?;
                let iid = if iid_raw == u32::MAX { None } else { Some(iid_raw as usize) };
                alts.push((ri, iid));
            }
            sym_nodes.push(alts);
        }
        let n_item = read_u32(body, &mut pos)? as usize;
        let mut item_nodes = Vec::with_capacity(n_item.min(65_536));
        for _ in 0..n_item {
            let n_b = read_u32(body, &mut pos)? as usize;
            let mut branches = Vec::with_capacity(n_b.min(1024));
            for _ in 0..n_b {
                let prev_raw = read_u32(body, &mut pos)?;
                let prev = if prev_raw == u32::MAX { None } else { Some(prev_raw as usize) };
                let ctag = read_u8(body, &mut pos)?;
                let child = match ctag {
                    0 => {
                        let m = read_u32(body, &mut pos)? as usize;
                        let stem = read_u32(body, &mut pos)? as usize;
                        Child::Term { m, stem }
                    }
                    1 => {
                        let sid = read_u32(body, &mut pos)? as usize;
                        Child::Sym(sid)
                    }
                    _ => return None,
                };
                branches.push((prev, child));
            }
            item_nodes.push(branches);
        }
        out.push(CachedEarley {
            parsed: true,
            best_prefix,
            dag: Dag {
                sym_nodes,
                item_nodes,
            },
        });
    }
    if pos == body.len() {
        Some(out)
    } else {
        None
    }
}

#[inline]
fn read_var_u32(b: &[u8], pos: &mut usize) -> Option<u32> {
    let mut val = 0u32;
    let mut shift = 0u32;
    loop {
        if *pos >= b.len() {
            return None;
        }
        let byte = b[*pos];
        *pos += 1;
        if shift >= 28 && (byte >> 4) != 0 {
            return None;
        }
        val |= ((byte & 0x7F) as u32) << shift;
        if byte < 0x80 {
            return Some(val);
        }
        shift += 7;
    }
}

fn decode_ker2(bytes: &[u8]) -> Option<Vec<CachedEarley>> {
    if bytes.len() < 5 || &bytes[0..4] != b"KER2" {
        return None;
    }
    let mut pos = 4usize;
    let count = read_var_u32(bytes, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count.min(65_536));
    for _ in 0..count {
        let parsed = read_u8(bytes, &mut pos)? != 0;
        let best_prefix = read_u8(bytes, &mut pos)? as usize;
        if !parsed {
            out.push(CachedEarley {
                parsed: false,
                best_prefix,
                dag: Dag::default(),
            });
            continue;
        }
        let n_sym = read_var_u32(bytes, &mut pos)? as usize;
        let mut sym_nodes = Vec::with_capacity(n_sym.min(bytes.len() - pos + 1));
        for _ in 0..n_sym {
            let deg = read_var_u32(bytes, &mut pos)? as usize;
            let mut edges = Vec::with_capacity(deg.min((bytes.len() - pos) / 2 + 1));
            for _ in 0..deg {
                let ri = read_var_u32(bytes, &mut pos)? as usize;
                let iid_p1 = read_var_u32(bytes, &mut pos)?;
                let iid = if iid_p1 == 0 { None } else { Some((iid_p1 - 1) as usize) };
                edges.push((ri, iid));
            }
            sym_nodes.push(edges);
        }
        let n_item = read_var_u32(bytes, &mut pos)? as usize;
        let mut item_nodes = Vec::with_capacity(n_item.min(bytes.len() - pos + 1));
        for _ in 0..n_item {
            let deg = read_var_u32(bytes, &mut pos)? as usize;
            let mut edges = Vec::with_capacity(deg.min((bytes.len() - pos) / 2 + 1));
            for _ in 0..deg {
                let prev_p1 = read_var_u32(bytes, &mut pos)?;
                let prev = if prev_p1 == 0 { None } else { Some((prev_p1 - 1) as usize) };
                let tag_val = read_var_u32(bytes, &mut pos)?;
                let child = if (tag_val & 1) == 0 {
                    let m = (tag_val >> 1) as usize;
                    let stem = read_var_u32(bytes, &mut pos)? as usize;
                    Child::Term { m, stem }
                } else {
                    Child::Sym((tag_val >> 1) as usize)
                };
                edges.push((prev, child));
            }
            item_nodes.push(edges);
        }
        out.push(CachedEarley {
            parsed: true,
            best_prefix,
            dag: Dag {
                sym_nodes,
                item_nodes,
            },
        });
    }
    if pos == bytes.len() {
        Some(out)
    } else {
        None
    }
}

/// 정규화된 조문/항(`texts`)과 호/목(`items`) 문자열 배치에서 길이 `6..=63` 1차 품사 격자를 추출하고,
/// `klaw-gpu worker` 로 일괄 Earley 실행한 뒤 `EARLEY_DAG_CACHE` 에 적재한다.
pub fn prewarm_earley_for_cleaned_units(texts: &[String], items: &[String]) -> GpuEarleyStats {
    if !gpu_mode_active() || (texts.is_empty() && items.is_empty()) {
        return gpu_earley_stats();
    }
    let mut extracted: Vec<(usize, Vec<Vec<usize>>)> = Vec::new();
    let t_lats: Vec<Vec<(usize, Vec<Vec<usize>>)>> = texts
        .par_iter()
        .map(|t| {
            let mut v = Vec::new();
            crate::analyze::collect_primary_lattices_from_cleaned_text(t, &mut v);
            v
        })
        .collect();
    for v in t_lats {
        extracted.extend(v);
    }
    let i_lats: Vec<Vec<(usize, Vec<Vec<usize>>)>> = items
        .par_iter()
        .map(|s| {
            let mut v = Vec::new();
            crate::analyze::collect_primary_lattices_from_cleaned_item(s, &mut v);
            v
        })
        .collect();
    for v in i_lats {
        extracted.extend(v);
    }

    let mut by_sym: BTreeMap<usize, Vec<(DagKey, Vec<Vec<usize>>)>> = BTreeMap::new();
    let mut seen_by_sym: BTreeMap<usize, FxHashSet<DagKey>> = BTreeMap::new();
    for (sid, lat) in extracted {
        if lat.len() < 6 || lat.len() > 63 {
            continue;
        }
        let key = encode_dag_key(sid, &lat);
        if EARLEY_DAG_CACHE.contains(&key) {
            continue;
        }
        if seen_by_sym.entry(sid).or_default().insert(key.clone()) {
            by_sym.entry(sid).or_default().push((key, lat));
        }
    }

    for (sid, pairs) in by_sym {
        for chunk in pairs.chunks(EARLEY_CHUNK_CAP) {
            let mut payload = Vec::with_capacity(6 + chunk.len() * 64);
            payload.push(sid as u8);
            payload.push(1u8); // prune = true
            payload.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            for (_, lat) in chunk {
                payload.extend_from_slice(&(lat.len() as u16).to_le_bytes());
                for cell in lat {
                    payload.push(cell.len() as u8);
                    for &t in cell {
                        payload.push(t as u8);
                    }
                }
            }
            let resp = send_worker_op(5, &payload).or_else(|| send_worker_op(1, &payload));
            let Some(resp) = resp else {
                continue;
            };
            if resp.len() < 5 {
                continue;
            }
            let gpu_exec = u32::from_le_bytes([resp[0], resp[1], resp[2], resp[3]]) as u64;
            let bcode = resp[4] as u64;
            let decoded = if resp.get(5..9) == Some(b"KER2") {
                decode_ker2(&resp[5..])
            } else {
                decode_ker1(&resp[5..])
            };
            if let Some(items_out) = decoded {
                if items_out.len() == chunk.len() {
                    STAT_PREWARM_BATCHES.fetch_add(1, Ordering::Relaxed);
                    STAT_PREWARM_SENTENCES.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                    STAT_GPU_EXECUTED.fetch_add(gpu_exec, Ordering::Relaxed);
                    LAST_BACKEND_CODE.store(bcode, Ordering::Relaxed);
                    for ((key, _), ce) in chunk.iter().zip(items_out) {
                        EARLEY_DAG_CACHE.insert(key.clone(), Arc::new(ce));
                    }
                }
            }
        }
    }

    gpu_earley_stats()
}

pub fn gpu_earley_stats() -> GpuEarleyStats {
    GpuEarleyStats {
        batches: STAT_PREWARM_BATCHES.load(Ordering::Relaxed),
        sentences: STAT_PREWARM_SENTENCES.load(Ordering::Relaxed),
        gpu_executed: STAT_GPU_EXECUTED.load(Ordering::Relaxed),
        cache_hits: STAT_DAG_CACHE_HITS.load(Ordering::Relaxed),
        backend: if gpu_mode_active() {
            backend_name(LAST_BACKEND_CODE.load(Ordering::Relaxed))
        } else {
            "off"
        },
    }
}

pub fn gpu_earley_stats_json() -> serde_json::Value {
    let s = gpu_earley_stats();
    serde_json::json!({
        "backend": s.backend,
        "prewarm_batches": s.batches,
        "prewarm_sentences": s.sentences,
        "earley_gpu_executed": s.gpu_executed,
        "dag_cache_hits": s.cache_hits,
    })
}

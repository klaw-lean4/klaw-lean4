//! #528 Phase 5A 측정 기반선.
//!
//! 합성 데이터만 사용하며, 시간 측정은 `#[ignore]` 벤치 테스트에서만 한다.
//! 출력은 한 줄 JSON(`BENCH528 {...}`)으로 고정해 실행 간 비교를 쉽게 한다.

use crate::graph::{EdgeInput, EdgeKind, KlawGraph, KlawGraphView, LawNode};
use crate::ingest::StoredNorm;
use crate::key::UnitIrKey;
use crate::pack::{write_unit_packfile, UnitPackReader};
use crate::search_idx::{NormSearchIndexBuilder, NormSearchIndexReader};
use std::fs::File;
use std::hint::black_box;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("klaw_bench528_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 정렬된 나노초 표본에서 nearest-rank 백분위수를 구한다.
fn percentile_ns(sorted: &[u128], pct: usize) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (pct * sorted.len()).div_ceil(100).clamp(1, sorted.len());
    sorted[rank - 1]
}

fn summarize_us(samples: &mut [Duration]) -> (u128, u128, u128) {
    let mut ns: Vec<u128> = samples.iter().map(|d| d.as_nanos()).collect();
    ns.sort_unstable();
    (
        percentile_ns(&ns, 50) / 1_000,
        percentile_ns(&ns, 95) / 1_000,
        percentile_ns(&ns, 99) / 1_000,
    )
}

/// 결정적 xorshift64*. 벤치 입력 순서가 실행마다 같아야 한다.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

fn payload(i: usize) -> Vec<u8> {
    // 실제 Unit IR처럼 반복 구조가 많고 일부만 고유한 합성 페이로드.
    format!(
        "{{\"i\":{i},\"mod\":\"OBL\",\"subj\":\"사용자{}\",\"act\":\"기록\",\"text\":\"{}\"}}",
        i % 97,
        "사용자는 안전점검 기록을 보존하여야 한다. ".repeat(12)
    )
    .into_bytes()
}

#[test]
fn percentile_uses_nearest_rank() {
    let sorted: Vec<u128> = (1..=100).collect();
    assert_eq!(percentile_ns(&sorted, 50), 50);
    assert_eq!(percentile_ns(&sorted, 95), 95);
    assert_eq!(percentile_ns(&sorted, 99), 99);
    assert_eq!(percentile_ns(&[], 95), 0);
    assert_eq!(percentile_ns(&[7], 99), 7);
}

#[test]
#[ignore = "#528 Phase 5A 벤치: cargo test --release bench_528 -- --ignored --nocapture"]
fn bench_528_packfile_write_open_get() {
    let n = env_usize("KLAW_BENCH_PACK_N", 20_000);
    let gets = env_usize("KLAW_BENCH_GETS", 5_000);
    let dir = temp_dir("pack");
    let keys: Vec<UnitIrKey> = (0..n)
        .map(|i| UnitIrKey::compute(UnitIrKey::MODE_TEXT, &format!("합성 문장 {i}"), "bench528"))
        .collect();
    let payloads: Vec<Vec<u8>> = (0..n).map(payload).collect();
    let raw_bytes: usize = payloads.iter().map(Vec::len).sum();

    let started = Instant::now();
    let stats = write_unit_packfile(
        &dir,
        "bench528",
        keys.iter()
            .zip(&payloads)
            .map(|(k, p)| (k.mode_bit, k.digest, p.as_slice())),
    )
    .unwrap();
    let write_ms = started.elapsed().as_millis();

    let pack_path = dir.join(&stats.pack_file);
    let idx_path = dir.join(&stats.idx_file);
    let started = Instant::now();
    let mut reader = UnitPackReader::open(&pack_path, &idx_path).unwrap();
    let open_us = started.elapsed().as_micros();
    assert_eq!(reader.len(), n);

    let mut rng = Rng(0x5280_2026_1216);
    let mut samples = Vec::with_capacity(gets);
    let mut checksum = 0usize;
    for _ in 0..gets {
        let i = rng.below(n);
        let started = Instant::now();
        let got = reader.get_by_key(&keys[i]).unwrap().unwrap();
        samples.push(started.elapsed());
        checksum = checksum.wrapping_add(got.len());
        black_box(got);
    }
    assert!(checksum > 0);
    let (p50, p95, p99) = summarize_us(&mut samples);
    println!(
        "BENCH528 {{\"kind\":\"packfile\",\"n\":{n},\"gets\":{gets},\"raw_bytes\":{raw_bytes},\"pack_bytes\":{},\"idx_bytes\":{},\"write_ms\":{write_ms},\"open_us\":{open_us},\"get_p50_us\":{p50},\"get_p95_us\":{p95},\"get_p99_us\":{p99}}}",
        reader.pack_bytes_len(),
        reader.idx_bytes_len()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "#528 Phase 5A 벤치: cargo test --release bench_528 -- --ignored --nocapture"]
fn bench_528_graph_view_open_lookup() {
    let n_laws = env_usize("KLAW_BENCH_LAWS", 5_000);
    let edges_per_law = env_usize("KLAW_BENCH_EDGES_PER_LAW", 4);
    let lookups = env_usize("KLAW_BENCH_GETS", 5_000);
    let laws: Vec<LawNode> = (0..n_laws)
        .map(|i| LawNode {
            law_id: format!("법률:{i:06}"),
            name: format!("합성법률{i}"),
            kind: "법률".into(),
            mst: format!("{}", 100_000 + i),
            effective: "20260101".into(),
        })
        .collect();
    let mut edges = Vec::with_capacity(n_laws * edges_per_law);
    for i in 0..n_laws {
        for j in 0..edges_per_law {
            edges.push(EdgeInput {
                src_law: format!("법률:{i:06}"),
                dst_law: format!("법률:{:06}", (i + j + 1) % n_laws),
                kind: EdgeKind::Cite,
                src_art_jo: (j + 1) as u32,
                dst_art_jo: 1,
                is_external: false,
            });
        }
    }
    let graph = KlawGraph::build("2026-12-16", laws, vec![], edges);
    let bytes: Arc<[u8]> = Arc::from(graph.to_bytes());

    let started = Instant::now();
    let view = KlawGraphView::from_arc(bytes.clone()).unwrap();
    let open_us = started.elapsed().as_micros();
    assert_eq!(view.laws_len(), n_laws);
    assert_eq!(view.edge_count(), n_laws * edges_per_law);

    let mut rng = Rng(0x5281_2026_1216);
    let mut samples = Vec::with_capacity(lookups);
    let mut checksum = 0usize;
    for _ in 0..lookups {
        let i = rng.below(n_laws);
        let law_id = format!("법률:{i:06}");
        let started = Instant::now();
        let idx = view.find_law_idx(&law_id).unwrap();
        let cited = view.cites_iter(idx).count();
        samples.push(started.elapsed());
        checksum = checksum.wrapping_add(idx as usize + cited);
        black_box(idx);
    }
    assert!(checksum > 0);
    let (p50, p95, p99) = summarize_us(&mut samples);
    println!(
        "BENCH528 {{\"kind\":\"graph_view\",\"laws\":{n_laws},\"edges\":{},\"bytes\":{},\"open_us\":{open_us},\"lookup_p50_us\":{p50},\"lookup_p95_us\":{p95},\"lookup_p99_us\":{p99}}}",
        view.edge_count(),
        bytes.len()
    );
}

#[test]
#[ignore = "#528 Phase 5A 벤치: cargo test --release bench_528 -- --ignored --nocapture"]
fn bench_528_search_index_open_search() {
    let n = env_usize("KLAW_BENCH_SEARCH_N", 50_000);
    let queries = env_usize("KLAW_BENCH_QUERIES", 100);
    let dir = temp_dir("search");
    let norms_path = dir.join("norms.bench528.jsonl");
    let mut norms_file = File::create(&norms_path).unwrap();
    let mut builder = NormSearchIndexBuilder::new();
    let mut offset = 0u64;
    for i in 0..n {
        let norm = StoredNorm {
            norm_key: format!("{i:032x}"),
            law_id: format!("법률:{:06}", i % 5_000),
            law_name: format!("합성법률{}", i % 5_000),
            jo: (i % 200 + 1) as u32,
            jo_br: 0,
            para: 1,
            item: 0,
            rec_kind: "norm".into(),
            modality: "OBL".into(),
            subj: format!("사용자{}", i % 97),
            act: "보존하".into(),
            text: format!(
                "사용자는 안전점검 기록 {i}을 보존하여야 하며 위반 시 과태료를 부과한다."
            ),
        };
        let mut line = serde_json::to_vec(&norm).unwrap();
        line.push(b'\n');
        norms_file.write_all(&line).unwrap();
        builder.add_norm(offset, line.len() as u32, &norm).unwrap();
        offset += line.len() as u64;
    }
    norms_file.sync_all().unwrap();
    drop(norms_file);
    let (idx_name, _sha) = builder.write_to_store(&dir, "bench528").unwrap();
    let idx_path = dir.join(idx_name);
    let idx_bytes = std::fs::metadata(&idx_path).unwrap().len();

    let started = Instant::now();
    let mut reader = NormSearchIndexReader::open(&idx_path, offset).unwrap();
    let open_us = started.elapsed().as_micros();
    assert_eq!(reader.doc_count() as usize, n);

    let mut read_file = File::open(&norms_path).unwrap();
    let query_terms = ["과태료", "안전점검 기록", "보존하여야", "합성법률123"];
    let mut samples = Vec::with_capacity(queries);
    let mut checksum = 0usize;
    for i in 0..queries {
        let query = query_terms[i % query_terms.len()];
        let started = Instant::now();
        let hits = reader
            .search_norms(&mut read_file, query, 20)
            .unwrap()
            .unwrap();
        samples.push(started.elapsed());
        checksum = checksum.wrapping_add(hits.len());
        black_box(hits);
    }
    assert!(checksum > 0);
    let (p50, p95, p99) = summarize_us(&mut samples);
    println!(
        "BENCH528 {{\"kind\":\"search_index\",\"docs\":{n},\"queries\":{queries},\"norms_bytes\":{offset},\"idx_bytes\":{idx_bytes},\"open_us\":{open_us},\"search_p50_us\":{p50},\"search_p95_us\":{p95},\"search_p99_us\":{p99}}}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

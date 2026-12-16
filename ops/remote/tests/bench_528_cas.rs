//! #528 Phase 5A CAS 아카이브 측정 기반선.
//!
//! 합성 파일만 사용한다. 출력은 한 줄 JSON(`BENCH528 {...}`)으로 고정한다.

use klaw_remote::cas::{
    pack_result_dir, pack_result_dir_with_compression, unpack_result_bytes, verify_archive_bytes,
};
use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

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

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("klaw_bench528_cas_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn percentile_uses_nearest_rank() {
    let sorted: Vec<u128> = (1..=100).collect();
    assert_eq!(percentile_ns(&sorted, 50), 50);
    assert_eq!(percentile_ns(&sorted, 95), 95);
    assert_eq!(percentile_ns(&sorted, 99), 99);
    assert_eq!(percentile_ns(&[], 95), 0);
}

#[test]
#[ignore = "#528 Phase 5A 벤치: cargo test --release bench_528 -- --ignored --nocapture"]
fn bench_528_cas_pack_verify_unpack() {
    let files = env_usize("KLAW_BENCH_CAS_FILES", 256);
    let file_bytes = env_usize("KLAW_BENCH_CAS_FILE_BYTES", 64 * 1024);
    let rounds = env_usize("KLAW_BENCH_CAS_ROUNDS", 20);
    let root = temp_dir("root");
    let src = root.join("src");
    std::fs::create_dir_all(&src).unwrap();

    let mut raw_bytes = 0usize;
    for i in 0..files {
        let mut body = format!("{{\"shard\":{i},\"text\":\"").into_bytes();
        let filler = "사용자는 안전점검 기록을 보존하여야 한다. ".as_bytes();
        while body.len() + filler.len() + 2 <= file_bytes {
            body.extend_from_slice(filler);
        }
        body.extend_from_slice(b"\"}");
        raw_bytes += body.len();
        std::fs::write(src.join(format!("shard-{i:04}.json")), body).unwrap();
    }

    let mut pack_samples = Vec::with_capacity(rounds);
    let mut archive = Vec::new();
    let mut sha = String::new();
    for _ in 0..rounds {
        let started = Instant::now();
        let (data, digest) = pack_result_dir(&src).unwrap();
        pack_samples.push(started.elapsed());
        if archive.is_empty() {
            archive = data;
            sha = digest;
        } else {
            assert_eq!(data, archive, "결정적 아카이브 바이트가 달라졌다");
            assert_eq!(digest, sha);
        }
        black_box(&archive);
    }

    let mut verify_samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let started = Instant::now();
        let (ok, reason) = verify_archive_bytes(&archive, &sha);
        verify_samples.push(started.elapsed());
        assert!(ok, "{reason}");
    }

    let mut unpack_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let dst = root.join(format!("unpack-{round}"));
        let started = Instant::now();
        unpack_result_bytes(&archive, &dst).unwrap();
        unpack_samples.push(started.elapsed());
        assert_eq!(std::fs::read_dir(&dst).unwrap().count(), files);
        let _ = std::fs::remove_dir_all(&dst);
    }

    let (pack_p50, pack_p95, pack_p99) = summarize_us(&mut pack_samples);
    let (verify_p50, verify_p95, verify_p99) = summarize_us(&mut verify_samples);
    let (unpack_p50, unpack_p95, unpack_p99) = summarize_us(&mut unpack_samples);
    println!(
        "BENCH528 {{\"kind\":\"cas_archive\",\"files\":{files},\"rounds\":{rounds},\"raw_bytes\":{raw_bytes},\"archive_bytes\":{},\"pack_p50_us\":{pack_p50},\"pack_p95_us\":{pack_p95},\"pack_p99_us\":{pack_p99},\"verify_p50_us\":{verify_p50},\"verify_p95_us\":{verify_p95},\"verify_p99_us\":{verify_p99},\"unpack_p50_us\":{unpack_p50},\"unpack_p95_us\":{unpack_p95},\"unpack_p99_us\":{unpack_p99}}}",
        archive.len()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "#528 Phase 5C gzip 천장 측정: cargo test --release bench_528 -- --ignored --nocapture"]
fn bench_528_cas_gzip_ceiling() {
    let files = env_usize("KLAW_BENCH_CAS_FILES", 256);
    let file_bytes = env_usize("KLAW_BENCH_CAS_FILE_BYTES", 64 * 1024);
    let rounds = env_usize("KLAW_BENCH_CAS_ROUNDS", 20);
    let root = temp_dir("ceiling_root");
    let src = root.join("src");
    std::fs::create_dir_all(&src).unwrap();

    let mut raw_bytes = 0usize;
    for i in 0..files {
        let mut body = format!("{{\"shard\":{i},\"text\":\"").into_bytes();
        let filler = "사용자는 안전점검 기록을 보존하여야 한다. ".as_bytes();
        while body.len() + filler.len() + 2 <= file_bytes {
            body.extend_from_slice(filler);
        }
        body.extend_from_slice(b"\"}");
        raw_bytes += body.len();
        std::fs::write(src.join(format!("shard-{i:04}.json")), body).unwrap();
    }

    let mut fast_samples = Vec::with_capacity(rounds);
    let mut best_samples = Vec::with_capacity(rounds);
    let mut fast_archive = Vec::new();
    let mut best_archive = Vec::new();
    let mut best_sha = String::new();
    for _ in 0..rounds {
        let started = Instant::now();
        let (fast, fast_sha) =
            pack_result_dir_with_compression(&src, flate2::Compression::fast()).unwrap();
        fast_samples.push(started.elapsed());
        let started = Instant::now();
        let (best, sha) =
            pack_result_dir_with_compression(&src, flate2::Compression::best()).unwrap();
        best_samples.push(started.elapsed());
        if fast_archive.is_empty() {
            fast_archive = fast;
            best_archive = best;
            best_sha = sha;
        } else {
            assert_eq!(fast, fast_archive, "fast 레벨 결정적 아카이브 불변");
            assert_eq!(best, best_archive, "best 레벨 결정적 아카이브 불변");
            assert_eq!(sha, best_sha);
        }
        black_box(&fast_sha);
    }

    let (ok, reason) = verify_archive_bytes(&best_archive, &best_sha);
    assert!(ok, "best 천장 아카이브 검증 실패: {reason}");

    let (fast_p50, fast_p95, fast_p99) = summarize_us(&mut fast_samples);
    let (best_p50, best_p95, best_p99) = summarize_us(&mut best_samples);
    let best_savings_pct = if fast_archive.is_empty() {
        0.0
    } else {
        ((fast_archive.len() as f64 - best_archive.len() as f64) / fast_archive.len() as f64
            * 10000.0)
            .round()
            / 100.0
    };
    println!(
        "BENCH528 {{\"kind\":\"cas_gzip_ceiling\",\"files\":{files},\"rounds\":{rounds},\"raw_bytes\":{raw_bytes},\"gzip_level_fast\":1,\"gzip_level_best\":9,\"archive_bytes_fast\":{},\"archive_bytes_best\":{},\"best_savings_pct\":{best_savings_pct},\"pack_fast_p50_us\":{fast_p50},\"pack_fast_p95_us\":{fast_p95},\"pack_fast_p99_us\":{fast_p99},\"pack_best_p50_us\":{best_p50},\"pack_best_p95_us\":{best_p95},\"pack_best_p99_us\":{best_p99}}}",
        fast_archive.len(),
        best_archive.len()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#!/usr/bin/env bash
# #528 Phase 5A 측정 기반선. 합성 데이터만 사용하며 BENCH528 한 줄 JSON을 낸다.
# 사용법: bash scripts/bench_528.sh [반복 횟수]
set -euo pipefail

cd "$(dirname "$0")/.."
rounds="${1:-2}"

case "$rounds" in
  ''|*[!0-9]*)
    echo "반복 횟수는 양의 정수여야 합니다: $rounds" >&2
    exit 2
    ;;
esac
if [ "$rounds" -lt 1 ]; then
  echo "반복 횟수는 양의 정수여야 합니다: $rounds" >&2
  exit 2
fi

for i in $(seq 1 "$rounds"); do
  echo "BENCH528_RUN $i/$rounds"
  log_store=$(cargo test --manifest-path rust/klaw-store/Cargo.toml --release bench_528 -- \
    --ignored --nocapture --test-threads=1 2>/dev/null)
  echo "$log_store" | grep -o 'BENCH528 {.*}' || true
  log_remote=$(cargo test --manifest-path ops/remote/Cargo.toml --release --test bench_528_cas bench_528 -- \
    --ignored --nocapture --test-threads=1 2>/dev/null)
  echo "$log_remote" | grep -o 'BENCH528 {.*}' || true
  # 로드맵 N2: 그래프 백킹(owned/view) 기동 RSS·콜드 오픈. 규모는 KLAW_BENCH_N2_LAWS/REFS/NORMS.
  log_serve=$(cargo test --manifest-path db/klaw-serve/Cargo.toml --release n2_bench -- \
    --ignored --nocapture --test-threads=1 2>/dev/null)
  echo "$log_serve" | grep -o 'BENCH528 {.*}' || true
  # 로드맵 N3: 규범 전량 상주(eager) vs 지연 적재(lazy). 규모는 KLAW_BENCH_N3_LAWS/REFS/NORMS.
  log_norms=$(cargo test --manifest-path db/klaw-serve/Cargo.toml --release n3_bench -- \
    --ignored --nocapture --test-threads=1 2>/dev/null)
  echo "$log_norms" | grep -o 'BENCH528 {.*}' || true
  # 로드맵 S1: 세대 검증 지문 빠른 경로(fast) vs 전체 SHA-256(full) 콜드 오픈·RSS. 규모는 KLAW_BENCH_S1_LAWS/REFS/NORMS.
  log_s1=$(cargo test --manifest-path db/klaw-serve/Cargo.toml --release s1_bench -- \
    --ignored --nocapture --test-threads=1 2>/dev/null)
  echo "$log_s1" | grep -o 'BENCH528 {.*}' || true
  # 로드맵 S2: 기본 백킹 mmap A/B(owned/view/mmap 콜드 기동·RSS·쿼리 p50/p95·응답 체크섬). 규모는 KLAW_BENCH_S2_LAWS/REFS/NORMS.
  log_s2=$(cargo test --manifest-path db/klaw-serve/Cargo.toml --release s2_bench -- \
    --ignored --nocapture --test-threads=1 2>/dev/null)
  echo "$log_s2" | grep -o 'BENCH528 {.*}' || true
  # 로드맵 S3: 지연 파생 상태(mmap 패치 매니페스트 맵·검색 색인) 기동·파생 구축·쿼리 p50/p95. 규모는 KLAW_BENCH_S3_LAWS/REFS/NORMS.
  log_s3=$(cargo test --manifest-path db/klaw-serve/Cargo.toml --release s3_bench -- \
    --ignored --nocapture --test-threads=1 2>/dev/null)
  echo "$log_s3" | grep -o 'BENCH528 {.*}' || true
done

# db — Klaw Plane 2 법령 데이터베이스 (PostgreSQL 17+ · Elasticsearch · Rust 적재기)

이슈 `#147` 및 `#388` Part 5(`#366` 트랙 4 연계)의 Plane 2 시점 이력·웹 서빙 계층입니다.
검증 파이프라인(`scripts/check.sh`, Lean 4 커널 감사)은 외부 DB 서버 없이 오프라인으로 동작하며, Plane 2는 시점 범위 질의(`valid daterange`)·의존성 피보팅·전문 검색 서빙을 담당합니다.

## 구성

| 경로 | 역할 |
|---|---|
| `migrations/001_core.sql` | 코어 스키마 (`raw_doc` LZ4, `law`, `law_version`, `article` 중복 조문 `ord`, `load_log`, `es_outbox`, `sync_state`, `btree_gist` + `EXCLUDE`) |
| `migrations/002_deps.sql` | 의존성 간선(`law_dep_edge`), 지수 경로 폭발을 막는 1-컬럼 `UNION` 재귀 CTE(`impact_law_closure`), 최단 역영향 경로 전용 PL/pgSQL BFS(`shortest_impact_path`) |
| `migrations/003_ir_verify.sql` | 13-축 정규 키 기반 IR 레코드(`norm_ir`) 및 Lean 4 검증 발견(`verify_finding`, 등급 A/B/C/M) |
| `openapi.yaml` | Plane 1(최신 CSR) / Plane 2(과거 시점 PG `daterange`) 라우팅 읽기 전용 쿼리 API OpenAPI 3.1 명세 |
| `klaw-db-load/` | 독립 Rust 크레이트(`klaw-xml` 직결): PostgreSQL `COPY BINARY` 스트리밍 인코더·멱등 SQL 적재기·`REPEATABLE READ` ES 동기화 스냅샷 생성 |
| `schema.sql` | 단일 파일 호환 코어 스키마 (`001_core.sql`과 동일) |
| `es_index_template.json` | Elasticsearch 8.x + `nori` 색인 설정·매핑 (`dot_fold`, `date_range`) |
| `pgbackrest.conf.tmpl` | pgBackRest 백업 설정 템플릿 (`--data-checksums`, `lz4`) |

## 사용 예

```bash
# 1. 모듈형 마이그레이션 순서 적용
for f in db/migrations/001_core.sql db/migrations/002_deps.sql db/migrations/003_ir_verify.sql; do
  psql "$PG_DSN" -v ON_ERROR_STOP=1 -f "$f"
done

# 2. Rust klaw-db-load 로 COPY BINARY 스트림 디렉터리 또는 멱등 트랜잭션 SQL 생성
cargo run --manifest-path db/klaw-db-load/Cargo.toml --release -- \
  --raw tests/samples/sample --kinds law --date 2026-12-14 --copy-dir /tmp/klaw_pg_copy

# 3. psql 파이프로 즉시 적재
cargo run --manifest-path db/klaw-db-load/Cargo.toml --release -- \
  --raw <SNAP_DIR> --kinds law,admrul,ordin --psql-cmd "psql $PG_DSN -v ON_ERROR_STOP=1"
```

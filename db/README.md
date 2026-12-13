# db — 법령 데이터베이스(PostgreSQL 원본 + Elasticsearch 검색)

이슈 #147(Discussions #127)의 설계 확정안을 구현한 디렉터리입니다.
`ksem/klawc.py` 검증 파이프라인은 지금처럼 원문 파일을 직접 읽으며, 이 DB는 조회·검색·개정 이력 보관 전용입니다.

## 구성

| 파일 | 역할 |
|---|---|
| `schema.sql` | PostgreSQL 17+ 스키마 (`raw_doc`, `law`, `law_version`, `article`, `load_log`, `es_outbox`, `sync_state`, `btree_gist` + `EXCLUDE`) |
| `pg_client.py` | PostgreSQL 실행 추상화 (`psycopg` / `psycopg2` / `psql` CLI 폴백) |
| `loader.py` | `klawc.parse_law_xml` 기반 멱등 적재기, 시행 구간(`daterange`) 계산, 중복 조문 `ord` 순번 보존, `load_log`·`es_outbox` 기록 |
| `pgbackrest.conf.tmpl` | pgBackRest 백업 설정 템플릿 (`--data-checksums`, `lz4`, 전체 백업 2벌 보존) |
| `backup_verify.py` | 주 1회 자동 복원 검증(표별 행 수, `raw_doc` sha256 표본, 시점 질의 결과 해시 비교) |
| `es_userdict.py` | 법령명·약칭·정의어에서 nori 사용자 사전을 결정적으로 생성 |
| `es_index_template.json` | Elasticsearch 8.x + nori 색인 설정·매핑 (`dynamic: strict`, `dot_fold`, `decompound_mode: mixed`, `date_range`) |
| `es_index.py` | ES 색인 생성, 문서 변환, bulk 적재, 별칭(`articles`) 무중단 원자적 갈아타기 |
| `es_sync.py` | `es_outbox` 증분 동기화기 및 무중단 전체 재색인기 |

## 사용 예

```bash
# 1. 스키마 적용
psql "$PG_DSN" -v ON_ERROR_STOP=1 -f db/schema.sql

# 2. 스냅샷 적재 (법령·행정규칙·자치법규)
python3 db/loader.py --raw <SNAP_DIR> --kinds law,admrul,ordin --dsn "$PG_DSN"

# 3. nori 사용자 사전 생성 (법률·대통령령만 필터링 가능)
python3 db/es_userdict.py --raw <SNAP_DIR> --kinds law --levels 법률,대통령령 --out userdict_ko.txt

# 4. PG -> ES 무중단 전체 재색인 + 별칭 갈아타기
python3 db/es_sync.py --dsn "$PG_DSN" --es-url http://127.0.0.1:9200 \
  reindex --new-index articles_v1 --alias articles

# 5. 이후 증분 동기화
python3 db/es_sync.py --dsn "$PG_DSN" --es-url http://127.0.0.1:9200 sync --target articles

# 6. 백업 복원 무결성 검증
python3 db/backup_verify.py --live-dsn "$LIVE_DSN" --restored-dsn "$RESTORED_DSN"
```

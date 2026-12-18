> 역사 기록 — 현행 절차 아님

# #528 이후 최적화·신기능 로드맵 (ROADMAP-NEXT)

이 문서는 `docs/ROADMAP-528.md`의 Phase 5A~5E를 마친 뒤의 다음 작업을 정한다.
이슈 #528(서빙·스토리지·원격 워커)과 #456(하이브리드 GPU·원격 배치·Lean 인증서)의
남은 항목 중 **새 의존성 없이 지금 측정으로 판정할 수 있는 것**부터 배열했다.
`develop`은 계속 건드리지 않고, 작업 브랜치와 PR은 `dev/feat-db-gpu-engine` 스택
안에서만 만든다.

## 원칙

- 측정이 없으면 최적화가 아니다. 각 슬라이스는 시작 수치와 종료 수치를 같은
  명령으로 남긴다.
- 결정적 실행을 유지한다. 판정 경로에 LLM을 넣지 않는다.
- 동작을 바꾸지 않는 최적화는 **동치 테스트를 먼저** 만든다. 같다는 것을 보이지
  못하면 그 슬라이스는 머지하지 않는다.
- 새 크레이트(`memmap2`, `zstd`, `postgres`)는 의존성 결정 게이트와 사람 승인
  뒤에만 넣는다. 이 로드맵의 N1~N6은 그 승인 없이 진행할 수 있다.
- 지표 이름은 `klaw_serve_*` 접두어를 따르고, 새 지표는 `/v1/metrics/summary`의
  `observability`와 `/metrics`에 같은 값으로 나오게 한다(Phase 5E 규약).

## 지금 상태 (2026-12-17 기준)

| 영역 | 상태 | 근거 |
|---|---|---|
| Phase 5A 측정 기반선 | 완료 | `scripts/bench_528.sh`, `BENCH528` JSON |
| Phase 5B 그래프 뷰 백킹·손상 검증 | 1차 완료(백킹 추상화·검증·RSS 하네스) | PR #571 |
| Phase 5B `klaw-serve` 실연결·기동 RSS | 완료(기본 `view`, `owned` 폴백 스위치) | 아래 N2 |
| Phase 5C 압축 천장·포맷 방어 | 완료(측정·거부 경로), v2 쓰기 전환은 의존성 게이트 대기 | PR #572 |
| Phase 5D psql 풀 강화 | 완료(사전 기동·데드라인·세션 초기화·지표) | PR #572 |
| Phase 5E 통합 검증·관측 | 1차 완료(SSE 상한/누수, claim·result 회계, 5B/5C/5D 지표) | PR #574 |
| Phase 5E 남은 항목 | CI 웜 캐시·`gate_cache` 적중률 실측 완료(N4) — 웜 0/8, 같은 갈래 재실행만 적중 | 아래 N4 |
| `klaw-serve` 조회 경로 | 최단경로가 요청마다 전 그래프 간선을 복제·정렬 → N1에서 제거 | 아래 N1 |
| `klaw-serve` 규범 적재 | 60만 건 515MB 상주 → 지연 적재 139MB(-73%) | 아래 N3 |
| `klaw-serve` 규범 색인 | 세대 아티팩트 `norms.v{N}.idx` 로 기동 스캔 3.0초 → 16ms | 아래 N3 후속 |
| 그래프 백킹 `mmap` | `memmap2` 승인·구현(선택). 기동 RSS view 134MB → mmap 117MB, 익명 21.6MB → 0.7MB | 아래 N7 |
| SSE 상한·누수 | 100회 연결·강제 종료 뒤 FD·스레드 증가 0, 슬롯 0 복귀 | 아래 N6 |
| `klaw-serve` 기동 검증 | 세대 검증 지문 빠른 경로(기본) — mmap 콜드 오픈 **37ms(<50ms ✓)**, 전체 검증 6.8~9.9초 | 아래 **Phase 2 S1** |
| `klaw-serve` 기본 그래프 백킹 | `mmap`(S2) — 149MB 대형 콜드 기동 **46.7~65.8ms**(view 1.30~1.40초·owned 1.79~2.13초), 기동 RSS 6.1MB(view 155MB) | 아래 **Phase 2 S2** |
| `klaw-serve` 기동 잔여 비용 | S3: 지연 파생(매니페스트 맵·검색 색인)+매핑 `norms.idx` — 60k 콜드 기동 **33~35ms(<50ms ✓)**, 기동 RSS 5.0MB | 아래 **Phase 2 S3** |
| `klaw-serve` 영향 폐포 | S3-후속 1: 200k 폐포 `p50` 356.9ms → **40.0~49.6ms**, 60k 25.9ms → **5.0~5.2ms** (비트셋+인덱스 순서 수집) | 아래 **S3-후속 1** |
| `klaw-serve` 법령 검색 | S3-후속 2: 200k 검색 p50 1,668~1,845µs → **14µs**, p95 22.0~23.0ms → **287~527µs** (트라이그램 역색인) | 아래 **S3-후속 2** |
| `klaw-serve` 조문 첫 미스 | S3-후속 3: 첫 미스 p50 5.2~6.7ms 중 파싱은 10µs(0.2%) — I/O 지배. 규범 파일이 캐시에 남으면 프리페치로 23~26µs(기본 꺼짐) | 아래 **S3-후속 3** |

## 슬라이스

### N1. 조회 경로의 전역 간선 복제 제거 (첫 슬라이스) — ✅ 완료

- 대상: `db/klaw-serve/src/lib.rs`(`plane1_shortest_path`, `plane1_impact_closure`),
  `rust/klaw-store/src/graph.rs`(인접 슬라이스 접근자)
- 문제: `/v1/laws/{law_id}/shortest-path`가 호출마다 `(String, String, String)`로
  간선 전체를 복제하고 정렬한다. #456 실측 코퍼스는 간선 3,072,635건이므로 요청
  한 번에 수백 MB급 할당과 `O(E log E)` 정렬이 든다. `impact` 조회도 방문 노드마다
  `Vec`을 새로 만든다.
- 작업: 역방향 BFS를 `out_edges`/`in_sources` 슬라이스 순회로 다시 구현하고,
  방문 순서·`via_kind` 선택 규칙을 기존 구현과 같게 유지한다. 기존 구현은
  Plane 2 스냅샷 질의와 동치 검증 참조 구현으로 남긴다.
- 결과 (2026-12-17):
  - 합성 20,000법령·72,000간선에서 호출당 **약 21,000~22,800µs → 26~28µs**(release, 5쌍 평균, 2회 측정).
    `BENCH528 {"bench":"serve_shortest_path",...}`
  - 무작위 그래프(24노드, 모든 순서쌍 × `max_hops` 1~4, 같은 (원천,대상) 다른 종류
    간선 포함)에서 기존 구현과 `ImpactHop` 목록이 전부 동일: 레이블당 2,304회,
    합계 4,608회 비교.
  - `/v1/laws/{id}/shortest-path`·`/impact` 기존 HTTP 테스트 그대로 통과.
- 종료 조건 충족: 동치 ✓, 1/10 이하 지연 ✓(약 1/800), 기존 응답 불변 ✓.

### N2. `klaw-serve` 그래프 적재를 `KlawGraphView`로 전환 (5B 종료 조건) — ✅ 완료

- 대상: `db/klaw-serve/src/lib.rs`(`ServeState::load*`, 그래프 read 경로),
  `rust/klaw-store/src/manifest.rs`(`open_store_backing`, `open_graph_view`/`open_graph_owned`)
- 문제: 기동 시 그래프 파일 바이트와 파싱된 `Vec<LawNode>`/`Vec<ArtNode>`/CSR·CSC
  배열이 동시에 상주한다. Phase 5B 하네스는 힙 적재와 `mmap`의 차이를 이미
  분해해 두었다.
- 작업: `ServeState`가 소유 그래프와 뷰 백킹을 같은 읽기 인터페이스로 다루게 하고,
  `KLAW_SERVE_GRAPH_BACKING=view|owned`로 고른다(기본 view, 실패 시 owned 폴백).
  `graph_backing_kind` 지표가 그대로 실제 백킹을 가리키게 한다.
- 종료 조건:
  - 같은 스토어로 두 백킹의 모든 엔드포인트 응답이 바이트 단위로 같다.
  - 실데이터 세대에서 기동 `VmRSS` -40%, 콜드 열기 < 50ms(Phase 5A 기반선 대비).
  - 폴백 스위치가 동작하고 `/metrics`의 `klaw_serve_graph_backing_info`가 바뀐다.
- 구현 (2026-12-17):
  - `rust/klaw-store/src/graph.rs`: `GraphStore`(소유 `KlawGraph` / `KlawGraphView` 공통
    접근자)와 할당 없는 순회자 `OutEdgeIter`·`InSourceIter`·`LawArtsIter`, `LawRef` 추가.
    뷰의 조문 구간은 `arts` 테이블 `(law_idx, jo, jo_br, ord)` 정렬 불변식에 기대어
    이진 탐색(`arts_range`)으로 찾는다(전 조문 스캔 제거, 결과 동일).
  - `rust/klaw-store/src/manifest.rs`: `GraphBackingMode`(`view`/`owned`),
    `open_store_backing`, `open_graph_view`, `open_graph_owned` 로 검증·열기를 분리.
    두 모드 모두 그래프 파일 SHA-256 과 매니페스트 개수 대조를 거친다(뷰가 검증을
    건너뛰는 경로 없음). 뷰 백킹은 `fs::read` 버퍼를 `Arc<Vec<u8>>` 로 그대로 넘겨
    복사 없이 한 벌만 상주시킨다.
  - `db/klaw-serve`: `ServeState::graph` 가 `GraphStore` 다.
    `KLAW_SERVE_GRAPH_BACKING=view|owned`(기본 `view`)를 읽고, `view` 를 열지 못하면
    `owned` 로 폴백하며 사유를 남긴다. `graph_backing_kind` 는 실제 백킹(`view`/`owned`)을
    가리키고, `/v1/metrics/summary` 의 `graph.requested_backing`·`graph.backing_fallback`
    과 `/metrics` 의 `klaw_serve_graph_backing_fallback{requested=...}` 가 같은 값을 낸다.
- 결과 (2026-12-17, 합성 코퍼스 `laws=200,000 / edges=2,999,981 / arts=5,900,843`,
  `klaw.graph` 149,748,673바이트, 규범 없음, release, 새 프로세스, 같은 명령 2회):
  - 그래프 적재만(그래프 파일 열기): `owned` **204MB → view 155MB, -24.0% / -23.95%**
    (2회). 전체 기동(`ServeState`, 매니페스트·검색 인덱스 포함): **506MB → 456MB, -9.75%**.
    차이는 소유 그래프가 `fwd_meta`(9→12바이트 패딩)·법령 문자열을 힙에 펼쳐 갖는 몫이다.
  - 그래프 열기 시간(페이지 캐시 비운 뒤): `owned` 1.70~1.82초, `view` 1.79~1.93초.
    이 환경의 파일 읽기가 150MB에 1.4~1.7초라 읽기가 지배한다. 파싱·검증 CPU만 보면
    `view` 0.12~0.20초, `owned` 0.25~0.30초다(웜 캐시 분해 측정).
  - **-40%·< 50ms 는 이 슬라이스로 달성하지 못했다.** 힙 백킹 뷰는 파일 바이트 한 벌을
    그대로 안고 있어 하한이 파일 크기다. 그 아래로 내려가려면 `memmap2`(N7 결정 게이트)로
    파일 페이지를 공유·회수 가능하게 만들어야 하고, 이 측정표가 그 게이트의 입력이다.
  - 동치: 같은 스토어에서 `owned`/`view` 두 상태를 띄워 `/v1/health`, `/v1/pipeline/status`,
    `/v1/laws`(검색 3종), 법령별 `/v1/laws/{id}`·`/articles`·`/impact`·`/shortest-path`
    (모든 법령쌍 × `max_hops` 1~4), 경로·질의 오류 응답까지 상태 코드·content-type·
    ETag·본문 바이트 비교. Plane 2 유무 두 경우, 소형 픽스처(3법령)와 합성 스토어(40법령)
    두 스토어에서 956회(소형 28회·합성 450회 × Plane 2 유무 2) 비교 통과. `klaw-store` 수준에서도 무작위 그래프 3종(4~120노드)의
    노드·조문·정방향·역방향 순회를 전수 비교했다.
  - 폴백: 요청 백킹 열기 실패 시 다른 백킹으로 열고 `backing_fallback` 지표가 1이 된다
    (모의 실패로 단위 시험). 두 백킹 모두 실패하면 두 오류를 함께 낸다.
  - 지표 어긋남 방지: 실제 백킹은 연 `GraphStore` 에서 읽으므로 "항상 owned 로 떨어지는데
    지표만 view" 인 경로가 없다.
- 종료 조건 충족: 동치 ✓, 폴백 스위치·지표 ✓, 기동 RSS/콜드 열기 수치는 위와 같이 기록
  (목표 -40%/50ms 는 N7 게이트 대기).

### N3. 노름 적재 메모리 (지연 적재 또는 압축 인덱스) — ✅ 완료

- 대상: `ServeState::load*`(`norms_by_law`), `/v1/laws/{law_id}/articles`
- 문제: 모든 조문 텍스트를 `BTreeMap<String, Vec<StoredNorm>>`로 상주시킨다.
  실코퍼스 조문 2,788,020건 규모에서 기동 RSS와 기동 시간을 지배할 수 있다.
- 작업: 법령 단위 지연 적재(LRU 상한) 또는 팩·역색인 기반 조회로 바꾸고,
  `articles` 응답 동치를 유지한다.
- 종료 조건: 기동 RSS 감소폭과 첫 `articles` 조회 p95를 함께 기록, 동치 테스트 통과.
- 구현 (2026-12-17):
  - `rust/klaw-store/src/norms.rs`: `NormStore`(세대 규범 파일 지연 적재)와
    `NormLoadMode`(`lazy`/`eager`), `NormCacheLimits`(법령 수·바이트 상한).
    기동 시 파일을 한 번 훑어 `law_id -> [(offset, len)]` 색인만 만들고, 조회할 때
    그 법령의 줄만 위치 읽기(`read_exact_at`)로 읽어 파싱한다. 세대 파일 핸들은
    열어 둔 채 고정되므로 세대가 바뀌어도 이전 상태는 이전 값을 준다.
  - 인접한 줄은 한 번의 읽기로 합치고, 색인은 줄에서 `law_id` 값만 바이트로 찾는다
    (형식이 예상과 다르면 그 줄만 serde 로 확인한다).
  - `db/klaw-serve`: `ServeState.norms` 가 `NormBacking`(lazy/eager)이다.
    `KLAW_SERVE_NORMS_MODE`(기본 `lazy`), `KLAW_SERVE_NORMS_CACHE_LAWS`(기본 512),
    `KLAW_SERVE_NORMS_CACHE_MB`(기본 64). 알 수 없는 모드 값은 기동 오류다.
    `/v1/metrics/summary` 의 `norms` 블록과 `/metrics` 의
    `klaw_serve_norms_{mode_info,total,cache_laws,cache_bytes}` 가 캐시 상태를 낸다.
  - 규범 읽기 실패는 빈 본문(무성 성공)이 아니라 500 `norms_read_error` 다.
- 결과 (2026-12-17, 합성 코퍼스 `laws=60,000 / arts=990,801 / norms=600,000`,
  규범 파일 165,905,511바이트, 한 법령의 규범이 파일에서 이어지도록 적재, release,
  새 프로세스, 같은 명령 3회):
  - 기동 `VmRSS`: `eager` 514.8MB → `lazy` 139.1MB, **-72.95% / -72.98% / -72.98%**.
    (규범 60만 건의 `norm_key`(64자)·`law_name`·`text` 문자열을 상주시키지 않는 몫)
  - 기동 시간: `eager` 13.3~15.4초, `lazy` 13.5~15.5초 — 같은 범위다. 두 모드 모두
    스토어 검증(그래프·아티팩트 SHA-256, KLWS 역색인 `verify_full`)과 규범 파일 1회
    읽기를 지나므로 그 비용이 지배한다. `lazy` 는 색인 훑기(2.7~3.6초)를 더하지만
    `eager` 의 BTreeMap·Arc 구성(4.5~5.4초)을 하지 않아 상쇄된다.
  - 첫 `articles` 조회(법령 200건, 캐시 미스): p50 0.1~0.7ms, **p95 0.19~2.0ms**.
    측정 환경의 임의 읽기가 느려 변동이 크다(순차 166MB 읽기가 1.6~2.6초).
    같은 요청 재조회(캐시 적중) p95 14~22µs, `eager` 의 첫 조회 p95 0.19~0.21ms.
  - 동치: 같은 스토어에서 `lazy`/`eager` 두 상태를 띄워 모든 법령의
    `/v1/laws/{id}/articles` 본문 바이트와 `/v1/pipeline/status`(`ir_units_count`) 비교,
    `klaw-store` 수준에서도 임의 세대 파일의 전 법령 레코드가 전량 파싱 결과와 동일.
    세대 교체 뒤 이전 상태가 새 값을 주지 않는지, 파일이 잘렸을 때 캐시 미스가
    500 으로 드러나는지(무성 빈 본문 금지) 시험했다.
- 남은 개선 후보(후속): 세대 적재 때 `law_id -> offset` 색인 파일을 함께 쓰면 기동
  색인 훑기(2.7~3.6초)를 없앨 수 있다. 포맷·매니페스트 계약 변경이라 별도 슬라이스다.

### N3-후속. 규범 `law_id -> offset` 색인 아티팩트(`norms.v{N}.idx`) — ✅ 완료

- 대상: `rust/klaw-store/src/norms_idx.rs`(새 모듈), `norms.rs`, `ingest.rs`, `manifest.rs`,
  `db/klaw-serve/src/lib.rs`
- 문제: 지연 적재기(`NormStore::open`)가 기동마다 세대 규범 파일(실코퍼스 166MB·60만 줄)을
  한 번 훑어 `law_id -> [(offset, len)]` 색인을 만든다. N3 측정에서 이 훑기가 **2.7~3.6초**였다.
- 작업:
  - 세대 적재기가 규범 줄을 쓸 때 같은 오프셋으로 색인을 함께 쓴다(`KLWN` v1:
    64B 헤더 + 법령 항목 16B×N + 문자열 풀 + 스팬 12B×문서). 헤더가 규범 파일
    길이와 SHA-256 을 고정하므로 다른 세대 파일에 갖다 붙이면 걸린다.
  - 매니페스트에 `norms_idx_file`·`norms_idx_sha256`(serde default)을 더하고
    `verify_store_artifacts` 가 해시·길이·문서 수를 규범 파일과 대조한다. 색인이 없는
    옛 세대는 그대로 열린다(하위 호환).
  - `NormStore::open_indexed(path, idx, 기대_sha, limits)`: 색인이 있으면 읽어 들이고,
    없거나 손상·길이 불일치·다른 세대 해시면 **스캔으로 되돌아가며 사유를 남긴다**
    (`index_source() == scan`, `index_note()`). 무성 통과 없음.
  - `klaw-serve`: `KLAW_SERVE_NORMS_INDEX=on|auto(기본)|off`. 지표는
    `/v1/metrics/summary` 의 `norms.index`·`norms.index_note` 와 `/metrics` 의
    `klaw_serve_norms_index_info{source="artifact|scan"}`.
- 결과 (2026-12-17, 합성 코퍼스 `laws=60,000 / arts=994,106 / norms=600,000`,
  규범 파일 165,905,754바이트, `klaw.graph` 20,873,207바이트, release, 새 프로세스):
  - **색인 열기 16.4ms vs 파일 스캔 3.00초**(같은 프로세스 안에서 잰 값, 중앙값 3회)
    → **약 183배**, 스캔 시간의 0.55%만 쓴다.
  - 기동 전체(`ServeState`, 스토어 SHA-256 검증 포함) 중앙값: 색인 9.58초 vs 스캔 11.29초
    (Δ 약 1.7초). 표본 3개씩이라 변동이 크고(8.3~14.2초), 지배 항은 여전히 스토어
    아티팩트 SHA-256 검증(8~9초)이다.
  - 기동 `VmRSS`: 색인 133.6MB vs 스캔 139.4MB — 색인 맵(law_id 문자열 + 스팬)이 **+6MB**.
    시간 1.7초를 메모리 6MB로 바꾼 셈이다.
  - 동치: 같은 스토어에서 `norms_index=on/off` 두 상태를 띄워 24개 법령의
    `/v1/laws/{id}/articles` 본문과 `/v1/pipeline/status` 를 바이트 비교(전부 동일),
    `klaw-store` 수준에서도 색인 경로와 스캔 경로의 전 법령 레코드 비교. 색인 파일을
    자르거나 다른 세대 색인을 주면 스캔으로 되돌아가고 값은 그대로다.
- 남은 것: 규범 파일 자체의 SHA-256 검증(스토어 열기)이 기동의 8~9초를 차지한다.
  세대별 1회 검증 뒤 지문을 남기는 슬라이스가 그 다음 후보다.

### N4. CI 웜 캐시·`gate_cache` 적중률 실측 자동화 — ✅ 완료

- 대상: 새 `scripts/ci_timing.py`, `scripts/lake_gate.sh`(계측), `tests/test_check_gate.sh`
- 작업:
  - `scripts/ci_timing.py`: 최근 `check` 워크플로 실행을 `gh api` 로 모아 `check`·
    `kernel-replay`·`db` job 시간, Rust(`Swatinem/rust-cache`)·Lean(`actions/cache`)
    캐시 복원 여부, `check.sh` 단계 분해, `gate_cache` hit/miss/off 개수를 표로 낸다.
    `--json`(기계 판독), `--selftest`(네트워크 없이 파서·요약·표 검증), job 로그는
    `target/ci_timing_cache` 에 실행별로 캐시한다.
  - `scripts/lake_gate.sh`: 캐시 판정을 `GATE_CACHE hit|miss|off <해시12자> (<프로젝트>)`
    한 줄로 남긴다. 이 줄이 없던 동안에는 적중·미스가 로그에서 구분되지 않았다.
  - `tests/test_check_gate.sh`: 캐시 시험에서 `miss → hit → (무효화) miss` 세 줄이 실제로
    찍히는지 함께 본다. 줄이 사라지면 변이 시험이 실패한다.
- 측정 1 (계측 전, 2026-12-16, `python3 scripts/ci_timing.py --limit 8`):

  | 실행 | 갈래 | check | kernel-replay | db | Rust 캐시 | Lean 캐시 | gate_cache |
  |---|---|---|---|---|---|---|---|
  | 49887512535 | dev/test-sse-stress | 8m17s | 2m21s | 4m42s | 콜드 | 콜드 | 계측 전 |
  | 49883958093 | dev/fix-xml-heading-body-loss | 8m50s | 111s | – | 콜드 | n/a | 계측 전 |
  | 49883418131 | dev/fix-591-tools-exit-codes | 10m29s | 2m04s | – | 콜드 | n/a | 계측 전 |
  | 49883379894 | dev/fix-586-junyong-mok | 12m04s | 106s | – | 콜드 | n/a | 계측 전 |
  | 49883346897 | dev/fix-581-parse-truncation | 8m18s | 2m01s | – | 콜드 | n/a | 계측 전 |
  | 49882573937 | dev/perf-serve-norms-lazy | 9m01s | 116s | 5m18s | 콜드 | 콜드 | 계측 전 |
  | 49882317854 | dev/perf-serve-norms-lazy | 11m45s | 2m05s | 4m01s | 콜드 | 콜드 | 계측 전 |
  | 49882266812 | dev/test-web-viewport | 8m39s | 2m02s | 3m59s | 콜드 | 콜드 | 계측 전 |

  - **웜 0 / 콜드 8**(Rust·Lean 모두). `check` 중앙값 8m50s(8m17s~12m04s),
    `kernel-replay` 중앙값 약 2m, `db` 4~5m. `n/a` 는 이 스택 밖(옛 워크플로) 갈래다.
  - `check` 안의 시간 분해(8회 중앙값): 4단계 Rust 워크스페이스 빌드·시험 **268s**,
    6d 게이트 변이 시험 52s, 6c 검사 모듈 견본 33s, 6be 공소시효 견본 32s,
    5단계 Lean 커널 빌드·감사 20s. 즉 **Lean 캐시보다 Rust 4단계가 지배**한다.

- 측정 2 (계측 뒤, 같은 스크립트 `--limit 6`): 이 PR 의 같은 갈래 재실행이 캐시를 되살렸다.

  | 실행 | 갈래 | check | kernel-replay | db | Rust 캐시 | Lean 캐시 | gate_cache |
  |---|---|---|---|---|---|---|---|
  | 49892409969 | dev/perf-ci-timing(2회차) | 8m52s | 2m16s | 2m44s | 웜 | **웜(exact)** | **1/0** |
  | 49890384624 | dev/perf-ci-timing(1회차) | 8m48s | 98s | 5m20s | 콜드 | 콜드 | 0/0 |

  - `gate_cache` 적중률 **100%**(hit 1 · miss 0 · 끔 25 — 끔은 분모에서 뺀다).
    적중은 **같은 갈래를 다시 돌릴 때만** 일어난다(캐시 범위가 `refs/pull/N/merge`).
  - 그런데 캐시가 다 맞은 2회차가 1회차보다 빠르지 않았다(8m52s vs 8m48s).
    Lean 커널 단계가 `check` 의 20초뿐이라 캐시 이득이 잡음에 묻힌다. **다음 최적화 대상은
    캐시가 아니라 4단계(Rust 시험) 자체다.**

- 원인 증거 (`gh api repos/klaw-lean4/klaw-lean4/actions/caches`, 2026-12-16):
  - 캐시 47개 합계 **11.18GB** — 저장소 한도(10GB)를 넘어 오래된 것부터 밀려난다.
  - 갈래: `refs/pull/606/merge` 1.96GB, `refs/pull/595/merge` 1.96GB,
    `refs/pull/593/merge` 1.96GB, `refs/pull/577/merge` 1.96GB, 나머지 PR 갈래 0.2~0.5GB,
    `refs/heads/develop` 0.11GB 하나. `refs/heads/main`·`refs/heads/dev/feat-db-gpu-engine`
    에는 Lean 캐시가 없다.
  - `Linux-lean-<해시>`(4.9MB)가 **PR 갈래 4개에 같은 키로 따로** 저장돼 있다(재사용 없는 중복).
  - PR 실행은 같은 PR 갈래나 **기본 갈래**의 캐시만 복원할 수 있다. 한 번 쓰고 지우는 작업
    갈래마다 콜드 스타트인 이유다.
- 다음 최적화 제안 (워크플로 파일 권한이 없어 이 PR 에서는 붙이지 못했다):
  1. 캐시 총량을 10GB 아래로: `cache elan toolchains`(툴체인 772MB × PR 갈래)를 빼고
     `elan toolchain install` 만 쓰거나 PR 갈래에서는 저장하지 않는다(`save-if`).
     Rust 캐시는 `check` 326MB + `db` 641MB + 소형 3개로 PR 하나당 약 1.3GB다.
  2. 기본 갈래에 웜 캐시를 만든다: `ci.yml` 의 `push` 갈래가 `main` 이므로, 10GB 예산 안에서
     Lean/Rust 캐시가 살아 있으면 PR 실행이 `restore-keys: Linux-lean-` 로 받는다.
  3. 4단계 Rust 빌드·시험(중앙값 268s)을 쪼갠다: 워크스페이스 시험을 `db` job 과 겹치지 않게
     나누고 `-j` 를 올린다. 캐시보다 이쪽 이득이 크다.
- 종료 조건 충족: 같은 스크립트로 두 번 재서 표가 나옴 ✓, 첫 측정값 #528 코멘트 ✓

- 대상: `.github/workflows/ci.yml`, `scripts/lake_gate.sh`, 새 `scripts/ci_timing.py`
- 작업: 최근 PR 실행의 `check`/`kernel-replay` job 시간을 GitHub API로 모아
  웜/콜드 비율과 `gate_cache` 적중률을 표로 남긴다. 적중률은 게이트 로그의
  hit/miss 줄을 센다.
- 종료 조건: 같은 스크립트로 두 번 재서 표가 나오고, 첫 측정값을 #528 댓글에 남긴다.

### N5. 프론트엔드 뷰포트·콘솔 오류 자동 검증 — ✅ 완료 (CI job 은 후속)

- 대상: `web/`(Vite + React), 새 `web/tests/viewport.spec.ts`·`web/playwright.config.ts`,
  새 `.github/workflows/web-viewport.yml`(별도 PR)
- 작업: Playwright로 1440×900·1280×800·390×844에서 각 탭을 열어 `scrollWidth > clientWidth`
  건수 0, 뷰포트 밖으로 나간 요소 0, 콘솔 에러 0을 확인한다. 오프라인 스냅샷 폴백도 함께 본다.
- 결과 (2026-12-17):
  - `cd web && npm run test:viewport` → **3개 뷰포트 × 8개 테스트 = 24개 통과**
    (Chromium 160.0.8195.19, local). 뷰포트별 실행은 테스트당 0.3~3.3초, 전체 39초(1 worker).
  - 검사 기준을 `scrollWidth > clientWidth` 하나로 두지 않았다. `web/src/index.css`가
    `html, body, #root`에 `overflow-x: hidden`을 걸고 있어 문서 `scrollWidth`는 넘쳐도 드러나지
    않는다. 그래서 **뷰포트 밖으로 나간 요소**를 함께 세고, `overflow-x: auto` 컨테이너
    (법령 관계·파이프라인 다이어그램) 안의 내용은 스크롤로 볼 수 있으므로 제외한다.
  - 발견·수정 1: 390×844에서 하단 도크의 내용 폭이 **461px**(가용 374px)이라 다섯 번째 탭이
    화면 밖으로 밀려 눌리지 않았다. 좁은 폭은 아이콘만, 640px 이상은 짧은 라벨, 768px 이상은
    전체 라벨로 바꿔 도크 폭을 228px로 줄이고 가로 스크롤을 없앴다(터치 영역 40px 유지).
  - 발견·수정 2: 도크 버튼에 접근성 이름이 없어 보조기술에는 "메트릭" 같은 축약 문구만
    노출됐다. `aria-label`로 전체 라벨을 이름으로 준다.
  - 검사가 실제로 실패하는지 확인: 도크만 이전 레이아웃으로 되돌리면
    `도크가 가로로 스크롤돼 탭 일부가 숨는다 (461 > 373)`으로 실패한다.
- 종료 조건: 세 뷰포트 로컬 통과 ✓, CI 별도 job(`web-viewport`)은 아래 "남은 것" 뒤 별도 PR
- 남은 것: 브라우저 설치 캐시를 붙인 CI job 정의는 준비했지만 이 PR에서는 넣지 못했다.
  저장소 쓰기 권한이 workflow 파일을 만들 수 없는 연결이라 `.github/workflows/` 를 추가할 수
  없다(`Resource not accessible by integration`). 정의는 PR 본문에 그대로 적어 두었으니,
  workflow 파일을 쓸 수 있는 사람이 그대로 붙이면 `web/**` 가 바뀐 PR 에서 자동으로 돈다.

### N6. SSE 스트레스 100회·FD/스레드 누수 측정 — ✅ 완료

- 대상: `db/klaw-serve/src/lib.rs` 테스트, `/proc/self/fd` 측정
- 작업: 연결·강제 종료 100회 뒤 `sse_active == 0`, `opened - closed == 0`,
  FD·스레드 증가 0을 확인하는 `#[ignore]` 스트레스를 둔다(#528 §2A 종료 조건).
- 종료 조건: 스트레스 3회 연속 통과와 FD/스레드 수치 기록.
- 구현 (2026-12-17):
  - `sse_stress_100_connections_return_fd_thread_and_slot_counters_to_zero`
    (`#[ignore]`): SSE 100회 연결 → 초기 `workers_snapshot` 프레임 확인 → 절반은
    `SO_LINGER 0`(RST)로, 절반은 소켓 닫기(FIN)로 강제 종료. 회차마다 슬롯 반납을
    기다리고, 끝나면 FD(`/proc/self/fd`)·스레드(`/proc/self/status` `Threads:`)를
    기준선과 비교한다. 회차 수는 `KLAW_SSE_STRESS_ROUNDS`(기본 100).
  - `#528 §2A` 문서·구현 불일치 정리:
    - 503 본문을 `{"ok":false,"error":"sse_max_clients_reached","max_clients":N}` 로
      바꾸고 `Retry-After: 5` 를 붙였다(이전: `{"error":"sse_max_clients","message":...}`).
    - `KLAW_SSE_KEEPALIVE_SEC`(1..=3600, 기본 15)를 읽어 유휴 `: ping` 주기로 쓴다.
      값이 있으나 범위를 벗어나면 기동 오류다.
    - 200 응답에 `X-Accel-Buffering: no` 를 더했다. `Connection` 은 `close` 를 유지한다
      (§2A 예시는 keep-alive 지만 이 서버는 스트림 종료·셧다운 때 소켓을 닫으므로
      keep-alive 선언은 사실과 다르다).
  - 계약 시험: `sse_stream_matches_528_2a_wire_contract`(200 헤더·503 본문·Retry-After·
    환경변수 해석), `sse_keepalive_interval_comes_from_state`(300ms 주기로 `: ping` 수신).
- 결과 (2026-12-17, release, `--test-threads=1`, 100회 × 3연속, 모두 통과):
  - `fd_before=6 → fd_after=6`, `threads_before=7 → threads_after=7`,
    `sse_active=0`, `sse_opened=101 = sse_closed=101`, `sse_rejected=0`,
    `sse_underflows=0`. (101 = 워밍업 1회 + 스트레스 100회)
  - `BENCH528 {"bench":"sse_stress_100",...}` 한 줄로 같은 값을 남긴다.

### N7. `memmap2` 그래프 백킹 — ✅ 구현 완료(선택 백킹), 기본은 `view` 유지

- 결정: 사용자 승인(2026-12-17). 로드맵의 게이트(`memmap2`)를 통과해 의존성에 넣었다.
- 대상: `rust/klaw-store/src/graph.rs`(`GraphBacking::Mmap`, `KlawGraphView::from_file_mmap`),
  `manifest.rs`(`GraphBackingMode::Mmap`, `open_graph_mmap`), `db/klaw-serve/src/lib.rs`
  (폴백 경로·측정)
- 작업:
  - `GraphBacking::Mmap(Arc<Mmap>)`. 조회 코드는 여전히 `as_bytes()` 슬라이스만 쓰므로
    레이아웃 검증·조회 경로를 그대로 재사용한다.
  - `open_graph_mmap` 은 매핑 뒤 **매핑한 바이트에 그대로 SHA-256 검증**과 매니페스트 개수
    대조를 한다(검증을 건너뛰는 경로 없음). 150MB 를 힙 버퍼로 읽지 않는다.
  - `KLAW_SERVE_GRAPH_BACKING=mmap|view|owned`(기본은 지금까지와 같은 `view`).
    mmap 열기 실패(빈 파일·매핑 불가 파일시스템·손상)는 `owned` 로 폴백하고
    `graph.backing_fallback`·`klaw_serve_graph_backing_fallback{requested="mmap"}` 에 남는다.
  - `Cargo.lock` 에 `memmap2 0.9.12` 고정, `cargo build --offline` 확인.
- 결과 (2026-12-17, N3 측정과 같은 합성 코퍼스 `laws=60,000 / edges=199,999 /
  arts=994,106 / norms=600,000`, `klaw.graph` 20.9MB, release, 새 프로세스, 같은 명령 2회):

  | 측정 | owned | view(힙) | mmap |
  |---|---|---|---|
  | 그래프만 열기 `open` | 93ms → 630ms | 251ms → 645ms | 373ms → 755ms |
  | 그래프만 `VmRSS` | 38.0MB | 25.2MB | 25.3MB |
  | 그래프만 `RssAnon` | 34.3MB | 21.6MB | **0.75MB** |
  | 그래프만 `RssFile` | 3.6MB | 3.6MB | **24.5MB** |
  | 전체 기동 `open` | 9.34s → 12.69s | 6.26s → 13.38s | 10.26s → 12.61s |
  | 전체 기동 `VmRSS` | 146.2MB | 133.8MB | **116.9MB** |
  | 매핑+레이아웃 검증만(해시 제외) | – | 7~19ms(힙 파싱) | **10.8ms** |

  (화살표는 2회 측정. `open` 은 이 환경에서 페이지 캐시·CPU 경합으로 2배까지 흔들린다.)
  - **익명 메모리**: 그래프 몫이 21.6MB → 0.75MB 로 줄고 그만큼이 파일 백킹(회수 가능)으로
    옮겨간다. 총 `VmRSS` 는 그래프만 볼 때 거의 같지만, 메모리 압력에서 커널이 회수할 수 있는
    몫이 커진다(힙 버퍼는 회수 불가).
  - **전체 기동 `VmRSS`**: owned 146.2MB → mmap 116.9MB(**-20.0%**), view 133.8MB → 116.9MB(-12.6%).
  - **콜드 오픈 < 50ms 는 달성하지 못했다.** 매핑+레이아웃 검증은 10.8ms 지만, 기동 경로가
    그래프·규범·역색인 **전체 SHA-256 검증**을 하므로 이 코퍼스에서 8~9초가 걸린다.
    `-40%` 도 스토어 전체 기준으로는 -20% 다(규범 색인 맵·법령 매니페스트·검색 인덱스 몫).
  - 안전성: 잘린 파일·매직 손상·빈 파일은 열 때 거부한다. 세대 파일을 다른 파일로
    **교체(rename)** 해도 이미 열린 매핑은 이전 세대를 그대로 준다(시험으로 고정).
    매핑한 파일을 제자리에서 자르는 것은 저장소 경로에 없고, 그 경우 SIGBUS 가 되므로
    "세대 파일은 불변" 계약을 코드 주석·시험·이 절에 적어 둔다.
- 남은 것:
  1. 기본 백킹을 `view` → `mmap` 으로 올리는 것은 실코퍼스(그래프 149MB) A/B 뒤에 정한다.
     이번 측정은 20.9MB 그래프라 파일 백킹 이득이 작게 나온다.
  2. `<50ms` 목표는 스토어 SHA-256 검증을 세대별 1회로 줄이는 슬라이스(검증 지문)가 있어야
     가능하다. mmap 만으로는 닿지 않는다.

### N8. 의존성 결정 게이트 대기 항목 (사람 승인)

- `memmap2`: ✅ 승인·구현 완료(위 N7). 기본 백킹 전환만 실코퍼스 A/B 뒤에 정한다.
- `zstd`: CAS 아카이브부터 `.tar.zst` 이중 읽기, 그 다음 쓰기 전환.
- `postgres` 네이티브 풀: psql 풀 p95가 5ms 예산을 넘을 때만.
- 각 항목은 `docs/ROADMAP-528.md`의 결정 게이트 형식으로 PR 본문에 적는다.

## Phase 2 (후속 최적화·신기능 로드맵)

N1~N7 1차 완료(2026-12-17) 뒤의 다음 단계다. N1~N7에서 남긴 측정값을 입력으로,
검증·기동·백킹·질의 순서로 배열한다. 새 크레이트는 여전히 N8 결정 게이트(사람 승인)
뒤에만 넣는다.

| 슬라이스 | 목표 | 상태 |
|---|---|---|
| **S1** 세대 검증 지문·콜드 오픈 | 기동마다 아티팩트 전체 SHA-256 재해싱 제거, `mmap` 콜드 오픈 <50ms | ✅ 완료 (2026-12-17) |
| **S2** `mmap` 기본 백킹 전환·실코퍼스 A/B | S1 결과로 N7 남은 항목(기본 백킹 `view` → `mmap`) 결정 | ✅ 완료 (2026-12-17) |
| **S3** `klaw-serve` 부팅·검색/쿼리 최적화 | 남은 기동 비용(법령 매니페스트 JSONL·규범 색인 유도)과 `/v1/laws` 검색 p95 | ✅ 완료 (2026-12-17) |
| **S3-후속 1** `/impact` 폐포 조회 최적화 | 200k 대형에서 폐포 p50 ~350ms — 방문 표시 비트셋·인덱스 순서 수집 | ✅ 완료 (2026-12-17) |
| **S3-후속 2** `/v1/laws` 검색 선형 스캔 제거 | 200k 대형에서 검색 p95 36.9~42.5ms — 새 크레이트 없는 결정적 색인 | ✅ 완료 (2026-12-17) |
| **S3-후속 3** 조문 첫 미스 지연 | `NormStore` 첫 미스(규범 줄 읽기·파싱) | ✅ 완료 (2026-12-17) |
| **S4** `#456` 잔여 기능 | 하이브리드 GPU·원격 배치·Lean 인증서의 남은 항목 | ✅ 점검 완료 — 구현은 대부분 있음, 남은 것은 외부 환경·실데이터·승인 대기 |
| **S5** N4 후속 CI 최적화 | `check` 4단계(Rust 시험) 분할·캐시 10GB 예산 — 워크플로 파일 권한 필요 | 권한 대기 |

### S1. 세대 검증 지문(`verify.v{N}.json`)과 콜드 오픈 — ✅ 완료

- 대상: 새 `rust/klaw-store/src/seal.rs`, `manifest.rs`(`StoreVerifyMode`, `VerifyReport`,
  `open_store_backing_with_verify`), `graph.rs`(얕은 레이아웃 파싱·버퍼 읽기),
  `norms_idx.rs`·`search_idx.rs`·`pack.rs`(헤더 검사), `db/klaw-serve/src/lib.rs`
  (`KLAW_SERVE_VERIFY`, 지표), `scripts/bench_528.sh`
- 문제: N3 후속·N7 측정에서 기동의 8~9초는 스토어 아티팩트 **전체 SHA-256 검증**이
  차지했다(그래프 20.9MB·규범 165.9MB·역색인 83.0MB·규범 색인 8.8MB·법령 매니페스트 11.1MB).
  지문 없이 매 기동 다시 해싱하면 `mmap`의 제로카피 이득도 묻힌다.
- 구현:
  - **세대 검증 지문** `verify.v{N}.json`: 세대 적재(`commit_generation_full`)가 매니페스트를
    쓴 직후 아티팩트별로 (역할·파일명·매니페스트 선언 SHA-256·크기·`dev`·`ino`·`mtime_ns`·
    `ctime_ns`·머리 4KiB 해시·표본 블록 해시)를 묶어 원자적으로 남긴다. 지문은 매니페스트
    파일 바이트의 SHA-256 에 묶여 다른 세대·편집된 매니페스트에 붙여 쓸 수 없다.
  - **`KLAW_SERVE_VERIFY=fast|full`**(기본 `fast`). `fast` 는 지문이 모든 아티팩트에 대해
    맞을 때만 크기·신원·머리/표본 해시를 대조하고, 없거나 하나라도 어긋나면 **반드시 전체
    SHA-256 검증(`full`)으로 되돌아간다.** 전체 검증이 통과하면 지문을 갱신해 다음 기동부터
    빠른 경로를 쓴다. `full` 은 지문이 있어도 매 기동 전체를 다시 해싱한다.
  - **빠른 경로의 도메인 헤더 검증**(지문만으로는 막지 못하는 경우까지): `klaw.graph`
    매직·버전·레이아웃 구조(섹션 경계·길이·오프셋 시작/끝·개수)를 확인하고,
    `norms.v{N}.idx` 는 `KLWN` 헤더의 규범 길이·SHA-256·문서 수를 매니페스트·실제 파일과
    대조하며, `norms_search.v{N}.idx`( `KLWS`)·`units.pack/idx`( `KLWP/KLWI`)도 헤더·길이·
    개수를 확인한다.
  - **mmap 빠른 기동의 읽기 최적화**: 얕은 레이아웃 파싱은 요소별 전수 검증(조문 99만·간선
    20만·오프셋 루프)을 건너뛰고, 법령 테이블(4.26MB)은 mmap 페이지 폴트 대신 `BufReader`
    순차 읽기로 읽는다(같은 파일이 전체 SHA-256 으로 한 번 깊게 검증된 바이트임을 지문이
    고정한 뒤에만 사용). 표본 블록은 머리·가운데·꼬리 3개로 줄이고 머리 버퍼를 재사용한다.
  - **지표**: `/v1/metrics/summary.observability.verify`(`requested`/`effective`/`full_sha256`/
    `seal_note`), `/metrics` 의 `klaw_serve_verify_mode_info{requested,effective}`·
    `klaw_serve_verify_full_sha256`.
- 결과 (2026-12-17, 합성 `laws=60,000 / edges=199,999 / arts=994,106 / norms=600,000`,
  `klaw.graph` 20,873,207B, 규범 165,905,754B, 규범 색인 8,760,064B, 역색인 83,044,338B,
  법령 매니페스트 11,115,000B, release, 새 프로세스, 페이지 캐시 `posix_fadvise(DONTNEED)`):

  | 콜드 오픈 (`open_store_backing_with_verify`) | fast(지문) | full(전체 SHA-256) | fast `VmRSS` (anon/file) |
  |---|---|---|---|
  | `mmap` | **중앙값 37.2ms** (5회 31.7~43.4ms) **<50ms ✓** | 6.8~9.9초(실행 변동 큼, 한가할 때 4.4~5.5초) | **5.0MB** (0.8/4.3) |
  | `view` | 246.8ms (243.9~350.6ms) | 8.6~9.9초 | 25.4MB (21.6/3.8) |
  | `owned` | 289.4ms (98.1~290.9ms) | 6.8~9.1초 | 38.2MB (34.3/3.9) |

  - `view`/`owned` 은 fast 여도 그래프 파일 20.9MB 전체를 읽고(힙 뷰·소유 파싱) 콜드 오픈이
    240~350ms 다. **콜드 오픈 <50ms 는 `mmap`+`fast` 조합에서만 달성**했고, `mmap` fast 의
    지문 대조는 12~13ms, 법령 테이블 버퍼 읽기+얕은 파싱은 19~21ms 였다(같은 프로세스 분해 측정).
    호스트 부하가 높을 때는 단발 측정이 56~239ms 까지 흔들렸다(환경 변동).
  - 전체 `ServeState` 기동(`load_with_serve_options`, 규범 lazy·색인 사용): mmap fast 중앙값
    **360.9ms**(333~633ms), view 555.6ms, owned 635.8ms, full 6.1~9.2초. `VmRSS` 는 mmap fast
    118.3MB(anon 109.3/file 8.9), view 134.4MB, owned 147.1MB. 저장소 열기·검증이 37ms 로
    줄었어도 **전체 기동 50ms 는 아직 아니다** — 남은 비용은 SHA 검증 밖(법령 매니페스트 11.1MB
    JSONL 파싱·BTreeMap, `norms.v1.idx` 8.8MB 디코드, 법령 검색 색인 구축)이다. S3 후보로 남긴다.
  - 동치·거부: 같은 스토어에서 `fast` 와 `full` 상태의 `/v1/pipeline/status`·`/v1/laws`·
    전 법령 `/v1/laws/{id}/articles` 응답이 바이트 단위로 같다. 시험으로 고정한 거부 경로:
    그래프·규범 가운데 바이트(표본 밖) 변조, 매직 손상, 규범 파일 절단, 같은 크기의 다른
    규범 내용, 매니페스트 변조, 다른 세대 지문, `norms.idx` 매직 손상·다른 세대 색인 바꿔치기,
    지문 누락 시 전체 검증 폴백·지문 갱신, `full` 강제 모드. 어느 경우도 손상·절단·타 세대
    파일이 조용히 통과하지 않는다.
  - 시험: `klaw-store` 42개, `klaw-serve` 41개, `klaw-query` 통과(`cargo test`).
- 남은 것 → Phase 2 S2/S3: 기본 백킹을 `mmap` 으로 올리는 결정(S2), `ServeState` 기동의
  남은 300ms 대(S3).

### S2. `mmap` 기본 백킹 전환과 실코퍼스 A/B — ✅ 완료

- 대상: `db/klaw-serve/src/lib.rs`(`resolve_backing_env` 기본값, 지표·문서), 시험
  (`graph_backing_env_value_and_fallback_switch_are_recorded_honestly`,
  `plane1_endpoints_are_byte_identical_between_owned_and_view_backing`,
  `s2_bench_*`), `scripts/bench_528.sh`
- 구현:
  - `KLAW_SERVE_GRAPH_BACKING` 미설정·빈 값·`auto` 의 기본을 `view` → **`mmap`** 으로 올렸다.
    (기존 `view` 는 명시하면 그대로 쓸 수 있다.)
    `view`·`owned` 는 명시적으로 고를 수 있고, **mmap 열기·매핑이 실패하면 종전대로 `owned` 로
    폴백**한다(폴백 사유는 `graph.backing_fallback`·`klaw_serve_graph_backing_fallback`·
    기동 로그에 남는다). 알 수 없는 값은 여전히 기동 오류다.
  - `graph.requested_backing` 은 `mmap`, 실제 백킹 종류(`graph.backing`·`klaw_serve_graph_backing_info{kind}`)는
    제로카피 뷰(`view`)를 가리킨다(S1 지표 의미 유지). `backing_detail()` 이 `mmap`/`heap`/`heap_owned` 를 구분한다.
  - 동치 시험을 백킹 3종(owned/view/mmap) 비교로 넓혔다: 소형 픽스처·합성 40법령 두 스토어 × Plane 2 유무 ×
    모든 엔드포인트(검색·버전·조문·영향·최단경로·오류 응답·메트릭/Prometheus) 바이트 동일.
- 결과 (2026-12-17, **대형 합성** `laws=200,000 / edges=2,999,981 / arts=5,900,843`,
  `klaw.graph` 149,748,673B — `#456` 실코퍼스 규모의 대형 벤치, 규범 없음, release, 새 프로세스,
  측정 전 스토어 전체 파일 페이지 캐시 `posix_fadvise(DONTNEED)`, 같은 명령 2회):

  | 백킹 | 기동(`load_with_serve_options`, fast) | 기동 `VmRSS` (anon/file) | 파생 구축(첫 사용) | 파생 후 `VmRSS` |
  |---|---|---|---|---|
  | `mmap` (기본) | **46.7ms / 65.8ms** | **6.1~6.2MB** (1.9/4.2~4.3) | 674~729ms | 321.8MB (303.1/18.8) |
  | `view` | 1,403ms / 1,300ms | 155.3~155.5MB (151.6/3.6~3.9) | 1,074~1,221ms | 456.8MB (452.8/4.1) |
  | `owned` | 1,793~2,129ms | 204.5MB (200.7/3.8) | 863~938ms | 505.9MB (501.9/4.0) |

  - `mmap` 콜드 기동이 view 대비 **약 20배(1.30~1.40초 → 46.7~65.8ms)**, 기동 RSS **-96%**(155MB → 6.1MB)다.
    파생 상태(매니페스트 맵·검색 색인)까지 만든 뒤에도 322MB 로 view(457MB)·owned(506MB)보다 작다.
  - 동치: 백킹 3종에 같은 36개 질의(버전·조문·영향·최단경로·검색 4종)를 4바퀴 돌린 응답 체크섬이
    셋 다 `6370612205793543618` 로 같다.
  - 주요 쿼리 p50/p95 (mmap / view / owned, run1·run2 범위): 법령 버전 mmap 23~25µs·63~103µs, view 22~30·76~92µs,
    owned 26~27·29µs. 조문 mmap 42~55µs·2.0~5.4ms, view 26~30·77~82µs, owned 26~27·29~30µs — mmap 은 조문
    표의 필요한 페이지를 그때그때 폴트해 첫 조회가 느리지만 반복 조회는 수십 µs 다. 최단경로 30.8~32.5ms·45.8~48.9ms,
    `/v1/laws` 검색 1.75~2.35ms·36.9~42.5ms, `/impact` 336~354ms·350~417ms 는 백킹 3종이 사실상 같다
    (그래프 순회·정렬이 지배한다 — 다음 슬라이스 후보).
- 결정: 대형 벤치에서 `mmap` 이 기동 시간·RSS 모두 뚜렷하게 우세해 기본값을 `mmap` 으로 올렸다.
  실코퍼스(`#456`) 원본 데이터는 이 환경에 없어 같은 규모·형태의 대형 합성 스토어로 A/B 했다.

### S3. `klaw-serve` 부팅 경로·검색/쿼리 최적화 — ✅ 완료

- 대상: `rust/klaw-store/src/norms_idx.rs`(`NormIndexMap`·`open_shallow`),
  `rust/klaw-store/src/norms.rs`(`NormIndexBacking::Mapped`, `open_indexed_shallow`),
  `rust/klaw-store/src/graph.rs`(`GraphStore::law_id`), `db/klaw-serve/src/lib.rs`
  (`LawDerived`, `ServeState::law_derived`, `spawn_warm_law_derived`),
  `db/klaw-serve/src/main.rs`(기동 직후 백그라운드 워밍), `scripts/bench_528.sh`
- 프로파일링 (S1 코드, 60k/200k/600k 합성, mmap+fast, 웜, 3회 범위):
  `load_with_serve_options` 300.5~359.7ms(중앙값 332.9ms) = 법령 매니페스트 JSONL 파싱 51.9~77.9ms +
  `manifest_by_id`·`bare_to_law_id` BTreeMap 62.9~72.8ms + `norms.v1.idx` 디코드 36.7~55.9ms +
  법령 검색 색인 구축 126.6~137.8ms + 스토어 열기/지문 8.1~39.3ms.
- 구현:
  - **지연 파생 상태**: `manifest_by_id`·`bare_to_law_id`·`law_search_index` 를 `ServeState` 의
    `OnceLock<Result<LawDerived, String>>` 로 옮겨 첫 사용 때 한 번만 만든다. 서버(`main`)는 기동 직후
    `spawn_warm_law_derived` 로 백그라운드에서 미리 만든다. 그래프에 그대로 있는 law_id 의 조문·영향·최단경로
    조회는 파생 상태를 깨우지 않는다. 파생 구축 실패(매니페스트 JSONL 파싱 불가·파일 누락)는 숨기지 않고
    `law_derived_error` 500 으로 낸다(빈 목록·404 로 위장하지 않는다).
  - **`norms.v{N}.idx` 제로카피 매핑**: `NormIndexMap` 이 파일을 매핑한 채 `law_id` 이분 탐색과 스팬 읽기를
    한다(`BTreeMap<String, Vec<(u64,u32)>>` 디코드 제거, `.idx` 8.8MB→힙 ~6MB·디코드 ~40ms 제거).
    빠른 경로에서는 `NormIndexMap::open_shallow` 로 헤더·경계만 보고 기동 때 파일 전체를 페이지 폴트하지 않는다
    (전체 검증은 이미 `NormIndex::open` 으로 구조를 확인했고 빠른 검증은 세대 지문으로 바이트를 고정한다).
    조회가 읽은 항목은 경계·UTF-8·범위를 확인하고 어긋나면 오류다.
  - **검색 색인 구축 최적화**: 매니페스트 키와 그래프 법령이 둘 다 `law_id` 오름차순인 점을 이용해 두 정렬을
    한 번에 훑는다(법령당 이분 탐색 ~16회 문자열 비교 제거, `GraphStore::law_id` 추가). `normalize_date_str`
    빠른 경로(YYYY-MM-DD·YYYYMMDD). `LawSearchEntry` 에 `PartialEq` 추가(동치 시험용).
- 결과 (2026-12-17, S1 과 같은 합성 `laws=60,000 / edges=199,999 / arts=994,106 / norms=600,000`,
  `klaw.graph` 20.9MB·규범 색인 8.76MB, release, 새 프로세스, 측정 전 스토어 전체 파일 페이지 캐시 비움, 3회):

  | 측정 | S1 (전) | S3 (후) |
  |---|---|---|
  | 기동 `load_with_serve_options` (콜드) | 360.9ms(중앙값) | **33.3~35.3ms** (중앙값 35.0ms) **<50ms ✓** |
  | 기동 (웜, 새 프로세스) | 300.5~359.7ms (중앙값 332.9ms) | **7.5~10.3ms** (중앙값 8.3ms) |
  | 기동 `VmRSS` (파생 전) | 118.3MB (anon 109.3 / file 8.9) | **5.0~5.2MB** (anon 0.8 / file 4.2~4.4) |
  | 첫 사용 파생 구축 (매니페스트 맵+검색 색인) | (기동 안에 포함) | 215~328ms (중앙값 251ms) |
  | 파생 후 `VmRSS` | 118.3MB | 99.9~100.0MB (anon 91 / file 8) |
  | 참고: 같은 조건의 `open_store_backing_with_verify`만 | 37.2ms(S1 보고) | 34.7ms(중앙값, 7회 31.2~47.9ms) |

  - 동치: 합쳐 훑는 검색 색인이 참조 구현(법령별 별칭 해석+이분 탐색)과 같다(대체 행·그래프에 없는 법령·
    약칭으로 풀리는 키·대문자 이름 포함). 지연 파생 결과가 종전 계산과 같은 맵·색인을 주고, 동시 첫 호출
    8스레드에도 한 번만 만들어진다. 백킹 3종 응답 바이트 동일 시험 유지.
  - 거부: 매니페스트 JSONL 손상·파일 누락 시 `/v1/laws`·`/v1/laws/{id}` 가 500 `law_derived_error`
    (다른 엔드포인트는 정상). `NormIndexMap` 이 매직·버전·잘림·크기 불일치·`law_id` 오름차순·스팬 연속·
    길이 0·규범 길이 초과를 거부하고, `NormStore::open_indexed` 는 손상 색인을 스캔으로 되돌리며 사유를 남긴다.
    빠른 검증(`fast`)의 손상 거부 시험(그래프·규범·`norms.idx` 변조) 그대로 통과.
  - 검색·조회 프로파일 (S3 벤치, 60k/600k, 파생 워밍 후 7바퀴, p50/p95): 법령 버전 11~12µs/16~18µs,
    조문 캐시 적중 19~21µs/24~27µs(첫 미스 법령당 ~0.04~12.5ms), 최단경로 143~153µs/246~261µs,
    `/v1/laws` 검색 578~587µs/5.1~5.7ms, `/impact` 25.0~25.6ms/26.8~29.4ms. 200k 대형(규범 없음)에서는
    `/v1/laws` 검색 p50 1.75~2.35ms·p95 36.9~42.5ms, `/impact` p50 ~340~354ms·p95 ~350~417ms.
    규범 캐시는 8법령 조회 뒤 8법령/14KB(기본 상한 512법령/64MB).
  - 시험: `klaw-store` 44개, `klaw-serve` 44개 통과(`cargo test --release`).

### S3-후속 1. `/impact` 폐포 조회 최적화 — ✅ 완료

- 대상: `db/klaw-serve/src/lib.rs`(`plane1_impact_closure` → `plane1_impact_closure_in`,
  `plane1_impact_closure_resolved`), `rust/klaw-store/src/graph.rs`(`GraphStore::for_each_in_source`)
- 문제(S3 보고): 200k 대형 코퍼스에서 `/impact` 가 p50 ~340~354ms·p95 ~350~417ms 로 기동 비용보다 컸다.
  구현은 역방향 BFS 의 방문 표시를 `BTreeSet<u32>` 로 두고(간선 3M 건마다 나무 탐색·캐시 미스),
  끝에서 법령 노드를 다시 파싱해 `String` 을 모은 뒤 `O(n log n)` 문자열 정렬을 했다.
  실측으로 역방향 폐포가 **전 법령(200,000)** 에 닿는 그래프라 위 비용이 전부 드러났다.
- 구현:
  - 방문 표시를 비트셋(`Vec<u64>`)으로 바꿔 간선당 비용을 나무 탐색에서 비트 연산으로 내렸다.
  - 역방향 간선은 백킹 분기를 루프 밖으로 뺀 `GraphStore::for_each_in_source` 로 CSR/CSC 슬라이스를
    직접 순회한다(소유 그래프는 `rev_sources` 슬라이스, 뷰는 매핑 바이트의 `chunks_exact(4)`).
    `in_sources` 순회자와 순서·값이 같다.
  - 법령 테이블이 `law_id` 오름차순이라는 레이아웃 불변식(`KlawGraph::build` 정렬,
    `validate_invariants`, 뷰 `GraphLayout::parse` 의 "법령이 law_id 오름차순이 아니거나 중복" 거부)에
    기대어 **노드 인덱스 오름차순으로 `law_id` 를 모은다** → 문자열 정렬 제거.
  - 핸들러가 이미 해석한 `law_id` 를 폐포 계산에 그대로 넘겨 `resolve_plane1_law_id` 이분 탐색 중복을 없앴다
    (해석 실패 시 응답은 종전과 같이 원문 법령 id 한 건).
- 결과 (2026-12-17, S3 과 같은 합성 코퍼스, release, `s3_bench` 같은 명령·같은 스토어, 새 프로세스,
  파생 워밍 후 7바퀴, p50/p95, 괄호는 2회 측정 범위):

  | 코퍼스 | `/impact` 전 | `/impact` 후 |
  |---|---|---|
  | 60k (`edges=199,999`, `norms=600,000`) | 25,854µs / 28,430µs | **4,960~5,168µs / 5,691~6,070µs** (약 5배) |
  | 200k (`edges=2,999,981`, 규범 없음) | 356,926µs / 371,127µs | **39,976~49,595µs / 43,597~55,180µs** (약 7~9배) |

  - 남은 시간의 내역(200k, `s3_f1_bench` 분해, 폐포 8대상 × 5바퀴 p50):
    폐포 계산 **32~34ms**(그중 역간선 3M 건 순회 ~26ms), 법령 id 200k 개 `String` 생성 **6.0ms**,
    응답 직렬화 **1.9~3.2ms**(본문 2.60MB). 즉 남은 값은 전 법령에 닿는 폐포를 3M 간선으로
    확인하고 200k id 를 응답으로 만드는 몫이고, 나무 탐색·문자열 정렬은 사라졌다.
    (`KLAW_BENCH_STORE_DIR=<s3_bench 스토어> cargo test --release --manifest-path db/klaw-serve/Cargo.toml
    s3_f1_bench -- --ignored --nocapture --test-threads=1`)
  - 시작 수치: 같은 스토어에서 이 PR 이전 커밋(`a34a446`)으로 같은 `s3_bench` 명령을 돌려 잰 값이다.
  - 동치: 무작위 그래프 6종(법령 1~200, 자기고리·순환·같은 (원천,대상) 다른 종류 간선·외부 센티넬 포함)의
    **모든 법령 × 백킹 3종(`owned`/`view`/`mmap`)** 에서 새 구현과 종전 구현(참조 구현으로 남긴
    `plane1_impact_closure_reference`)의 목록이 순서까지 같다(1,185회 비교). 없는 법령은 종전과 같이
    원문 id 한 건. 합성 스토어(법령 400·간선 2,500)를 세 백킹으로 띄워 1,200회 `/impact` 응답이
    참조 구현과 같고 **세 백킹의 응답 본문 바이트가 서로 같다**. 외부 센티넬은 폐포에 들어오지 않는다.
  - 시험: `klaw-store` 44개, `klaw-serve` 46개 통과(`cargo test --release`).
  - 다음 슬라이스 후보: (1) `/v1/laws` 검색 — 색인이 선형 스캔이라 200k 에서 p95 37~42ms(부분열 색인/사전
    인덱스), (2) 조문 첫 미스 지연(규범 줄 읽기+파싱).

### S3-후속 2. `/v1/laws` 검색 선형 스캔 제거(트라이그램 역색인·종류 목록) — ✅ 완료

- 대상: `db/klaw-serve/src/lib.rs`(`LawSearchTrigramIndex`, `LawKindIndex`, `search_law_entries`,
  `law_search_entry_matches`, `LawDerived`)
- 문제(S3 보고): `/v1/laws` 검색이 색인 항목 전체(200k)를 선형 스캔하며 항목당 네 필드에
  `contains` 를 걸었다. 상한(최대 200)을 채우지 못하는 질의 — 예를 들어 법령 번호와 같이 매치가
  한두 건인 질의 — 는 끝까지 스캔해야 해서 p95 가 30ms 대였다.
- 구현(새 크레이트 없음, 결정적):
  - **3바이트 트라이그램 역색인**(`LawSearchTrigramIndex`): 파생 상태 구축 때 색인 항목의 네 필드
    (`name`·`law_id`·`level`·`kind` 의 소문자) 바이트에서 트라이그램을 모아 (키, 항목 번호) 쌍을
    정수 정렬하고, 키별 게시 목록(항목 번호 오름차순)과 `keys`/`starts` 로 압축한다.
  - **질의 처리**: 질의가 3바이트 이상이면 그 트라이그램들의 게시 목록 중 **가장 짧은 것**만 훑고
    같은 판정 함수(`law_search_entry_matches`)로 확인한다. 부분열로 매칭되면 질의의 모든
    트라이그램이 그 항목에 존재하므로 결과 집합이 같고, 게시 목록이 항목 번호 오름차순이라
    **결과 순서·상한 처리도 종전과 같다**. 2바이트 이하 질의는 이 색인으로 좁힐 수 없어
    종전 선형 스캔으로 되돌아간다.
  - **종류 목록**(`LawKindIndex`): `kind` 필터는 동등 비교라 소문자 종류별 항목 목록을 따로 둔다.
    트라이그램 후보보다 이 목록이 짧으면 이쪽을 훑어, 종류 값이 코퍼스에 없거나 질의가 짧은
    경우에도 전 항목을 스캔하지 않는다(둘 다 결과의 상위집합이라 어느 쪽을 훑어도 결과가 같다).
  - 두 색인 모두 `LawDerived`(지연 파생)에 들어가 기동 경로는 그대로다. 종전 구현은
    `search_law_entries_scan_reference` 로 남겨 동치 시험 기준으로 쓴다.
- 결과 (2026-12-17, S3 과 같은 합성 코퍼스, release, `s3_bench` 같은 명령·같은 스토어, 새 프로세스,
  파생 워밍 후 7바퀴 p50/p95, `s3_f2_bench` 는 같은 스토어에서 5바퀴):

  | 코퍼스 | `/v1/laws` 검색 전 | `/v1/laws` 검색 후 |
  |---|---|---|
  | 60k | 605~534µs / 5,661~5,492µs | **18~19µs / 54~60µs** |
  | 200k | 1,668~1,845µs / 21,966~22,986µs | **14µs / 287~527µs** |

  - 같은 스토어에서 종전 선형 스캔(참조 구현)과 나란히 잰 값(200k, 5바퀴 p50/p95):
    선형 스캔 **1,723µs / 23.7ms** vs 역색인 **3µs / 149µs**. 60k: 340µs / 5.23ms vs 8µs / 22µs.
    질의별 p50(200k): `q=합성법&kind=법률` 7µs(종류 목록), `q=000123` 205µs(후보 1,100여 건 확인),
    `q=law` 13µs, 빈 질의 8µs.
  - 파생 구축 비용(200k): 트라이그램 **223ms** + 종류 목록 **33ms**. 파생 전체는 0.87~1.02초 →
    1.05~1.39초. 60k 는 트라이그램 59ms + 종류 8ms(파생 219~250ms → 275~311ms).
  - 파생 후 `VmRSS`(200k): 322.1MB → **350.3MB(+28.2MB, +8.8%)** — 게시 목록 5.25M×4B = 21MB,
    종류 목록 0.8MB, 나머지는 `keys`/`starts`·임시 정렬 버퍼. 60k: 99.9MB → 110.4MB(+10.5MB).
    합성 이름이 `합성법 {i}` 로 획일적이라 트라이그램 키가 1,164개뿐이다. 실코퍼스처럼 이름이
    다양한 코퍼스에서는 키 수(키당 8B)가 늘어 이보다 커질 수 있다.
  - 동치: 색인 항목 픽스처(한글·ASCII 대소문자·숫자·2바이트 문자·짧은 필드)에 질의 35종
    (빈 질의·1/2/3바이트·긴 질의·공백·없는 트라이그램) × 종류 8종 × 상한 6종 = 1,680회에서
    역색인 결과가 참조 구현과 순서까지 같다. 합성 스토어(법령 300)를 세 백킹으로 띄워
    816회 `/v1/laws` 응답 본문이 참조 직렬화와 **바이트 단위로 같고**, 세 백킹 본문도 서로 같다.
    500 `law_derived_error` 계약은 기존 시험(매니페스트 손상·누락)이 그대로 덮는다.
  - 잡은 결함: 종류 목록의 구간 시작을 잘못 적어(이전 그룹 시작을 기록) 종류 필터 질의가 빈 목록을
    보았다. 동치 시험이 즉시 잡았다.
  - 시험: `klaw-serve` 48개 통과(`cargo test --release`).
  - 다음 슬라이스 후보: 조문 첫 미스 지연(규범 줄 읽기·파싱).

### S3-후속 3. 조문 첫 미스 지연 프로파일링·규범 페이지 프리페치 — ✅ 완료(기본 꺼짐)

- 대상: `rust/klaw-store/src/norms.rs`(`NormStore::prefetch_pages`), `db/klaw-serve/src/lib.rs`
  (`KLAW_SERVE_NORMS_PREFETCH`, `prefetch_norms`/`spawn_prefetch_norms`, 지표), `src/main.rs`
- 프로파일 (2026-12-17, 합성 60k 코퍼스 `norms=600,000`·규범 파일 165.9MB, 규범 캐시 상한 1로
  강제 미스, release, `s3_f3_bench`):
  - 조문 첫 미스(페이지 캐시 비우고 `/v1/laws/{id}/articles`): p50 **5.2~6.7ms**, p95 11.1~11.9ms.
  - 같은 법령 재미스(페이지 캐시 따뜻함, 읽기+JSON 파싱): p50 **10µs**, p95 14~16µs.
  - 규범 캐시 적중 상태의 조문 조립+직렬화: p50 **9µs**.
  → **첫 미스의 99.8%가 파일 페이지 미스(디스크 대기)이고 JSON 파싱·조립은 ~19µs**다.
  파싱 쪽을 다듬는 최적화는 이 값을 움직이지 못한다.
- 그래서 읽기 자체를 줄이는 선택지(기동 프리페치)를 구현해 측정했다.

  | 코퍼스(규범 파일) | 프리페치 전 첫 미스 p50/p95 | 프리페치 비용 | 프리페치 후 p50/p95 |
  |---|---|---|---|
  | 13.7MB (5k 법령·50k 규범) | 0.75~1.83ms / 1.14~3.10ms | 18~20ms | **23~26µs / 51~78µs** |
  | 165.9MB (60k 법령·600k 규범) | 0.78~5.22ms / 0.88~11.06ms | 1.92~2.53s | 0.65~7.96ms / 0.76~14.03ms (이득 없음·불규칙) |

  - 파일이 페이지 캐시에 남으면(13.7MB) 첫 미스가 거의 사라진다(20~70배). 남지 못하는 크기(165.9MB)에서는
    2초를 쓰고도 이득이 없거나 첫 미스가 더 느려졌다 — 순차로 읽은 166MB가 이 환경의 파일 캐시에
    유지되지 않고, 바로 다음 임의 읽기가 다시 디스크를 기다린다. 같은 파일을 직접 잰 별도 확인에서도
    전체 읽기 직후 처음 만지는 임의 위치의 절반 정도만 캐시에서 나왔다.
  - 그래서 **기본은 꺼 둔다**(환경변수 미설정 = `off`). 페이지 캐시에 규범 파일이 남는
    환경(작은 코퍼스·충분한 메모리)에서 `on` 으로 켜면 첫 미스를 없앨 수 있다. 상태는
    `/v1/metrics/summary` 의 `norms.prefetch`(`off`|`requested`|`warm <bytes>B`|`failed: …`)와
    `/metrics` 의 `klaw_serve_norms_prefetch_info{state="..."}` 가 실제 값을 가리킨다.
  - 프리페치는 파일을 재사용 버퍼로 읽어 그대로 버리므로 프로세스 RSS 가 늘지 않고, 파일 내용·색인을
    바꾸지 않아 응답이 바뀌지 않는다(동치 시험). 실패는 무성 통과 없이 상태·로그에 남는다.
- 동치: 같은 스토어에서 프리페치 전/후 모든 법령의 `/v1/laws/{id}/articles` 본문이 바이트 단위로
  같고, 끄기 스위치·`eager` 모드(이미 전량 상주 → 요청되지 않음)·환경변수 해석을 함께 시험했다.
  프리페치 상태가 지표(`norms.prefetch`·`klaw_serve_norms_prefetch_info`)에 그대로 나온다.
- 시험: `klaw-store` 44개, `klaw-serve` 49개 통과(`cargo test --release`).
- 남은 개선 후보: 이 첫 미스를 근본적으로 줄이려면 규범 줄에서 쓰지 않는 필드(`norm_key` 64자·
  `law_name`·`subj`/`act`/`mod`)를 뺀 **조문 텍스트 전용 세대 아티팩트**가 필요하다. 파일 크기를
  절반 가까이 줄여 같은 디스크에서 첫 미스도 줄지만, 포맷·매니페스트·검증 계약이 바뀌므로 별도 슬라이스다.

### S4. `#456` 잔여 기능 점검 — ✅ 점검 완료(남은 트랙은 외부 환경·데이터·사람 승인 대기)

`#456` 본문의 트랙 표(`DB-V1/2`, `GPU-A`~`GPU-F`)와 이 브랜치의 실제 구현을 2026-12-17 에 마주 보아
정리했다. 이슈 체크리스트는 대부분 `[ ]` 로 남아 있지만, 코드·시험은 이미 들어와 있는 것이 많다.

| 트랙 | 이 브랜치 상태 | 지금 전진 가능? |
|---|---|---|
| `DB-V1` G1 8종 변이 0-Diff 독립 재현·증분 배수 리포트 | **재현·계측 완료** — 아래 | 배수 게이트 판정은 실코퍼스 측정 필요 |
| `DB-V2` PG17 실서버 적재·`btree_gist`·WAL | 코드는 `db/klaw-db-load` 에 있음 | ✗ PG17 실서버(외부 환경) 필요 |
| `GPU-A` `compute_tags` DFA·6구간 계측 | 구현·시험 있음(`ksem-front/src/grammar.rs` `compute_tags_dfa_matches_legacy_regex_zero_diff`, 50만 어절 속도 비교 포함) | — |
| `GPU-B` `rust/klaw-gpu` 길이 버킷 Earley·CYK | 구현·동등 시험 있음(`klaw-gpu/tests/parity.rs`) | 게이트의 **10만 문장 실코퍼스** Dag 일치 확인은 실데이터 필요 |
| `GPU-C` 64원자 비트벡터 규범 SAT·반박 인증서 | 구현·CPU 폴백 동등 시험 있음(`klaw-gpu/tests/norm_sat_parity.rs`) | — |
| `GPU-D` `ResolutionCert.lean` 증명·`Refs` 정리 | `lean/KLawC/Theories/ResolutionCert.lean` 있음 | ✗ `lake_gate.sh --replay KLawC` 전체 Lean 빌드는 **사람 승인**(Core/Theories 수정 규칙)과 메모리(Lean 빌드 피크) 필요 |
| `GPU-E` `ops/remote` GPU 배치 오프로딩 | 구현·통합 시험 있음(`ops/remote/tests/remote_worker.rs` `test_456_gpu_e_offload_busy_vram_gate_1pct_audit_and_deadline_fallback`) | — |
| `GPU-F` `klaw-build --gpu off\|local\|remote\|auto` | 구현 있음(`rust/klaw-build/src/main.rs` 인자·`ensure_klaw_gpu_bin`·`run_with_gpu`) | 통합 검증은 A~E 실코퍼스 측정 필요 |

- **DB-V1 독립 재현 (2026-12-17, 별도 합성 환경)**:
  `cargo run --release --manifest-path rust/klaw-g1-gate/Cargo.toml -- --work-dir <DIR> --json` 으로 8종 비국소 변이
  시나리오를 돌려 **passed 8/8 · all_zero_diff true · 비교 파일 120개**를 얻었다. 영속 증분 캐시 실행과
  클린 비캐시 실행의 산출물 바이트가 전 시나리오에서 같다.
- **증분 배수 리포트 (2026-12-17 추가)**: `klaw-g1-gate`가 시나리오별
  `incremental_elapsed_us`·`clean_elapsed_us`·`speedup_milli`(배수×1000)와 전체 합·
  `overall_speedup_milli`를 JSON·텍스트로 낸다. 예열 시간은 제외하고, 다중 샤드(S8)는
  샤드별 시간 합으로 낸다. 합성 소형 코퍼스(release) 실측은 전체 **0.723배**
  (증분 18,149µs / 클린 13,123µs, 시나리오별 0.419~1.006배)로, 법령 4건 규모에서는
  캐시 파일 입출력이 지배해 증분이 오히려 느리다. 따라서 이 수치는 계측기가 동작한다는
  증거일 뿐, 게이트 기준(1법령 수정 10배·`$out` 삭제 재실행 5배)의 통과 판정이 아니다.
  판정은 실코퍼스 규모 측정으로만 한다. 측정 자체도 예열 → 증분 → 클린 순서의
  단일 표본이라 클린이 페이지 캐시 이득을 볼 수 있고 지터가 그대로 배수가 되므로,
  실코퍼스 판정 전에는 순서 교차·반복 측정의 중앙값으로 다시 재야 한다.
- **결론**: 새 의존성·외부 실데이터 없이 이 브랜치에서 바로 진전시킬 구현 항목은 없다. 남은 것은
  (1) PG17 실서버(DB-V2), (2) 실코퍼스 데이터(GPU-B·F 게이트와 DB-V1 배수 판정),
  (3) 사람 승인 + 대형 Lean 빌드(GPU-D)다. 셋 모두 이 로드맵의 작업대(새 크레이트 금지·오프라인 게이트) 밖이다.

### S5. N4 후속 CI 최적화 — 워크플로 권한 대기

- N4 제안: `check` 4단계 Rust 빌드·시험(중앙값 268s) 분할, PR 갈래 캐시 저장 억제·
  기본 갈래 웜 캐시로 10GB 예산 안에 유지. `.github/workflows/*` 수정 권한이 있어야 붙일 수
  있어 이 로드맵에서는 정의만 남긴다(결정: 워크플로 파일을 쓸 수 있는 사람의 몫).

## 순서와 의존성

1. N1 ✅ → N2 ✅ → N3 ✅ : 같은 파일을 만지므로
   순서대로 하고, 각 슬라이스 뒤에 측정을 남긴다.
2. N4·N5·N6은 서로 독립이라 언제든 병렬로 할 수 있다.
3. N7 ✅ (사용자 승인 → 구현). 기본 백킹 전환은 실코퍼스 A/B 뒤에 정하고,
   나머지 의존성 게이트(N8)는 그대로 사람 승인을 기다린다.
4. Phase 2: S1 ✅ → S2 ✅(기본 백킹 mmap) → S3 ✅(지연 파생·매핑 색인) → S3-후속 1 ✅(/impact 폐포)
   → S3-후속 2 ✅(/v1/laws 검색 역색인) → S3-후속 3 ✅(조문 첫 미스·프리페치) → S4 ✅ 점검(남은 트랙은 외부 환경·승인 대기).
   S5 는 워크플로 권한 대기.

## 침묵 버그 주의 지점

- 최단경로 동치: 같은 홉에서 여러 원천이 있을 때 **법령 id 사전순**으로 방문하는
  규칙과, 한 원천이 여러 대상과 연결될 때 **가장 작은 대상 id**를 부모로 고르는
  규칙을 그대로 유지해야 한다. 인덱스 순서가 law_id 순서라는 불변식에 기댄다.
- 외부 센티넬 인덱스는 법령 노드가 아니므로 BFS 방문 대상이 아니다.
- 뷰 백킹 전환에서 `laws`/`arts`/`ext_sentinels` 개수 검증을 건너뛰면 매니페스트와
  다른 세대를 서빙할 수 있다.
- 지연 적재에서 세대 교체 시 캐시된 노름이 이전 세대 값을 돌려주는 경로.
- 폴백 스위치가 실제로는 항상 owned로 떨어지는데 지표만 view로 보이는 경로.
- S1 빠른 검증: 지문(`verify.v{N}.json`)이 없거나 하나라도 어긋나면 **반드시** 전체
  SHA-256 검증으로 되돌아가야 한다. 지문 대조의 오류를 성공으로 취급하거나, 지문이 맞을
  때만 쓰는 얕은 그래프 파싱·헤더 검사를 건너뛰면 손상·타 세대 파일이 조용히 통과한다.
- S3 지연 파생: `law_derived()` 실패를 빈 맵·빈 검색 색인으로 숨기면 `/v1/laws` 가 200 빈 목록이 된다.
  실패는 500 `law_derived_error` 로 내야 한다. `build_law_derived` 의 매니페스트 파일 누락 검사도
  (`load_jsonl_vec` 은 없는 파일을 빈 벡터로 준다) 빠지면 안 된다.
- S3-후속 1 영향 폐포: 결과 정렬을 **법령 인덱스 오름차순 = `law_id` 오름차순** 불변식에 기대므로,
  법령 테이블이 정렬돼 있지 않은 그래프를 만들 수 있게 되면(새 포맷·수동 구성) 폐포 순서가 틀어진다.
  새 적재 경로를 만들 때 이 검증(`validate_invariants` 의 인접 쌍 비교·뷰 `GraphLayout::parse`)을
  건너뛰지 않는다. 방문 표시 비트셋은 법령 인덱스만 담으므로 **외부 센티넬은 여전히 방문 대상이 아니다**
  (`src < laws_len` 조건을 없애면 센티넬 인덱스가 법령으로 둔갑한다).
- S3-후속 3 규범 프리페치: 이 기능은 **읽기 힌트·페이지 캐시 워밍**일 뿐이라 응답·색인·캐시된
  규범 값을 바꾸면 안 된다. 프리페치 실패를 성공으로 덮으면 지표가 `warm` 인데 실제로는 디스크를
  기다리는 상태가 된다(상태 문자열 `failed: …` 로 드러낸다). `eager` 모드에서 요청되면 파일을
  두 번 읽는다(이미 전량 상주) — 모드 확인을 빼지 않는다.
- S3-후속 2 법령 검색: 트라이그램 역색인은 질의가 3바이트 이상일 때만 쓴다. 2바이트 이하(빈 질의 포함)를
  역색인 경로로 보내면 후보를 못 줄이거나 빈 결과가 된다(짧은 질의는 선형 스캔이 맞다).
  종류 목록(`LawKindIndex`)은 **동등 비교 필터**만 담당한다 — 종류 값을 부분열로 매칭하는 질의는
  트라이그램 경로가 맞고, 두 목록 중 짧은 쪽을 훑을 때도 판정은 반드시
  `law_search_entry_matches` 하나로 한다(다른 판정을 쓰면 결과가 갈린다).
  `starts` 의 마지막 센티널(`postings.len()`)을 빼면 마지막 키의 구간이 잘린다.
- S3 `NormIndexMap::open_shallow` 는 스토어 검증(`open_store_backing_with_verify`) 뒤에만 쓴다.
  검증 없이 얕게 열면 `law_id` 오름차순·스팬 연속이 깨진 손상 색인이 그대로 매핑되어 잘못된 결과를 줄 수 있다.
  얕은 열기는 조회 항목의 경계·범위만 확인한다.
  `ctime`/`mtime`/`ino` 가 파일 시스템 해상도로 같아 보이는 경우를 대비해 머리·가운데·꼬리
  표본 해시를 함께 본다.

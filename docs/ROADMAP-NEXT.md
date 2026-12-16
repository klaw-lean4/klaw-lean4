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
| Phase 5B `klaw-serve` 실연결·기동 RSS | 미착수 | `ServeState`는 아직 소유 `KlawGraph` |
| Phase 5C 압축 천장·포맷 방어 | 완료(측정·거부 경로), v2 쓰기 전환은 의존성 게이트 대기 | PR #572 |
| Phase 5D psql 풀 강화 | 완료(사전 기동·데드라인·세션 초기화·지표) | PR #572 |
| Phase 5E 통합 검증·관측 | 1차 완료(SSE 상한/누수, claim·result 회계, 5B/5C/5D 지표) | PR #574 |
| Phase 5E 남은 항목 | CI 웜 캐시·`gate_cache` 적중률 실측(N4) | 아래 N4 — 프론트엔드 뷰포트 자동화는 N5에서 로컬 검증 완료(CI job 후속) |
| `klaw-serve` 조회 경로 | 최단경로가 요청마다 전 그래프 간선을 복제·정렬 → N1에서 제거 | 아래 N1 |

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

### N2. `klaw-serve` 그래프 적재를 `KlawGraphView`로 전환 (5B 종료 조건)

- 대상: `db/klaw-serve/src/lib.rs`(`ServeState::load*`, 그래프 read 경로),
  `rust/klaw-store/src/manifest.rs`(`open_store_view`)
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

### N3. 노름 적재 메모리 (지연 적재 또는 압축 인덱스)

- 대상: `ServeState::load*`(`norms_by_law`), `/v1/laws/{law_id}/articles`
- 문제: 모든 조문 텍스트를 `BTreeMap<String, Vec<StoredNorm>>`로 상주시킨다.
  실코퍼스 조문 2,788,020건 규모에서 기동 RSS와 기동 시간을 지배할 수 있다.
- 작업: 법령 단위 지연 적재(LRU 상한) 또는 팩·역색인 기반 조회로 바꾸고,
  `articles` 응답 동치를 유지한다.
- 종료 조건: 기동 RSS 감소폭과 첫 `articles` 조회 p95를 함께 기록, 동치 테스트 통과.

### N4. CI 웜 캐시·`gate_cache` 적중률 실측 자동화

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

### N6. SSE 스트레스 100회·FD/스레드 누수 측정

- 대상: `db/klaw-serve/src/lib.rs` 테스트, `/proc/self/fd` 측정
- 작업: 연결·강제 종료 100회 뒤 `sse_active == 0`, `opened - closed == 0`,
  FD·스레드 증가 0을 확인하는 `#[ignore]` 스트레스를 둔다(#528 §2A 종료 조건).
- 종료 조건: 스트레스 3회 연속 통과와 FD/스레드 수치 기록.

### N7. 의존성 결정 게이트 대기 항목 (사람 승인)

- `memmap2`: N2의 뷰 백킹 위에서 총 RSS·콜드 페이지 폴트 비교표가 나온 뒤 결정.
- `zstd`: CAS 아카이브부터 `.tar.zst` 이중 읽기, 그 다음 쓰기 전환.
- `postgres` 네이티브 풀: psql 풀 p95가 5ms 예산을 넘을 때만.
- 각 항목은 `docs/ROADMAP-528.md`의 결정 게이트 형식으로 PR 본문에 적는다.

## 순서와 의존성

1. N1 ✅ → N2 (적재) → N3 (노름) : 같은 파일을 만지므로
   순서대로 하고, 각 슬라이스 뒤에 측정을 남긴다.
2. N4·N5·N6은 서로 독립이라 언제든 병렬로 할 수 있다.
3. N7은 N2의 측정표가 있어야 판단할 수 있다.

## 침묵 버그 주의 지점

- 최단경로 동치: 같은 홉에서 여러 원천이 있을 때 **법령 id 사전순**으로 방문하는
  규칙과, 한 원천이 여러 대상과 연결될 때 **가장 작은 대상 id**를 부모로 고르는
  규칙을 그대로 유지해야 한다. 인덱스 순서가 law_id 순서라는 불변식에 기댄다.
- 외부 센티넬 인덱스는 법령 노드가 아니므로 BFS 방문 대상이 아니다.
- 뷰 백킹 전환에서 `laws`/`arts`/`ext_sentinels` 개수 검증을 건너뛰면 매니페스트와
  다른 세대를 서빙할 수 있다.
- 지연 적재에서 세대 교체 시 캐시된 노름이 이전 세대 값을 돌려주는 경로.
- 폴백 스위치가 실제로는 항상 owned로 떨어지는데 지표만 view로 보이는 경로.

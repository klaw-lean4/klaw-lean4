# klaw-kb

`klaw-kb`는 국가법령정보센터(법령정보 지식베이스 Open API)에서 법령용어·일상용어 및 용어 간 연계 관계를 수집하고, 결정적 검증 게이트를 거쳐 파싱 실패 문장 변환용 정적 규칙 표(`rust/ksem-front/data/kb_term_rules.json`)를 생성하는 Rust 전용 도구입니다(#368).

## 목적

- 공식 법령용어(`lstrmAI`)로 `ksem-front` 품사 태거가 비명사로 오태깅한 실패 문장의 명사(`N`) 후보를 보강합니다.
- 일상용어↔법령용어 연계(`dlytrmRlt`, `lstrmRlt`) 중 **동의어(`140301`)**만 엄격하게 선별해 파싱 실패 문장의 2차 재시도 변환에 사용합니다.
- 파이프라인 실행 중에는 외부 API를 호출하지 않고, 오프라인 게이트를 통과한 정적 규칙 표만 결정적으로 읽습니다(`AGENTS.md` 규칙 1).

## 사용법

### 1. `fetch` — 지식베이스 용어·연계 수집

```sh
export KLAW_OC="<발급받은_인증키>"
rust/target/release/klaw-kb fetch \
  --cache /경로/kb-terms-cache \
  --from-build /경로/build_out \
  --targets lstrmAI,dlytrm,dlytrmRlt,lstrmRlt \
  --max-queries 300 \
  --rps 4
```

- `--cache <DIR>`: 수집 캐시 디렉터리(저장소 외부 경로 전용, 이어받기 `queries_done.jsonl` 지원)
- `--from-build <OUT>`: `OUT/sem/*.jsonl` 실패 문장에서 우선 조회 어휘를 스트리밍 추출
- `--queries <FILE>`: 빌드 출력 대신 직접 작성한 질의어 목록 파일(한 줄에 하나) 사용
- `--targets`: 수집할 API 타깃(기본: `lstrmAI,dlytrm,dlytrmRlt,lstrmRlt`; 선택: `lstrmRltJo`, `joRltLstrm`). 모르는 타깃은 수집을 시작하기 전에 오류다.
- `--max-queries N`: 최대 질의 수(기본: `300`, **1 이상**). `0`(상한 없음)은 허용하지 않는다.
- `--rps`: 초당 요청 상한(기본: `4`, **0.01 이상 1000 이하**). 유한하지 않거나 범위 밖이면 시작 전에 오류다.
- `--oc <KEY>`: 인증키(미지정 시 `KLAW_OC`, `LAW_OC` 환경변수 사용)
- `--base-url <URL>`: 기본 `https://www.law.go.kr/DRF`. `http://` 는 인증키가 평문으로 나가지 않도록 루프백 목 서버(`127.0.0.1`·`localhost`)에만 허용하고, 질의 문자열·프래그먼트가 든 주소는 거부한다.
- `--refresh`: 기존 수집 파일(`lstrm_ai.jsonl` 등과 `queries_done.jsonl`·`failed.jsonl`·`manifest.json`)을 `*.prev` 로 옮기고 다시 수집한다. 옛 수집 레코드가 게이트에 다시 들어가지 않는다.
- `--queries` 와 `--from-build` 는 함께 쓸 수 없다(하나만 지정).
- 페이지 종료는 파싱된 항목 수가 아니라 **원본 행 수**와 총건수로 판단한다. 이름이 비었거나 객체가 아닌 행은 버리되 `행 수와 제외 사유별 건수`를 경고로 남긴다. 총건수가 없거나 0인 응답은 짧은 페이지나 `MAX_PAGES`(10000)에서 끝내고, 같은 페이지가 반복되면 오류다.
- 같은 캐시에 두 수집 과정이 동시에 쓰지 않도록 잠금 파일(`.klaw-kb.lock`)을 쓴다.
- 게이트가 읽지 않는 타깃(`dlytrm`, `lstrmRltJo`, `joRltLstrm`)의 실패도 수집 실패로 센다. 이 정책은 끝에 참고 줄로 알린다(실패를 가리지 않기 위한 선택).

### 2. `gate` — 결정적 검증 게이트 및 규칙 표 생성

```sh
rust/target/release/klaw-kb gate \
  --cache /경로/kb-terms-cache \
  --build /경로/build_out \
  --work /tmp/klaw-kb-work \
  --min-gain 2 \
  --accept rust/ksem-front/data/kb_term_rules.json
```

- `--cache <DIR>`: 수집 캐시 디렉터리
- `--build <OUT>`: `OUT/sem/*.jsonl`이 있는 빌드 출력 디렉터리
- `--work <DIR>`: 판정 기록(`verdict.jsonl`) 저장 디렉터리
- `--min-gain`: 규칙 하나로 새로 파싱에 성공해야 하는 최소 가중 건수(기본: `2`, **1 이상**). `0` 은 허용하지 않는다.
- `--accept <OUT_JSON>`: 통과한 규칙만 결정적 정렬 JSON으로 저장. 채택 규칙이 0건이면 기존 표를 빈 표로 바꾸지 않고 오류로 끝난다.
- 치환 후보의 이득은 **실제로 내보낼 표**(채택된 명사 + 그 치환)로 잰다. 평가용 임시 명사를 따로 넣지 않는다.

### 3. `inspect` — 단건 변환·재파싱 추적

```sh
rust/target/release/klaw-kb inspect \
  --rules rust/ksem-front/data/kb_term_rules.json \
  --text "주식의 분할 또는 병합" \
  --item
```

- `--rules` 는 필수다(빈 표로 조용히 분석하지 않는다). `--text` 가 비면 오류다.
- `--item`: 호·목(`analyze_item_with_table`) 모드로 분석(생략 시 문장 모드)

## 인자 규칙

명령마다 받는 옵션이 정해져 있다. 알 수 없는 옵션, 이 명령에서 쓰지 않는 옵션, 위치 인자, 중복 옵션,
값 없는 옵션(`--cache --build ...`), `--옵션=값` 표기는 시작 전에 종료코드 `2` 로 끝난다.
숫자 옵션의 파싱 실패·범위 밖 값은 기본값으로 대체하지 않고 종료코드 `1` 로 끝난다.

## 안전장치

- **런타임 HTTP 호출 없음**: `ksem-front`는 HTTP 요청을 수행하지 않으며, 실패 문장(1차 파싱·`knorm` 재시도 모두 실패)에만 정적 규칙 표를 2차 재시도로 적용합니다. 이미 파싱된 문장의 IR은 바뀌지 않습니다.
- **동의어(`140301`)만 허용**: `140302`(반의어)·`140303`(상위어)·`140304`(하위어)·`140305`(연관어)는 자동 치환에서 거부합니다.
- **모호성·의미 변형 차단**: 동음이의어(`Y`), 1:N 복수 매핑, 숫자·조문 인용(`제N조`)·괄호·따옴표·부정/양상 표현 포함 구간, 원문 부정/의무 표지와 모순되는 결과는 모두 거부합니다.
- **인증키 보호**: `OC` 인증키는 `--oc` 또는 `KLAW_OC`/`LAW_OC` 환경변수로만 받고, 오류·로그 문자열에서 `<REDACTED>`로 마스킹합니다.
- **캐시 외부 유지**: 내려받은 API 원문 캐시는 저장소 밖 디렉터리에 두고 커밋하지 않습니다.

## `KLAW_KB_TERMS` 환경변수

`ksem-front`와 `klaw-sem`은 다음 값으로 규칙 표를 제어할 수 있습니다(`rust/ksem-front/src/kterm.rs`).

- 미설정 또는 빈 값: 내장 `rust/ksem-front/data/kb_term_rules.json` 사용
- `0` / `off` / `false`: 지식베이스 재시도 비활성화
- JSON 파일 경로: 지정한 규칙 표 파일로 런타임 오버라이드

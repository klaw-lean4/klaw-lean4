---
id: grades-and-outputs
order: 13
lang: ko
title: 등급과 출력 파일 읽는 법
summary: 발견 등급 A·B·C·M과 판정 보류 Abstained, 파이프라인·전체/부분 빌드와 원문 유형별 XML 감사의 출력 파일, 과태료 행별 근거 정보, 검토 카드와 원문 대조 검토 흐름을 설명합니다.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - docs/REVIEW.md
  - crates/klaw-build/src/main.rs
  - crates/klaw-tools/src/render_review.rs
  - repos.lock.json
keywords:
  - 등급
  - 출력 파일
  - 검토 카드
  - 원문 대조
  - REVIEW
---

# 등급과 출력 파일 읽는 법

파이프라인을 한 번 돌리면 출력 디렉터리(`--out`)에 여러 파일이 생깁니다. 이 장은 발견에 붙는 등급(A·B·C·M과 판정 보류 Abstained)이 무엇을 뜻하는지, 각 파일에 무엇이 들어 있는지, 그리고 사람이 원문과 대조해 검토하는 절차를 설명합니다.

## 1. 등급: A, B, C, M, Abstained

`AGENTS.md` 9절과 `docs/REVIEW.md`가 정한 등급 체계입니다. 등급을 부풀리지 않는 것이 이 프로젝트의 핵심 규칙입니다.

| 등급 | 뜻 | 근거 | 예 |
|---|---|---|---|
| **A** | 구조 결함 | 원문에서 추출한 조문표 위에서 Lean 커널이 확인(추출의 정확성은 커널 밖, `docs/RIGOR.md` 9절) | 없는 조·항·호·목·별표 인용, 삭제된 조·항·호·목 인용(`deletedItem`·`deletedMok` 포함), 중복 조문, 부칙이 없는 조문 가리킴, 누진표 구간 끊김·겹침(`bracketGap`), 첫·마지막 경계가 빈 채로 남음(`bracketOpen`), 위임 문언 없음(`noDeleg`) |
| **B** | 모든 상황에서 충돌·모순 | 조건·예외·모호성 없이 어떤 상황에서도 성립함을 커널이 증명 | 무조건 의무↔금지(`clash_all`), 같은 위원회 임기 2년 vs 3년(`disjointQ_sound`) |
| **C** | 증인 상황에서 충돌하거나, 어떤 읽기에서 충돌 | 원자를 독립으로 볼 때 충돌하는 상황 하나(증인)를 커널이 확인. 또는 어간 일치 등 휴리스틱으로 짝지은 수치·기한·과태료 | 조건이 붙은 규범 충돌 후보, 과태료 상한 초과, 기한 모순 |
| **M** | 기계적 신호 | 커널 증명 없음. 결함이라고 단정하지 않음 | 준용 순환, 위임 미이행 후보, 위임 문구의 다른 위치·문언 차이(`misplaced`·`drift`), 조약의 없는·삭제된 조 인용(`treatyCiteMissing`·`treatyCiteDeleted`), 법률유보 타입 오류 후보, 정의 불일치, 누진표 경계 값 불일치(`bracketJump`), 사본 조건 갈림(`copySplit`), 부칙 시행일 둘 이상(`addendumDateClash`), 문언 신호(`citeOrder`·`invalidDate`·`repeatedWord`·`paraJump`·`itemJump`), 벌칙이 인용한 조·항에 의무·금지 없음(`penaltyTargetNoDuty`) |
| **Abstained** | 판정 보류 | 충돌로도 해소로도 판정하지 않음. 어느 쪽 건수에도 넣지 않음 | 규범 쌍 판정 보류 (`abstained.jsonl`) |

기억할 점 세 가지가 있습니다.

1. **증명되지 않은 것을 "오류"라고 부르지 않습니다.** 특히 M 등급은 이슈 목록에 올리지 않고 결과 보고서에만 둡니다(`docs/REVIEW.md`).
2. **사람이 검토를 마쳐도 등급은 오르지 않습니다.** 검토는 "Lean 진술이 원문과 같은 뜻으로 번역되었다"는 확인이지, C 등급을 B 등급으로 승격시키는 절차가 아닙니다.
3. **Abstained는 통과가 아닙니다.** 판정을 보류한 쌍을 `resolved.jsonl`이나 `conflicts.jsonl`에 섞지 않고 `abstained.jsonl`로 분리합니다. `coverage.json`의 `abstained` 건수와 줄 수가 맞지 않으면 산출물이 완성된 것으로 보지 않습니다.

## 2. 출력 파일 안내

`<출력>/` 아래 생기는 파일 목록입니다. JSONL은 한 줄에 JSON 객체 하나가 들어 있는 형식입니다.

| 파일 | 내용 |
|---|---|
| `summary.json` | 전체 통계: 법령 수, 인용 수와 상태별 수(`refs_ok`·`refs_external`·`refs_fault`·`refs_unverifiable`·`refs_ambig`), 준용·`deleg`·`detc_*` 집계, `check_faults`(검사 단계 결함 수)와 `treaty_faults`, `faults_total`, 진단 종류별 `faults`, `roundtrip_checked` / `roundtrip_ok` 등 |
| `faults.jsonl` | 구조 검사(`klaw-verify`의 Rust `klaw-check`)가 찾은 진단 목록: A(없는·삭제된 조·항·호·목 인용 등)와 M(준용 순환, 위임 미이행, 조약의 없는·삭제된 조 인용 등) |
| `expiry.jsonl` | 부칙이 정한 조항별 효력 기한 문장(#214): 조항에 이은 것(`linked: true`, 기한·부칙 공포일·개정 표지)과 잇지 않은 것(이유 `why`). 집계는 `summary.json`의 `expiry`, 기한이 지난 것의 신호 `provisionExpired`(M)는 `faults.jsonl`에 |
| `case_cites.jsonl` | 판례·법령해석례·행정심판례가 인용한 조문과 이음 상태(#188). 신호 `caseCiteMissing`(M)은 `faults.jsonl`에 |
| `treaty_cites.jsonl` | 법령이 인용한 조약의 조와 조약 원문에 이은 상태(#188). 신호 `treatyCiteMissing`·`treatyCiteDeleted`(둘 다 M)는 `faults.jsonl`에 |
| `treaty_norms.jsonl` | 조약 조문을 문장 문법으로 형식화한 결과(#190). 조약 안의 충돌 검사는 `trty/` 빌드가 함 |
| `detc/`·`prec/`·`expc/`·`decc/`·`trty/`·`licbyl/` | `kbuild full`이 만드는 유형별 빌드(#258). 이 표와 같은 파일이 들어 있고, `summary.json`에 `doc`과 `doc_stats`(읽은 문서 수, 읽지 않은 칸, 단정하지 않은 인용)가 더해짐. 판례류가 낀 충돌은 `scope`가 `같은 문서`·`문서 사이`·`문서와 법령`이고 C까지만 감 |
| `coverage.json` | 문장층 통계: 단위·위계·문형별 IR 비율, 실패 이유별 개수, 정의어 앞선 사용·미사용 정의 수, 준용 전파 간선(`junyong_edges`: 전체·유지·치환쌍 없음·대상 밖·순환) 등 |
| `conflicts.jsonl` | 규범 충돌 후보 (B·C 등급). 각각 `lean` 정리 이름, `cover` 판정, `pair_group` 번호 포함 |
| `conflict_groups.jsonl` | `conflicts.jsonl`을 조문 쌍 단위로 묶은 표. n번째 줄이 `pair_group` n |
| `resolved.jsonl` | 해소 규칙(단서·특칙·적합·위임·특별법·한정어·구간)이나 지난 효력 기한으로 걸러진 쌍과 해소 근거. 예외 관계는 `exception_of` 칸으로 드러남(#933) |
| `abstained.jsonl` | 판정을 보류한 규범 쌍(Abstained). 충돌 후보도 해소된 쌍도 아니며, 건수는 `coverage.json`의 `abstained`와 맞아야 함 |
| `quantity_conflicts.jsonl` | 수치 불일치 후보 (B·C) |
| `definition_conflicts.jsonl` | 같은 가족·범위의 정의 차이 (M) |
| `typing.jsonl` | 법률유보 타입 오류 후보 (M) |
| `penalty_targets.jsonl` | 벌칙·과태료 문장이 "…을 위반한"으로 가리키는 같은 법 조·항의 모든 읽기에 의무·금지 양상이 없는 경우 (M). 집계(보류·범위 밖 포함)는 `coverage.json`의 `penalty_targets` |
| `fines.jsonl` | 검사한 과태료 금액과 상한 목록 (상한 초과는 C; 별표 행은 `row`, `row_caps`, `src`, `amb_reason`, `para_fallback`으로 근거를 기록) |
| `farkas_conflicts.jsonl` | 기한 모순 후보 (C)과 Farkas 승수 `lam` |
| `brackets.jsonl` | 누진 구간표 형식화 결과와 `bracketGap`(A)·`bracketOpen`(A)·`bracketJump`(M) |
| `caps.jsonl` | 위임 한도 짝짓기 결과와 위반 여부 |
| `deleg.jsonl` | 따옴표 위임 문구마다 인용 위치와 판정(`exact`·`misplaced`·`drift`·`noDeleg`), 표기 차이(`spelling`), 시행일 어긋남(`skew`), 등급(위임 문언 없음은 A, 시행일이 기준일 뒤거나 다른 판정은 M) (#205) |
| `equiv.jsonl` | 명시 세율표 쌍의 동치·반례·보류 판정 (`klaw-tables`의 `equiv`) |
| `mirrors.jsonl` | 국세 대응 조문·값 대조 결과: 어긋남, 일몰 지남, 대응 없음 (`mirror`) |
| `surcharges.jsonl` | 가산 관련 수치 분석 결과 (`surcharge`) |
| `limitation.jsonl` | 기한 관련 수치 분석 결과 (`limitation`) |
| `hours.jsonl` | 시간 관련 수치 분석 결과 (`hours`) |
| `amend_impact.jsonl` | 숫자 개정의 분류 결과 (`amend`) |
| `quorum.jsonl` | 특칙·원칙의 결의·보유 비율 요건 대조 결과 |
| `incremental.json` | `--incremental` 실행 시 바뀐 법령과 다시 볼 법령 목록 |
| `build_stages.json` | `klaw-build` 단계별 실행 시간, 중단·완료 상태, 단계가 끝난 뒤의 메모리(`mem`: 주 프로세스 RSS·최고 RSS, 작업자 최고 RSS, cgroup 현재·최고치)와 cgroup 상한. 단계마다 다시 쓰므로 메모리 부족으로 죽어도 `running`이 죽은 단계를 가리킵니다 |
| `build_status.json` | `klaw-build` 전체·부분 빌드의 계획, 명령, 종료 코드, 실행 결과 |
| `source_audit.json` | 전체 빌드에서 발견한 원문 유형별 카탈로그·본문·목록 수, XML 유효성·루트 태그·텍스트 규모·본문 누락 및 규범 분석 범위 |
| `check_symbols.json` | `Checks/`의 원자 번호·행위 번호 ↔ 원문 문구 대응표 |
| `ast/*.json`, `sem/*.jsonl`, `shards/*.jsonl` | 중간 산물: 조문 나무, 문장층 IR 캐시, 검사용 샤드 |

독립 링커와 함께 돌렸을 때 만드는 교차 검증 보고서 `REPORT.md`도 있습니다.

## 3. 검토 카드와 스냅샷 차이 보고서 (`klaw-tools render-review`)

JSONL 파일은 기계가 읽기 좋지만 사람이 훑어보기 어렵습니다. `klaw-tools render-review`가 사람이 읽기 좋은 마크다운 보고서를 만들어 줍니다.

### 검토 카드 만들기

```bash
klaw-tools render-review --build <출력> --out <출력>/REVIEW_CARDS.md
```

이 스크립트는 여섯 가지 파일(`faults.jsonl`, `conflicts.jsonl`, `quantity_conflicts.jsonl`, `definition_conflicts.jsonl`, `fines.jsonl`, `farkas_conflicts.jsonl`)에서 발견을 모으고, 하위 코퍼스 폴더의 같은 파일도 세 단계까지 함께 봅니다(`sem`·`ast`·`lean`·`raw`·`shards` 폴더는 제외). 객체가 아닌 줄, 상대측이 빠진 충돌, 변형이 둘 미만인 정의 충돌, 제약이 빈 Farkas 행은 카드로 만들지 않고 경고로 남깁니다. 카드는 다음을 자동으로 붙입니다.

- 조 번호 코드를 한국어 라벨(`3002` → `제3조의2`)로 바꾼 제목
- 법제처 국가법령정보센터(`law.go.kr/법령/…`) 바로가기 링크
- 원문 발췌와 붙은 Lean 정리 이름
- 검토 체크리스트

### 두 실행 사이의 차이 보기

```bash
klaw-tools render-review --diff <이전_출력> <새_출력> --out diff.md
```

코드나 법령 스냅샷을 바꾼 뒤 다시 돌렸을 때, 새로 생긴 발견과 사라진 발견이 무엇인지 비교해 줍니다. 같은 항목이 1건에서 2건으로 늘어난 것도 새 항목으로 셉니다. 오탐을 줄이는 작업을 할 때 필수 도구입니다.

## 4. 사람이 원문과 대조해 검토하는 절차 (`docs/REVIEW.md`)

5장에서 설명했듯이, Lean 커널은 "정리가 증명되었다"는 것만 확인하고 **"그 정리가 법을 옳게 옮겼는가"**는 모릅니다. 이 빈틈을 메우는 일이 원문 대조 검토입니다. Lean 문법을 전혀 몰라도 참여할 수 있습니다.

1. GitHub 이슈 목록에서 `review` 라벨이 붙은 이슈를 엽니다.
2. 이슈에 적힌 `law.go.kr` 링크를 열어 발췌가 현행 원문과 같은지 봅니다.
3. 정리의 진술(또는 사람이 읽을 수 있게 풀어 쓴 설명)이 원문과 같은 뜻인지 봅니다.
4. 양식에서 **"예"**, **"아니오"**, **"잘 모르겠음"** 가운데 하나를 고릅니다. "아니오"이면 어긋나는 부분을 적습니다.

검토자는 법이 옳은지, 입법 의도가 무엇인지 판단하지 않습니다. **진술이 원문과 맞는지만** 봅니다.

### 검토 결과의 반영

- 검토 두 건 이상이 "예"이고 "아니오"가 없으면 이슈에 `reviewed` 라벨을 붙이고, Lean 코드의 `-- REVIEW: #N` 주석을 지웁니다.
- "아니오"가 하나라도 있으면 원인을 찾습니다. 문법이나 링커가 틀렸으면 고치고 해당 크레이트의 회귀 테스트에 최소 재현을 남깁니다. 원문 자체가 여러 뜻으로 읽히면 Discussions로 옮겨 읽기를 늘립니다.

## 정리

- A는 구조 결함(커널 확인), B는 모든 상황 충돌(커널 확인), C는 증인 충돌 또는 휴리스틱 짝짓기, M은 증명 없는 기계적 신호, Abstained는 판정 보류입니다.
- M 등급은 이슈로 올리지 않고 보고서에만 둡니다.
- `klaw-tools render-review`로 JSONL을 사람이 읽기 좋은 검토 카드와 차이 보고서로 바꿉니다.
- Lean을 몰라도 원문 대조 검토에 참여할 수 있으며, 검토는 "번역이 원문과 맞는가"만 확인합니다.

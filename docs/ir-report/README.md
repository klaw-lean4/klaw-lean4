# 현황 보고서(IR 보고서)

사람이 읽는 현황 보고서를 스크립트가 만듭니다(#289). LLM은 쓰지 않고, 같은 입력이면 같은 파일이 나옵니다. 생성된 보고서와 지표 시계열은 이 저장소에 커밋하지 않고 별도의 보고서 레포에 둡니다.

| 파일 / 명령 | 하는 일 |
|---|---|
| `klaw-tools ir-metrics` | 빌드 출력에서 지표 한 줄을 뽑습니다(#284) |
| `klaw-tools ir-findings`, `findings.jsonl` | 원문 대조가 끝난 발견 목록과 그 검사(#286) |
| `klaw-tools ir-report`, `template.md` | 보고서를 만듭니다(#285) |
| `klaw-ir-report` (운영 인프라, `klaw-infra`) | 보고서 레포와 vault에 올립니다. 팀 서버에서만 씁니다(#287, #288) |

> **안내**: 예전 Python 스크립트(`scripts/ir_metrics.py`, `scripts/ir_findings.py`, `scripts/ir_report.py`, `tests/test_ir_report.py`)는 퇴역했으며 모두 `crates/klaw-tools`의 Rust 하위 명령으로 이관되었습니다.

## 견본으로 돌려 보기

```bash
cargo build --release -p klaw-build -p klaw-tools
target/release/klaw-build all --raw tests/samples/sample --out /tmp/out/law
target/release/klaw-tools ir-metrics pack /tmp/out --commit "$(git rev-parse HEAD)" --to /tmp/in
target/release/klaw-tools ir-report apply /tmp/report /tmp/in/*.json
target/release/klaw-tools ir-report github --out /tmp/github.json     # 없어도 됨. 그 자리는 "갱신 실패"로 남음
target/release/klaw-tools ir-report render /tmp/report --github /tmp/github.json
cargo test -p klaw-tools
```

## 지표 한 줄(`data/metrics.jsonl`)

한 줄이 전체 빌드 하나입니다. 커밋과 스냅샷 날짜가 같은 줄은 하나만 남습니다. 열을 더할 때는 `SCHEMA`를 올리고 아래 표에 적습니다. 옛 줄에 없는 열은 `null`로 읽습니다.

`null`은 "모름"입니다. 파일이 없거나 조각 하나의 값을 모르면 `null`이고, 0은 세어 보니 0건이라는 뜻입니다.

| 열 | 뜻 | 나오는 곳 |
|---|---|---|
| `schema` | 줄의 형식 번호. 지금 1 | |
| `finished` | 빌드가 끝난 때(한국 시각) | `build_status.json` |
| `commit` | 빌드한 커밋, 40자 | 부르는 쪽 |
| `snapshot.date`, `snapshot.sha256` | 법령 스냅샷의 날짜와, 파일별 해시 목록의 해시 | `build_status.json`, 스냅샷의 `manifest.jsonl` |
| `build.seconds` | 빌드 단계들의 시간 합. 자치법규 단계가 기록에 없으면 `null` | `build_status.json` |
| `build.peak_bytes` | 최고 메모리(바이트) | 빌드 줄 기록 |

`corpora`에는 코퍼스(`law` 법령·행정규칙, `ordin` 자치법규)마다 다음 열이 있습니다. 조각 빌드는 조각의 합입니다. `laws`, `roundtrip_*`는 조각마다 전체 문맥을 다시 세므로 첫 조각의 값을 씁니다.

| 열 | 뜻 | 나오는 곳 |
|---|---|---|
| `laws` | 읽은 법령 수 | `summary.json` |
| `refs`, `refs_ok` | 인용 수, 대상이 실제로 있는 인용 수 | `summary.json` |
| `roundtrip_checked`, `roundtrip_ok` | 원문 왕복을 검사한 수, 맞은 수 | `summary.json` |
| `units`, `parsed` | 문장 단위 수, 규범 형식으로 읽은 수 | `coverage.json` |
| `grade_a`, `grade_b`, `grade_c`, `grade_m` | 등급별 신호 수. 구조 결함, 충돌, 수치 충돌, 정의 불일치를 더한 값. 법률유보 후보(`typing.jsonl`)는 등급이 없어 넣지 않음 | `summary.json`, `*conflicts.jsonl` |
| `conflicts`, `resolved`, `quantity_conflicts`, `definition_conflicts` | 충돌 후보, 해소된 쌍, 수치 충돌, 정의 불일치 | 같은 이름의 `.jsonl` |
| `audit_declarations`, `audit_runs` | 공리 감사를 통과한 선언 수의 합, 감사를 돌린 횟수 | `lake.log` |

## 발견 목록(`findings.jsonl`)

한 줄이 발견 하나이고, 사람이 PR로 고칩니다. 보고서에는 `verdict`가 `확인`이고 마지막 빌드에도 있는 것만 나옵니다.

| 칸 | 뜻 |
|---|---|
| `id` | `결함 종류:법령 ID:조`. `정의 불일치`는 끝에 `:용어`를 붙이고 그 밖의 종류에는 붙이지 않습니다. 검사가 나머지 칸에서 다시 만들어 맞춥니다 |
| `kind`, `grade` | 빌드(`klaw-build`·`klaw-pack` 및 상위 검증 산출물)가 낸 결함 종류와 등급(`A`/`B`/`C`/`M`). 검사는 등록된 정규 `kind` 39종(`A` 11종, `B`/`C` 4종, `C` 1종, `M` 23종)만 허용하며 종류별 등급 대응을 강제합니다: `A`는 Lean 커널이 조·항·호·목·별표 그래프 유무만으로 확인하는 구조 결함 11종(`dangling*` 5종, `deleted*` 4종, `addendumDangling`, `duplicateArticle`), `B`/`C`는 두 규범 양상·수량 충돌 4종(`의무-금지`, `허용-금지`, `권한 충돌`, `수치 불일치`; 모든 상황에서 충돌이면 `B`, 특정 증인 상황·읽기 의존이면 `C`)과 `기한 모순` 1종(Farkas 선형 제약 불능, `C`), `M`은 기계적 대조·검토 신호 23종(`정의 불일치` 1종, `delegationUnreceived`·`penaltyTargetNoDuty`·`copySplit` 3종, `junyongCycle` 1종, 단일 조문 신호 18종: `unconstitutional*` 2종·`ultraVires*` 2종·`expcConflict*` 3종·`addendumDateClash`·`effectiveDate`·`validityExpired`·`provisionExpired`·`itemJump`·`paraJump`·`citeOrder`·`invalidDate`·`repeatedWord`·`법률유보`·`typing`)입니다. 특히 위헌·헌법불합치 결정 조문 잔류(`unconstitutionalInForce`)는 법령 내부의 깨진 인용(`A`)이나 두 규범 양상 사이의 형식 논리 모순(`B`/`C`)이 아니라, 외부 헌법재판소 결정례의 주문·대상 조문 좌표와 현행 법령 본문 조문 존치 여부를 교차 대조한 기계적 사실 신호(단순위헌 결정 뒤 미개정 잔류 문구인지, 헌법불합치 잠정적용·개정시한 경과 상태인지 등 법적 효력·적용 범위는 판정하지 않음)이므로 `M`으로 분류합니다 |
| `places` | 조문들. `law` 이름, `law_id` 법령 ID, `art` 조문 번호(`제N조…`), `quote` 원문 인용. 검사가 `kind`별 조문 개수를 강제합니다(키 누락·`null`은 빈 칸 오류, 비배열은 배열 타입 오류, 빈 배열 `[]`은 `kind`별 조문 개수 오류로 거부): 이항 충돌(`의무-금지`, `허용-금지`, `권한 충돌`, `수치 불일치`)은 정확히 2개, 다변형·다제약(`정의 불일치`, `기한 모순`)은 2개 이상, 인용·중복·위임·벌칙대상 결함(`dangling*`, `deleted*`, `addendumDangling`, `duplicateArticle`, `delegationUnreceived`, `penaltyTargetNoDuty`, `copySplit`)은 1~2개(첫 번째가 출처·인용한 조문), `junyongCycle`은 1개 이상, 단일 조문 신호(`unconstitutional*`, `ultraVires*`, `expcConflict*`, 부칙·시행일·유효기간·번호·문언 신호, `법률유보`/`typing`)는 정확히 1개(결정례·판례·해석례 사건번호는 `fact`에 적고 `places`에는 현행 법령 조문만 둡니다). 숫자 `law_id` 는 대조할 때 최소 6자리로 0을 채워 맞춰 보므로 `54332`와 `054332`는 같은 법령으로 취급하고, 자릿수만 다른 같은 발견이 두 줄이면 검사가 거부합니다. `확인` 판정의 `quote`는 문장 종결 부호(`.`·`?`·`!`·`。`)나 서술형 종결 어미 `-다`로 끝나야 하며, 문장 일부만 발췌할 때는 실질 본문(글자·숫자 5자 이상) 뒤에 단일 `…`(또는 3점 `...`)를 붙입니다(원문 대조는 끝의 발췌 표지를 떼고 맞춰 보며, 표지 단독·1~4자 초단편 발췌·4점 이상 `....`·공백 낀 이중 표지 `... ...`·명사나 동사 기본형 `-다` 중간 절단은 거부합니다) |
| `term` | `정의 불일치`의 정의 대상 용어(앞뒤 공백 없는 비어 있지 않은 문자열 필수). `정의 불일치`가 아닌 다른 `kind`에는 `term`을 적을 수 없습니다 |
| `fact` | 대조로 확인한 사실. 값을 판단하는 말은 쓰지 않습니다(AGENTS.md 5항) |
| `verdict` | `확인`, `거짓`, `보류` |
| `checked_by`, `checked`, `snapshot` | 대조한 사람이나 도구, 대조한 날, 대조한 스냅샷 |
| `issue`, `regression` | 관련 이슈 번호, 회귀 시험 이름. `거짓`은 둘 가운데 하나가 있어야 합니다. 고친 뒤에는 `regression`을 적습니다 |

```bash
target/release/klaw-tools ir-findings check                     # 형식
target/release/klaw-tools ir-findings verify --snap <스냅샷>     # 인용이 원문 XML에 글자 그대로 있는지
target/release/klaw-tools ir-findings status <빌드 출력>         # 빌드에 같은 발견이 있는지
```

인용은 원문 XML에서 옮깁니다. 빌드 출력의 `text`는 파서가 문장 끝을 다듬은 글이라 원문과 다를 수 있습니다("말하며"가 "말한다"로 나옵니다).

"현재 빌드에 없음"은 빌드마다 바뀌므로 이 목록이 아니라 보고서 레포의 사본(`data/findings.jsonl`의 `in_build`)에 적힙니다.

## 증감의 기준

- 빌드 지표(유효 인용률, IR 파싱률, 공리 감사 선언 수)는 바로 앞 빌드와 비교합니다.
- 열린 버그와 대조 끝난 발견은 기간(7일)이 시작할 때와 비교합니다. 이슈의 라벨은 지금 붙은 것을 씁니다.

## 법 분야 및 확장 문서 종류

3절("분야별 현황")에서는 법령 위계와 구조 검사별 신호 수에 더해, 코퍼스를 문서 종류군(법령·행정규칙, 자치법규, 헌재결정례, 판례, 법령해석례, 부처별 법령해석, 위원회 결정문·의결서, 감사원 사전컨설팅, 행정심판례, 특별행정심판례, 기관 규정, 별표·서식, 조약, 시행일·관계·용어)으로 묶은 검출 요약, 확장 문서 종류별 검출 상세, 그리고 `data/build.json`의 `samples`(빌드 출력 `faults.jsonl`·`*conflicts.jsonl`에서 등급 우선·결정적으로 추린 대조 전 기계 후보)를 표시합니다. 세법이나 노동법 같은 법 분야로 나누려면 법령을 분야에 잇는 공식 분류표가 있어야 하는데, 스냅샷 목록에는 그런 열이 없습니다.

## 코멘트

보고서의 "이번 기간 코멘트"만 사람이 씁니다. 보고서 레포의 `reports/latest.md`에서 시작 줄과 끝 줄 사이를 고치면, 다시 만들 때 그대로 옮깁니다. 시작 줄이나 끝 줄이 없어지면 생성이 멈춥니다.

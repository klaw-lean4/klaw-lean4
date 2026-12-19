---
id: generated-lean
order: 12
lang: ko
title: 생성되는 Lean 코드 읽는 법
summary: klaw가 출력 디렉터리에 만드는 Lean 프로젝트(<out>/lean/)의 폴더 구조와 루트 모듈, 버킷과 샤드, Checks 접두어와 W/P 귀속, check_symbols.json, 샤드별 공리 감사 방식을 설명합니다.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - crates/klaw-build/src/main.rs
  - crates/klaw-emit/src/lib.rs
  - crates/klaw-emit/src/checks.rs
  - lean/KLawC/AuditCmd.lean
  - tests/samples/sample_checks/README.md
  - repos.lock.json
keywords:
  - 생성 코드
  - 버킷
  - 샤드
  - Checks
  - check_symbols.json
  - write_if_changed
---

# 생성되는 Lean 코드 읽는 법

`klaw-build all --raw … --out <출력>`(17장)을 실행하면 `<출력>/lean/` 아래에 완전한 Lean 4 프로젝트가 만들어집니다. 이 장은 그 폴더 안에 무엇이 들어 있고, 생성된 정리 이름을 어떻게 읽는지 설명합니다. 생성기는 이 저장소의 `crates/klaw-emit`이고, 수치·표 단계 모듈은 분할 저장소의 단계 바이너리(`klaw-tables`, `klaw-num` 등, `repos.lock.json`에 고정)가 더합니다.

## 1. 생성 프로젝트의 폴더 구조

```text
<출력>/lean/
├── lean-toolchain               Lean 4 v4.35.0
├── lakefile.toml                빌드 설정
├── lake-manifest.json           결정적 Lake 매니페스트
├── KLawC.lean                   루트 모듈: Core, Theories, 샤드들을 import
└── KLawC/
    ├── Core.lean, Theories.lean 커널 모듈 목록 (저장소에서 복사)
    ├── Core/                    lean/KLawC/Core/ 에서 그대로 복사 (원본은 저장소)
    ├── Theories/                lean/KLawC/Theories/ 에서 그대로 복사
    ├── AuditCmd.lean            #audit_axioms 명령 정의
    ├── Laws/                    법령 데이터 (B000.lean ~ B127.lean, 2 MiB 초과 시 B000_01.lean … 보조 분할)
    ├── Refs/                    인용·구조 결함 정리 (R000.lean ~ R127.lean, 2 MiB 초과 시 R000_01.lean … 보조 분할)
    ├── Checks/                  의미 검사 정리 (C·K·F·R·I·S·V·Q·T·P·W·Z*.lean)
    ├── Caps.lean                위임 한도 정리 (klaw-num 단계)
    ├── Delegs.lean, Surcharges.lean, Mirrors.lean, Quorums.lean,
    │   Limitations.lean, HoursChecks.lean, AmendImpact.lean
    │                            수치·표 단계 루트 모듈 (klaw-tables 단계)
    ├── PenaltyTargets.lean      벌칙 대상 (penalty 단계)
    ├── Dates.lean, Periods.lean 날짜·기간 정리 (필요할 때만)
    └── Shards/                  400모듈 묶음 샤드 (S000.lean …) + 샤드별 공리 감사
```

**생성된 파일은 손으로 고치지 않습니다.** 파일 머리에도 `생성됨: 손으로 고치지 말 것.`이라는 주석이 들어 있습니다. 고쳐야 할 부분이 있으면 생성기(`crates/klaw-emit`, 또는 그 모듈을 소유한 단계 바이너리의 저장소)를 고칩니다. 전체를 한 번에 감사하는 `Audit.lean`은 생성 프로젝트에 없습니다. 감사는 샤드 파일 끝의 `#audit_axioms`가 샤드마다 수행하고, 루트 모듈 `KLawC.lean`이 `Core`·`Theories`와 모든 샤드를 import합니다. 감사 대상 생성 모듈이 0개면 빈 샤드(`S000`)를 만들지 않고 경고를 냅니다.

## 2. 버킷과 샤드: 왜 묶어 나누는가

대한민국 법령 전체를 돌리면 모듈이 수만 개 생깁니다.

- **`Laws/B000.lean` ~ `B127.lean` (128개 해시 버킷 + 2 MiB 보조 분할)**: 법령 하나마다 Lean 파일 하나를 만들면 파일 수가 너무 많아집니다. 그래서 법령 키의 MD5 상위 64비트 해시를 128로 나눈 나머지로 기본 버킷을 배정합니다(`LAW_BUCKETS = 128`). 시행일(`...01`)로 끝나는 연혁 법령 ID에서도 특정 버킷 편향이 생기지 않으며, 비어 있는 버킷은 파일을 만들지 않습니다. 한 버킷의 누적 크기가 2 MiB(`MAX_LAW_BUCKET_BYTES`)를 넘으면 해시 지역성을 유지한 채 `B005_01.lean`처럼 `_{part:02}` 보조 모듈로 나눕니다. 각 법령은 `ATree`(균형 이진 탐색 트리)와 `dups`(중복 사본), `annexes`(별표·서식)로 정의됩니다.
- **`Refs/R000.lean` ~ `R127.lean` (128개 해시 버킷 + 2 MiB 보조 분할)**: 인용과 구조 결함도 같은 해시 규칙의 128개 기본 버킷으로 묶고(`REF_BUCKETS = 128`), 단일 버킷이 2 MiB(`MAX_REF_BUCKET_BYTES`)를 넘으면 `R005_01.lean`처럼 보조 모듈로 분할합니다. 각 `Refs` 모듈은 자신이 실제로 참조하는 `KLawC.Laws.<모듈>`만 정밀하게 import하며, 생성 루트에 `lake-manifest.json`을 함께 기록해 매 샤드의 Lake 매니페스트 재초기화를 막습니다.
- **정의 이름 `L…`**: 법령 id 를 그대로 쓸 수 없으므로 `[0-9A-Za-z_]` 밖의 글자를 `_` 로 바꾸고, 바꾼 경우에는 `_h` 와 SHA-256 앞 16자리를 붙입니다. 그 이름을 그대로 적은 id(`a_b_h…`)도 같은 표지를 붙여, 서로 다른 두 법령이 한 이름으로 만나 정의를 가리지 않게 합니다. 그래도 이름이 겹치면 emit 이 중복 정의를 만들지 않고 멈춥니다 (#823).
- **`Shards/S000.lean`, `S001.lean` … (400모듈 샤드)**: 모듈 전부를 한 파일이 import하면 Lean의 메모리와 감사 시간이 커집니다. 그래서 핵심 모듈(`KLawC.Core`, `KLawC.Theories`)을 뺀 나머지를 `SHARD_MODS = 400`개씩 샤드로 묶고, 각 샤드는 `KLawC.AuditCmd`와 핵심 모듈을 함께 import한 뒤 끝에서 `#audit_axioms`를 실행합니다. 샤드 수는 코퍼스 규모에 따라 정해지며, 현재 규모는 빌드 산출물의 `mods.json` 등에서 확인합니다.

## 3. `Refs/R*.lean` 읽기

인용 버킷에는 두 종류의 정리가 들어갑니다.

### 유효 인용 묶음

같은 발신 법령에서 같은 수신 법령을 가리키는 유효 인용들을 한꺼번에 묶어 확인합니다.

```lean
/-- 「약사법」이 「민법」을 가리키는 인용 3개가 모두
존재하고 시행 중인 조문(항·호)을 가리킨다. -/
theorem L001234_refs_ok_L000001 :
  (mkRefs L001234 L000001 ...).all Ref.ok = true := by decide +kernel
```

`Ref.ok_sound`(11장)에 의해, 이 계산이 참이면 목록 안의 모든 인용이 명세 `Ref.spec`으로도 참입니다.

### 구조 결함(A 등급)

결함마다 반례 정리가 하나씩 생깁니다. `klaw-emit`이 결함 종류별로 내보내는 명제는 다음과 같습니다.

| 결함 종류 | Lean 진술 |
|---|---|
| `danglingArticle`, `addendumDangling` | `D.has 조번호 = false` |
| `deletedArticle` | `D.has 조번호 = true ∧ D.live 조번호 = false` |
| `danglingPara` | `D.has 조 = true ∧ D.hasPara 조 항 = false` |
| `deletedPara` | `D.hasPara 조 항 = true ∧ D.livePara 조 항 = false` |
| `danglingItem` | `D.livePara 조 항 = true ∧ D.hasItem 조 항 호 = false` (항 없으면 `hasItemAny`) |
| `danglingMok` | 호·항 유무에 따라 `hasMok` 또는 `hasMokAny = false` |
| `danglingAnnex` | `D.hasAnnex 구분 코드 = false` |
| `duplicateArticle` | `I.count 조 ≥ 2` |

## 4. `Checks/` 접두어 한눈에 보기

의미 검사 결과는 400건 단위로 파일이 나뉘며(`C0000.lean`, `C0001.lean` …), 파일 이름의 첫 글자가 정리의 성격을 말해 줍니다.

| 접두어 | 이름 | 기대는 커널 정리 | 뜻 |
|---|---|---|---|
| `C` | `c{k}_all` / `c{k}_witness` + `c{k}_cover` | `clash_all` / `clash` + `Cover.classifyNorms` | 규범 충돌 후보 (B는 전칭, C는 증인)와 덮개 판정 |
| `K` | `k{k}_consistent` | `clash_false_of_*` / `ResolutionCert.consistent_of_res` / `consistent_of_check` | 조건이 배타라 어떤 상황에서도 충돌 없음 |
| `F` | `f{k}_resolved` | `fit_resolves` | '이 법에 적합' 또는 위임 범위 제약 아래 충돌 없음 |
| `R` | `r{k}_coexist` | `Restrict.coexist` | 금지 쪽에만 있는 한정어 덕분에 공존 이행 존재 |
| `I` | `w{k}_window` | `Restrict.inW` | 의무 구간 안이고 금지 구간 밖인 값 증인 |
| `S` | `s{k}_special`, `s{k}_resolved` | `Specialis.subsumes`, `resolves` | 특별 쪽 요건·예외가 일반을 포함, 양보하면 충돌 없음 |
| `V` | `v{k}_resolved` | `Specialis.resolves` | 원문 표지(단서·불구하고)가 정한 우선순위 아래 충돌 없음 |
| `Q` | `q{k}_disjoint` | `disjointQ_sound` | 두 수치 구간이 서로소 (유리수에서도 공집합) |
| `T` | `t_{법령태그}_{순번}_*` | `Typing.wellTyped`, `LocalReserve.*` | 법령 해시 64-버킷(`T00..T63`)으로 분할된 법률유보 후보 |
| `P` | `p{k}_over` | `FineA.over` | 과태료 금액이 모든 근거 상한을 넘음 (건별 정리) |
| `W` | `all_ok`, `within` | `FineA.all_within` | 400건 묶음이 모두 근거 상한 이내이거나 금액 0 |
| `Z` | `z{k}` | `Farkas.check_sound` | 선형 제약(기한)이 함께 성립할 수 없음 |

과태료 행(`fines.jsonl`)은 금액이 근거 상한을 넘는지에 따라 **한쪽에만** 귀속됩니다. 넘는 행은 `P` 파일에 건별 반례 정리(`p{k}_over`)로, 넘지 않는 행은 `W` 파일에 400건 묶음 목록(`fs`)으로 들어갑니다. 양쪽 모두 행 번호를 식별자로 써서, 같은 행이 두 곳에 나타나지 않습니다.

`tests/samples/` 아래에는 손으로 쓴 가짜 법령 견본(`sample`, `sample_checks`, `sample_ext`, `sample_tax`, `sample_hours`, `sample_limit`, `sample_quorum`, `sample_admrul`, `sample_ordin`, `sample_detc`, `sample_expiry`, `equiv`, `amend`)이 있습니다. 이 견본들의 생성·빌드는 `scripts/check.sh`가 아니라 각 크레이트의 시험(`cargo test`)에서 다룹니다.

## 5. `check_symbols.json`: 번호를 원문 문구로 되돌리기

생성된 `Checks/` 코드 안에서 조건과 행위는 `0`, `1`, `2` 같은 자연수 번호로 적혀 있습니다. 이 번호가 원문의 어떤 문구였는지는 `<출력>/check_symbols.json`에 기록됩니다.

```json
{
  "atoms": { "0": "신고를 받은 경우", "1": "이 법에 적합한 경우" },
  "acts":  { "0": "신고|수리" }
}
```

정리 위에는 원문 발췌와 법령·조문 이름이 한국어 문서 주석(`/-- … -/`)으로도 실려 있으므로, `check_symbols.json`을 보지 않고도 대강의 뜻을 읽을 수 있습니다.

## 6. `write_if_changed`와 증분 빌드

`klaw-emit`은 Lean 파일을 쓸 때 내용이 같으면 건너뛰는 쓰기(`write_if_changed` 방식)를 씁니다. 새 내용이 디스크의 기존 파일과 같으면 파일을 덮어쓰지 않고 수정 시각을 그대로 둡니다. 더 이상 필요 없는 옛 버킷·체크 파일과 커널 복사본 자리의 stale 파일은 다른 단계(`penalty`·`klaw-num`·`klaw-tables`)가 직속에 쓰는 루트 모듈을 보존하면서 지우고, 지우지 못하면 침묵하지 않고 멈춥니다 (#769). 덕분에 몇몇 법령만 고쳐 다시 돌려도 `lake build`는 바뀐 버킷과 샤드만 다시 컴파일합니다. 내용이 다를 때는 옆에 고유한 임시 이름으로 쓰고 디스크에 내린(`fsync`) 뒤 기존 파일의 권한을 이어받아 이름을 바꾸며, 이미 있던 임시 파일은 지우지 않습니다. `Dates.lean`·`Periods.lean`·`PenaltyTargets.lean`이 더 이상 필요 없으면 깨진 심볼릭 링크까지 확인해 지웁니다 (#823). `caps`는 `Caps.lean`과 `caps.jsonl`을 함께 바꿉니다. 둘 다 임시 파일로 준비한 뒤 교체하고, 한쪽 쓰기가 실패하면 이미 바꾼 쪽을 옛 내용으로 되돌려 새 Lean과 옛 `caps.jsonl`이 어긋나게 남지 않습니다 (#867).

## 정리

- `<출력>/lean/`은 저장소의 커널(`Core/`, `Theories/`, `AuditCmd.lean`)을 그대로 복사하고, 그 위에 `Laws/`, `Refs/`, `Checks/`, 단계별 루트 모듈, `Shards/S000.lean` …을 생성하며, 루트 모듈 `KLawC.lean`이 전체를 묶습니다.
- 생성 파일은 손으로 고치지 않습니다.
- 파일 이름의 접두어(`C, K, F, R, I, S, V, Q, T, P, W, Z`)만 봐도 어느 정리로 증명되는지 바로 알 수 있습니다.
- 숫자 원자 번호와 원문 문구의 대응은 `check_symbols.json`에 있습니다.

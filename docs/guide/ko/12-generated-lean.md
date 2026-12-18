---
id: generated-lean
order: 12
lang: ko
title: 생성되는 Lean 코드 읽는 법
summary: klaw가 출력 디렉터리에 만드는 Lean 프로젝트(<out>/lean/KLawC/)의 폴더 구조, 버킷과 샤드, Checks 접두어, check_symbols.json, 공리 감사 방식을 설명합니다.
updated: 2026-12-18
basis_commit: 238337ad7d01
sources:
  - rust/klaw-build/src/main.rs
  - rust/klaw-emit/src/lib.rs
  - rust/klaw-norm/src/main.rs
  - rust/klaw-tables/src/ktax.rs
  - rust/klaw-num/src/kcap.rs
  - lean/KLawC/AuditCmd.lean
  - tests/samples/sample_checks/README.md
keywords:
  - 생성 코드
  - 버킷
  - 샤드
  - Checks
  - check_symbols.json
  - write_if_changed
---

# 생성되는 Lean 코드 읽는 법

`python3 ksem/klawc.py all --raw … --out <출력>`을 실행하면 `<출력>/lean/` 아래에 완전한 Lean 4 프로젝트가 만들어집니다. 이 장은 그 폴더 안에 무엇이 들어 있고, 생성된 정리 이름을 어떻게 읽는지 설명합니다.

## 1. 생성 프로젝트의 폴더 구조

```text
<출력>/lean/
├── lean-toolchain               Lean 4 v4.35.0
├── lakefile.toml                빌드 설정
├── lake-manifest.json           결정적 Lake 매니페스트
└── KLawC/
    ├── Core/                    lean/KLawC/Core/ 에서 그대로 복사 (원본은 저장소)
    ├── Theories/                lean/KLawC/Theories/ 에서 그대로 복사
    ├── AuditCmd.lean            #audit_axioms 명령 정의
    ├── Laws/                    법령 데이터 (B000.lean ~ B127.lean, 2 MiB 초과 시 B000_01.lean … 보조 분할)
    ├── Refs/                    인용·구조 결함 정리 (R000.lean ~ R127.lean, 2 MiB 초과 시 R000_01.lean … 보조 분할)
    ├── Checks/                  의미 검사 정리 (C·K·F·R·I·S·V·Q·T·P·W·Z*.lean)
    ├── Brackets/                누진 구간표 정리 (L*.lean)
    ├── Caps.lean                위임 한도 정리
    ├── Shards/                  400모듈 묶음 샤드 (S0000.lean …) + 샤드별 공리 감사
    └── Audit.lean               전체 묶음 감사
```

**생성된 파일은 손으로 고치지 않습니다**(`AGENTS.md` 7). 파일 머리에도 `생성됨: 손으로 고치지 말 것.`이라는 주석이 들어 있습니다. 고쳐야 할 부분이 있으면 생성기(`ksem/klawc.py`, `ksem/ksemcheck.py`, `ksem/ktax.py`, `ksem/kcap.py`)를 고칩니다.

## 2. 버킷과 샤드: 왜 묶어 나누는가

대한민국 법령 전체를 돌리면 모듈이 수만 개 생깁니다.

- **`Laws/B000.lean` ~ `B127.lean` (128개 해시 버킷 + 2 MiB 보조 분할)**: 법령 하나마다 Lean 파일 하나를 만들면 파일 수가 너무 많아집니다. 그래서 법령 키의 MD5 상위 64비트 해시를 128로 나눈 나머지로 기본 버킷을 배정합니다(`LAW_BUCKETS = 128`). 시행일(`...01`)로 끝나는 연혁 법령 ID에서도 특정 버킷 편향이 생기지 않으며, 비어 있는 버킷은 파일을 만들지 않습니다. 한 버킷의 누적 크기가 2 MiB(`MAX_LAW_BUCKET_BYTES`)를 넘으면 해시 지역성을 유지한 채 `B005_01.lean`처럼 `_{part:02}` 보조 모듈로 나눕니다. 각 법령은 `ATree`(균형 이진 탐색 트리)와 `dups`(중복 사본), `annexes`(별표·서식)로 정의됩니다.
- **`Refs/R000.lean` ~ `R127.lean` (128개 해시 버킷 + 2 MiB 보조 분할)**: 인용과 구조 결함도 같은 해시 규칙의 128개 기본 버킷으로 묶고(`REF_BUCKETS = 128`), 단일 버킷이 2 MiB(`MAX_REF_BUCKET_BYTES`)를 넘으면 `R005_01.lean`처럼 보조 모듈로 분할합니다. 각 `Refs` 모듈은 자신이 실제로 참조하는 `KLawC.Laws.<모듈>`만 정밀하게 import하며, 생성 루트에 `lake-manifest.json`을 함께 기록해 매 샤드의 Lake 매니페스트 재초기화를 막습니다.
- **정의 이름 `L…`**: 법령 id 를 그대로 쓸 수 없으므로 `[0-9A-Za-z_]` 밖의 글자를 `_` 로 바꾸고, 바꾼 경우에는 `_h` 와 SHA-256 앞 16자리를 붙입니다. 그 이름을 그대로 적은 id(`a_b_h…`)도 같은 표지를 붙여, 서로 다른 두 법령이 한 이름으로 만나 정의를 가리지 않게 합니다. 그래도 이름이 겹치면 emit 이 중복 정의를 만들지 않고 멈춥니다 (#823).
- **`Shards/S0000.lean`, `S0001.lean` … (400모듈 샤드)**: 수천 개의 모듈을 `Audit.lean` 하나가 한꺼번에 import하면 Lean의 메모리와 감사 시간이 커집니다. 그래서 `SHARD_MODS = 400`개씩 샤드로 묶고, 각 샤드 파일 끝에서 `#audit_axioms`를 실행합니다. README의 통합 코퍼스 결과(생성 모듈 311개, 샤드 1개)처럼 규모에 따라 샤드 수가 정해집니다.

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

결함마다 반례 정리가 하나씩 생깁니다. `klawc.py`의 `emit`이 결함 종류별로 내보내는 명제는 다음과 같습니다.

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
| `P` | `p{k}_over` | `Fine.over` | 과태료 금액이 상위법 상한을 넘음 |
| `W` | `within` | `Fine.all_within` | 400건 묶음이 모두 과태료 상한 이내 |
| `Z` | `z{k}` | `Farkas.check_sound` | 선형 제약(기한)이 함께 성립할 수 없음 |

`tests/samples/sample_checks/`는 이 가운데 `F·I·P·R·S·T·V`가 모두 실제로 생성·빌드·감사되는지 확인하기 위해 손으로 쓴 가짜 법령 견본입니다(`scripts/check.sh` 6c단계). `C·K·Q`는 `tests/samples/sample`(6단계), `W·Z`는 `tests/samples/sample_ext`(`test_benchmark.py`)가 냅니다.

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

`klawc.py`는 Lean 파일을 쓸 때 `write_if_changed`를 씁니다. 새 내용이 디스크의 기존 파일과 같으면 파일을 덮어쓰지 않고 수정 시각을 그대로 둡니다. 더 이상 필요 없는 옛 버킷·체크 파일과 커널 복사본 자리의 stale 파일은 다른 단계(`penalty`·`klaw-num`·`klaw-tables`)가 직속에 쓰는 모듈을 보존하면서 `_prune_stale_lean`이 지우고, 지우지 못하면 침묵하지 않고 멈춥니다 (#769). 덕분에 몇몇 법령만 고쳐 다시 돌려도 `lake build`는 바뀐 버킷과 샤드만 다시 컴파일합니다. 내용이 다를 때는 옆에 고유한 임시 이름으로 쓰고 디스크에 내린(`fsync`) 뒤 기존 파일의 권한을 이어받아 이름을 바꾸며, 이미 있던 임시 파일은 지우지 않습니다. `Dates.lean`·`Periods.lean`·`PenaltyTargets.lean`이 더 이상 필요 없으면 깨진 심볼릭 링크까지 확인해 지웁니다 (#823). `caps`는 `Caps.lean`과 `caps.jsonl`을 함께 바꿉니다. 둘 다 임시 파일로 준비한 뒤 교체하고, 한쪽 쓰기가 실패하면 이미 바꾼 쪽을 옛 내용으로 되돌려 새 Lean과 옛 `caps.jsonl`이 어긋나게 남지 않습니다 (#867).

## 정리

- `<출력>/lean/KLawC/`는 저장소의 `Core/`·`Theories/`를 그대로 복사하고, 그 위에 `Laws/`, `Refs/`, `Checks/`, `Brackets/`, `Caps.lean`, `Shards/`를 생성합니다.
- 생성 파일은 손으로 고치지 않습니다.
- 파일 이름의 접두어(`C, K, F, R, I, S, V, Q, T, P, W, Z`)만 봐도 어느 정리로 증명되는지 바로 알 수 있습니다.
- 숫자 원자 번호와 원문 문구의 대응은 `check_symbols.json`에 있습니다.

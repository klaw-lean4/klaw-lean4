---
id: lean-kernel
order: 11
lang: ko
title: Lean 커널 정리 해설
summary: lean/KLawC 아래 손으로 쓴 Lean 파일을 하나씩 열어, 각 정의와 일반 정리가 쉬운 말로 무엇을 말하는지, 생성 코드가 그것을 어떻게 쓰는지 설명합니다.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - lean/KLawC.lean
  - lean/KLawC/Core.lean
  - lean/KLawC/Theories.lean
  - lean/KLawC/Core/Level.lean
  - lean/KLawC/Core/Refs.lean
  - lean/KLawC/Core/Deontic.lean
  - lean/KLawC/Core/Arith.lean
  - lean/KLawC/Core/Farkas.lean
  - lean/KLawC/Core/Fine.lean
  - lean/KLawC/Core/Bracket.lean
  - lean/KLawC/Core/Cap.lean
  - lean/KLawC/Core/Deleg.lean
  - lean/KLawC/Core/Calendar.lean
  - lean/KLawC/Core/Period.lean
  - lean/KLawC/Core/Readings.lean
  - lean/KLawC/Core/OpenTexture.lean
  - lean/KLawC/Core/Equiv.lean
  - lean/KLawC/Core/Mirror.lean
  - lean/KLawC/Core/Quorum.lean
  - lean/KLawC/Core/Hours.lean
  - lean/KLawC/Core/Surcharge.lean
  - lean/KLawC/Core/Limitation.lean
  - lean/KLawC/Theories/Fit.lean
  - lean/KLawC/Theories/Restrict.lean
  - lean/KLawC/Theories/Specialis.lean
  - lean/KLawC/Theories/DutyClash.lean
  - lean/KLawC/Theories/Consistency.lean
  - lean/KLawC/Theories/GraphCheck.lean
  - lean/KLawC/Theories/Cover.lean
  - lean/KLawC/Theories/EarleyCert.lean
  - lean/KLawC/Theories/LocalReserve.lean
  - lean/KLawC/Theories/TreatyLevel.lean
  - lean/KLawC/Theories/ResolutionCert.lean
  - lean/KLawC/AuditCmd.lean
  - lean/KLawC/Audit.lean
  - lean/KLawC/Examples/Yaksa.lean
  - lean/KLawC/Examples/LocalFine.lean
  - scripts/check.sh
keywords:
  - Lean 커널
  - 일반 정리
  - Core
  - Theories
  - 공리 감사
---

# Lean 커널 정리 해설

이 장은 `lean/KLawC/` 아래의 손으로 쓴 Lean 파일을 하나씩 엽니다. 이 파일들이 klaw의 **커널**입니다. 생성기(`crates/klaw-emit`의 `kernel_tree`)는 `Core.lean`·`Theories.lean`·`AuditCmd.lean`과 `Core/`·`Theories/` 아래 파일을 생성 프로젝트에 그대로 복사하고, 생성된 정리는 모두 여기 있는 정의와 정리를 **적용만** 합니다. 예제(`Examples/`)와 `Audit.lean`은 복사하지 않습니다. 생성 프로젝트의 감사는 샤드마다 따로 실행합니다(12장). 그러니 이 장의 정리들을 이해하면 klaw가 "증명했다"고 말하는 것의 바닥을 이해하는 셈입니다.

증명 본문(`by …` 뒤)은 다루지 않습니다. 진술만 읽어도 무엇이 보장되는지 알 수 있습니다. Lean 문법이 낯설면 5장 3절을 먼저 보세요.

## 지도

```text
lean/KLawC.lean            루트: Core, Theories, Examples.Yaksa, Audit 를 import
lean/KLawC/
├── Core/                  어휘와 판정 함수
│   ├── Level.lean         위계
│   ├── Refs.lean          조문 트리와 인용 판정
│   ├── Deontic.lean       규범, 상황, 충돌, 무모순 정리
│   ├── Arith.lean         수치 구간, 법률유보 타입
│   ├── Farkas.lean        선형 제약 인증서
│   ├── Fine.lean          과태료 상한
│   ├── Bracket.lean       누진 구간표
│   ├── Cap.lean           위임 한도
│   ├── Deleg.lean         위임 근거 대조
│   ├── Calendar.lean      그레고리력 날짜
│   ├── Period.lean        기간 계산 (민법 제157조~제160조)
│   ├── Readings.lean      '모든 읽기', '어떤 읽기'
│   ├── Equiv.lean         국세·지방세 세율표 함수 동치
│   ├── Mirror.lean        국세 ↔ 개인지방소득세 값 대응
│   ├── Quorum.lean        결의·보유 비율 요건의 포함 관계
│   ├── Hours.lean         근로시간 상한과 연장 허용
│   ├── Surcharge.lean     과징금 산정 단계의 합성
│   ├── Limitation.lean    공소시효 표
│   └── OpenTexture.lean   열린 개념 (이름표만; opaque 선언 없음)
├── Theories/              한 번 증명해 두는 일반 정리
│   ├── Fit.lean           '이 법에 적합'
│   ├── Restrict.lean      행위 한정어
│   ├── Specialis.lean     특별법 우선
│   ├── DutyClash.lean     동시 이행 불가
│   ├── Consistency.lean   폭발 원리 방지
│   ├── GraphCheck.lean    그래프 도달·고립
│   ├── Cover.lean         덮개: 빠짐없는 4분류
│   ├── EarleyCert.lean    Earley 차트 인증서 검사
│   ├── LocalReserve.lean  조례의 법률유보 (지방자치법 제28조제1항 단서)
│   ├── TreatyLevel.lean   조약의 위계 읽기
│   └── ResolutionCert.lean 선형 Resolution 무모순 인증서
├── Examples/Yaksa.lean    실제 예: 약사법 제21조의2 제2항
├── Examples/LocalFine.lean 합성 예: 조례 과태료의 근거 상한
├── AuditCmd.lean          #audit_axioms 명령 정의
└── Audit.lean             공리 감사 실행
```

모듈 목록의 정본은 `Core.lean`과 `Theories.lean`의 import 목록입니다. 새 파일을 만들면 이 목록에 넣어야 빌드와 공리 감사에 들어갑니다. `scripts/check.sh`가 import 누락을 따로 검사하지는 않으므로, 목록에서 빠진 파일은 조용히 빠질 수 있습니다. 루트 `KLawC.lean`은 `Core`, `Theories`, `Examples.Yaksa`, `Audit`를 import하고, `Audit.lean`은 여기에 `Examples.LocalFine`까지 더해 감사합니다.

---

## Core/Level.lean — 위계

| 이름 | 종류 | 뜻 |
|---|---|---|
| `Level` | 열거형 | `constitution`, `statute`, `presDecree`, `ministerial`, `admRule`, `ordinance`, `localRule` |
| `Level.rank` | 함수 | 0(헌법)부터 6(지자체 규칙)까지 번호. 작을수록 상위 |
| `Level.above a b` | 함수 | a가 b보다 엄격히 상위인가 (`rank a < rank b`) |
| `above_irrefl` | 정리 | 어떤 위계도 자기 자신보다 상위가 아니다 |
| `above_trans` | 정리 | a가 b 위이고 b가 c 위이면 a는 c 위다 |

같은 번호 안(총리령과 부령)에는 위아래가 없습니다.

## Core/Refs.lean — 조문 트리와 인용 판정

7장에서 자세히 설명했습니다. 요점만 다시 정리합니다.

| 이름 | 뜻 |
|---|---|
| `Art` | 조문 하나: 번호, 생존 여부, 항, (항, 호), 삭제된 항, (항, 호, 목) |
| `ATree` | 조 번호로 정렬된 이진 탐색 트리. `find?`는 log 단계 |
| `Law` | 법령: 트리 + 같은 번호의 나머지 사본(`dups`) + 별표·서식(`annexes`) |
| `Ref` | 인용: 발신 법령·조, 수신 법령·조·항·호·목 |
| `Art.matches x r` | 사본 x가 인용 r을 만족하는가 (항 없는 조의 호, 삭제된 항, 목 처리 포함) |
| `Ref.spec r` | 명세: 발신 조가 살아 있고, 모든 사본 가운데 만족하는 것이 있다 |
| `Ref.ok r` | 빠른 길: 트리에서 찾은 사본으로 확인, 실패하면 명세 |
| `ATree.find_mem`, `find_code` | 트리에서 찾은 것은 트리 목록에 있고 번호가 맞다 |
| `Ref.ok_sound` | **빠른 길이 참이면 명세도 참** |
| `mkRefs` | 생성 코드가 인용 목록을 한꺼번에 만드는 보조 함수 |
| `mergeTree`, `checkRefsSorted_sound` | 수신 조문 번호 순으로 정렬된 인용 목록을 `ATree` 위에서 단일 패스로 검증 |
| `RefGroup`, `checkRefChunk_sound` | 여러 법령 쌍 인용 묶음을 청크 단위의 단일 `decide +kernel` 정리로 일괄 검증 |

`mkP2`, `cA`, `appA` 같은 짧은 이름들은 **단형 생성 보조자**입니다. 생성 코드가 수십만 개의 튜플과 리스트를 쓸 때, Lean이 타입을 추론하느라 시간을 쓰지 않도록 타입을 고정해 둔 약어입니다. 뜻은 그냥 짝 만들기, 리스트에 붙이기입니다.

## Core/Deontic.lean — 규범과 충돌

klaw 의미 검사의 중심입니다(3장, 9장).

### 정의

| 이름 | 뜻 |
|---|---|
| `Mod` | 양상: `obl` 의무, `perm` 허용, `proh` 금지, `nopower` 권한 없음 |
| `opposed m1 m2` | 반대 양상인가: 의무↔금지, 허용↔금지, 의무↔권한 없음, 허용↔권한 없음 |
| `Norm` | 규범: 양상, 행위 번호, 조건 리터럴 목록 `(원자, 부정 여부)`, 예외 원자 목록 |
| `Val` | 상황: 원자 번호 → 참/거짓 |
| `lit v c` | 상황 v에서 리터럴 c가 참인가 |
| `Norm.applies n v` | 조건이 모두 참이고 예외가 하나도 참이 아니다 |
| `clash a b v` | 같은 행위, 반대 양상, 둘 다 적용 |
| `Norm.atoms n` | 규범이 쓰는 원자 목록 |
| `ofList T` | 목록 T의 원자만 참인 상황 |
| `subsets A` | A의 모든 부분 목록 = A 위의 모든 진리값 배정 |

### 정리

| 정리 | 쉬운 말 |
|---|---|
| `clash_all` | 조건·예외가 없는 두 규범이 같은 행위에 반대 양상이면 **모든** 상황에서 충돌한다 (B 등급 정리) |
| `clash_false_of_contra` | 한쪽 조건에 x, 다른 쪽 조건에 x의 부정이 있으면 어떤 상황에서도 충돌하지 않는다 |
| `clash_false_of_cond_exc` | 한쪽 조건에 x(긍정), 다른 쪽 예외에 x가 있으면 충돌하지 않는다 |
| `clash_false_of_exc_cond` | 한쪽 예외에 x, 다른 쪽 조건에 x(긍정)가 있으면 충돌하지 않는다 |
| `clash_false_of_self_contra` | 한 규범 안에서 조건끼리 또는 조건과 예외가 모순되면 충돌하지 않는다 |
| `applies_congr` | 규범이 적용되는지는 **자기 원자의 값에만** 달려 있다 |
| `filter_mem_subsets` | 어떤 상황이든 A 위로 제한하면 `subsets A` 안의 하나와 같다 |
| `consistent_of_check` | A가 두 규범의 원자를 모두 포함하고, A 위의 **모든 배정**에서 충돌이 없으면, **모든 상황**에서 충돌이 없다 (열거 인증서) |

`consistent_of_check`의 논리가 흥미롭습니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 다만 배정 열거는 원자가 많으면 2^|A|로 커지므로, 생성기는 선형 Resolution 인증서(`Theories/ResolutionCert.lean`, 아래)를 함께 씁니다. 무모순 인증서를 만드는 원자 수 상한은 `crates/klaw-emit/src/checks.rs`의 `ATOM_CAP = 64`이며, 상한을 넘는 쌍은 인증서를 만들지 않고 건너뜀 건수로 셉니다. 상황(`Val`)은 무한히 많은 원자에 값을 주는 함수라서 직접 다 셀 수 없습니다. 하지만 `applies_congr` 덕분에 두 규범의 원자 밖의 값은 결과에 영향을 주지 않으므로, 유한한 A 위의 배정만 보면 충분합니다. 커널은 2^|A|개 배정을 계산으로 확인합니다.

## Core/Arith.lean — 수치 구간과 타입

### 구간 (`KLawC.Arith`)

| 이름 | 뜻 |
|---|---|
| `Iv` | 자연수 구간: 아래 끝 `lo`, 위 끝 `hi`(없으면 위로 열림), 끝이 열렸는지 `loOpen`, `hiOpen` |
| `Iv.mem i x` | 자연수 x가 구간에 드는가 |
| `Iv.memQ i p q` | 분수 p/q(q > 0)가 구간에 드는가. 나눗셈 없이 곱셈으로 비교 |
| `Iv.meet a b` | 두 구간의 교집합 |
| `Iv.isEmptyNat i` / `Iv.isEmptyQ i` | 자연수/유리수 구간이 비었는가. 열린 인접 구간 `(0, 1)`은 자연수로는 비고 유리수로는 비지 않는다 |
| `meet_mem`, `meet_memQ` | 두 구간에 다 드는 수는 교집합에 든다 (= 두 조문을 함께 만족하는 증인) |
| `isEmptyNat_not_mem`, `isEmptyQ_not_memQ` | 빈 구간에는 어떤 수도 들지 않는다 |
| `disjoint_sound` | **교집합이 비면 두 구간을 함께 만족하는 자연수는 없다** |
| `disjointQ_sound` | **교집합이 비면 두 구간을 함께 만족하는 분수도 없다** |

### 법률유보 타입 (`KLawC.Typing`)

| 이름 | 뜻 |
|---|---|
| `Clause` | 위계 번호, 양상, 위임 근거 인용 여부 |
| `wellTyped c` | 위계가 0~6이고, 법률 이상이거나, 근거가 있거나, 의무·금지·권한 없음이 아니면 참 |

## Core/Farkas.lean — 선형 제약 인증서

| 이름 | 뜻 |
|---|---|
| `Lin` | 선형 부등식 `a·x ≤ b` (계수 목록 `a`, 상수 `b`) |
| `dot`, `addv`, `smul` | 내적, 벡터 덧셈, 스칼라 곱 (구조적 재귀) |
| `sat x c` | 정수 배정 x가 부등식 c를 만족한다 |
| `comb ks cs` | 승수 ks로 부등식들을 곱해 더한 결합 부등식 |
| `check ks cs` | 승수 길이가 제약 수와 같고, 결합의 계수가 모두 0이며 상수가 음수인가 |
| `dot_addv`, `dot_smul`, `dot_zero`, `comb_le` | 보조 정리 (내적의 선형성, 결합 부등식도 성립) |
| `check_sound` | **인증서가 통과하면 모든 제약을 함께 만족하는 정수 배정은 없다** |
| `example_deadline_clash` | 합성 예시: "통지 10일 전까지"와 "통지 뒤 5일 이내 시행"은 함께 성립할 수 없다 (승수 [1, 1]) |

## Core/Fine.lean — 과태료 상한

| 이름 | 뜻 |
|---|---|
| `Fine` / `FineA` | 금액, 단일 상한 또는 근거 상한 목록, 출처 행 번호 |
| `Fine.ok f` / `FineA.ok f` | 단일 상한 이하 / 금액이 0이거나 어느 한 근거 상한 이하 |
| `Fine.all_within` / `FineA.all_within` | 목록 전체가 `ok`이면 모든 f가 상한 이내(또는 금액 0) |
| `Fine.over` / `FineA.over` | `ok`가 거짓이면 모든 근거 상한 < 금액 (반례) |

## Core/Bracket.lean — 누진 구간표

10장 5절에서 설명했습니다. `Row`(하한, 상한, 기본액, 기준액, 분자, 분모, 끝점 포함 여부), `Row.scaled`(값 × 분모), `Row.wf`, `adjacent`, `agreeAt`, `joins`, `pairs`, `Table.ok`, 정리 `Table.ok_sound`, `jump_sound`, `gap_sound`.

## Core/Cap.lean — 위임 한도

10장 6절에서 설명했습니다. `Item`(시행령 값, 법률 한도, 상한/하한, 엄격 여부), `Item.wf`, `Item.within`, `Item.ok`, 정리 `all_ok`, `over_upper`, `under_lower`.

## Core/Deleg.lean — 위임 근거 대조

하위 법령이 `법 제X조제Y항에서 "대통령령으로 정하는 W"`처럼 옮긴 위임 문구가 그 상위 조항에 있는지 봅니다(#205). 원문과 문구는 공백을 지운 코드포인트 목록(`List Nat`)입니다. `isInfix`(연속 부분열, 구조적 재귀)와 명세 정리 `isInfix_iff`(`isInfix p t = true ↔ ∃ s u, t = s ++ p ++ u`), 위계별 위임 표지 `marks`(`대통령령`·`부령`·`총리령` 뒤에 `으로`·`이`·`(`·`또는` 등), `Item`(위계, 문구, 인용 조항 원문, 증인 원문), 판정 `Item.verdict`(`exact`·`misplaced`·`drift`·`noDeleg`)를 둡니다. 정리 `exact_sound`, `misplaced_sound`, `drift_sound`, `noDeleg_sound`는 판정마다 원문에 대해 무엇이 참인지를 모든 입력에서 보입니다. 예를 들어 `noDeleg_sound`는 문구도, 그 위계의 어떤 위임 표지도 인용 조항 원문에 없다는 것입니다. 생성 모듈 `Delegs.lean`은 발견마다 `verdict = …`를 `decide +kernel`로 닫고 이 정리를 적용합니다. 원문을 조·항·호로 잘라 내는 일은 커널 밖(추출 단계, `klaw-verify` 저장소)입니다.

## Core/Calendar.lean — 그레고리력 날짜

7장 7절의 `invalidDate`에 씁니다. `leap`(윤년), `daysIn`(달마다 날 수, 재귀 없는 match), `Date.valid`, 정리 `valid_false_of_month`, `valid_false_of_gt`. 생성 모듈 `Dates.lean`은 원문에 나온 날짜마다 `Date.valid y m d = false`를 `decide`로 닫습니다.

## Core/Period.lean — 기간 계산 (민법 제157조~제160조)

7장의 `effectiveDate`·`validityExpired`·`provisionExpired`에 씁니다. `Day`(연, 월, 일), `succ`(다음 날), `pred`(전날), 무효 날짜와 연도 0은 `⟨0, 0, 0⟩`으로 거부하고, `addDays`, `shiftMonths`(n개월 뒤 해당한 날, 그 달에 없을 수 있음), `monthEnd`(제160조②③), `expiry`(기간의 말일), `elapsedDay`("공포 후 n 단위가 경과한 날" = 초일을 빼고 센 기간의 말일 다음 날), `lastDay`(초일 산입 여부 `zeroHour`를 읽기로 받음), `before`(날짜 순서).

| 정리 | 뜻 |
|---|---|
| `succ_valid` | 달력에 있는 날의 다음 날도 달력에 있다 |
| `succ_pred` | 전날의 다음 날은 그 날이다(서기 1년 뒤) |
| `elapsed_days` | "n일이 경과한 날"은 공포일의 n+1일 뒤 |
| `elapsed_months_of_exists` | 해당일이 있으면 "n개월이 경과한 날"은 기산일의 n개월 뒤 해당일 |
| `elapsed_months_of_missing` | 해당일이 없으면 그 달 말일의 다음 날(제160조③) |
| `elapsed_years` | 연은 12n개월 |

제161조(말일이 공휴일이면 다음 날)는 행위 기한의 규정이라 시행일 계산에 넣지 않습니다. 생성 모듈 `Periods.lean`은 어긋난 법령마다, 그리고 효력 기한이 지난 조항마다 정리 하나를 `decide`로 닫습니다.

## Core/Readings.lean — 읽기는 매개변수

| 정리 | 뜻 |
|---|---|
| `forall_readings` | `rs.all p = true`이면 모든 r ∈ rs에 대해 `p r = true` |
| `exists_reading` | `rs.any p = true`이면 어떤 r ∈ rs에 대해 `p r = true` |

Bool 계산과 "모든/어떤 읽기" 명제 사이의 다리를 한 번만 증명해 두고, 생성 코드는 `decide`로 Bool 쪽을 닫은 뒤 이 정리로 명제를 얻습니다.

## Core/OpenTexture.lean — 열린 개념

"정당한 사유", "상당한 기간" 같은 불확정 개념을 해석하지 않는다는 원칙을 문서로 남긴 파일입니다. 지금은 사람이 읽는 이름표 `Term`(원자 번호, 문구)만 정의하고, 생성 코드에서는 이런 개념이 조건 원자(번호)로만 나타납니다.

주의할 점이 하나 있습니다. 파일 머리 주석은 "이 파일에서만 `opaque`로 선언한다"고 적어 두었지만, 실제 `scripts/check.sh`의 금지 토큰 검사는 `lean/KLawC/` 전체에서 `opaque` 선언을 예외 없이 막습니다. 즉 지금 게이트 아래에서는 이 파일에도 `opaque` 상수를 둘 수 없습니다. 불확정 술어를 상수로 둘 필요가 생기면 검사 규칙부터 바꿔야 합니다.

---

## Theories/Fit.lean — '이 법에 적합'

| 이름 | 뜻 |
|---|---|
| `CNFClause` | 절 = 리터럴의 논리합 |
| `sat cs v` | 상황 v에서 모든 절이 참 |
| `fitClause fit b` | 금지 규범 b에 대한 적합 제약: ¬적합 ∨ ¬(b의 조건이 모두 서고 예외가 모두 거짓) |
| `lit_neg` | 부정 리터럴의 값은 원래 리터럴 값의 반대 |
| `fit_resolves` | **a가 '적합'을 조건으로 갖고 상황이 b에 대한 적합 제약을 만족하면, a와 b는 충돌하지 않는다.** b의 조건·예외 개수와 무관 |
| `fit_resolves_all` | 금지 규범이 여럿이어도 모두에 대해 성립 |

## Theories/Restrict.lean — 행위 한정어

| 이름 | 뜻 |
|---|---|
| `meets w R` | 이행 w가 한정어 목록 R을 모두 만족 |
| `covers Ra Rb` | Rb의 한정어가 모두 Ra에 있다 |
| `coexist` | `covers Ra Rb = false`이면 Ra를 만족하고 Rb를 만족하지 않는 이행이 **있다** |
| `unavoidable` | `covers Ra Rb = true`이면 Ra를 만족하는 **모든** 이행이 Rb도 만족한다 |
| `inW lo hi t` | 값 t가 구간 [lo, hi] 안 |
| `subW` | 구간 포함 |
| `window_unavoidable` | 의무 구간이 금지 구간에 포함되면 의무 구간 안의 모든 값이 금지 구간에 든다 |

머리말이 스스로 한계를 적습니다. 원자를 해석하지 않으므로 `coexist`는 "공존하는 해석이 있다"는 뜻이지 충돌이 없다는 증명이 아닙니다.

## Theories/Specialis.lean — 특별법 우선

| 이름 | 뜻 |
|---|---|
| `subsumes g s` | g의 요건 리터럴과 예외 원자가 모두 s의 요건과 예외에 있다 |
| `special_case` | s의 요건이 성립하면 g의 요건도 성립한다 |
| `special_case_applies` | s가 적용되면(요건 성립·예외 불성립) g도 적용된다 |
| `clash_without_priority` | (같은 행위·반대 양상이면 g에 예외가 있더라도) 우선순위 없이는 s가 적용되는 모든 상황에서 충돌한다 |
| `yieldTo g s v` | g가 s에 양보한 뒤의 적용: g가 적용되고 s는 적용되지 않음 |
| `effClash g s v` | 양보한 뒤의 충돌 |
| `resolves` | **양보한 뒤에는 어떤 상황에서도 충돌이 없다** |

`resolves`는 g와 s가 무엇이든 성립하는 아주 일반적인 정리입니다. 정리 자체는 "양보하면 충돌이 없다"는 당연해 보이는 사실이지만, 이것을 생성 코드와 연결하면 "이 쌍의 해소는 원문 표지(또는 요건 포함)가 정한 우선순위 하나에만 기댄다"는 것이 진술로 드러납니다.

## Theories/DutyClash.lean — 동시 이행 불가

| 이름 | 뜻 |
|---|---|
| `both w a b` | 이행 w에서 두 행위가 모두 이행됨 |
| `dutyPair a b v` | 두 규범이 모두 의무이고 상황 v에서 함께 적용됨 |
| `mutex a b` | 배경 제약: 두 행위는 함께 이행할 수 없다 |
| `mutex_not_both` | 배경 제약 아래에서는 두 행위가 함께 이행되지 않는다 |
| `fulfills v w n` | 이행 w가 규범 n의 의무를 지킨다 |
| `duty_clash` | **두 의무가 함께 적용되고 배경 제약이 성립하면, 두 의무를 모두 지키는 이행은 없다** |

정리는 있지만 문장에서 배타 행위를 뽑아 연결하는 일은 아직 하지 않습니다.

## Theories/Consistency.lean — 폭발 원리 방지

| 이름 | 뜻 |
|---|---|
| `oblA`, `prohA` | 같은 행위에 대한 무조건 의무와 무조건 금지 |
| `conflicting_pair_exists` | 언제나 충돌하는 규범 쌍이 값으로 존재한다 |
| `conflict_not_explosive` | 충돌이 있어도 Lean 논리에 거짓이 들어오지 않는다는 형식적 표지 |

## Theories/GraphCheck.lean — 그래프 도달·고립

| 이름 | 뜻 |
|---|---|
| `step es cur` | 간선 하나로 닿는 노드를 중복 없이 더함 |
| `reachFrom es n cur` | 연료 n만큼 `step`을 되풀이 (구조적 재귀) |
| `reachOf es s` | s에서 한 간선 이상으로 닿는 노드 (연료 = 간선 수 + 1) |
| `reachPairs`, `isolated`, `sameSet` | 도달 쌍, 고립 노드, 집합 같음 |
| `step_mem`, `reachFrom_mem` | 이미 닿은 노드는 계속 남는다 |
| `edge_sub_reach` | 간선 (a, b)가 있으면 b는 a의 도달 집합에 든다 (건전성의 한 조각) |

이 결정 함수와 다른 구현의 결과를 대조하는 단계는 지금 `scripts/check.sh`에 없습니다. 도달·고립 판정의 근거는 이 파일의 정리뿐입니다.

## Theories/Cover.lean — 덮개

4장 10절과 9장 7절에서 설명했습니다.

| 이름 | 뜻 |
|---|---|
| `lits n` | 규범이 적용되려면 성립해야 하는 리터럴 (조건은 그대로, 예외는 거짓) |
| `holds v L` | 상황 v에서 리터럴 목록 L이 모두 성립 |
| `consistent L` | L에 같은 원자가 참과 거짓으로 함께 나오지 않는다 |
| `witness L` | 참을 요구받은 원자만 참인 상황 |
| `sat_iff_consistent` | **L을 성립시키는 상황이 있다 ⟺ L이 consistent** (양방향) |
| `clash_eq` | `clash`를 리터럴 목록으로 다시 쓴 꼴 |
| `Unit` | 말뭉치 단위: 읽은 규범(`parsed`) 또는 읽지 못한 문장(`opaque`) |
| `Interp` | 읽지 못한 문장의 해석: 규범이거나 규범이 아님 |
| `Verdict` | `clashAll`, `clashSome`, `free`, `undetermined` |
| `classifyNorms a b` | 읽은 규범 두 개의 판정 (같은 행위·반대 양상은 호출하는 쪽이 보장) |
| `classify u w` | 어떤 두 단위에도 답하는 전체 함수 |
| `Means u w verdict` | 각 판정의 뜻 (모든 해석·모든 상황에 대한 진술) |
| `classify_sound` | **`classify`가 내는 모든 판정은 그 뜻대로 성립한다** |
| `free_sound`, `some_sound`, `all_sound` | 생성 코드용: 규범 쌍의 판정이 각각이면 그에 맞는 충돌 성질이 성립 |

읽지 못한 문장 둘이 같은 문장(같은 번호)이면 `free`로 판정하는 것이 눈에 띕니다. 같은 문장은 어떻게 해석하든 한 규범이고, 한 규범은 자기 자신과 반대 양상일 수 없기 때문입니다(`opposed_irrefl`).

---

## AuditCmd.lean, Audit.lean — 공리 감사

5장 7절에서 설명했습니다. `AuditCmd.lean`이 `#audit_axioms` 명령을 정의합니다. 이 명령은 `KLawC`로 시작하는 모든 모듈의 선언(내부 이름은 빼되 `private`는 포함)을 모아, 각 선언이 쓰는 공리를 수집하고, `propext`, `Classical.choice`, `Quot.sound` 밖의 공리가 있으면 빌드를 실패시킵니다. `Init`, `Std`, `Lean` 모듈은 훑지 않아 빠릅니다. `Audit.lean`은 모든 모듈을 import한 뒤 이 명령을 실행합니다.

`AuditCmd.lean`만 Lean 메타 프로그래밍(`import Lean`)을 씁니다. 금지 토큰 검사는 이 파일에도 그대로 적용됩니다(주석 줄은 제외).

## Examples/Yaksa.lean — 실제 예

1장과 3장에서 따라간 「약사법」 제21조의2 제2항입니다. 손으로 쓴 예이지만 생성 코드와 같은 어휘(`Norm`, `clash`, `fit_resolves_all`)를 씁니다.

| 이름 | 뜻 |
|---|---|
| `A` | 의무: 신고를 받았고(0) 이 법에 적합하면(1) 수리 |
| `B11`, `B12` | 읽기 1의 금지 둘: (약사도 한약사도 아님), (제5조 해당) |
| `B21`, `B22` | 읽기 2의 다른 묶음 |
| `R1`, `R2`, `readings` | 두 읽기와 그 목록 |
| `witness_R1`, `witness_R2` | 원자를 독립으로 보면 두 읽기 모두 충돌 증인이 있다 |
| `no_conflict_all_readings` | 적합 제약 아래에서는 모든 읽기, 모든 상황, 모든 금지 규범에 대해 충돌이 없다 |

---

## 새로 더해진 Core 모듈

| 파일 | 무엇을 정하나 | 핵심 정리 |
|---|---|---|
| `Equiv.lean` | 국세·지방세 세율표(`Bracket.Row` 목록)의 함수 동치. R1은 같은 입력에서 국세가 지방세의 10배, R2는 입력도 10배로 바꿨을 때 출력이 10배 | `r1_sound`, `r2_sound`, `counterexample_sound` |
| `Mirror.lean` | 개인지방소득세 값과 대응 국세 값의 관계: 같거나 10분의 1. 분수는 나눗셈 없이 엇갈려 곱해 비교 | `all_ok`, `local_unmatched`, `national_unmatched` |
| `Quorum.lean` | 결의·보유 비율 요건(선형 부등식의 논리합)끼리의 포함 관계. Farkas 인증서를 재사용 | `covers_sound`, `entails_sound` |
| `Hours.lean` | 근로시간 금지 상한과 연장 허용의 충돌. 적용 대상(`Scope`)의 포함·서로소와 시간 한도를 함께 봄. 시간 단위는 분 | `sub_sound`, `disj_sound`, `no_clash_of_disj`, `no_clash_of_le`, `clash_on_meet`, `sub_clash_all` |
| `Surcharge.lean` | 과징금 산정 단계(기본 단계 + 가중 단계 목록 + 자르는 문장)의 합성이 법정 상한 안에 드는지 | `path_bound`, `stages_within`, `clamp_within`, `Wit.exceeds` |
| `Limitation.lean` | 공소시효 표(형 종류·장기 → 기간). 수식 분포(`dist`)는 읽기로 남기고, 장기를 경계에서 잘라 유한하게 만듦 | `periods_clip`, `spec_clip`, `forall_of_all` |

생성 모듈로는 각각 `Mirrors.lean`, `Quorums.lean`, `HoursChecks.lean`, `Surcharges.lean`, `Limitations.lean` 같은 루트 모듈이 대응합니다(12장). `Equiv`의 생성 쪽 이름은 이 저장소 코드만으로는 확정하지 않았습니다.

## 새로 더해진 Theories 모듈

| 파일 | 무엇을 정하나 | 핵심 정리 |
|---|---|---|
| `EarleyCert.lean` | 문장 파서가 낸 Earley 차트(항목마다 예측·읽기·완성 근거 포함)를 커널이 다시 확인. 빠짐없음(놓친 읽기 없음)은 닫힘 검사로 따로 다룸 | `valid_sound`, `parsed_of_valid`, `closed_spec` |
| `LocalReserve.lean` | 조례 의무·금지가 지방자치법 제28조제1항 단서(법률유보)를 지키는지. 갈리는 해석 네 곳은 `Reading` 매개변수로 남김. 누가 받는지·근거가 있는지의 분류 자체는 증명하지 않음 | `strict_least`, `resident_unbased`, `all_unreserved` |
| `TreatyLevel.lean` | 조약의 국내법 위계 읽기 세 가지(별도 위계 / 국회 비준 동의 여부 / 항상 법률)를 매개변수로 남김 | `treaty_below_constitution`, `distinct_incomparable`, `unknown_ratification_incomparable` |
| `ResolutionCert.lean` | 두 규범의 동시 적용 조건이 불만족임을 선형 Resolution 반박 사슬로 확인. 배정 열거(`consistent_of_check`)의 대안 | `checkRes_sound`, `consistent_of_res`, `consistent_of_res_extra` |

`Examples/LocalFine.lean`은 조례 과태료 합성 견본으로, 원 단위 상한과 면탈 배수 상한을 따로 두어 단위가 섞여 비교되지 않게 한 꼴을 보입니다(`goodWon_ok`, `goodTimes_ok`, `bad_over`).

## 이 커널이 지키는 규칙

`docs/RIGOR.md` 7절과 실제 `scripts/check.sh`를 한곳에 모으면 다음과 같습니다. 검사 스크립트가 실제로 막는 것과, 문서·검토로만 지키는 것을 구분했습니다.

| 규칙 | 지키는 장치 |
|---|---|
| `axiom`, `opaque`, `sorry`, `admit`, `implemented_by` 금지 | `check.sh` 2단계 금지 토큰 검사(`lean/KLawC/` 전체, 주석 줄 제외, 예외 없음), 공리 감사 |
| `native_decide`, `partial`, `unsafe`, `extern` 금지 | 토큰 검사에는 없음. `native_decide`가 남기는 공리는 공리 감사가 잡고, 나머지는 코드 검토 |
| `decide`로 닫는 함수는 구조적 재귀로만 | 코드 검토, 커널 환원 |
| 일반 정리를 한 번 증명하고 생성 코드는 적용만 | 생성기 설계 |
| 생성 파일(`Checks/`, `Refs/`, `Laws/` 등)은 손으로 고치지 않음 | 생성 파일 머리의 "생성됨: 손으로 고치지 말 것" |
| 사람 확인이 필요한 진술 옆에 `-- REVIEW: #이슈번호` | 문서 관행. 태그 형식을 검사하는 단계는 지금 `check.sh`에 없음 |
| 모든 모듈이 `Core.lean`·`Theories.lean`에서 import됨 | import 목록이 정본. 누락을 검사하는 단계는 없음 |
| 커널 재검사(`leanchecker --fresh KLawC`) | `check.sh`에는 없음. CI `kernel-replay` 작업만 수행(15장) |

# klaw — 한국 법령 컴파일러와 Lean 4 검증

법령 원문(법제처 XML)을 결정적 컴파일러로 분석해 Lean 4 정리로 옮기고, Lean 커널로 인용 구조, 규범 충돌, 수치 모순, 위임 범위를 검사합니다. 실행 중에는 LLM을 쓰지 않으므로, 같은 입력에서는 늘 같은 결과가 나옵니다.

- 대상 위계: 헌법 → 법률 → 시행령 → 시행규칙 → 행정규칙 → 조례·규칙
- 근거 자료: 공식 원문, 판례, 헌재결정례, 법령해석례만 씁니다. 학설은 쓰지 않습니다.
- 해석이 갈리면 하나를 고르지 않습니다. 가능한 읽기를 매개변수로 남겨 두고 "모든 읽기에서" 또는 "어떤 읽기에서"로 증명합니다.
- 발견은 가치중립적 사실로만 적습니다. "인용 대상 조문이 없다", "상황 W에서 두 규범이 같은 행위에 반대 양상을 준다" 같은 문장입니다. 입법이 옳은지, 의도가 무엇인지는 다루지 않습니다.

> 법령 원문 데이터는 이 저장소에 없습니다. law.go.kr Open API로 직접 받아야 합니다.

## 구조 한눈에

```
원문 XML ─▶ [1 parse] ─▶ [2 resolve] ─▶ [3 check] ──────────────▶ Lean: Refs/R*.lean    (버킷 단위 인용 존재 증명)
                │                                                  Laws/B*.lean    (버킷 단위 조문 골격)
                └▶ [5 lex] ─▶ [6 parse: Earley+SPPF] ─▶ [7 IR 검사] ─▶ Lean: Checks/C*.lean  (충돌 증인·무조건 충돌)
                                                                    Checks/F*.lean  (적합 요건으로 해소, 일반 정리)
                                                                    Checks/R*.lean  (행위 한정어 공존, 일반 정리)
                                                                    Checks/K*.lean  (무모순 인증서)
                                                                    Checks/Q*.lean  (수치 구간 모순)
                                                                    Checks/P*.lean, W*.lean (과태료 상한 초과·이내)
                                                                    Checks/Z*.lean  (기한 차이 제약 Farkas 인증서)
                                                                    Checks/T*.lean  (법률유보 타입 오류 후보)
                                                                    Shards/S*.lean  (400모듈 단위 샤드·공리 감사)
```

| 디렉터리 | 내용 |
|---|---|
| `ksem/` | 주 파이프라인(클라우드 판). 전처리, 링커, 문장 문법, IR 검사, Lean 생성 |
| `ksem/_ksem_fast.c` | Earley·SPPF·의미 평가 가속용 C 확장. 순수 파이썬 경로와 동치이며 툴체인이 없으면 자동으로 파이썬 경로로 폴백합니다 |
| `ksem/knp.py`, `ksem/kfine.py` | Kiwi 0.25.1 기반 형태소 명사구 층(템플릿·디스크 캐시), 본문·별표 과태료 금액과 상한 추출·대조 |
| `ksem/kamend.py`, `ksem/fidelity.py` | 개정문을 이전 본문에 적용해 통합본과 대조, 규범 레코드가 원문 절과 맞는지 검사 |
| `ksem/analysis.py` | 컴파일러 분석 기법 모음(문법 린트, SCC, 지배자, 도달 정의, Datalog, Farkas 인증서 등). 기법별 상태는 [docs/RIGOR.md](docs/RIGOR.md) 11절 |
| `compiler/` | 맥 판 앞단과 링커. `--jobs` 병렬 실행을 지원하고 골격 인식률은 99.86%입니다. `ksem/merge_report.py`로 인용 오류·조문 수·위임·정의 충돌 4종 교차검증을 합니다 |
| `lean/` | 손으로 쓴 Lean 커널과 증명 예시. `lake build` |
| `pilot/` | v0.1 시범판. 헌법·국회법의 의결 정족수를 손으로 형식화했고, 실제 탄핵 표결 5건을 테스트로 씁니다 |
| `tests/` | 회귀 테스트, 기법별 시험, 손으로 쓴 견본 XML. `test_benchmark.py`(합성 견본 `samples/sample_ext/` 재현율·정밀도·증분 동치), `test_audit_counterexamples.py`(감사 반례·건전성 검증), `test_perf_equiv.py`(C 확장·템플릿 캐시·병렬·증분 동치 및 경계 조건 시험)을 포함합니다 |
| `scripts/check.sh` | 전체 검사. CI도 이 스크립트를 돌립니다 |
| `scripts/render_review.py` | 발견을 검토 카드로 만들고, 두 스냅샷의 발견 차이를 보고합니다 |
| `docs/` | [ROADMAP.md](docs/ROADMAP.md)(로드맵), [RIGOR.md](docs/RIGOR.md)(엄밀성 설계), [REVIEW.md](docs/REVIEW.md)(검토 흐름), `reading/`(정독 노트) |

## 컴파일러 로직 안내 (`ksem/`)

| 단계 | 하는 일 | 코드 |
|---|---|---|
| 1 parse | 법령·자치법규·행정규칙 XML과 별표를 조/항/호/목 트리로 읽습니다. 호가지번호(제1호의2), 6자리 조례 조문번호, 본문만 있는 조문, 조문별 시행일(`--date`) 필터를 처리하고 Text 층 원문 왕복(`roundtrip`)을 검증합니다 | `klawc.py: parse_law_xml`, `articles_from_text`, `parse_annex` |
| 2 resolve (링커) | "「민법」 제3조", "같은 법", "이 영", "「X」 중 제N조", "제2항제3호", 목(目)·항 없는 조의 호·별표 인용과 "제1조부터 제3조까지 및" 범위(`art_range`)·목록을 해석합니다. 대상 법이 모호하면 후보를 남깁니다 | `klawc.py: resolve`, `CITE`, `REL_PI`, `LIST_GAP`, `bare_law_before` |
| 3 check (구조) | 없는 조·항·호·목·별표나 삭제된 조·항 인용(A), 항 없는 조의 호 인용, 중복 조문, 지배자 트리 위임 사슬과 위임 미이행 후보, 준용 순환(항 단위, "~를 준용한다"의 목적어만), 부칙 시행일 충돌 | `klawc.py: check`, `tarjan` |
| 헌재 대조 | 위헌·헌법불합치 결정이 난 조문이 아직 원문에 있는지, 개선입법 시한이 지났는지 봅니다 | `klawc.py: detc_check` |
| 5 lex | 인용, 괄호, 서술어 패턴을 정규식으로 토큰으로 나눕니다. 술어 표(`PRED_RULES`)와 조사(받침)를 분석합니다 | `ksem.py: lex_refs`, `lex_pred`, `tags` |
| 6 parse | 격자(lattice) 단어 태깅 → 문맥자유문법 + Earley → 이진화 SPPF → 집합 값 속성 평가(lazy K-best). `_ksem_fast.c` C 확장(순수 파이썬 동치·자동 폴백)으로 가속하고, 비용이 같고 IR이 다른 해는 **읽기(reading)**로 남기며 절단 시 `readings_truncated`를 기록합니다 | `ksem.py: R`(문법), `earley`, `evaluate`, `rank`, `_ksem_fast.c` |
| 7 IR 검사 | `knp.py` 명사구 층(범위 모호성 읽기 보존)을 포함해 규범 IR(주체, 양상, 행위, 조건, 예외)을 LPT 스케줄링 병렬로 검사합니다. `다음 각 호` 열거·조응어·준용 치환(`"A"는 "B"로 본다`), 스코프 도달 정의·호 라벨 동치, 수치 구간, 과태료 상한(`kfine.py`), 기한 차이 제약 Farkas 인증서(`Checks/Z*`), 법률유보를 봅니다 | `ksemcheck.py: check_norm_shard`, `resolved`, `check_qty_shard`, `check_def_shard`, `deadlines` |
| emit | 법령·인용을 버킷(`Laws/B*`, `Refs/R*`)으로 묶고 400모듈 단위 샤드(`Shards/S*`)마다 공리 감사를 둡니다. `--incremental`은 무변경 건너뛰기와 `--detc`·인자 변화를 감지합니다 | `klawc.py: emit`, `ksemcheck.py: emit_checks` |

등급:
- **A**: 구조 결함. 커널이 표를 계산해 확인합니다.
- **B**: 모든 상황에서 충돌합니다(`clash_all`).
- **C**: 증인 상황에서 충돌하거나, 읽기에 따라 충돌합니다.
- **M**: 기계적 신호입니다. 결함이라고 단정하지 않습니다.

## Lean 로직 안내 (`lean/KLawC/`)

| 파일 | 내용 |
|---|---|
| `Core/Level.lean` | 위계(`Level`)와 상하 관계 `above`. 비반사성, 이행성 증명 |
| `Core/Refs.lean` | 조문 트리(균형 BST `ATree`), 인용 `Ref`, `Ref.ok`(목·항 없는 조의 호·삭제된 항·별표 존재와 발신 조문 생존 확인), 단형 생성 보조자(`mkP2`, `cA`, `appA` 등). 링커 출력 전체를 이 판정으로 커널이 검사합니다 |
| `Core/Deontic.lean` | 규범 = 양상, 행위, 조건 원자, 예외 원자. `clash`(충돌), `clash_all`(무조건 충돌), `consistent_of_check`(2^n 배정 열거로 "모든 상황에서 무모순" 증명), `clash_false_of_contra`·`clash_false_of_cond_exc`·`clash_false_of_exc_cond`·`clash_false_of_self_contra`(서로 반대인 조건·예외 리터럴이 있으면 원자 수와 무관하게 무모순) |
| `Core/Arith.lean` | 수치 구간 `Iv`, `disjoint_sound`, 유리수 열린·닫힌 구간 `memQ`·`disjointQ_sound`(겹치지 않는 두 구간은 동시에 만족할 수 없음), 위계별 법률유보 타입 |
| `Core/Farkas.lean` | 선형 제약의 Farkas 인증서 검사 `check`와 건전성 정리 `check_sound`. 파이썬이 찾은 기한·금액 모순을 커널이 다시 확인합니다 |
| `Core/Fine.lean` | 과태료 금액과 상한 `Fine`, `Fine.all_within` |
| `Core/Readings.lean` | "모든 읽기에서", "어떤 읽기에서" 진술 |
| `Core/OpenTexture.lean` | 불확정 개념을 해석하지 않은 상수로 두는 곳. `opaque`는 이 파일에서만 씁니다 |
| `Theories/Fit.lean` | **일반 정리 `fit_resolves`**: "이 법에 적합하면 ~하여야 한다"는, '적합'이 금지 조건과 양립할 수 없다는 제약 아래서는 같은 법의 금지 규범과 *어떤 상황에서도* 충돌하지 않습니다. 열거 없이 한 번 증명하고, 생성된 `Checks/F*.lean`은 이 정리를 적용만 합니다 |
| `Theories/Restrict.lean` | 행위 한정어 정리. 금지 쪽에만 있는 한정어가 있으면 의무를 지키면서 금지를 피하는 이행이 있고(`coexist`), 금지의 한정어가 모두 의무 쪽에 있으면 피할 수 없습니다(`unavoidable`) |
| `Theories/DutyClash.lean` | 동시 이행 불가: 두 의무가 함께 적용되고 두 행위가 함께 이행될 수 없다는 제약이 있으면 두 의무를 모두 지키는 이행은 없습니다 |
| `Theories/GraphCheck.lean` | 도달·고립 계산의 결정 함수. `check.sh` 7c가 파이썬 Datalog 결과와 맞대어 봅니다 |
| `Theories/Consistency.lean` | 충돌은 `Bool` 계산 결과일 뿐입니다. 언제나 충돌하는 규범 쌍이 있어도(`conflicting_pair_exists`) Lean 논리에는 모순이 들어오지 않습니다 |
| `Examples/Yaksa.lean` | 실제 예: 약사법 제21조의2제2항. ① 원자를 서로 독립으로 보면 충돌 증인이 있고, ② 적합 제약 아래서는 문법이 내는 **모든 읽기**에서 충돌이 없습니다 |
| `AuditCmd.lean`, `Audit.lean` | 공리 감사. `KLawC`의 모든 선언(`private` 포함)이 `propext`, `Classical.choice`, `Quot.sound`만 쓰는지 빌드 중에 확인합니다. `Init`/`Std`/`Lean` 모듈 스캔을 건너뛰어 샤드별 감사를 가속하며, 생성 프로젝트는 모듈을 400개씩 샤드(`KLawC/Shards/S*.lean`)로 묶고 샤드마다 감사합니다 |

모든 증명은 `sorry`와 `native_decide` 없이 커널 `decide`나 일반 정리로 닫힙니다.

## 실행

```bash
# 전체 검사 (테스트, Lean 빌드, 공리 감사, 견본 끝에서 끝까지)
scripts/check.sh

# 견본으로 끝에서 끝까지
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx
cd /tmp/kx/lean && lake build

# 커널·예시만
cd lean && lake build

# 검증 세분도와 규범 레코드 충실도 측정
python3 ksem/granularity.py /tmp/kx

# 이전 실행과 견줘 바뀐 법령과 그것을 인용하는 법령만 알리고, 바뀐 것이 없으면 건너뜀
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx --incremental

# 발견을 검토 카드로, 두 실행의 발견 차이를 보고서로
python3 scripts/render_review.py --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md
python3 scripts/render_review.py --diff /tmp/old /tmp/kx --out /tmp/diff.md

# 앞단(compiler/) 병렬 실행과 ksem 교차 검증 리포트
python3 compiler/build.py --snapshot /tmp/snap --out /tmp/fe --jobs 4
python3 ksem/merge_report.py --fe /tmp/fe --sem /tmp/kx --out /tmp/kx/REPORT.md
```

실데이터는 `--raw <법령 body 디렉터리>`로 넣습니다. 자치법규는 `--context <법률 body>`로 상위법을 문맥으로 줍니다. 문장층 결과는 `ksem.py`와 `_ksem_fast.c` 해시를 키로 캐시되므로, 검사 단계만 고치면 캐시를 그대로 다시 씁니다.

## 지금까지의 결과 (2026-12-09 스냅샷)

- **법률 등 5,637건**
  - 골격 인식률 99.86%, 인용 해석률 97.9%, 문장 IR 98.4% (1,167,585 단위)
  - Lean 11,225 모듈 빌드 통과, sorry 0
  - 충돌 후보: 처음 435건(조문 쌍 147). 46건은 `fit_resolves`로 해소가 증명됨
  - 행위 한정어(곳·때·방법)를 비교한 뒤 27건(조문 쌍 15, 모두 C). 138쌍은 함께 지킬 수 있는 이행이 있음을 `Restrict.coexist`로 보였습니다([RIGOR.md 12절](docs/RIGOR.md))
- **자치법규 17,242건 (1차분)**
  - 문장 IR 96.95%
  - 원문 대조로 확인한 정의 충돌:
    - 고흥군 100원 택시 조례와 같은 조례 시행규칙의 "마을 대표자" (운영위원장 / 이·반장)
    - 계룡시 상수도 급수 조례와 그 시행규칙의 "급수공사" (공사 / 설비)
- **법령·행정규칙 통합 29,512건 (`law` + `admrul`, 헌재결정례 38,760건 대조)**
  - 원문 왕복 206,505 / 206,511(99.997%), 유효 인용 1,094,334 / 1,120,712(97.65%, 코퍼스 밖 11,275), 문장·항목 IR 96.63%(2,595,472 / 2,686,015 — 법률 97.44%, 대통령령 98.80%, 부령 98.95%, 행정규칙 95.35%), 법령 오류 0
  - 기본 논리·배타 조건 해소 2,070건(`Restrict.coexist` 973, 묵시적 특별규정 817, 같은 조 특칙 203, `fit_resolves` 57, 단서 18 등), 무모순 인증서 1개
  - Lean 4 커널 검증: 생성 모듈 311개(샤드 1개), `lake build` 329개 작업 통과, 공리 감사 345,878개 선언 통과(`sorry`·`native_decide` 0)
  - **원문 대조로 확인한 단일 규정 내 정의 중복·차이** (한 규정 안에서 같은 용어를 서로 다른 범위·기준으로 두 번 정의해, 본문 적용 대상이나 기준이 조문만으로 하나로 확정되지 않는 사례):
    - **국토교통부 부패신고 처리 및 신고자 보호 등에 관한 규정 — `"공직자"`**: 같은 `제2조`(정의) 안에 `"공직자"` 정의가 두 번 등장합니다. `제4호`는 국토교통부 소속 공무원·무기계약직 등 국토부 내부 직원 전체를, `제7호`는 「부패방지 및 국민권익위원회의 설치와 운영에 관한 법률」 제2조제3호의 자(산하 공직유관단체 임직원 등 포함)를 가리켜, 본문의 `"공직자"`가 국토부 내부 직원만 뜻하는지 산하 공공기관 임직원까지 포함하는지 조문만으로 확정할 수 없습니다.
    - **강원지방우정청 CS강사 운영에 관한 지침 — `"CS강사"`**: `제2조 제1항`에서 `"CS강사"`를 우체국 현장 CS교육 담당자 전체(`총괄국 CS강사` + `CS강사 POOL요원`)로 정의하면서, 같은 문장 안에서 하위 개념인 `총괄국 CS강사`에도 `(이하 'CS강사'라 칭한다)` 약칭을 붙였습니다. 이어 `제2조 제2항`은 `"CS강사"`를 `총괄국 CS 일상교육 수행 강사`로만 좁혀 정의해, 이후 조문에서 `"CS강사"`에 POOL요원이 포함되는지 여부가 갈립니다.
    - **국립나주병원 의무기록관리규정 — `"의무기록"`**: `제2조 제1항`은 진료·치료·결과를 기록한 문서 또는 정보로 정의하는 반면, `제11조 제1항`(완결도 관리)은 별도 표제어(`완결된 의무기록` 등) 대신 `"의무기록"` 자체를 입원부터 퇴원까지 진료의 모든 기록이 누락 없이 기록된 상태로 정의합니다. 정의 문구를 그대로 따르면 미완결 기록은 `"의무기록"`에 해당하지 않게 됩니다.
    - **(새만금개발청)·행정중심복합도시건설청 기술자문위원회 운영규정 — `"재심의"`**: 한 규정 안에서 같은 의결 명칭 `"재심의"`가 위원회별 절에 따라 서로 다른 요건을 가리킵니다. `제11조 제2항 제3호`(위원회)는 결함이 중대하여 일부·전부를 재작성한 뒤 다시 심의하는 경우를, `제39조 제2항 제3호`(신기술소위원회)는 원안대로 의결하는 것이 부적절하여 유보하는 경우를 뜻합니다.
  - **원문 대조로 확인한 상호 준용 순환** (두 조문이 서로를 준용해 형식적으로 순환 참조가 생기는 사례):
    - **국민권익위원회 부패행위 신고사무 운영지침 (`제25조 제5항` ↔ `제31조`)**: `제25조 제5항`은 조사결과 통지에 대한 이의신청 절차에 `제26조부터 제31조까지`를 준용하고, `제31조`는 재조사결과 통보·처리에 `제25조 및 제26조`를 항 한정 없이 준용합니다. `제31조`가 `제25조` 전체를 끌어오면서 다시 `제31조`를 준용하는 `제25조 제5항`까지 함께 포함되어 형식적으로 `제25조 제5항 → 제31조 → 제25조 제5항` 순환이 생깁니다(`제25조 제1항부터 제4항까지`처럼 순환 항을 제외하면 순환이 끊기는 구조).

## 한계

원문을 논리식으로 옮기는 단계가 충실한지는 증명하지 않고 측정합니다. 판례와 해석례를 테스트로 쓰고, 문법이 읽지 못한 문장은 "형식화 실패"로 따로 셉니다. 위임 미이행처럼 인용 번호만으로 판단할 수 없는 유형은 M 등급 후보로만 냅니다.

## 기여와 감사

기여 방법은 [CONTRIBUTING.md](CONTRIBUTING.md)에 있습니다. Lean을 몰라도 발견 사항을 원문과 대조해 "예/아니오"로 검토할 수 있습니다.

금지 토큰 검사, `opaque` 위치 제한, 공리 감사, `-- REVIEW` 태그와 이슈를 잇는 검토 흐름은 [kuil09/korea-constitution-lean](https://github.com/kuil09/korea-constitution-lean)에서 배웠습니다. 그 저장소의 코드는 가져오지 않았고 생각만 빌렸습니다. 영감을 준 [lexifina/lean-us-law](https://github.com/lexifina/lean-us-law)와 [Catala](https://catala-lang.org/)에도 감사합니다.

## 라이선스

[Apache License 2.0](LICENSE)을 따릅니다. Copyright 2026 klaw-lean4 contributors. 기여한 코드와 문서도 같은 라이선스로 들어옵니다(라이선스 제5조).

`tests/samples/`의 XML은 시험용으로 손으로 쓴 가짜 법령입니다. 실제 법령 원문은 저장소에 넣지 않습니다. 법령 원문 자체는 저작권법 제7조에 따라 보호받지 않는 저작물이지만, 수집한 데이터는 각자 law.go.kr Open API로 받아 씁니다.

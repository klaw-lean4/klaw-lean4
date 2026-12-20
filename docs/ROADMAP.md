# 로드맵

klaw의 개선·발전 계획입니다. 진행 상태는 맨 아래 표에 적고, 단계를 마칠 때마다 [RIGOR.md](RIGOR.md) 11절 표와 함께 고칩니다.

## 1. 현황 (2026-12-09 스냅샷)

- 법률 등 5,637건: 골격 인식률 99.86%, 인용 해석률 97.9%, 문장 IR 98.4%.
- 자치법규 17,242건(1차분): 문장 IR 96.95%.
- Lean 커널은 `sorry`·`native_decide` 없이 `decide`와 일반 정리로 닫히고, `#audit_axioms`와 `leanchecker --fresh`로 재검사합니다.
- 오탐 억제: `fit_resolves`, `Restrict.coexist`, 수치 비경계 마스킹이 회귀 테스트로 고정되어 있습니다.

### 막혀 있던 곳 (착수 전 기준선)

| 구분 | 내용 |
|---|---|
| 코드는 있으나 본 파이프라인에 연결되지 않음 | `analysis.py`의 도달 정의, 활성 변수, 지배자, union-find, hash-consing, Datalog, Fourier–Motzkin, 음의 순환, 기억 집합, `art_range`. 과태료 추출기 `kfine.py`와 `Core/Fine.lean`. 명사구 층 `knp.py` |
| 세분도 | 주체 80.9%, 대상 68.2%. 주체가 정의어와 일치하는 비율 14.3%. 충돌 후보 435건이 모두 C 등급 (RIGOR.md 12절) |
| 구조 사각지대 | 별표 미파싱. 목(目) 인용, 항 없는 조의 호 인용, 삭제된 항 인용이 커널 명세에 없음 |
| 증명 한계 | 무모순 인증서가 원자 12개를 넘으면 건너뜀(`ATOM_CAP`) |
| 규모 | 모듈 수만 개를 단일 `Audit.lean`이 import하는 구조. 증분 재검사 없음 |

## 2. 불변식

모든 단계가 [AGENTS.md](../AGENTS.md)와 [RIGOR.md](RIGOR.md) 0절을 따릅니다.

1. 실행 중에는 LLM을 쓰지 않습니다. 같은 입력은 같은 출력입니다.
2. 읽지 못한 문장은 채우지 않고 형식화 실패로 셉니다. 해석이 갈리면 읽기를 모두 남깁니다.
3. Lean은 `sorry`, `admit`, `native_decide`, 새 `axiom`, `partial def` 없이 구조적 재귀와 `decide`로 닫습니다.
4. 발견은 A/B/C/M 등급의 사실 진술로만 적습니다.
5. 법령 원문 데이터와 인증키는 커밋하지 않습니다.

## 3. 단계

### Phase 1. 연결과 구조 커널 완성

| 과제 | 대상 |
|---|---|
| 서로 반대인 조건 리터럴이 있으면 원자 수와 무관하게 무모순을 증명하는 정리 `clash_false_of_contra` | `Core/Deontic.lean`, `ksemcheck.emit_checks` |
| 커널 명세 확장: 목, 항 없는 조의 호, 삭제된 항, 별표 존재 | `Core/Refs.lean`, `klawc.py` |
| `제N조부터 제M조까지`를 `art_range`로 펼침 | `klawc.resolve` |
| 과태료 상한 검사를 본 파이프라인에 연결 | `kfine.py`, `ksemcheck.py`, `Core/Fine.lean` |
| Text 층 왕복 검사, `readings_truncated` 기록 | `klawc.py`, `ksem.py` |
| 두 구현(`compiler/`, `ksem/`) 교차 검증을 `check.sh`에 편입 | `scripts/check.sh`, `merge_report.py` |

### Phase 2. 세분도와 자료 흐름

| 과제 | 대상 |
|---|---|
| 주체·대상 자리에 들어간 조각 교정, `knp.py` 연결, 명사구 범위 모호성은 읽기로 보존 | `ksem.py`, `knp.py`, `ksemcheck.py` |
| 스코프를 따지는 도달 정의, 활성 변수, 약칭·정의어 union-find, 조건 원자 hash-consing | `ksemcheck.py`, `analysis.py` |
| `다음 각 호` 열거 펼침, 같은 항 안의 조응어(`이 경우`, `그 임기`) 처리 | `ksemcheck.py` |
| 기한 차이 제약과 음의 순환을 Farkas 인증서로 | `ksemcheck.py`, `Core/Farkas.lean` |
| 동시 이행 불가(RIGOR.md 7.6 (다)) 정리, 위임 지배자 트리로 법률유보 판정 | `Theories/DutyClash.lean`, `klawc.py` |

### Phase 3. 법령 구성요소와 공식 자료

| 과제 | 대상 |
|---|---|
| 별표 파서, 없는 별표 인용(A), 별표 과태료 금액 대조 | `klawc.py`, `kfine.py` |
| 준용 뒤의 `"A"는 "B"로 본다` 치환을 호출 지점마다 적용 | `ksemcheck.py` |
| 조문별 시행일 필터, 개정문을 이전 본문에 적용해 통합본과 대조 | `klawc.py`, `kamend.py` |
| 판례·법령해석례 수집 대상 추가, 시범판 원문을 공식 XML과 일치시킴 | `snap/fetch_law.py`, `pilot/` |
| IR을 정해진 문형으로 되돌려 원문과 대조하는 충실도 검사 | `fidelity.py` |
| 결함 종류별 정밀도·재현율 벤치마크 | `tests/test_benchmark.py`, `tests/samples/sample_ext/` |

### Phase 4. 규모와 신뢰 기반, 검토 도구

| 과제 | 대상 |
|---|---|
| 생성 모듈을 샤드로 묶고 샤드마다 공리 감사 | `klawc.emit`, `lakefile.toml` |
| `--incremental`: 바뀐 법령과 그것을 인용하는 법령만 다시 검사 | `klawc.py`, `analysis.remembered_set` |
| Datalog 결과를 Lean 결정 함수와 맞대어 확인 | `Theories/GraphCheck.lean`, `check.sh` |
| 교차 검증 대상을 인용 오류에서 조문 수, 위임, 정의 충돌까지 넓힘 | `merge_report.py` |
| 검토 카드 생성과 스냅샷 간 차이 보고서 | `scripts/render_review.py` |

## 4. 측정 지표

| 지표 | 도구 | 기준선 |
|---|---|---|
| 문장 IR 커버리지 (법률, 자치법규) | `coverage.json` | 98.4%, 96.95% |
| 주체가 정의어와 일치하는 비율 | `granularity.py` | 14.3% |
| 명사구 파싱 실패 (주체, 대상) | `granularity.py --np` | 13.7%, 16.5% |
| 건너뛴 무모순 인증서 수 | `ksemcheck.emit_checks` 반환값 | 원자 12개 초과분 |
| `구현` 상태로 남은 기법 수 | RIGOR.md 11절 | 9개 (35행 중 상태 칸에 `구현`이 든 행 9행, 2026-12-21 대조) |
| `sorry`, 금지 토큰 | `check.sh`, `leanchecker` | 0건 |

## 5. 진행 상태

| 단계 | 상태 | 확인한 것 |
|---|---|---|
| Phase 1 | 완료 | `clash_false_of_contra`로 무모순 인증서의 원자 상한 제거, `Refs.lean` 확장(목, 항 없는 조의 호, 삭제된 항, 별표), `art_range` 펼침, 과태료 상한 검사, Text 층 왕복, `readings_truncated`, 두 구현 교차 검증을 `check.sh`에 편입 |
| Phase 2 | 완료 | 명사구 층 연결(범위 모호성은 읽기로 보존), 정의 스코프와 호 라벨 동치, 조응어·각 호 펼침, 기한 차이 제약의 Farkas 인증서, `DutyClash.lean`, 지배자 트리 위임 사슬 |
| Phase 3 | 완료 | 별표 파서와 없는 별표 인용(A), 별표 과태료 표 대조, 준용 치환, 조문별 시행일 필터, `kamend.py`, 판례·해석례 수집 대상, 시범판 원문 일치, `fidelity.py`, `test_benchmark.py` |
| Phase 4 | 완료 | 생성 모듈 샤드와 샤드별 공리 감사, `--incremental`, `GraphCheck.lean`과 Datalog 대조, 네 가지 교차 검증 표, `render_review.py` |

### 구현에서 정한 것과 한계

- 조건 원자의 정규화는 `analysis.Interner`의 번호 대신 정렬한 문자열(`ksemcheck.sort_conj`)로 합니다. 작업자 프로세스마다 번호가 달라지면 법령 사이에 같은 원자를 알아볼 수 없기 때문입니다.
- `--incremental`은 바뀐 법령과 그것을 인용하는 법령을 알리고, 바뀐 것이 없으면 건너뜁니다. 바뀐 것이 있으면 문장층 캐시와 `write_if_changed`를 쓰되 법령 사이 검사는 캐시된 샤드에서 다시 계산합니다. 결과는 처음부터 돌린 것과 바이트 단위로 같습니다(`test_benchmark.py`).
- 기한 모순, 과태료 상한 초과, 준용 치환으로 생긴 충돌은 사건·대상 식별이 어간 일치에 기대므로 C 등급입니다.
- `DutyClash.lean`은 정리만 있고 배타 행위를 문장에서 뽑아 연결하는 일은 아직 하지 않았습니다.
- 판례·해석례 수집 대상만 추가했습니다. 실제 수집과 벤치마크 연결은 인증키가 필요해 하지 않았습니다.
- 감사 후 건전성 보강(`[C1]`–`[C8]`): `paren_excl`·인라인 예외(`제외하며`/`외에도`)·`readings_truncated`·미해소 특칙 반영으로 거짓 B등급을 차단했고, `conds`/`qual`/`excs`의 `unref` 및 조건-예외 원자 공간 통합(`clash_false_of_cond_exc`/`exc_cond`/`self_contra`), `Fit.fitClause` 예외 반영, `Refs.Art.matches`의 `목`·삭제 항 격리 및 발신 조문 생존 확인, `Arith.Iv.memQ`/`disjointQ_sound` 유리수 열린 구간 증명, `Amend.lean` 현직 임기 기준 비교, `fourier_motzkin`·동시 준용 치환·`kfine.won` 계층 파싱 및 `AuditCmd` `private` 선언 감사를 반영해 `tests/test_audit_counterexamples.py`에 고정했습니다.

### 검증 결과 (2026-12-09 스냅샷)

| 검증 | 결과 |
|---|---|
| `scripts/check.sh` | `CHECK OK`, 공리 감사 487개 선언 |
| `lake env leanchecker --fresh KLawC` | 종료 코드 0 |
| 실데이터 조각(법률 79건, `--part 0/64`) | 문장 IR 98.23%(14,111 / 14,365), 인용 8,085개 가운데 유효 8,029개, 생성 Lean 522개 작업 빌드 통과와 샤드 두 개의 공리 감사 ok |
| 같은 조각의 새 검사 | 준용 치환 156건 이동, 과태료 금액 97건 모두 상한 이내, 충돌 후보 2건(C), 법률유보 후보 107건(M), 기한 모순 0건 |
| 같은 조각의 세분도 | 주체 명사구 파싱 87.8%, 대상 83.8%, 규범 레코드 충실도 하한 85.8%(남은 불일치는 대부분 주체의 "및"·"와" 정규화 차이) |

`readings_truncated`는 이 조각에서 9,686개 단위에 찍혔습니다. 같은 비용의 서로 다른 값이 K=12개를 넘는 곳이 흔하다는 뜻이므로, 읽기 전체를 말하는 "모든 읽기에서" 정리를 이 단위에 쓸 때는 이 표지를 함께 봐야 합니다.

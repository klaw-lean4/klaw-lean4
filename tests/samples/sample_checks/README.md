# sample_checks: 생성 검사 모듈 견본

손으로 쓴 가짜 법령입니다. `scripts/check.sh` 6c가 이 견본으로 `Checks/`의 접두어 F·I·P·R·S·T·V가 모두 생기고 빌드·공리 감사를 통과하는지 확인합니다(#25).

| 접두어 | 생성기 | 내는 조문 |
|---|---|---|
| V | `r_marker` (원문 표지 우선) | `law_K.xml` 제2조①(같은 항의 "다만" 단서), 제2조②("제1항에도 불구하고") |
| F | `r_fit` (적합 요건) | `law_K.xml` 제3조①("이 법에 적합한 경우" 허용) ↔ 제3조②(금지) |
| R | `r_restrict` (한정어 공존) | `law_K.xml` 제4조①(운반 의무) ↔ 제4조②("화물칸에" 금지) |
| I | `r_window` (수치 구간 공존) | `law_K.xml` 제5조①("30일 이내" 의무) ↔ 제5조②("10일 이내" 금지) |
| S | `r_specialis` (특별법 우선) | `law_K.xml` 제6조①(허용) ↔ 제6조②("훼손된 경우" 금지, 조건 포함), 제6조③(허용) ↔ 제6조④("본인 외에는" 권한 없음, 예외 포함) |
| P | `r_over` (과태료 상한 초과) | `law_K_dec.xml` 제1조(300만원) ↔ `law_K.xml` 제7조(100만원 이하) |
| T | `r_typing` (법률유보 후보) | `law_K_dec.xml` 제2조(상위법 인용 없는 시행령 의무) |

`law_K_eff.xml`은 `Checks/` 밖의 `Periods.lean`을 냅니다: 2025.1.1. 공포, "공포 후 6개월이 경과한 날부터 시행"이면 민법 제157조·제160조로 2025.7.2.인데 시행일자는 2025.7.1.입니다(effectiveDate).

C·K·Q는 `tests/samples/sample`(6단계), W·Z는 `tests/samples/sample_ext`(`test_benchmark.py`)가 냅니다.

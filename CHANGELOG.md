# 변경 기록

이 파일은 [Keep a Changelog](https://keepachangelog.com/ko/1.1.0/) 형식을 따르고, 버전은 [`docs/RELEASING.md`](docs/RELEASING.md)의 규칙(SemVer, `1.0.0` 전까지 0.x)을 따릅니다.

- 판정 결과에 닿는 변경(`rust/`, `lean/KLawC/`, `pilot/`)을 `develop`에 합치는 PR은 `[Unreleased]`에 한 줄을 남깁니다.
- 릴리스 절 제목의 "데이터"는 그 릴리스 README 코퍼스 통계를 만든 법령 스냅샷 날짜, "빌드 커밋"은 그 통계를 만든 전체 코퍼스 빌드의 코드 커밋입니다. 결과는 코드 버전과 데이터 날짜 둘로 정해집니다.
- 절은 Rust `klaw-tools release-check prepare`가 만듭니다. 손으로 고치는 것은 본문 줄뿐입니다.

## [Unreleased]

첫 릴리스(`0.1.0`)에 들어갈 내용입니다. `main`의 첫 커밋 뒤로 `develop`에 쌓인 작업 전체입니다.

### 추가
- 법령 XML 파싱, 인용 링커, 구조 검사, Lean 4 생성과 문장 문법(렉서, 격자 태거, CFG + Earley, SPPF, 읽기 열거) — Rust 워크스페이스(`rust/`) 단일 스택.
- 규범 IR 검사: 양상 충돌, 수치 구간, 정의 불일치, 법률유보, 위임 미이행. 해소 규칙(상위법·특별법·단서·적합 조건·위임 범위)을 Lean 일반 정리로 증명하고 생성 코드는 적용만 함.
- 세법 검사: 누진 구간표의 이어짐과 경계값, 위임 한도, 국세·지방세 위치 대응.
- 과태료 금액과 상한 추출, 개정문 병합 대조, 규범 레코드 충실도, IR 왕복 검사.
- 헌법·국회법 정족수 시범판(`pilot/`).
- 스냅샷 전체 빌드와 부분 빌드, 자동 빌드 감시와 README 코퍼스 보고, 원문 XML 감사.
- 실제 법령 변이 시험, 합성 견본 벤치마크, Lean 게이트 변이 시험.
- 해설서(`docs/guide/`, 한국어·영어, PDF는 CI 산출물).
- CI: `check.sh`, `leanchecker` 재검사, CodeQL, 해설서 PDF, develop 머지 시 이슈 닫기, Discussions 다리.
- 릴리스 절차: `VERSION`, 이 변경 기록, Rust `klaw-tools release-check`, `Dockerfile`, `scripts/install.sh`, 릴리스 워크플로(#155).
- 법령 원문 수집기 `rust/klaw-fetch`와 `scripts/fetch/` 래퍼, 스냅샷 목록 도구 `klaw-tools snapshot-manifest`. 릴리스에는 원문 대신 스냅샷 목록이 들어감(#155).

### 바뀜
- `lean/KLawC/Theories/Specialis.lean`의 `subsumes`가 요건(`conds`)뿐 아니라 예외(`excs`) 부분집합 조건까지 검사하고 `special_case_applies` 및 `clash_without_priority`(`g.excs = []` 제약 제거)를 증명하도록 확장(#499).
- 규범 충돌 후보를 조문 쌍 단위로 묶어 보고(`conflict_groups.jsonl`).
- 기여 규칙: 이슈 먼저, `dev/<카테고리>-<작업명>` 브랜치, 리뷰를 끝내는 조건, develop 자동 머지.

### 고침
- CLI·종료 코드·표준 입출력 경계를 보강(#904): `ksem-front`·`klaw-num`·`klaw-rec`·`klaw-sem`·`klaw-kb`·`klaw-tools`·`klaw-db`·`klaw-queue`와 `klaw-status`·`klaw-queue-board`·`klaw-psi-guard`·`klaw-janitor`·`klaw-ir-report`·`klaw-boot-report`·`klaw-psi-notify`가 비UTF-8 인자를 패닉(101) 대신 사용법 오류(2)로 거부하고, `klaw-psi-notify`는 인자를 엄격히 파싱하며 전송 실패를 종료 코드 1로, `klaw-boot-report`는 전송 실패를 3·4로 구분함. `ksem-front run`은 `run` 누락·중복과 `--jobs` 중복·상한(1024)을 거부하고 창마다 flush하며 비UTF-8 줄을 `err` 한 줄로 처리, `klaw-rec`·`klaw-sem`은 `--jobs`/`--window` 상한을 검사하고 `klaw-rec --out`은 임시 파일+rename으로 교체, `klaw-psi-guard`는 시간 인자 상한과 알림 재시도·종료 코드 기준을 고치고, `klaw-psi-guard`·`klaw-status`·`klaw-janitor`·`klaw-boot-report`·`klaw-psi-notify`는 상태 저장·알림을 stdout 인쇄보다 먼저 마쳐 EPIPE로 부수효과를 잃지 않음. `klaw-ir-report`는 손상된 상태 파일과 상태 저장 실패를 오류로, `klaw-kb`는 총건수 미달 페이지와 manifest 갱신 실패를 오류로, `klaw-tables amend`는 깨진 줄·`err` 래퍼를 경고·집계하고 대상 0건이면 실패, `klaw-tools ir-report render`는 `--days` 오타와 입력 파일 읽기 실패를 오류로 처리함. `klaw-queue-board`는 `--help` 뒤의 오타 인자도 거부함. 후속으로 `klaw-kb` 다중 페이지 총건수 누적 보존, `ir-report render` 기본 findings 생략 허용과 단일 대시·중복 옵션 거부, `klaw-psi-guard` 읽기 실패 주기의 전이 미확정, `ksem-earley` 인자 선검증, 비Unix flush·시험 가드, `klaw-rec --out` 심볼릭 링크 대상 교체, `amend --no-lean` 낡은 모듈 정리를 보강함.
- 최상위 설정·자산 대조를 보강(#786, PR #869): `ops/`·`site/`가 빠진 아카이브·이미지 컨텍스트에서 `check.sh`(운영 도구 시험·0b `pages.yml` 원본 대조)가 명시적으로 건너뛰고 체크아웃 누락은 실패시키도록 분리, `.gitignore`(`**/target/`, `.env.*`, `klaw-queue-rs/Cargo.lock`)·`.gitattributes`·`.gemini/` 스타일 가이드 정비, `klaw-tools skill-check`의 라이선스(`license*`·`copying*`·`notice*`, 빈 파일 거부)·고지 표(표 행·섹션 대조, HTML 주석 제외, `—` 자리표시자·유령 경로 거부) 검증, `make-brand` 좌표·색상 팔레트·WCAG AA 명암비와 `assets/*.svg` 대조 시험 추가.
- `scripts/fetch/` 래퍼의 침묵 실패를 명시 오류·경고로 바꿈(#834): 링크 순환 상한, cargo 설정 `build.target-dir`·`build.target` 표기 변형(`=` 포함 따옴표 키·중첩 인라인 테이블·`[env]` 포함) 탐지와 무관한 테이블 오탐 제거, `CARGO_BUILD_TARGET_DIR`·`CARGO_BUILD_TARGET`·`CARGO` 반영, 빌드 환경 변수·설정 `rustflags`·`profile.release` 시 cargo 지문 판정 위임(같은 시각 소스도 낡은 것으로 판정하고 `find` 실패도 드러냄), 대시 시작 인자(`--`·`--옵션=-값`) 바이너리 전달, 인증키 다듬기·공백 출처 전환 차단·빈/공백 포함 `--oc-file` 거부와 권한 경고, 타깃 중복 제거(개행 포함 값 절단 방지), 모르는 옵션 시 환경변수 타깃 미주입, BSD `date` 폴백.
- `klaw-num` 한도·금액·상자 경계(#867 후속 리뷰): 조 번호가 낀 한도 문구를 읽고 다른 금액 문구는 삼키지 않으며, 한도 이름 뒤 경계가 낱말 중간에서 통과하지 않고, `뿐`·`밖에`·`만큼` 꼬리 금액과 글머리표 뒤 다른 절의 `삭제`, 공백 섞인 구분선·굵은 선 상자를 놓치지 않으며, 산출물 삭제 뒤 되돌리기에서 옛 파일 권한을 되살림.
- `ksem-front` 규칙 표 데이터 정합(#835): `…외에` 띄어쓰기 규칙의 꼬리 변형(`는`/`도`)을 표에 있는 어간마다 닫아 적용하고, 부사성 어절·독립 어절 미적중 출처 명사(`서로`·`적극`·`적격물적분할`·`토지분할`)와 표준 용어(`징계`·`지급`)·관형형(`새로운`) 치환을 기본 표에서 제거하며, `klaw-kb` 게이트가 부사 폐쇄류·관형형/등록 법령용어 치환·`match_nouns` 미적중 출처를 거부하도록 함.
- `klaw-emit` 잔여 경로의 침묵 실패를 명시 오류·경고로 바꿈(#769): penalty 알 수 없는 양상·빈 `target_mods`·거짓값 메타, 인용 `status` 표기 변형, 등급 A 미지 결함 `kind`, 빈 결함 `dst`, 검증 전 부분 쓰기, 커널 복사본 stale 잔류·정리 실패 무시(타 단계 직속 모듈 보존), 커널 중첩·대문자 확장자 침묵 제외, 같은 id 다른 법종 분리 대상의 모호한 인용·결함 귀속 거부, 비문자열 법령 `id` 거부 및 `numeric` 충돌 유일 배정, 0번 항·호·목 자리표시 통일, 이름·시행일·`sha256` 메타 검증, 빈 법령 입력 빈 성공, 입력·출력 겹침, 줄 번호 없는 오류, 경고의 통계 미반영.
- `klaw-tools readme-sync`가 `--context` 상위 법령 수를 자치법규 건수에 중복 합산하지 않고 `Axioms_Audited_law%2Badmrul` 배지와 비파이썬 빌드 표를 유지하며, `readme-sync check`에서 코퍼스 합계·카탈로그 상한·처리 범위 정합을 검증하도록 보강(#785).
- Lean 커널 판정의 경계 침묵 통과를 막음(#771): 연도 0·무효 날짜를 기간 계산(`addDays`·`monthEnd` 0개월·`start` 포함)이 정규화하지 않고 `⟨0, 0, 0⟩`으로 거부하고, 자연수/유리수 구간 공집합(`isEmptyNat`/`isEmptyQ`)을 나누고, 근로시간 범위 포함·서로소가 빈 구간과 부분 제외 합집합을 보며 `over` 허용의 `base ≠ 0`을 거부하고, 과징금 분모 0 단계 증인과 비율 상한 절단(`clampAmount`)을 바로잡고, 위계 7 이상·승수 길이 불일치(`Farkas.check`)·근거 없는 금액 0의 판정을 고침. Rust 거울 판정(`klaw-emit` `date_valid`, `klaw-check` 기간·기준일 판정, `klaw-xml` 연도 0 필터, `klaw-tables` `scope_sub`/`scope_disj`)과 생성 `within` 정리 꼴도 함께 맞춤. `klaw-check` 기간·만료 검사는 무효한 공포일·시행일·시행 지정일·만료일·개정 표시, 0기간, 알 수 없는 단위·형식을 거짓 결함이나 침묵 통과가 아닌 명시 오류로 드러냄.
- `klaw-tables` 의 구간 경계와 금액 표기에서 침묵으로 넘어가던 실패를 드러냄(#822): 역전·빈 구간(`100만원 초과 50만원 이하`)은 구간으로 받지 않고, 첫 행 하한이 0원이 아니거나 마지막 행 상한이 남은 표는 `bracketOpen`(A) 결함과 `Table.ok = false` 정리로 내며, 행 하나짜리 표도 버리지 않습니다. 금액 표기의 빈 값·단위 중복·쉼표 위치 오류는 `ValueError`로 거부하고 큰 분수는 `inf`로 바꾸지 않습니다. `all`·`run`은 모든 산출물을 임시 디렉터리에 모아 모든 단계가 성공한 뒤에만 `out`을 바꿔 달고, 낡은 Lean 모듈 prune 실패·`--no-lean` 중복·비UTF-8 인자·깨진 파이프·`--files-list` FIFO는 명시 오류로 멈춥니다. `err` 동반 법령 dict·빈 이름·빈 id·삭제된 호·음수·중복 코드는 드러내고, `unknown_keys`는 발생 건수를 셉니다. `probe`는 여분 인자·칸과 입출력 실패를 거부하고, 연도 0 날짜와 `lean_ident` 충돌도 막습니다. 교체 단계가 중간에 실패하면 이미 교체된 파일 목록을 오류에 드러내고 동일 판정은 조각 단위로 비교하며, 중복된 `err`·`law` 키와 `err: null`·`law: null`도 오류로 냅니다.
- `klaw-emit` 의 입력·중복·날짜·이름·파일 경계에서 조용히 넘어가거나 엉뜻한 값을 만들던 자리를 명시 오류·경고로 바꿈(#823): 비객체이거나 `status` 가 없는 인용 줄, 문자열이 아닌 법령 `kind`, 문자열인 `context`·`deleted`, 정본과 표기만 다른 결함 `kind`, 달력에 있는 `invalidDate` 날짜와 타입·앞자리 0 변형 중복, 같은 Lean 정의 이름을 만드는 법령 id, 다른 실행의 임시 파일 삭제·깨진 링크 뒤 stale 파일·비UTF-8 커널 파일명·`--jobs 0`·흡수된 옵션 값·링크를 따라가는 `--mods`. 해설서 `06-pipeline`·`12-generated-lean` 도 함께 갱신.
- `klaw-emit` 확정·복구 경계 보강(#875): 살아 있는 트랜잭션·확정 완료분 백업을 레거시 복구가 되돌리지 않고, 백업 정리·저널 삭제 실패와 출력 하위 디렉터리 심볼릭 링크를 명시 오류로 드러내며, 디렉터리 동기화로 전원 단절 뒤 저널·완료 표지 어긋남을 막음. 문자열·목록 `deleg` 조건 전건 검사, Farkas 행 차원, 커널 깨진 비`.lean` 링크, 삭제된 조 중복 잔재, 결함 좌표 `null`, `--mods` 심볼 파일·커널 원본 트리 겹침도 함께 보강.
- `klaw-knp` 의 명사구 층·캐시에서 조용히 넘어가던 경로(성공한 flush 뒤에도 `pending` 이 남아 전건을 다시 넣던 것, 실패 결과가 단위 대조 없이 캐시에서 통과하던 것, 인용 범위 밖·개수가 어긋난 자리표시자, 거대 `n_refs`·단위 수 상한, 나무가 없을 때 빠지던 `truncated`, `np_key` 열쇠 충돌, 어미 표기 소실, 기호·웹 토큰, 출력 절삭·빈 입력)를 고치고, 캐시 값에 열쇠를 묶는 서명을 붙임(#815). 해설서 `08-sentence-layer` 는 코드와 대조만 다시 함.
- `klaw-sem` 의 실행 경계에서 침묵으로 넘어가던 실패(미지정·중복 옵션, 오류 법령 줄, id 경로 탈출·충돌, 절단 캐시 수용, 준용·penalty 대상 소실·확대, coverage 열쇠 충돌)를 명시 오류·집계로 바꿈(#760). 해설서 `06-pipeline` 은 코드와 대조만 다시 함.
- 인용 링커, 별표 과태료, 정규화(HTML·Office 태그), 준용 순환, 헌재결정 대조의 오탐 다수(이슈 #3–#8, #28, #39, #53–#74 등).
- 부칙이 정한 효력 기한("제X조제Y항의 개정규정은 …까지 효력을 가진다")이 기준일 전에 지난 조항을 신호 `provisionExpired`(M)로 내고, 그 조항의 규범을 충돌·수치·정의·기한 검사의 짝에서 뺌(#214).

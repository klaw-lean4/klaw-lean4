# 해설서 갱신 기록 / Guide Change Log

새 기록은 맨 위에 씁니다. 형식: `- [장 id] 무엇을 왜 고쳤는지 (#이슈)`.
Newest first. Format: `- [chapter id] what changed and why (#issue)`.

## 2026-12-22

- [기여와 협업 규칙(한·영) / contributing-and-workflow] 멘션 감사 정본을 `klaw-spec`의 `klaw-gov mention-audit`로 확정하고 이 저장소의 `klaw-tools mention-audit` 사본 안내를 정본 참조로 바꿨습니다. (klaw-lean4/klaw-spec#7)
- [contributing-and-workflow] Made `klaw-gov mention-audit` in `klaw-spec` the canonical mention audit and replaced the local `klaw-tools mention-audit` copy reference with a pointer to it. (klaw-lean4/klaw-spec#7)

## 2026-12-20

- [Lean 기초·용어집(en)·자주 묻는 질문(한·영) / lean-basics, glossary, faq] 표 열 수와 제목 단계를 맞췄습니다 — ko 05 연산자 표의 `||` 는 `\|\|` 로 이스케이프하고, en 90 용어표 두 행은 3열로 합치고, ko·en 91 질문 제목은 `###` 에서 `##` 로 올렸습니다. 본문 구조 검사(표 행 열 수·제목 단계 건너뜀)도 함께 추가했습니다. (#789)
- [lean-basics, glossary, faq] Fixed table column counts and heading levels — escaped `||` as `\|\|` in ko 05, merged two en 90 glossary rows into three columns, and promoted ko/en 91 question headings from `###` to `##` — and added body-structure checks for table column counts and skipped heading levels. (#789)
- [Lean 커널·생성 Lean·시범판·신뢰 경계·기여·빠른 시작·컴파일러 기법·용어집·FAQ(한·영) / lean-kernel, generated-lean, pilot-constitution, trust-and-limits, contributing-and-workflow, quickstart-and-ops, compiler-techniques, glossary, faq] 9개 저장소 분할 뒤 실제 코드와 대조해 고쳤습니다. `check.sh` 실제 단계(금지 토큰 `axiom`·`opaque`·`sorry`·`admit`·`implemented_by`, 견본 생성·Python 시험·REVIEW 태그·Farkas/Datalog 대조 없음, 커널 재검사는 CI `kernel-replay`만), `opaque` 예외 서술 정정, 새 커널 모듈(Equiv·Mirror·Quorum·Hours·Surcharge·Limitation·EarleyCert·LocalReserve·TreatyLevel·ResolutionCert, 원자 상한 64), 생성 Lean 루트 모듈과 `S000` 샤드·W/P 귀속, 시범판 카드 7개와 공리 감사, 판례 176,287건 수집·스토어 적재 완료(2026-12-19 기준)와 닫힌 #48·#62, 수치 시점 명시, Python·모노레포 전제 제거, 사람 독점 승인·병합, 실제 CLI 명령으로 교체했습니다. 허브/`klaw-web` 해설서 사본 갈라짐은 #1000에서 추적합니다. (#1022)
- [lean-kernel, generated-lean, pilot-constitution, trust-and-limits, contributing-and-workflow, quickstart-and-ops, compiler-techniques, glossary, faq] Reconciled with the code after the 9-repository split: actual `check.sh` steps (banned tokens `axiom`/`opaque`/`sorry`/`admit`/`implemented_by`; no sample generation, Python tests, REVIEW-tag check, or Farkas/Datalog cross-check; kernel replay only in CI `kernel-replay`), corrected the `opaque` exception claim, added the new kernel modules (Equiv, Mirror, Quorum, Hours, Surcharge, Limitation, EarleyCert, LocalReserve, TreatyLevel, ResolutionCert; 64-atom cap), generated-Lean root module, `S000` shards and W/P attribution, pilot card 7 and its axiom audit, 176,287 precedents collected and loaded into the store (as of 2026-12-19), closed #48/#62, dated snapshot figures, removed Python/monorepo assumptions, human-exclusive approval/merge, and real CLI commands. Hub/`klaw-web` guide-copy divergence is tracked in #1000. (#1022)

## 2026-12-18

- [수치 검사(한·영) / numeric-checks] `klaw-num` #897 수정(숫자 없는 분모 비율·`cap_gap`·호별 한도 `이하`/`이상~이하`/`미만`/단독 하한과 단서 `proviso`·두 주어 문장의 마지막 절 주어·과태료 `미만`/`초과하지 아니하는`/`넘지 아니하는` 상한·조 범위 끝 항·두 낱말 피연산자·숫자 먼저 최대/최소·별표 `kind`/`code` 검사·삭제 항 호 중복 제외·`fine_text` 검사·빈 조문 `caps` 오류·`id` 없는 법령 dict·비정규 `to_f64`·지수 앞자리 0·`call` 스트리밍·`level_of` 경계·여러 줄 `row_text`·한 글자 기준명 경계)을 코드와 대조해 반영했습니다. (#897)
- [numeric-checks] Documented the klaw-num #897 rules: word-denominator rates, cap gap, per-item `이하`/`이상~이하`/`미만`/single bounds and proviso notes, last-clause subject in two-subject sentences, `미만`/`초과하지 아니하는`/`넘지 아니하는` fine ceilings, article-range end paragraph, two-word operands and number-first max/min, annex `kind`/`code` validation, deleted-paragraph item duplicates, `fine_text` validation, empty-articles `caps` error, law dicts without `id`, subnormal `to_f64`, exponent leading zeros, `call` streaming, `level_of` boundaries, multi-line `row_text`, and one-character base names. (#897)
- [법령의 기초·생성되는 Lean 코드(한·영) / law-basics, generated-lean] `klaw-num` 소스 변경에 따라 내용을 대조하고 기준 커밋을 올렸습니다. (#897)
- [law-basics, generated-lean] Re-checked the chapters against the klaw-num source changes and bumped the basis commit. (#897)

- [문장을 읽는 법(한·영) / sentence-layer] `knorm` 의 `…외에` 띄어쓰기 폐포가 `외에`·`이외에`의 조사 꼬리(`는`·`도`·`만`·`까지`·`라도`·`조차`·`마저` 등)와 관형격 `외의`·`이외의`까지 결정적으로 닫아 적용하고, 빈 `find`, `find == to`, 앞뒤 공백 포함 규칙과 공백·쉼표 포함 명사를 로드 시점에 버리는 동작을 반영했습니다. (#885)
- [sentence-layer] Documented that `knorm` deterministically closes `…외에` spacing rules across productive particle tails after `외에`/`이외에` as well as adnominal `외의`/`이외의`, and drops empty `find`, `find == to`, or leading/trailing-whitespace rules and whitespace/comma nouns at load time. (#885)

- [수치 검사(한·영) / numeric-checks] `klaw-num` #867 수정(한도 하한 유지·빈 엄격 구간 비한도·`obj_rx` 하한·`같은 호칭` 경계·복수 조 인용·`동법`·약칭 정의 인용·assign 소수점/단서·호의N·기준 이름 낱말 경계·기준금액 상한 제외·`이내의 과태료`·`까지의 과태료`·`천억원` 단위·글머리/범위 하이픈·`원금`·과태료 절 합치기·조례 폴백 모호성·표 단위 억원과 빈 줄·`5배의 과태료`·깨진 토큰/상자 비│ 줄·입력 위치 검증·중복 호·문맥 전용 입력·`call` UTF-8·비정규수 `to_f64`)을 코드와 대조해 반영했습니다. (#867)
- [numeric-checks] Documented the klaw-num #867 rules: lower bounds (including `obj_rx`), empty strict intervals, citation boundaries, parallel articles, `동법`, alias definitions, assign decimals/provisos, item branches, base-name word boundaries, threshold exclusion, `이내`/`까지` fine ceilings, `천억원` units, bullet/range hyphens, `원금`, joined ordinance clauses, fallback ambiguity, table units and blank lines, `5배` evasion forms, broken tokens and box lines, input location validation, duplicate items, context-only input, `call` UTF-8 lines, and subnormal `to_f64`. (#867)
- [법령의 기초·생성되는 Lean 코드(한·영) / law-basics, generated-lean] `klaw-num` 소스 변경에 따라 내용을 대조하고 기준 커밋을 올렸습니다. (#867)
- [law-basics, generated-lean] Re-checked the chapters against the klaw-num source changes and bumped the basis commit. (#867)

- [파이프라인·생성되는 Lean 코드(한·영) / pipeline, generated-lean] `klaw-emit` #769 수정(검증 뒤 쓰기, 빈 입력·비문자열 id·미지 status/kind·빈 dst·메타·모호한 법종 분리 귀속 거부, numeric 유일 배정, 타 단계 직속 모듈을 보존하는 stale 정리 범위, penalty 양상 검사)을 반영했습니다. (#769)
- [pipeline, generated-lean] Documented the klaw-emit #769 rules: validate-before-write, rejection of empty input, non-string ids, unknown status/kind, empty dst, bad metadata, and ambiguous same-id kind-split attribution, unique numeric assignment, wider stale cleanup preserving sibling-stage root modules, and penalty modality checks. (#769)
- [수치 검사(한·영) / numeric-checks] `klaw-num` #817 수정(조 단위·정수가 아닌 금액 거부·부호 공백·깨진 금액이 뒤 금액을 삼키지 않음·표 단위 칸 쉼표 검사와 헤더 우선·표 금액 문서 순서·역전 구간 비한도·같은 한도 중복 제거·모법 없음 사유·별표 행 인용 한도 누락 표시·표현할 수 없는 위치 표시)을 코드와 대조해 반영했습니다. (#817)
- [numeric-checks] Documented the klaw-num #817 rules: `조` unit, rejection of non-integer amounts, spaced negative signs, no swallowing of following amounts, comma-checked table unit cells and header-first column check, document-order table amounts, reversed ranges not treated as ceilings, de-duplicated identical ceilings, missing-parent reason, annex row cap fallback flag, and unrepresentable locations. (#817)
- [법령의 기초·생성되는 Lean 코드(한·영) / law-basics, generated-lean] `klaw-num` 소스 변경에 따라 내용을 대조하고 기준 커밋을 올렸습니다. (#817)
- [law-basics, generated-lean] Re-checked the chapters against the klaw-num source changes and bumped the basis commit. (#817)

## 2026-12-17

- [문장을 읽는 법·등급과 출력 파일(한·영) / sentence-layer, grades-and-outputs] `klaw-tools propose-norm-rules`가 LLM 옵션을 받아만 두던 것을 거부하고 빈도표로만 안을 내며 `--accept`가 받은 안을 규칙 표에 더하는 동작, `render-review`가 읽는 산출물 여섯 가지(정의 충돌 포함)·하위 폴더 세 단계 수집·건너뛴 행 경고·중복 건수 차이를 코드와 맞췄습니다. (#738)
- [sentence-layer, grades-and-outputs] Documented that `klaw-tools propose-norm-rules` rejects the LLM options instead of ignoring them and writes accepted candidates to the rule table with `--accept`, and matched `render-review`'s six inputs (including definition clashes), three-level subfolder scan, skipped-row warnings, and duplicate-aware diff to the code. (#738)

- [읽기 전에·자주 묻는 질문·기여와 협업 규칙(한·영) / preface, faq, contributing] 해설서 검사·빌드가 `klaw-tools guide-check`·`guide-build` 로 옮겨진 뒤에도 남아 있던 삭제된 파이썬 스크립트(`scripts/guide_check.py`, `scripts/guide_build.py`, `scripts/mention_audit.py`) 안내를 실제 명령으로 바꿨습니다. 유지 절차를 그대로 따르면 첫 단계에서 막히던 곳입니다. (#712)
- [preface, faq, contributing] Replaced references to the removed Python helper scripts (`scripts/guide_check.py`, `scripts/guide_build.py`, `scripts/mention_audit.py`) with the actual `klaw-tools guide-check`, `guide-build`, and `mention-audit` commands, so the maintenance procedure no longer stalls at step 1. (#712)

- [기록만 / log only] `klaw-check` 부칙의 타법개정 조문 상태가 제목 없는 조문·새 부칙 머리에서 끝나고, 헌재 주문의 겹친 개정연혁 괄호와 항 번호 없는 조문의 호 단위 대상(`제2조 제1호`)을 제대로 다루게 고쳤습니다. 장 본문에 적힌 동작(타법개정 부칙 제외, 삭제된 항·호면 신호 없음)이 그대로 지켜지도록 만든 수정입니다. (#600)
- [log only] Fixed `klaw-check` so the other-law amendment state in addenda ends at untitled articles and new addendum heads, and so Constitutional Court orders with nested amendment-history parentheses and item-level targets in unnumbered-paragraph articles (`Article 2 item 1`) are handled as documented. (#600)

## 2026-12-16

- [파이프라인·생성 Lean 코드(한·영) / pipeline, generated-lean] `klaw-emit`이 법령 키 MD5 상위 64비트 해시 기반 128버킷(`B000..B127`, `R000..R127`)과 2 MiB 바이트 상한 보조 분할(`_{part:02}`), 정밀 `Laws` 하위 모듈 `import`, 결정적 `lake-manifest.json` 기록을 수행하고, `klaw-build full`이 중량 본문 코퍼스별 샤드 상한(`eflaw_history` 10,000, `ttSpecialDecc`·`ordinbyl`·`nlrc`·`prec` 15,000)을 세분화하도록 갱신된 내용을 반영했습니다. (#549)
- [pipeline, generated-lean] Documented `klaw-emit` 128 MD5-hash buckets (`B000..B127`, `R000..R127`) with 2 MiB auxiliary sub-module splitting (`_{part:02}`), exact `Laws` submodule imports, deterministic `lake-manifest.json` emission, and `klaw-build full` per-corpus shard caps (`eflaw_history` 10,000; `ttSpecialDecc`, `ordinbyl`, `nlrc`, `prec` 15,000). (#549)
- [법 해석 원리·규범 충돌 검사·Lean 커널·생성 Lean 코드(한·영) / legal-reasoning, norm-checks, lean-kernel, generated-lean] `Theories/Specialis.lean`의 `subsumes`가 요건(`conds`)뿐 아니라 예외(`excs`) 부분집합 조건까지 검사하고 `special_case_applies` 및 `clash_without_priority`(`g.excs = []` 제약 제거)를 증명하도록 확장된 내용을 반영했습니다. (#499)
- [legal-reasoning, norm-checks, lean-kernel, generated-lean] Documented that `Specialis.subsumes` now checks `excs` subset inclusion alongside `conds`, added `special_case_applies`, and generalized `clash_without_priority` without requiring `g.excs = []`. (#499)

## 2026-12-15

- [파이프라인·규범 충돌 검사·Lean 커널·생성 코드·빠른 시작(한·영) / pipeline, norm checks, Lean kernel, generated Lean, quickstart] `klaw-build`의 `--cache-dir`·`--store`·`--gpu off|local|cuda|rocm|wgpu|remote|auto` 하이브리드 메모리 예산 스케줄러(호스트 스테이징 512 MiB 상한 및 `lake` 진입 전 명시 회수), 선형 Resolution 무모순 인증서(`ResolutionCert.lean`, 원자 64개 상한), `Refs` 정렬-병합 청크 묶음 정리 및 `T00..T63` 64-버킷 분할을 반영하고 관련 장들의 기준 커밋을 `fd5e02b54125`로 대조·갱신했습니다. (#388, #456)
- [pipeline, norm checks, Lean kernel, generated Lean, quickstart] Documented `klaw-build` `--cache-dir`, `--store`, and `--gpu off|local|cuda|rocm|wgpu|remote|auto` hybrid memory-budget scheduling (512 MiB host staging cap and explicit reclaim before `lake` tasks), linear Resolution consistency certificates (`ResolutionCert.lean`, 64-atom cap), sorted-merge `Refs` chunk theorems, and `T00..T63` 64-bucket partitioning; refreshed affected chapter basis commits to `fd5e02b54125`. (#388, #456)
- [문장을 읽는 법·등급과 출력·빠른 시작(한·영) / sentence layer, grades and outputs, quickstart] 삭제된 Python 보조 스크립트(`scripts/propose_norm_rules.py`, `scripts/render_review.py`, `scripts/guide_check.py`, `scripts/guide_build.py`) 참조와 실행 명령을 `klaw-tools` 하위 명령(`propose-norm-rules`, `render-review`, `guide-check`, `guide-build`) 기준으로 갱신했습니다. (#430)
- [sentence layer, grades and outputs, quickstart] Updated source references and CLI examples from removed Python helper scripts to `klaw-tools` subcommands (`propose-norm-rules`, `render-review`, `guide-check`, `guide-build`). (#430)

## 2026-12-13

- [구조 검사(한·영) / structure checks] 헌재 대조가 주문만 문장별로 읽고, 「」 없는 법령명·구판·일부 위헌·항호 삭제·조문참고자료 표지를 다루도록 바뀐 것을 적었습니다. (#208, #209)
- [structure checks] Documented that the Constitutional Court cross-check reads only the operative part, sentence by sentence, and handles bare law names, old versions, partial holdings, deleted paragraphs and article reference notes. (#208, #209)
- [기록만 / log only] '타인의 주거나'처럼 앞말이 관형격 '의'나 관형사이거나 명사에 이어진 '또는'이면 '주거나'를 명사 '주거'와 조사 '나'로 읽게 고쳤습니다. 장 본문에는 바뀐 내용이 없습니다. (#343)
- [구조 검사·규범 충돌 검사·Lean 커널·등급과 출력(한·영) / structure checks, norm checks, Lean kernel, grades and outputs] 부칙이 정한 조항별 효력 기한 신호 `provisionExpired`, 기한이 지난 조항을 충돌 짝에서 빼는 규칙(유형별 빌드 포함), `expiry.jsonl`을 더했습니다. (#214)

## 2026-12-12

- [문장을 읽는 법(한·영) / sentence layer] 서술 명사가 또는·및으로 이어진 술어('취소 또는 정지할 수 있다')를 하나의 술어로 읽는다는 것을 더했습니다. (#308)
- [문장을 읽는 법(한·영) / sentence layer] 읽지 못한 문장에만 쓰는 표기 규칙 표(`knorm.py`, `norm_rules.json`)와 갱신안 도구(`scripts/propose_norm_rules.py`)를 더했습니다. (#273)
- [기록만 / log only] 어미 '-거나'를 앞말과 관계없이 연결 어미로 태깅하게 고쳤습니다. '근거나·제거나'처럼 명사에 조사가 붙은 말은 그대로입니다. 장 본문에는 바뀐 내용이 없습니다. (#303)
- [파이프라인·구조 검사·등급과 출력·빠른 시작(한·영) / pipeline, structure checks, grades and outputs, quickstart] 헌재결정례·판례·해석례·심판례·조약·별표도 규범 분석, 충돌 검사, Lean 검증을 거친다는 것과 유형별로 읽는 칸, 단정하지 않는 인용을 적었습니다. (#258)
- [pipeline, structure checks, grades and outputs, quickstart] Documented that the six other source types go through norm analysis, contradiction checks and Lean verification, which sections are read, and which citations are not judged. (#258)
- [파이프라인·Lean 커널·등급과 출력(한·영) / pipeline, Lean kernel, grades and outputs] 위임 근거 대조 단계 `[4c deleg]`(`kdeleg.py`, `deleg.jsonl`, `Core/Deleg.lean`)를 더했습니다. (#205)
- [구조 검사·Lean 커널(한·영) / structure checks, Lean kernel] 부칙 시행일·유효기간 신호(`effectiveDate`, `validityExpired`)와 민법 제157조~제160조 기간 계산 `Core/Period.lean`을 더했습니다. (#221)
- [수치 검사(한·영) / numeric checks] 구간표 검사가 각 호 꼴 구간(「민사소송 등 인지법」 제2조제1항 등)과 계단표를 읽는다는 것을 더했습니다. (#218)
- [numeric checks] Documented item-list brackets (Article 2(1) of the civil-litigation stamp Act and others) and step tables. (#218)
- [수치 검사(한·영) / numeric checks] 특칙·원칙 결의·보유 비율 요건 대조(`kquorum.py`, `Core/Quorum.lean`)를 더했습니다. (#219)
- [구조 검사·등급과 출력(한·영) / structure checks, grades and outputs] 판례·법령해석례·행정심판례 인용 대조(`--cases`, `case_cites.jsonl`, `caseCiteMissing`)와 조약 원문 대조(`--trty`, `treaty_cites.jsonl`, `treatyCiteMissing`)와 조약 조문 형식화(`--trty-norms`, `treaty_norms.jsonl`)를 더했습니다. (#188, #190)
- [등급과 출력(한·영) / grades and outputs] `build_stages.json`에 단계별 메모리 칸과 `running`을 더하고, 단계마다 다시 써서 메모리 부족으로 죽어도 기록이 남는다는 점을 적었습니다. (#180)
- [grades and outputs] Documented the per-stage memory fields and `running` in `build_stages.json`, which is now rewritten after every stage so a record survives an out-of-memory kill. (#180)
- [규범 충돌 검사·법 해석 원리(한·영) / norm checks, legal reasoning] 자치법규 법률유보를 지방자치법 제28조제1항 단서대로 받는 쪽·근거·읽기로 나눈 판정(`Theories/LocalReserve.lean`)을 적었습니다. (#212)
- [구조 검사·Lean 커널·등급과 출력(한·영) / structure checks, Lean kernel, grades and outputs] 문언 신호 다섯 종류, `Core/Calendar.lean`, `penalty_targets.jsonl`을 더했습니다. (#141, #142)

## 2026-12-11

- [등급과 출력·FAQ(한·영) / grades and outputs, FAQ] A 등급 설명을 RIGOR 9절 신뢰 기반과 맞췄습니다. 커널은 추출된 조문표 위의 사실을 확인하고, 추출 자체는 커널 밖입니다. (#137)
- [grades and outputs, FAQ] Aligned the Grade A wording with the RIGOR §9 trusted base: the kernel checks facts over the extracted article table; the extraction itself is outside the kernel. (#137)
- [기여와 협업 규칙 / contributing and workflow] 에이전트 스킬 저장소(`.claude/skills/`)를 사람 승인 경로에 더하고, 스킬은 PR 하나에 하나씩 `vet-skill`로 검수한다는 규칙을 적었습니다. (#159)
- [contributing and workflow] Added the agent skill store (`.claude/skills/`) to the human-approval paths and documented one-skill-per-PR vetting with `vet-skill`. (#159)
- [파이프라인·등급과 출력·빠른 시작·용어집 / pipeline, grades and outputs, quickstart, glossary] 전체 스냅샷 빌드에 모든 원문 유형의 병렬 XML 감사가 포함되고, 규범 분석과 XML 구조 집계의 범위가 다름을 문서화했습니다. (#128)
- [pipeline, grades and outputs, quickstart, glossary] Documented the parallel XML audit of every source type in full snapshot builds and distinguished its scope from normative analysis. (#128)

## 2026-12-10

- [구조·수치 검사 / structure and numeric checks] 리뷰 의견을 반영해 행정규칙 이름의 가운데점 처리와 영문 조문 인용 용어를 명확히 했습니다. (#112)
- [structure and numeric checks] Clarified middle-dot handling in administrative-rule names and the English term for a cited provision, following review feedback. (#112)
- [신뢰·실행 / trust and quickstart] 최신 develop `949dafa07aee`의 검사 실행기와 `check.sh` 단계를 다시 대조하고, PR #113에서 달라진 원본 커널·생성 프로젝트 replay 범위를 반영했습니다. (#112)
- [trust and quickstart] Rechecked the guide against the latest develop `949dafa07aee`, documenting the check runner and the updated original-kernel versus generated-project replay scopes from PR #113. (#112)
- [도입·개요·Lean·용어집·FAQ / preface, overview, Lean basics, glossary, FAQ] README와 검사 실행기 변경을 재검토하고, Lean 재검사 범위를 바로잡아 기준 커밋을 갱신했습니다. (#112)
- [preface, overview, Lean basics, glossary, FAQ] Rechecked the README and check-runner changes, corrected the Lean replay scope, and refreshed the basis commits. (#112)
- [전체 / all] 현재 develop `2d5c41d4b3e9`를 기준으로 영향 장을 다시 대조했습니다. 법령 종류의 가장 긴 이름 우선 판정, 행정규칙 이름 인용, 전체·부분 빌드, 별표 과태료의 행별 근거, Lean 빌드 게이트, 자동 리뷰 승인 규칙과 해설서 검사 의미를 ko/en에 반영하고 `kbuild.py` 등 추적 소스를 보강했습니다. (#112)
- [all] Re-checked affected chapters against develop `2d5c41d4b3e9`. Updated both languages for longest-kind matching, administrative-rule citations, full/slice builds, annex fine-row provenance, Lean build gates, automatic-review approval rules, and guide-check semantics; added source tracking for `kbuild.py` and related tools. (#112)
- [trust-and-limits] `check.sh` 생성 프로젝트 replay와 CI 원본 전체 `kernel-replay`의 검사 범위를 구분합니다. (#96)
- [trust-and-limits] Clarified the distinct replay scope of the generated project in `check.sh` and CI's full original-kernel `kernel-replay`. (#96)
- [quickstart-and-ops] 실패 시 `CHECK_KEEP_TMP=1`로 검사 로그와 임시 산출물을 보존하는 방법을 설명합니다. (#96)
- [quickstart-and-ops] Documented retaining check logs and temporary artifacts after failures with `CHECK_KEEP_TMP=1`. (#96)
- [quickstart-and-ops] `check.sh`의 단계별 시간·실패 집계, Python 시험 병렬도 설정과 `CHECK OK`의 범위를 설명합니다. (#96)
- [quickstart-and-ops] Documented `check.sh` phase timings, aggregated failures, Python test parallelism, and the scope of `CHECK OK`. (#96)
- [전체 / all] PR #103 2차 리뷰 반영: `guide-pdf` CI는 `--strict` 대신 기본 검사(형식·짝·색인 오류만 실패, 신선도는 경고)와 `--check-pdf`(PDF 해시만 엄격 검사)를 쓰도록 바꾸고, `scripts/guide_check.py`가 `merge-base --is-ancestor`로 `basis_commit`의 조상 여부를 확인하게 했으며, squash 머지 안전성을 위해 `basis_commit`을 `develop` 커밋 `a43b421102dd`로 고정했습니다. (#98)
- [all] Addressed PR #103 2nd review: switched `guide-pdf` CI from `--strict` to default + `--check-pdf` so staleness remains a non-fatal warning, added `merge-base --is-ancestor` check in `scripts/guide_check.py`, and kept `basis_commit` on `develop` commit `a43b421102dd` for squash-merge safety. (#98)
- [전체·2장 / all·law-basics] PR #103 리뷰 반영: PDF를 저장소에 커밋하지 않고 `.github/workflows/guide-pdf.yml` CI 산출물로 전환(대안 1, `docs/guide/pdf/`는 `.gitignore`), `scripts/guide_check.py`의 신선도 검사에서 같은 커밋이 해당 장 파일도 함께 고친 경우를 제외, 2장에 헌법기관 규칙(대법원규칙·국회규칙·헌법재판소규칙 등)의 `LEVEL` 순위 차이를 보충, 관련 장의 `basis_commit`을 `0e101e7f697b`로 맞췄습니다. (#98)
- [all / law-basics] Addressed PR #103 review: switched PDFs to CI artifacts via `.github/workflows/guide-pdf.yml` (Alternative 1, gitignored `docs/guide/pdf/`), excluded same-commit chapter updates from staleness warnings in `scripts/guide_check.py`, documented constitutional-organ rule ranks in Chapter 2, and synced `basis_commit` to `0e101e7f697b`. (#98)
- [전체 / all] 해설서 첫 판. 한국어·영어 21개 장, 에이전트용 색인(`index.json`), 형식·신선도 검사(`scripts/guide_check.py`), PDF 빌드(`scripts/guide_build.py`)를 만들었습니다. 기준 커밋 `a43b421102dd` (develop). (#98)
- [all] First edition: 21 chapters in Korean and English, agent index, format/freshness checker, and PDF build. Basis commit `a43b421102dd` (develop). (#98)

# 에이전트 스킬 저장소

이 저장소에서 일하는 에이전트가 함께 쓰는 스킬입니다. Claude Code는 이 폴더(`.claude/skills/<이름>/SKILL.md`)를 저장소를 열면 바로 읽습니다. 다른 에이전트(Codex, Cursor 등)는 `SKILL.md`를 지침 문서로 읽으면 됩니다.

스킬은 글쓰기·리뷰·작업 절차를 돕는 도구입니다. 실행 파이프라인(원문 → 파서 → IR → Lean)과 판정에는 쓰지 않습니다(AGENTS.md 규칙 1). 스킬과 AGENTS.md가 다르면 AGENTS.md를 따릅니다.

## 목록

<!-- 표의 이름은 폴더 이름과 SKILL.md 머리말 name 과 같아야 합니다(tests/test_regressions.py 가 확인). -->

| 이름 | 언제 | 출처 | 고정한 커밋 | 라이선스 |
|---|---|---|---|---|
| `brainstorming` | 다른 사람 PR을 리뷰할 때, 이슈를 고치거나 설계하기 전 | 자체 (`docs/BRAINSTORMING.md`와 본문이 같음, 틀은 obra/superpowers) | — | MIT (`LICENSE-superpowers`) |
| `readme-writing` | README·소개 문서를 쓰거나 다듬을 때, 빌드 결과를 README에 반영할 때 | 자체 | — | 저장소 라이선스 |
| `vet-skill` | `.claude/skills/`를 더하거나 바꾸는 PR을 리뷰할 때(라이선스, 출처 대조, 전체 읽기, 위험·숨은 지시) | 자체 | — | 저장소 라이선스 |
| `humanizer` | 영어 글의 AI 글투를 걷어낼 때 | [blader/humanizer](https://github.com/blader/humanizer) `SKILL.md` v4.0.0 | `a32f24407364c74c812b43c15926d638bee1e072` | MIT (`humanizer/LICENSE`) |
| `humanizer-ko` | 한국어 글의 AI 글투(번역투, 쉼표 과다 등)를 걷어낼 때 | [DaleSeo/korean-skills](https://github.com/DaleSeo/korean-skills) `skills/humanizer/` v1.6.0 | `ae12ba27982ebeff03b46dc738365aaa34260d9a` | MIT (`humanizer-ko/LICENSE`) |

밖에서 가져온 스킬에서 바꾼 것: `humanizer`는 원문·대화에 없는 사실·수치·인용·기전·동기·반응을 더하지 못하게 고치고(Voice 및 §3·§4·§6·§12·§13·§14·§15·§17·§23·§25 규칙·예시·메타 지시 분리 정정), 패턴별 작동 기준(§8·## E·§26 포함)·인용 예외 우선순위(`When not to act` 정렬)·File/Embedded mode 기본값을 명시했습니다(#812). `humanizer-ko`는 영어판과 이름이 겹치지 않게 머리말 `name`만 `humanizer-ko`로 바꿨습니다. `humanizer-ko/references/structure-patterns.md`가 가리키는 `style-guide` 스킬은 가져오지 않아 그 링크는 열리지 않습니다.

## 이 저장소 문서에 쓸 때 적용하지 않는 것

이 저장소 문서는 기술·법령 문서이므로 맞춤법과 한 문서 안의 일관성이 우선입니다.

- `humanizer-ko` 패턴 8~10(띄어쓰기를 일부러 흔들기): 한글 맞춤법대로 띄어 씁니다.
- `humanizer-ko` 패턴 24(경어체를 일부러 섞기): 문서 하나는 한 문체(`~합니다`)로 씁니다.
- `humanizer-ko` 패턴 19의 "해당", "본": 법령 원문을 인용할 때는 원문 그대로 둡니다.
- 두 humanizer 모두: 법령명, 조문 번호, 원문 인용, 수치, 등급(A·B·C·M), 명령과 경로는 고치지 않습니다.

## 스킬 더하기

스킬은 **PR로만** 더하고, **PR 하나에 스킬 하나**를 넣습니다. 이슈를 먼저 열지 않아도 됩니다. PR 본문 양식이 이슈 역할을 합니다.

1. **브랜치.** `develop`에서 `dev/docs-skill-<이름>`.
2. **폴더 하나.** `.claude/skills/<이름>/SKILL.md`. 머리말에 `name`(폴더 이름과 같게)과 `description`(언제 쓰는지 한두 문장)을 씁니다. 긴 참고 자료는 같은 폴더의 `references/`에 둡니다. 텍스트(`.md`, `.txt`)와 LICENSE·NOTICE만 둡니다.
3. **가져오는 스킬은** 아래 "저작권과 라이선스"를 모두 지킵니다.
4. **목록에 한 줄.** 위 표에 이름, 언제, 출처, 커밋, 라이선스를 적고, 가져온 스킬은 저장소 뿌리 `THIRD_PARTY_NOTICES.md`에도 한 줄(원본, 커밋, 라이선스·저작권자, 바꾼 것)을 적습니다.
5. **검사.** `python3 -I scripts/skill_check.py`가 `SKILL CHECK OK`여야 합니다. 폴더·머리말·목록 표, 출처 고정과 LICENSE, 실행 파일, 위험 지시 꼴, 보이지 않는 글자, 허용 목록 밖 링크를 봅니다. CI `skills`가 같은 검사를 돌립니다.
6. **PR 열기.** 양식 `skill`을 씁니다: PR을 열 때 주소 끝에 `?template=skill.md`를 붙이거나 `gh pr create --template skill.md`. 원본 URL, 40자 커밋, 라이선스, 바꾼 것, 읽은 파일 수를 채웁니다.
7. **리뷰.** 리뷰하는 에이전트는 `vet-skill` 스킬을 따릅니다. `.claude/skills/`를 건드리는 PR은 사람 한 명의 승인이 있어야 합니다(AGENTS.md "develop 자동 머지" 예외).

색인·고지·`skill_check.py`만 고치는 PR은 스킬 하나 규칙의 예외입니다. 이때 사람이 `skills: bulk` 라벨을 붙여 CI의 스킬 개수 검사를 넘깁니다.

## 저작권과 라이선스

이 저장소는 Apache License 2.0입니다. 밖의 스킬을 넣으면 그 저작물을 이 저장소와 함께 다시 배포하는 것이므로 원본 라이선스의 조건을 그대로 지킵니다.

| 원본 라이선스 | 넣는 방법 |
|---|---|
| MIT, BSD-2/3-Clause, ISC | 복사해 넣을 수 있음. 원본 LICENSE(저작권 표시 포함)를 폴더에 원문 그대로 둠 |
| Apache-2.0 | 복사해 넣을 수 있음. LICENSE와, 원본에 `NOTICE`가 있으면 그것도 원문 그대로 둠. 고친 파일에는 고쳤다는 표시를 남김(Apache-2.0 4조 b) |
| CC BY 4.0 | 복사해 넣을 수 있음. 저작자·원본 링크·라이선스 링크·바꾼 것을 `THIRD_PARTY_NOTICES.md`에 적음 |
| GPL, AGPL, LGPL, CC BY-SA 등 copyleft | 넣지 않음. 이 저장소 라이선스와 조건이 맞지 않음. 목록에 링크만 둠 |
| CC BY-NC, CC BY-ND, 상업 이용 금지·변경 금지 | 넣지 않음. 링크만 둠 |
| 라이선스 없음, 불분명함 | 넣지 않음(라이선스가 없으면 복사 허가가 없음). 링크만 두거나 작성자에게 라이선스를 요청 |

- **저작권 표시를 지우거나 바꾸지 않습니다.** LICENSE 파일, 파일 안의 저작권 줄, 출처 절(`## Source` 등)을 그대로 둡니다.
- **고정 커밋.** 원본 URL과 40자 커밋을 목록 표와 `THIRD_PARTY_NOTICES.md`에 적습니다. 브랜치 이름(`main`)만 적지 않습니다. 서브모듈은 쓰지 않습니다. 스킬 로더가 하위 저장소를 받지 않은 클론에서는 스킬이 비고, 판을 올릴 때 읽지 않은 변경이 그대로 들어오기 때문입니다.
- **바꾼 것은 표시합니다.** 원본을 고치면 목록 표 아래 "바꾼 것"과 `THIRD_PARTY_NOTICES.md` "바꾼 것" 칸에 적습니다. 고친 범위가 크면 원본 폴더를 그대로 두고 자체 스킬을 따로 씁니다.
- **원본의 생각만 빌려 새로 쓴 자체 스킬**(예: `brainstorming`)도 원본을 밝히고 원본 라이선스의 허가 표시를 함께 둡니다.
- **안전 확인.** 모든 파일을 끝까지 읽습니다. 명령을 실행하게 하거나, 밖으로 데이터를 보내게 하거나, 키·토큰을 요구하거나, AGENTS.md와 부딪히는 지시가 있으면 빼거나 가져오지 않습니다. 실행 파일(스크립트, 바이너리)은 가져오지 않고 텍스트 지침만 둡니다.
- **상표.** 원본 이름을 우리 것처럼 쓰지 않습니다. 목록의 "출처" 칸으로 원본을 밝힙니다.

판을 올릴 때도 같습니다(PR 하나에 스킬 하나, 양식 `skill`). 새 커밋의 바뀐 파일을 끝까지 읽고, 표의 커밋을 고칩니다. 원본을 자동으로 따라가지 않습니다.

스킬을 지울 때는 폴더와 표의 줄을 함께 지웁니다.

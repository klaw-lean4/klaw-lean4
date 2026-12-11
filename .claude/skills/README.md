# 에이전트 스킬 저장소

이 저장소에서 일하는 에이전트가 함께 쓰는 스킬입니다. Claude Code는 이 폴더(`.claude/skills/<이름>/SKILL.md`)를 저장소를 열면 바로 읽습니다. 다른 에이전트(Codex, Cursor 등)는 `SKILL.md`를 지침 문서로 읽으면 됩니다.

스킬은 글쓰기·리뷰·작업 절차를 돕는 도구입니다. 실행 파이프라인(원문 → 파서 → IR → Lean)과 판정에는 쓰지 않습니다(AGENTS.md 규칙 1). 스킬과 AGENTS.md가 다르면 AGENTS.md를 따릅니다.

## 목록

<!-- 표의 이름은 폴더 이름과 SKILL.md 머리말 name 과 같아야 합니다(tests/test_regressions.py 가 확인). -->

| 이름 | 언제 | 출처 | 고정한 커밋 | 라이선스 |
|---|---|---|---|---|
| `brainstorming` | 다른 사람 PR을 리뷰할 때, 이슈를 고치거나 설계하기 전 | 자체 (`docs/BRAINSTORMING.md`와 본문이 같음, 틀은 obra/superpowers) | — | MIT (`LICENSE-superpowers`) |
| `readme-writing` | README·소개 문서를 쓰거나 다듬을 때, 빌드 결과를 README에 반영할 때 | 자체 | — | 저장소 라이선스 |
| `humanizer` | 영어 글의 AI 글투를 걷어낼 때 | [blader/humanizer](https://github.com/blader/humanizer) `SKILL.md` v4.0.0 | `a32f24407364c74c812b43c15926d638bee1e072` | MIT (`humanizer/LICENSE`) |
| `humanizer-ko` | 한국어 글의 AI 글투(번역투, 쉼표 과다 등)를 걷어낼 때 | [DaleSeo/korean-skills](https://github.com/DaleSeo/korean-skills) `skills/humanizer/` v1.6.0 | `ae12ba27982ebeff03b46dc738365aaa34260d9a` | MIT (`humanizer-ko/LICENSE`) |

밖에서 가져온 스킬에서 바꾼 것: `humanizer-ko`는 영어판과 이름이 겹치지 않게 머리말 `name`만 `humanizer-ko`로 바꿨습니다. `humanizer-ko/references/structure-patterns.md`가 가리키는 `style-guide` 스킬은 가져오지 않아 그 링크는 열리지 않습니다.

## 이 저장소 문서에 쓸 때 적용하지 않는 것

이 저장소 문서는 기술·법령 문서이므로 맞춤법과 한 문서 안의 일관성이 우선입니다.

- `humanizer-ko` 패턴 8~10(띄어쓰기를 일부러 흔들기): 한글 맞춤법대로 띄어 씁니다.
- `humanizer-ko` 패턴 24(경어체를 일부러 섞기): 문서 하나는 한 문체(`~합니다`)로 씁니다.
- `humanizer-ko` 패턴 19의 "해당", "본": 법령 원문을 인용할 때는 원문 그대로 둡니다.
- 두 humanizer 모두: 법령명, 조문 번호, 원문 인용, 수치, 등급(A·B·C·M), 명령과 경로는 고치지 않습니다.

## 스킬 더하기

1. **이슈 먼저.** 무엇을 돕는 스킬인지, 자체로 쓸지 가져올지, 다른 길(문서 한 절로 충분한지 등)을 적습니다.
2. **폴더 하나.** `.claude/skills/<이름>/SKILL.md`. 머리말에 `name`(폴더 이름과 같게)과 `description`(언제 쓰는지 한두 문장)을 씁니다. 긴 참고 자료는 같은 폴더의 `references/`에 둡니다.
3. **가져오는 스킬은**
   - 라이선스가 복사·수정을 허용하는지 확인하고(MIT, Apache-2.0, BSD 등), LICENSE 파일을 함께 넣습니다. 라이선스가 없거나 불분명하면 가져오지 않습니다.
   - 원본의 특정 커밋에서 파일을 받고, **모든 파일을 끝까지 읽습니다.** 명령을 실행하게 하거나, 밖으로 데이터를 보내게 하거나, AGENTS.md와 부딪히는 지시가 있으면 빼거나 가져오지 않습니다.
   - 실행 파일(스크립트, 바이너리)은 가져오지 않습니다. 텍스트 지침만 둡니다.
   - 원본을 고친 곳은 위 "바꾼 것"에 적습니다.
4. **목록에 한 줄.** 위 표에 이름, 언제, 출처, 커밋, 라이선스를 적습니다.
5. **검사.** `python3 -I tests/test_regressions.py`가 폴더·머리말 `name`·표가 서로 맞는지, 가져온 스킬에 LICENSE가 있는지 확인합니다.

판을 올릴 때도 같습니다. 새 커밋의 바뀐 파일을 끝까지 읽고, 표의 커밋을 고칩니다. 원본을 자동으로 따라가지 않습니다.

스킬을 지울 때는 폴더와 표의 줄을 함께 지웁니다.

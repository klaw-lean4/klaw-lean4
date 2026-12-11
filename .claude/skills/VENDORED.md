# 밖에서 가져온 스킬

| 폴더 | 원본 | 고정한 커밋 | 라이선스 | 바꾼 것 |
|---|---|---|---|---|
| `humanizer/` | [blader/humanizer](https://github.com/blader/humanizer) `SKILL.md` | `a32f24407364c74c812b43c15926d638bee1e072` (v4.0.0) | MIT (`humanizer/LICENSE`) | 없음 |
| `humanizer-ko/` | [DaleSeo/korean-skills](https://github.com/DaleSeo/korean-skills) `skills/humanizer/` | `ae12ba27982ebeff03b46dc738365aaa34260d9a` (v1.6.0) | MIT (`humanizer-ko/LICENSE`) | 영어판과 이름이 겹치지 않게 머리말 `name`을 `humanizer-ko`로 |

- 두 스킬은 글을 다듬는 도구입니다. 실행 파이프라인(원문 → 파서 → IR → Lean)과 판정에는 쓰지 않습니다(AGENTS.md 규칙 1).
- 판을 올릴 때는 원본의 새 커밋을 끝까지 읽고 이 표의 커밋을 고칩니다. 원본을 그대로 따라가지 않습니다.
- `humanizer-ko/references/structure-patterns.md`가 가리키는 `style-guide` 스킬은 가져오지 않아 그 링크는 열리지 않습니다.

## 이 저장소 문서에 쓸 때

`readme-writing` 스킬이 순서를 정합니다. 이 저장소 문서는 기술·법령 문서이므로 아래 패턴은 적용하지 않습니다. 맞춤법과 한 문서 안의 일관성이 우선입니다.

- `humanizer-ko` 패턴 8~10(띄어쓰기를 일부러 흔들기): 한글 맞춤법대로 띄어 씁니다.
- `humanizer-ko` 패턴 24(경어체를 일부러 섞기): 문서 하나는 한 문체(`~합니다`)로 씁니다.
- `humanizer-ko` 패턴 19의 "해당", "본": 법령 원문을 인용할 때는 원문 그대로 둡니다.
- 두 스킬 모두: 법령명, 조문 번호, 원문 인용, 수치, 등급(A·B·C·M), 명령과 경로는 고치지 않습니다.

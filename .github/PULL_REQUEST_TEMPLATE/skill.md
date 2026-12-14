<!-- 스킬을 더하거나 판을 올리는 PR 양식. PR 하나에 스킬 하나. 규칙: .claude/skills/README.md -->

## 스킬

- 이름: `<이름>` (폴더 `.claude/skills/<이름>/`, 머리말 `name`과 같음)
- 무엇을 돕나, 언제 쓰나:
- 종류: 자체 / 가져옴 / 판 올림

## 출처 (가져오거나 판을 올릴 때)

- 원본 URL:
- 고정 커밋(40자):
- 원본 안의 경로:
- 라이선스(원본 그 커밋의 LICENSE 기준):
- 저작권자:
- NOTICE 파일: 있음(같이 넣음) / 없음
- 바꾼 것: 없음 / <파일과 내용>

## 읽기와 검사

- [ ] 스킬 폴더의 파일 <N>개를 모두 끝까지 읽었다
- [ ] 명령 실행, 외부로 보내기, 비밀 읽기, 권한 넓히기, 숨은 지시, 실행 파일이 없다 (`vet-skill` "찾을 것")
- [ ] `./rust/target/release/klaw-tools skill-check` → `SKILL CHECK OK`
- [ ] `.claude/skills/README.md` 목록 표에 한 줄을 더했다
- [ ] 가져온 스킬이면 `THIRD_PARTY_NOTICES.md`에 한 줄을 더했다

## 이 저장소에서 적용하지 않는 것

<!-- 원본 지침 가운데 AGENTS.md나 문서 규칙과 맞지 않는 것. 없으면 "없음". -->

사람 승인 필요: `.claude/skills/`를 건드리는 PR (AGENTS.md "develop 자동 머지" 예외)

# 에이전트 작업 절차

이 디렉터리는 AI 에이전트(Claude, Codex, Copilot 등)가 따르는 절차서입니다. 지켜야 할 불변식과 의무 요약은 [AGENTS.md](../../AGENTS.md)에 있고, 여기에는 그 의무를 실제로 어떻게 수행하는지를 명령과 함께 적습니다. 사람 기여자는 [CONTRIBUTING.md](../../CONTRIBUTING.md)를 보면 됩니다.

| 문서 | 언제 읽나 |
|---|---|
| [workflow.md](workflow.md) | 이슈를 열거나 맡을 때, 브랜치를 만들 때, PR을 열고 머지 뒤 정리할 때 |
| [review.md](review.md) | 다른 PR을 리뷰할 때, 내 PR에 리뷰가 달렸을 때 |
| [ideas.md](ideas.md) | Discussions Ideas나 `idea` 이슈에 안을 달 때 |
| [rust.md](rust.md) | 허브 Rust 워크스페이스(`crates/{klaw-build,klaw-emit,klaw-tools}`) 코드를 쓰거나 리뷰할 때(병렬 결정성, 바이트 동치, 빌드·시험). 본문 일부의 구 `rust/`·Python `ksem/` 경로는 `#781` 후속 정합 대기 중이며, 개별 단계 크레이트는 분할 저장소(`klaw-spec`, `klaw-ingest`, `klaw-parser`, `klaw-verify`, `klaw-store`, `klaw-web`, `klaw-infra`) 소유 |
| [REVIEW_PROTOCOL.md](REVIEW_PROTOCOL.md) | 리뷰 절차와 차단/비차단 판정 기준을 확인할 때(기존 `python.md`는 Python 파이프라인 퇴역으로 제거됨) |
| [comms.md](comms.md) | GitHub에 글을 쓸 때(멘션, 서명, 숫자 확인, 사람 댓글 처리) |
| [../../.claude/skills/README.md](../../.claude/skills/README.md) | 스킬을 고를 때(리뷰 전 `brainstorming`, README는 `readme-writing` + `humanizer`·`humanizer-ko`), 스킬을 더하거나 판을 올릴 때(라이선스 규칙) |

절차서와 `AGENTS.md`가 어긋나면 `AGENTS.md`가 우선합니다. 어긋난 곳을 찾으면 이슈로 남깁니다.

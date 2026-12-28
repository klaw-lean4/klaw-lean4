# 제3자 저작물 고지

이 저장소의 코드와 문서는 Apache License 2.0(`LICENSE`)을 따릅니다. 아래 파일은 다른 사람의 저작물을 담고 있어 각자의 라이선스를 함께 따릅니다. 원래 저작권 표시와 허가 표시는 각 폴더의 LICENSE 파일에 원문 그대로 있습니다.

| 경로 | 원본 | 판(커밋) | 라이선스 · 저작권자 | 이 저장소에서 바꾼 것 |
|---|---|---|---|---|
| `.claude/skills/humanizer/` | https://github.com/blader/humanizer | v4.0.0 (`a32f24407364c74c812b43c15926d638bee1e072`) | MIT · Copyright (c) 2025 Siqi Chen | `SKILL.md`에서 원문 밖 사실·반응 추가 금지, Voice·§3·§4·§6·§12·§13·§14·§15·§17·§23·§25 규칙·예시·메타 지시 분리 정정, 패턴별 작동 기준(§8·## E·§26)·예외 우선순위(`When not to act`)·모드별 기본값 명시 (#812) |
| `.claude/skills/humanizer-ko/` | https://github.com/DaleSeo/korean-skills (`skills/humanizer/`) | v1.6.0 (`ae12ba27982ebeff03b46dc738365aaa34260d9a`) | MIT · Copyright (c) 2026 Dale Seo | `SKILL.md` 머리말 `name`을 `humanizer`에서 `humanizer-ko`로 바꾸고, 카테고리 단위 AUC 표기·패턴 6 검증 등급·중복 계수 금지 규칙·패턴 14 심각도(S2)와 수치·주장 보존(패턴 14·38)·패턴 16 목록·패턴 24 깨진 링크 제거·패턴 27·34 상호참조(패턴 11)·예시(`after-1`~`after-3`) 격식체·요약 건수 정정 (#810) |
| `.claude/skills/brainstorming/`, `docs/BRAINSTORMING.md` | https://github.com/obra/superpowers (`brainstorming` 스킬) | 자체 작성이라 고정 커밋 없음(원본 복사본 아님) | MIT · Copyright (c) 2025 Jesse Vincent (`.claude/skills/brainstorming/LICENSE-superpowers`) | 원본의 생각을 이 저장소에 맞게 새로 고쳐 씀(복사본 아님) |

새 제3자 저작물을 넣는 절차는 `.claude/skills/README.md` "스킬 더하기"에 있습니다. 이 표도 같은 PR에서 고칩니다. `klaw-tools skill-check`가 가져온 스킬의 고정 커밋·LICENSE와 이 표의 일치, 고지 표의 원본 URL·판 표기·라이선스·저작권자와 목록 표 및 LICENSE 본문의 일치, LICENSE·COPYING·NOTICE 파일이 있는 스킬 폴더의 고지 표 기재 여부, 고지 표 칸의 빈값·자리표시자(`—`·`TBD`·`미정`·`N/A` 등) 유무와 경로 실재를 함께 검사합니다(코드 펜스·HTML 주석 안 행은 보지 않습니다).

## Rust 의존성

소스 묶음은 Rust 의존성 소스를 다시 배포하지 않습니다(빌드 때 crates.io에서 받습니다). 바이너리·이미지를 배포할 때는 배포하는 바이너리가 링크한 크레이트의 라이선스 고지를 함께 넣어야 합니다. 고지는 배포 대상 바이너리를 빌드한 워크스페이스(저장소 루트 `Cargo.toml`, 추적 중인 `Cargo.lock`)에서 확정된 `Cargo.lock`을 기준으로 `klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md` 로 생성하고, 생성 결과를 배포물에 포함합니다. 이 명령은 `cargo metadata --locked --offline` 그래프에서 워크스페이스 멤버와 dev 전용 의존성을 제외한 패키지 전부의 이름·버전·라이선스·출처를 결정론적 표로 내며, 라이선스 선언이 없는 패키지가 있으면 실패합니다. 루트 `Dockerfile` 은 이미지 빌드에서 이 생성을 실행해 `THIRD_PARTY_RUST_LICENSES.md` 를 이미지에 넣고, `scripts/check.sh` 와 `klaw-tools supply-chain-check` 가 생성·배선을 검사합니다. 의존성 매니페스트(`Cargo.toml`)나 `Cargo.lock`이 바뀌었거나 배포 빌드에서 새로 해석된 의존성 집합이 이전 배포와 다르면 배포 전에 고지를 다시 생성합니다.

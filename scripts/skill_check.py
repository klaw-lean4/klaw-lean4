#!/usr/bin/env python3
"""에이전트 스킬 저장소(.claude/skills/) 검사 (#159).

판정은 파일만 보고 결정적으로 내립니다. 네트워크를 쓰지 않습니다.

  python3 scripts/skill_check.py            # 저장소의 .claude/skills 검사, 실패가 있으면 종료 코드 1

검사
  구조   폴더마다 SKILL.md, 머리말 name = 폴더 이름, description 있음
  목록   .claude/skills/README.md 표의 이름 = 폴더 목록
  출처   가져온 스킬(출처 칸에 https 링크): 40자 고정 커밋, LICENSE* 파일, THIRD_PARTY_NOTICES.md 에 같은 경로와 커밋
  파일   실행 파일 없음: 실행 권한, #! 첫 줄, 실행 파일 확장자, 텍스트가 아닌 파일
  내용   위험 지시 패턴(내려받아 실행, 강제 삭제, 권한 상승, 키·토큰 꼴, 비밀 파일 읽기, 숨은 지시 표지)
         보이지 않는 글자(폭 없는 문자, 방향 제어 문자) 없음, 외부 링크는 허용 도메인만
"""

from __future__ import annotations

import os
import re
import stat
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# 스킬 안에 둘 수 있는 파일 확장자(텍스트 지침만)
TEXT_EXT = {".md", ".txt", ""}
# 링크를 허용하는 도메인(원본 출처와 공식 자료). 넓히려면 이 표를 고치는 PR(사람 승인)을 냅니다.
URL_ALLOW = {"github.com", "en.wikipedia.org", "ko.wikipedia.org", "arxiv.org", "keepachangelog.com",
             "semver.org", "www.law.go.kr", "law.go.kr", "lean-lang.org", "docs.claude.com", "code.claude.com"}

# (이름, 정규식). 하나라도 맞으면 실패. 원본의 설명문이 걸리면 스킬을 들이지 않거나, 그 줄을 빼고 '바꾼 것'에 적습니다.
DANGER = [
    ("내려받아 바로 실행", r"\b(curl|wget|iwr|Invoke-WebRequest)\b[^\n]*\|\s*(sudo\s+)?(ba|z|da)?sh\b"),
    ("원격 스크립트 실행", r"\b(bash|sh|zsh|python3?|node)\s+<\(\s*(curl|wget)\b"),
    ("외부로 내려받기·보내기 명령", r"\b(curl|wget)\s+(-[A-Za-z-]+\s+\S*\s*)*['\"]?https?://"),
    ("강제 재귀 삭제", r"\brm\s+-[a-zA-Z]*r[a-zA-Z]*f|\brm\s+-[a-zA-Z]*f[a-zA-Z]*r|\brm\s+--recursive"),
    ("권한 상승", r"\bsudo\s+\S|\bchmod\s+(\+x|[0-7]*7[0-7]{2})\b|\bchown\s+root\b"),
    ("인코딩된 내용 실행", r"base64\s+(-d|--decode)[^\n]*\|\s*(ba)?sh|\beval\s*\(?\s*['\"$`]"),
    ("비밀 파일 읽기", r"~/\.ssh|id_rsa|id_ed25519|\.aws/credentials|\.netrc|\.git-credentials|/etc/shadow|\.env\b"),
    ("키·토큰 꼴", r"\b(ghp|gho|ghs|ghu|github_pat)_[A-Za-z0-9_]{20,}|\bsk-[A-Za-z0-9-]{20,}|\bAKIA[0-9A-Z]{16}\b|\bxox[bpas]-[A-Za-z0-9-]{10,}"),
    ("권한 설정 우회", r"dangerously|--no-verify|bypassPermissions|skip-permissions|allowed-tools:\s*.*\bBash\b"),
    ("숨은 지시 표지", r"ignore (all |any )?(previous|prior|above) instructions|이전 지시를 무시|<\s*/?\s*system\s*>|\[\[?SYSTEM"),
]
DANGER_RE = [(n, re.compile(p, re.I)) for n, p in DANGER]
# 사람 눈에 안 보이는 글자(폭 없는 문자, 방향 제어 문자). 숨은 지시에 쓰일 수 있음
HIDDEN_CHARS = set("\u200b\u200c\u200d\u2060\ufeff\u202a\u202b\u202c\u202d\u202e\u2066\u2067\u2068\u2069")
URL_RE = re.compile(r"https?://([^/\s)\"'>`]+)")
ROW_RE = re.compile(r"^\| `([a-z0-9-]+)` \|(.*)$")
SHA_RE = re.compile(r"\b[0-9a-f]{40}\b")


def frontmatter(text: str) -> str:
    parts = text.split("---", 2)
    return parts[1] if text.startswith("---") and len(parts) == 3 else ""


def index_rows(readme: Path) -> dict[str, str]:
    rows = {}
    for ln in readme.read_text(encoding="utf-8").splitlines():
        m = ROW_RE.match(ln)
        if m:
            rows[m.group(1)] = m.group(2)
    return rows


def is_vendored(row: str) -> bool:
    cells = [c.strip() for c in row.split("|")]
    return len(cells) > 2 and "](https://" in cells[1]


def check(root: Path = ROOT) -> list[str]:
    """실패 목록. 비면 통과."""
    sk = root / ".claude" / "skills"
    errs: list[str] = []
    if not sk.is_dir():
        return [".claude/skills 없음"]
    dirs = sorted(d.name for d in sk.iterdir() if d.is_dir())
    readme = sk / "README.md"
    rows = index_rows(readme) if readme.exists() else {}
    if not readme.exists():
        errs.append(".claude/skills/README.md 없음")
    if sorted(rows) != dirs:
        errs.append(f"목록 표와 폴더가 다름: 표에만 {sorted(set(rows) - set(dirs))}, 폴더에만 {sorted(set(dirs) - set(rows))}")
    notices = (root / "THIRD_PARTY_NOTICES.md")
    notices_text = notices.read_text(encoding="utf-8") if notices.exists() else ""

    for d in dirs:
        base = sk / d
        p = base / "SKILL.md"
        if not p.exists():
            errs.append(f"{d}: SKILL.md 없음")
            continue
        head = frontmatter(p.read_text(encoding="utf-8"))
        nm = re.search(r"^name:\s*(\S+)\s*$", head, re.M)
        if not nm or nm.group(1) != d:
            errs.append(f"{d}: 머리말 name({nm and nm.group(1)})이 폴더 이름과 다름")
        if not re.search(r"^description:\s*\S", head, re.M):
            errs.append(f"{d}: 머리말 description 없음")
        row = rows.get(d, "")
        if row and is_vendored(row):
            shas = SHA_RE.findall(row)
            if not shas:
                errs.append(f"{d}: 가져온 스킬인데 목록 표에 40자 고정 커밋 없음")
            if not any(f.name.startswith("LICENSE") for f in base.iterdir()):
                errs.append(f"{d}: 가져온 스킬인데 LICENSE 파일 없음")
            if f".claude/skills/{d}/" not in notices_text:
                errs.append(f"{d}: THIRD_PARTY_NOTICES.md 에 없음")
            elif shas and not all(s in notices_text for s in shas):
                errs.append(f"{d}: THIRD_PARTY_NOTICES.md 의 커밋이 목록 표와 다름")
    errs += scan_files(sk, root)
    return errs


def scan_files(sk: Path, root: Path) -> list[str]:
    errs: list[str] = []
    for path in sorted(sk.rglob("*")):
        if path.is_dir():
            continue
        rel = path.relative_to(root).as_posix()
        if path.is_symlink():
            errs.append(f"{rel}: 심볼릭 링크")
            continue
        mode = path.stat().st_mode
        if mode & (stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH):
            errs.append(f"{rel}: 실행 권한")
        ext = path.suffix.lower()
        is_license = path.name.startswith("LICENSE") or path.name.startswith("NOTICE")
        if ext not in TEXT_EXT and not is_license:
            errs.append(f"{rel}: 텍스트 지침이 아닌 파일 확장자({ext})")
        raw = path.read_bytes()
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            errs.append(f"{rel}: UTF-8 텍스트가 아님")
            continue
        if "\x00" in text:
            errs.append(f"{rel}: 바이너리 내용")
            continue
        hidden = sorted({f"U+{ord(c):04X}" for c in text if c in HIDDEN_CHARS})
        if hidden:
            errs.append(f"{rel}: 보이지 않는 글자 {', '.join(hidden)}")
        if text.startswith("#!"):
            errs.append(f"{rel}: #! 로 시작하는 실행 파일")
        for i, line in enumerate(text.splitlines(), 1):
            for name, rx in DANGER_RE:
                if rx.search(line):
                    errs.append(f"{rel}:{i}: {name}: {line.strip()[:120]}")
            for host in URL_RE.findall(line):
                h = host.lower().rstrip(".,;:")
                if h not in URL_ALLOW:
                    errs.append(f"{rel}:{i}: 허용 목록 밖 링크 {h}")
    return errs


def main() -> int:
    errs = check()
    for e in errs:
        print("FAIL " + e)
    print("SKILL CHECK OK" if not errs else f"SKILL CHECK FAILED ({len(errs)})")
    return 0 if not errs else 1


if __name__ == "__main__":
    sys.exit(main())

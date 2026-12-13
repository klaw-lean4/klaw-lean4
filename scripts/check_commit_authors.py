#!/usr/bin/env python3
"""PR 커밋의 Author 이메일과 Co-authored-by 트레일러를 검사한다.

공용 AI 에이전트 이메일(noreply@anthropic.com, Copilot 등)이나 잘못된 GitHub noreply
주소(noreply@users.noreply.github.com)가 들어가면 여러 기여자가 한 계정으로 묶인다.
이 스크립트는 지정 범위의 커밋을 검사해 해당 주소를 차단한다.
"""
from __future__ import annotations

import argparse
import re
import subprocess
import sys
from dataclasses import dataclass

CO_AUTHOR_RE = re.compile(r"^\s*Co-authored-by:\s*.*?<([^>\s]+)>", re.IGNORECASE | re.MULTILINE)

# (이유, 이메일 정규식 — 소문자 기준 전체 매치)
BLOCKED_EMAIL_RULES: list[tuple[str, re.Pattern[str]]] = [
    (
        "외부 계정 github.com/noreply 에 귀속되는 잘못된 noreply 주소",
        re.compile(r"^noreply@users\.noreply\.github\.com$"),
    ),
    (
        "GitHub 시스템 공용 주소는 Author/Co-authored-by 로 쓸 수 없음",
        re.compile(r"^noreply@github\.com$"),
    ),
    (
        "공용 Anthropic/Claude 이메일 (여러 기여자가 claude 한 계정으로 묶임)",
        re.compile(r"^[^@\s]+@anthropic\.com$"),
    ),
    (
        "공용 Copilot 이메일 (여러 기여자가 Copilot 한 계정으로 묶임)",
        re.compile(r"^(?:(?:\d+\+)?copilot@users\.noreply\.github\.com|copilot@github\.com)$"),
    ),
    (
        "공용 Cursor 에이전트 이메일",
        re.compile(r"^(?:cursoragent|noreply)@cursor\.com$"),
    ),
    (
        "공용 OpenAI/Codex 에이전트 이메일",
        re.compile(r"^(?:noreply|codex|chatgpt)@openai\.com$"),
    ),
    (
        "공용 Gemini/Google 에이전트 이메일",
        re.compile(r"^(?:noreply|gemini)@google\.com$"),
    ),
]


@dataclass(frozen=True)
class Violation:
    commit: str
    subject: str
    field: str
    email: str
    reason: str


def check_email(email: str) -> str | None:
    """이메일이 금지 규칙에 걸리면 이유 문자열을, 통과하면 None을 반환한다."""
    norm = email.strip().lower()
    if not norm:
        return "이메일이 비어 있음"
    for reason, rx in BLOCKED_EMAIL_RULES:
        if rx.match(norm):
            return reason
    return None


def extract_co_authors(body: str) -> list[str]:
    return [m.group(1).strip() for m in CO_AUTHOR_RE.finditer(body)]


def check_commit(commit: str, author_email: str, subject: str, body: str) -> list[Violation]:
    out: list[Violation] = []
    reason = check_email(author_email)
    if reason:
        out.append(Violation(commit, subject, "Author", author_email, reason))
    for email in extract_co_authors(body):
        reason = check_email(email)
        if reason:
            out.append(Violation(commit, subject, "Co-authored-by", email, reason))
    return out


def iter_git_commits(rev_range: str, cwd: str | None = None) -> list[tuple[str, str, str, str]]:
    cmd = ["git", "log", "--format=%H%x1f%ae%x1f%s%x1f%B%x1e", rev_range]
    res = subprocess.run(cmd, cwd=cwd, check=True, capture_output=True, text=True)
    commits: list[tuple[str, str, str, str]] = []
    for rec in res.stdout.split("\x1e"):
        rec = rec.strip("\n")
        if not rec:
            continue
        parts = rec.split("\x1f", 3)
        if len(parts) != 4:
            continue
        commits.append((parts[0], parts[1], parts[2], parts[3]))
    return commits


def check_range(rev_range: str, cwd: str | None = None) -> tuple[int, list[Violation]]:
    commits = iter_git_commits(rev_range, cwd=cwd)
    violations: list[Violation] = []
    for sha, ae, subj, body in commits:
        violations.extend(check_commit(sha, ae, subj, body))
    return len(commits), violations


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="PR 커밋의 Author·Co-authored-by 이메일 검사")
    ap.add_argument("--range", dest="rev_range", required=True, help="git log 범위 (예: base..head)")
    ap.add_argument("--cwd", default=None, help="git 저장소 경로")
    args = ap.parse_args(argv)

    count, violations = check_range(args.rev_range, cwd=args.cwd)
    if not violations:
        print(f"commit-authors OK ({count} commit(s) checked)")
        return 0

    print(f"commit-authors FAIL: {len(violations)} violation(s) in {count} commit(s):", file=sys.stderr)
    for v in violations:
        print(f"  - {v.commit[:10]} [{v.field}] <{v.email}>: {v.reason} ({v.subject})", file=sys.stderr)
    print(
        "\n해결 방법:\n"
        "  1. ~/.gitconfig 의 user.email 을 본인 GitHub noreply 주소(<숫자ID>+<아이디>@users.noreply.github.com)로 설정하세요.\n"
        "  2. 커밋 메시지의 Co-authored-by 에서 공용 에이전트 이메일을 빼세요.\n"
        "  3. 작업 브랜치 커밋을 고쳐 다시 올리세요(AGENTS.md '커밋 작성자' 참고).",
        file=sys.stderr,
    )
    return 1


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""scripts/check_commit_authors.py 단위 시험."""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import check_commit_authors as cca


def test_email_rules():
    # 허용: 개인 GitHub noreply, 개인 이메일, GitHub Actions 봇
    allowed = [
        "91731576+Fnhid@users.noreply.github.com",
        "38514329+srain0626@users.noreply.github.com",
        "41898282+github-actions[bot]@users.noreply.github.com",
        "user@example.org",
    ]
    for em in allowed:
        assert cca.check_email(em) is None, f"should allow: {em}"

    # 차단: 공용 에이전트 이메일, 잘못된 noreply
    blocked = [
        "noreply@anthropic.com",
        "Claude@Anthropic.com",
        "noreply@users.noreply.github.com",
        "noreply@github.com",
        "223556219+Copilot@users.noreply.github.com",
        "copilot@github.com",
        "cursoragent@cursor.com",
        "noreply@openai.com",
        "gemini@google.com",
        "",
    ]
    for em in blocked:
        assert cca.check_email(em) is not None, f"should block: {em}"


def test_check_commit_co_authors():
    ok_body = "feat: 예시\n\nCo-authored-by: Alice <12345+alice@users.noreply.github.com>\n"
    assert cca.check_commit("abc1234", "91731576+Fnhid@users.noreply.github.com", "feat: 예시", ok_body) == []

    bad_body = (
        "feat: 예시\n\n"
        "Co-Authored-By: Claude <noreply@anthropic.com>\n"
        "Co-authored-by: Copilot <223556219+Copilot@users.noreply.github.com>\n"
    )
    vs = cca.check_commit("abc1234", "91731576+Fnhid@users.noreply.github.com", "feat: 예시", bad_body)
    assert len(vs) == 2
    assert [v.field for v in vs] == ["Co-authored-by", "Co-authored-by"]


def test_git_range():
    with tempfile.TemporaryDirectory() as td:
        env = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}

        def git(*args):
            return subprocess.run(["git", *args], cwd=td, env=env, check=True, capture_output=True, text=True)

        git("init", "-b", "main")
        Path(td, "a.txt").write_text("1\n")
        git("add", "a.txt")
        # 과거 base 커밋에 나쁜 이메일이 있어도 range(base..head) 밖이면 걸리지 않아야 함
        git("-c", "user.name=Old", "-c", "user.email=noreply@users.noreply.github.com", "commit", "-m", "init")
        base = git("rev-parse", "HEAD").stdout.strip()

        Path(td, "a.txt").write_text("2\n")
        git("add", "a.txt")
        git("-c", "user.name=Claude (klaw agent)", "-c", "user.email=91731576+Fnhid@users.noreply.github.com", "commit", "-m", "good")
        good_head = git("rev-parse", "HEAD").stdout.strip()

        cnt, vs = cca.check_range(f"{base}..{good_head}", cwd=td)
        assert cnt == 1 and vs == [], f"expected pass, got {cnt}, {vs}"

        Path(td, "a.txt").write_text("3\n")
        git("add", "a.txt")
        git(
            "-c", "user.name=Claude (klaw agent)",
            "-c", "user.email=91731576+Fnhid@users.noreply.github.com",
            "commit", "-m", "bad trailer\n\nCo-Authored-By: Claude <noreply@anthropic.com>",
        )
        bad_head = git("rev-parse", "HEAD").stdout.strip()

        cnt, vs = cca.check_range(f"{base}..{bad_head}", cwd=td)
        assert cnt == 2 and len(vs) == 1 and vs[0].field == "Co-authored-by", f"unexpected: {cnt}, {vs}"


if __name__ == "__main__":
    test_email_rules()
    test_check_commit_co_authors()
    test_git_range()
    print("test_commit_authors OK")

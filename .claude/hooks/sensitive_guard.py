#!/usr/bin/env python3
# PreToolUse 훅: 공개 저장소(이슈·PR·댓글·리뷰·Discussions·릴리스·커밋 메시지)에 민감 정보가 올라가지 않게 막는다.
#
# 이 저장소는 공개입니다. 서버 경로, 계정 이름, 호스트·IP·포트, sudo 설정, 접속 방법, 토큰·키는
# GitHub 에 쓰지 않습니다(AGENTS.md 6절). 사람이 해야 할 서버 일은 팀 채팅으로만 전합니다.
#
# 검사 대상
#   - Bash 명령 가운데 GitHub 에 글을 쓰는 것: gh issue/pr/release/gist/discussion …, gh api(-f/-F/--input),
#     git commit, git tag -m/-F, git notes. 명령 글자와 --body-file/-F/--input 으로 넘긴 파일 내용을 함께 본다.
#     cd, git -C 의 경로 인자와 본문 파일 경로 자체는 보지 않는다(내용만 본다).
#   - 이름에 github 이 들어간 MCP 도구: 입력 문자열 전부.
# 패턴
#   - 아래 GENERIC 은 저장소에 둘 수 있는 일반 패턴이다.
#   - 서버마다 다른 글자(호스트 이름, 계정 이름, 공인 IP, 채팅 서버 id 등)는 저장소 밖 파일에 정규식 한 줄씩 둔다:
#     $KLAW_SENSITIVE_PATTERNS 또는 ~/.config/klaw/sensitive-patterns.txt (# 로 시작하는 줄은 주석)
# 막을 때는 종료 코드 2 와 함께 어느 패턴에 걸렸는지 stderr 로 알린다(걸린 글자 자체는 다시 보여 주지 않는다).
# 검사: python3 -I .claude/hooks/sensitive_guard.py --self-test
import json, os, re, shlex, sys
from pathlib import Path

GENERIC = [
    ("서버 절대 경로", r"/data/workspace\b|/home/[a-z_][\w-]*|/Users/[\w.-]+|/Volumes/[\w.-]+"),
    ("sudo·sudoers", r"\bsudo\b|\bsudoers\b|NOPASSWD"),
    ("접속 방법(ssh·tmux attach)", r"\bssh\s+(-\w+\s+\S+\s+)*[\w.-]+@[\w.-]+|\bssh\s+-p\s*\d+|\btmux\s+(attach|a)\b|\bPort\s+\d{2,5}\b"),
    ("IPv4 주소", r"(?<![\w.])(?!127\.0\.0\.1\b|0\.0\.0\.0\b|192\.168\.\d+\.\d+\b|10\.\d+\.\d+\.\d+\b|172\.(?:1[6-9]|2\d|3[01])\.\d+\.\d+\b|8\.8\.8\.8\b)(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\.(?:25[0-5]|2[0-4]\d|1?\d?\d)){3}(?![\w.])"),
    ("GitHub 토큰", r"\bgh[pousr]_[A-Za-z0-9]{20,}|\bgithub_pat_[A-Za-z0-9_]{20,}"),
    ("API 키", r"\bsk-(ant-)?[A-Za-z0-9_-]{20,}|\bAKIA[0-9A-Z]{16}\b|\bxox[abprs]-[A-Za-z0-9-]{10,}"),
    ("Discord 토큰·웹훅", r"discord(app)?\.com/api/webhooks/|\b[MN][A-Za-z\d_-]{23,25}\.[A-Za-z\d_-]{6}\.[A-Za-z\d_-]{27,}"),
    ("개인 키", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    ("법령 API 인증키", r"[?&]OC=[A-Za-z0-9]{3,}"),
    ("이메일 주소", r"[\w.+-]+@(?!(?:users\.)?noreply\.github\.com\b|anthropic\.com\b)[\w-]+(?:\.[\w-]+)*\.[a-z]{2,}"),
]

PUBLISH = re.compile(
    r"\bgh\s+(?:-R\s+\S+\s+|--repo\s+\S+\s+)?(?:issue|pr|release|gist|discussion|label|repo\s+edit|api)\b"
    r"|\bgit\s+(?:-C\s+\S+\s+)?(?:commit|tag|notes)\b"
)
FILE_FLAGS = {"--body-file", "-F", "--file", "--input", "--notes-file"}
PATH_ARG_AFTER = {"cd", "-C", "pushd"}


def local_patterns():
    p = Path(os.environ.get("KLAW_SENSITIVE_PATTERNS") or Path.home() / ".config/klaw/sensitive-patterns.txt")
    out = []
    try:
        for i, line in enumerate(p.read_text().splitlines(), 1):
            line = line.strip()
            if line and not line.startswith("#"):
                out.append((f"서버 고유 글자({p.name}:{i})", line))
    except OSError:
        pass
    return out


def compiled():
    out = []
    for name, rx in GENERIC + local_patterns():
        try:
            out.append((name, re.compile(rx, re.I if name.startswith("서버 고유") else 0)))
        except re.error:
            continue
    return out


def tokens(cmd):
    try:
        lex = shlex.shlex(cmd, posix=True, punctuation_chars=";&|")
        lex.whitespace_split = True
        return list(lex)
    except ValueError:
        return cmd.split()


def read_file(path):
    if path in ("-", ""):
        return ""
    try:
        p = Path(os.path.expanduser(path))
        if p.is_file() and p.stat().st_size < 2_000_000:
            return p.read_text(errors="replace")
    except OSError:
        pass
    return ""


def bash_texts(cmd):
    """GitHub 에 쓰는 명령이면 (검사할 글자들) 을, 아니면 None."""
    if not PUBLISH.search(cmd):
        return None
    toks = tokens(cmd)
    kept, files = [], []
    i = 0
    while i < len(toks):
        t = toks[i]
        nxt = toks[i + 1] if i + 1 < len(toks) else ""
        if t in PATH_ARG_AFTER:
            kept.append(t)
            i += 2
            continue
        if t in FILE_FLAGS:
            # gh api -F key=@file / -F key=value, git commit -F file, gh --body-file file
            if nxt:
                if "=" in nxt:
                    k, v = nxt.split("=", 1)
                    if v.startswith("@"):
                        files.append(v[1:])
                        kept.append(k)
                    else:
                        kept.append(nxt)
                else:
                    files.append(nxt)
            i += 2
            continue
        m = re.match(r"^(--body-file|--file|--input|--notes-file)=(.*)$", t)
        if m:
            files.append(m.group(2))
            i += 1
            continue
        kept.append(t)
        i += 1
    return [" ".join(kept)] + [read_file(f) for f in files]


def strings(obj):
    if isinstance(obj, str):
        yield obj
    elif isinstance(obj, dict):
        for v in obj.values():
            yield from strings(v)
    elif isinstance(obj, list):
        for v in obj:
            yield from strings(v)


def check(tool, inp):
    """걸린 패턴 이름 목록. 검사 대상이 아니면 빈 목록."""
    if tool == "Bash":
        texts = bash_texts(inp.get("command", ""))
    elif "github" in tool.lower():
        texts = list(strings(inp))
    else:
        texts = None
    if not texts:
        return []
    hits = []
    for name, rx in compiled():
        if any(rx.search(t) for t in texts if t):
            hits.append(name)
    return hits


def self_test():
    cases = [
        ("gh issue create --title t --body '빌드는 /data/workspace/x 에서'", True),
        ("gh pr comment 1 --body 'sudo 로 적용'", True),
        ("git commit -m '고침' -m 'Co-Authored-By: Claude <noreply@anthropic.com>'", False),
        ("cd /data/workspace/a && git commit -m '문서 고침'", False),
        ("git -C /home/u/repo commit -m 'x'", False),
        ("gh api repos/o/r/issues -f body='접속: ssh me@10.1.2.3'", True),
        ("gh pr view 12 --json body", False),
        ("ls /data/workspace", False),
        ("gh issue create --body 'Lean 4.35.0 과 Python 3.11.2 을'", False),
        ("gh issue comment 3 --body 'token ghp_" + "a" * 36 + "'", True),
        ("gh pr create --body '메일 dev@example.com'", True),
        ("gh pr create --body 'tmux attach -t x -r 로 보기'", True),
    ]
    bad = 0
    for cmd, want in cases:
        got = bool(check("Bash", {"command": cmd}))
        if got != want:
            bad += 1
            print(f"FAIL want={want} got={got}: {cmd}")
    # 본문 파일 내용
    import tempfile
    with tempfile.NamedTemporaryFile("w", suffix=".md", delete=False) as f:
        f.write("서버 계정으로 sudo -iu 해서 들어갑니다")
    for cmd, want in ((f"gh issue create --body-file {f.name}", True),
                      (f"gh api graphql -F body=@{f.name}", True),
                      (f"git commit -F {f.name}", True)):
        got = bool(check("Bash", {"command": cmd}))
        if got != want:
            bad += 1
            print(f"FAIL want={want} got={got}: {cmd}")
    os.unlink(f.name)
    clean = "/tmp/claude-x/-data-workspace-u-repo/scratchpad/pr.md"
    if check("Bash", {"command": f"gh pr create --body-file {clean}"}):
        bad += 1
        print("FAIL: 본문 파일 경로 자체에 걸림")
    if not check("mcp__github__create_issue", {"body": "IP 203.0.113.10"}):
        bad += 1
        print("FAIL: MCP github 도구 (공인 IPv4)")
    if check("mcp__github__create_issue", {"body": "IP 192.168.0.10"}):
        bad += 1
        print("FAIL: MCP github 도구 (사설 IPv4 제외)")
    print("self-test", "OK" if not bad else f"{bad} FAIL")
    return 1 if bad else 0


def main():
    if "--self-test" in sys.argv:
        return self_test()
    try:
        data = json.load(sys.stdin)
    except ValueError:
        return 0
    hits = check(data.get("tool_name", ""), data.get("tool_input") or {})
    if not hits:
        return 0
    print("공개 저장소에 쓰려는 글에 민감 정보로 보이는 것이 있어 막았습니다: " + ", ".join(hits) + ".\n"
          "서버 경로·계정·호스트·IP·포트·sudo·접속 방법·토큰은 GitHub 에 쓰지 말고 역할로 바꿔 적으세요"
          "(예: '공용 빌드 워크트리'). 사람이 할 서버 일은 팀 채팅(#human-task)으로만 전합니다. "
          "본문 파일 경로나 cd 경로 때문이라면 명령을 나눠 다시 시도하세요.", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())

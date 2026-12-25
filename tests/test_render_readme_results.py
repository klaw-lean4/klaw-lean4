#!/usr/bin/env python3
"""render_readme_results / extract_corpus_metrics 테스트.

기존 렌더 검사 + INV-10 대조 검사(양성/음성 쌍, 뮤턴트 사망 대조).
실행: python3 tests/test_render_readme_results.py
"""
import json
import re
import shlex
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import extract_corpus_metrics as extract  # noqa: E402
import render_readme_results as render_mod  # noqa: E402
from render_readme_results import apply_to_readme, render, scan_sensitive  # noqa: E402

FIXTURE = {
    "snapshot_date": "2026-12-18",
    "build_status": "running",
    "updated_at": "2026-12-25",
    "documents": [
        {"label": "법령·행정규칙 (law)", "count": 29546, "coverage": 0.9981, "note": "1차 확정치"}
    ],
    "problems_by_type": [{"label": "인용 단절", "count": 123}],
    "confirmed_cases": [
        {"law": "주류제조관리사에 관한 규칙", "article": "제5조", "finding": "없는 항 인용"}
    ],
    "source_note": "법제처 공식 원문 스냅샷 집계",
}

README = """# Title

before
<!-- AUTO_KPI_START -->
kpi
<!-- AUTO_KPI_END -->

<!-- klaw-results:start -->
old
<!-- klaw-results:end -->

after
"""


def test_render_tables():
    out = render(FIXTURE)
    assert "29,546" in out
    assert "0.9981" in out
    assert "인용 단절" in out
    assert "주류제조관리사에 관한 규칙" in out
    assert "코퍼스 빌드 진행 중" in out


def test_idempotent_and_outside_unchanged():
    section = render(FIXTURE)
    once = apply_to_readme(README, section)
    twice = apply_to_readme(once, section)
    assert once == twice
    assert once.startswith("# Title\n\nbefore\n<!-- AUTO_KPI_START -->\nkpi\n<!-- AUTO_KPI_END -->")
    assert once.endswith("after\n")
    assert "old" not in once


def test_empty_problems_honest():
    m = dict(FIXTURE, problems_by_type=[], confirmed_cases=[])
    out = render(m)
    assert "확정 통계는 아직 없습니다" in out
    # vNB-2: completed + 빈 problems는 진행 중이 아니다 (통계 0건 단정도 안 함).
    done = dict(FIXTURE, build_status="completed", problems_by_type=[])
    out_done = render(done)
    assert "진행 중이라" not in out_done
    assert "유형별 통계가 없습니다" in out_done


def test_bool_coverage_count_rejected():
    # vNB-3: bool은 int 서브클래스라 1/0으로 통과하면 안 된다.
    m = dict(
        FIXTURE,
        documents=[{"label": "법률", "count": True, "coverage": True, "note": ""}],
        problems_by_type=[{"label": "p", "count": False}],
    )
    out = render(m)
    assert "| 법률 | — | — |" in out
    assert "| p | — |" in out
    assert "1.0000" not in out
    # 대조군: 실제 int 1 / float 1.0은 그대로 표시된다.
    ctrl = dict(
        FIXTURE,
        documents=[{"label": "법률", "count": 1, "coverage": 1.0, "note": ""}],
        problems_by_type=[{"label": "p", "count": 1}],
    )
    assert "| 법률 | 1 | 1.0000 |" in render(ctrl)


def test_sensitive_scan():
    assert scan_sensitive(render(FIXTURE)) == []
    assert scan_sensitive("host 192.168.0.1 path /data/klaw/x") != []


def test_backslash_sequences_preserved_verbatim():
    # BLK-1 (INV-10): re.Pattern.subn 평문 치환 시 \1(PatternError), \g<0>(이전 구간 복제),
    # \n/\t/\\(이스케이프 변형) 재해석이 일어나지 않고 리터럴 그대로 보존되어야 한다.
    m = dict(
        FIXTURE,
        documents=[
            {
                "label": r"법령 \1 그룹",
                "count": 7,
                "coverage": 0.5,
                "note": r"줄\n바꿈아님 탭\t아님 역슬래시\\두개",
            }
        ],
        problems_by_type=[{"label": r"유형 \g<0>", "count": 2}],
        confirmed_cases=[
            {"law": r"법\1", "article": r"제5조\n아님", "finding": r"참조 \g<0> \\ 끝"}
        ],
        source_note=r"출처 \1 \g<0> \n \t \\",
    )
    section = render(m)
    once = apply_to_readme(README, section)
    twice = apply_to_readme(once, section)
    assert once == twice
    assert "old" not in once
    assert once.count("<!-- klaw-results:start -->") == 1
    assert once.count("<!-- klaw-results:end -->") == 1
    assert r"법령 \1 그룹" in once
    assert r"줄\n바꿈아님 탭\t아님 역슬래시\\두개" in once
    assert r"참조 \g<0> \\ 끝" in once
    assert r"출처 \1 \g<0> \n \t \\" in once
    # 음성 대조: 마커 누락 README는 여전히 거부되어야 한다.
    for broken in ("# no markers\n", "<!-- klaw-results:start -->\nonly start\n"):
        raised = False
        try:
            apply_to_readme(broken, section)
        except SystemExit:
            raised = True
        assert raised

FAILURES = []


def check(name, cond):
    print(("PASS " if cond else "FAIL ") + name)
    if not cond:
        FAILURES.append(name)


BASE = {
    "snapshot_date": "2026-12-18",
    "build_status": "completed",
    "updated_at": "2026-12-25",
    "documents": [{"label": "법률", "count": 1234, "coverage": 0.99, "note": ""}],
    "problems_by_type": [{"label": "인용오류", "count": 45}],
    "confirmed_cases": [],
    "source_note": "법제처 공식 원문 스냅샷 집계",
}

# (a) running 한정어: 양성=running에 1차 확정치 명시, 음성=completed에는 없음
running = render_mod.render({**BASE, "build_status": "running"})
check("running-qualifier-present", "1차 확정치" in running)
check("completed-qualifier-absent", "1차 확정치" not in render_mod.render(BASE))

# (e) 셀 이스케이프: |, 개행, 마커
evil = {
    **BASE,
    "documents": [
        {"label": "a|b\nc", "count": 1, "coverage": None,
         "note": "<!-- klaw-results:end -->"},
    ],
    "problems_by_type": [{"label": "x|y", "count": 2}],
    "confirmed_cases": [
        {"law": "법|률", "article": "제1조\n제2조", "finding": "f|g"},
    ],
}
out = render_mod.render(evil)
check("cell-pipe-escaped", "a\\|b" in out and "x\\|y" in out and "f\\|g" in out)
check("cell-newline-removed", "a\\|b c" in out and "제1조 제2조" in out)
check("cell-marker-escaped", "&lt;!-- klaw-results:end -->" in out)

# (e) SENSITIVE: 10.x 4옥텟만, github_pat_
check("sensitive-10-4octet", bool(render_mod.scan_sensitive("host 10.1.2.3 x")))
check("sensitive-10-3octet-ok", not render_mod.scan_sensitive("ver 10.1.2 x"))
check("sensitive-172-private", bool(render_mod.scan_sensitive("172.16.0.1")))
check("sensitive-172-public-ok", not render_mod.scan_sensitive("172.32.0.1"))
check(
    "sensitive-github-pat",
    bool(render_mod.scan_sensitive("github_pat_" + "A" * 24)),
)
check(
    "sensitive-ghp",
    bool(render_mod.scan_sensitive("ghp_" + "A" * 24)),
)

# (b) M1: main 민감패턴 거부 (음성) / 정상 metrics 통과 (양성)
with tempfile.TemporaryDirectory() as td:
    td = Path(td)
    readme = td / "README.md"
    readme.write_text(
        "head\n<!-- klaw-results:start -->\nold\n<!-- klaw-results:end -->\ntail\n",
        encoding="utf-8",
    )
    bad = td / "bad.json"
    bad.write_text(
        json.dumps({**BASE, "source_note": "see 10.1.2.3"}), encoding="utf-8"
    )
    r = subprocess.run(
        [sys.executable, str(ROOT / "scripts/render_readme_results.py"),
         str(bad), str(readme)],
        capture_output=True, text=True,
    )
    check("main-sensitive-rejected", r.returncode != 0)
    check("main-sensitive-readme-untouched", "old" in readme.read_text(encoding="utf-8"))

    # (b) M4: 마커 밖 바이트 보존
    before = "머리말 | 그대로\n\n<!-- klaw-results:start -->\nold\n"
    after = "<!-- klaw-results:end -->\n\n꼬리말\t그대로\n"
    readme.write_text(before + after, encoding="utf-8")
    good = td / "good.json"
    good.write_text(json.dumps(BASE, ensure_ascii=False), encoding="utf-8")
    r = subprocess.run(
        [sys.executable, str(ROOT / "scripts/render_readme_results.py"),
         str(good), str(readme)],
        capture_output=True, text=True,
    )
    text = readme.read_text(encoding="utf-8")
    check("main-good-accepted", r.returncode == 0)
    check(
        "outside-marker-bytes-preserved",
        text.startswith("머리말 | 그대로\n\n<!-- klaw-results:start -->\n")
        and text.endswith("<!-- klaw-results:end -->\n\n꼬리말\t그대로\n"),
    )
    # 멱등성
    r2 = subprocess.run(
        [sys.executable, str(ROOT / "scripts/render_readme_results.py"),
         str(good), str(readme)],
        capture_output=True, text=True,
    )
    check("render-idempotent", readme.read_text(encoding="utf-8") == text and r2.returncode == 0)

    # (b) M5 + (d): confirmed 엄격판정, 키투영, JSON sensitive scan
    summary = td / "summary.json"
    summary.write_text(json.dumps({
        "documents": [{"label": "법률", "count": 3, "coverage": 1.0,
                       "note": "n", "internal_path": "/data/x/", "extra": 1}],
        "problems_by_type": [{"label": "p", "count": 2, "debug": "y"}],
    }, ensure_ascii=False), encoding="utf-8")
    findings = td / "findings.jsonl"
    findings.write_text("\n".join(json.dumps(r, ensure_ascii=False) for r in [
        {"law": "A", "article": "1", "finding": "ok", "confirmed": True},
        {"law": "B", "article": "2", "finding": "int", "confirmed": 1},
        {"law": "C", "article": "3", "finding": "str", "confirmed": "true"},
        {"law": "D", "article": "4", "finding": "none"},
    ]) + "\n", encoding="utf-8")
    metrics = td / "metrics.json"
    r = subprocess.run(
        [sys.executable, str(ROOT / "scripts/extract_corpus_metrics.py"),
         "--snapshot-date", "2026-12-18", "--build-status", "running",
         "--summary", str(summary), "--findings", str(findings),
         "--out", str(metrics)],
        capture_output=True, text=True,
    )
    check("extract-accepted", r.returncode == 0)
    data = json.loads(metrics.read_text(encoding="utf-8"))
    check(
        "confirmed-strict-true-only",
        [c["law"] for c in data["confirmed_cases"]] == ["A"],
    )
    check(
        "documents-key-projection",
        data["documents"] == [
            {"label": "법률", "count": 3, "coverage": 1.0, "note": "n"}
        ],
    )
    check(
        "problems-key-projection",
        data["problems_by_type"] == [{"label": "p", "count": 2}],
    )

    # (d) JSON sensitive scan: 투영 후에도 남는 민감값은 거부, 파일 미생성
    summary.write_text(json.dumps({
        "documents": [{"label": "host 192.168.0.1", "count": 1}],
        "problems_by_type": [],
    }), encoding="utf-8")
    metrics2 = td / "metrics2.json"
    r = subprocess.run(
        [sys.executable, str(ROOT / "scripts/extract_corpus_metrics.py"),
         "--snapshot-date", "2026-12-18",
         "--summary", str(summary), "--out", str(metrics2)],
        capture_output=True, text=True,
    )
    check("extract-sensitive-rejected", r.returncode != 0 and not metrics2.exists())

check("extract-scan-parity", bool(extract.scan_sensitive("github_pat_" + "B" * 24)))

# (f) BLK-1 CLI 종단간 백슬래시 리터럴 보존(양성) 및 민감정보 동시 포함 거부(음성)
with tempfile.TemporaryDirectory() as td_bs:
    td_bs = Path(td_bs)
    rm_bs = td_bs / "README.md"
    rm_bs.write_text(
        "head\n<!-- klaw-results:start -->\nOLD_BODY\n<!-- klaw-results:end -->\ntail\n",
        encoding="utf-8",
    )
    m_bs = td_bs / "bs.json"
    m_bs.write_text(
        json.dumps(
            {
                **BASE,
                "documents": [{"label": r"문서\1", "count": 1, "coverage": 1.0, "note": r"\n\t\\"}],
                "source_note": r"근거 \1 \g<0> \n",
            },
            ensure_ascii=False,
        ),
        encoding="utf-8",
    )
    r_bs = subprocess.run(
        [sys.executable, str(ROOT / "scripts/render_readme_results.py"), str(m_bs), str(rm_bs)],
        capture_output=True,
        text=True,
    )
    rendered_bs = rm_bs.read_text(encoding="utf-8")
    check("cli-backslash-literal-accepted", r_bs.returncode == 0)
    check(
        "cli-backslash-literal-preserved",
        r"문서\1" in rendered_bs
        and r"\n\t\\" in rendered_bs
        and r"근거 \1 \g<0> \n" in rendered_bs
        and "OLD_BODY" not in rendered_bs,
    )
    bad_bs = td_bs / "bad_bs.json"
    bad_bs.write_text(
        json.dumps({**BASE, "source_note": r"\1 leak 192.168.1.9"}, ensure_ascii=False),
        encoding="utf-8",
    )
    r_bad_bs = subprocess.run(
        [sys.executable, str(ROOT / "scripts/render_readme_results.py"), str(bad_bs), str(rm_bs)],
        capture_output=True,
        text=True,
    )
    check("cli-backslash-with-sensitive-rejected", r_bad_bs.returncode != 0 and "192.168.1.9" not in rm_bs.read_text(encoding="utf-8"))


def _extract_step_run_block(wf, step_name):
    """워크플로 YAML의 `- name: <step_name>` 단계에서 `run:` 블록만 디덴트해 뽑는다."""
    lines = wf.splitlines()
    start = None
    for i, line in enumerate(lines):
        if line.strip() == f"- name: {step_name}":
            start = i
            break
    assert start is not None, f"step not found: {step_name}"
    run_at = None
    for i in range(start + 1, len(lines)):
        stripped = lines[i].strip()
        if stripped == "run: |":
            run_at = i
            break
        if stripped.startswith("- name: "):
            break
    assert run_at is not None, f"run block not found: {step_name}"
    run_indent = len(lines[run_at]) - len(lines[run_at].lstrip())
    block = []
    for line in lines[run_at + 1:]:
        if line.strip() and (len(line) - len(line.lstrip())) <= run_indent:
            break
        block.append(line)
    content = [l for l in block if l.strip()]
    assert content, f"empty run block: {step_name}"
    indent = min(len(l) - len(l.lstrip()) for l in content)
    return [l[indent:] if l.strip() else "" for l in block]


def _split_top_level(text, operators):
    """따옴표 밖의 최상위 연산자(&& || ;)로 셸 텍스트를 분리한다."""
    out = []
    buf = []
    quote = None
    i = 0
    while i < len(text):
        ch = text[i]
        if quote:
            buf.append(ch)
            if ch == "\\" and quote == '"' and i + 1 < len(text):
                buf.append(text[i + 1])
                i += 2
                continue
            if ch == quote:
                quote = None
            i += 1
            continue
        if ch in "'\"":
            quote = ch
            buf.append(ch)
            i += 1
            continue
        if ch == "\\" and i + 1 < len(text):
            buf.append(ch)
            buf.append(text[i + 1])
            i += 2
            continue
        matched = next((op for op in operators if text.startswith(op, i)), None)
        if matched:
            out.append("".join(buf).strip())
            buf = []
            i += len(matched)
            continue
        buf.append(ch)
        i += 1
    out.append("".join(buf).strip())
    return [s for s in out if s]


def _command_substitutions(text):
    """`$( ... )` 명령 치환의 내부 텍스트를 추출한다(따옴표·괄호 균형 추적)."""
    subs = []
    i = 0
    while True:
        k = text.find("$(", i)
        if k < 0:
            break
        depth = 0
        quote = None
        j = k + 1
        while j < len(text):
            ch = text[j]
            if quote:
                if ch == quote:
                    quote = None
            elif ch in "'\"":
                quote = ch
            elif ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    break
            j += 1
        assert j < len(text), f"unbalanced $() in: {text}"
        subs.append(text[k + 2:j])
        i = j + 1
    return subs


def _shell_commands(block_lines):
    """히어독 본문·주석을 제외한 논리 셸 줄(백슬래시 연결 병합)을 돌려준다."""
    commands = []
    heredoc_end = None
    buf = ""
    for line in block_lines:
        if heredoc_end is not None:
            if line.strip() == heredoc_end:
                heredoc_end = None
            continue
        if not buf and (not line.strip() or line.lstrip().startswith("#")):
            continue
        piece = line.rstrip()
        if piece.endswith("\\"):
            buf += piece[:-1].rstrip() + " "
            continue
        buf += piece
        cmd = buf.strip()
        buf = ""
        m = re.search(r"<<-?\s*'?([A-Za-z_][A-Za-z0-9_]*)'?", cmd)
        if m:
            heredoc_end = m.group(1)
        commands.append(cmd)
    assert not buf, "dangling line continuation in workflow run block"
    assert heredoc_end is None, f"unterminated heredoc: {heredoc_end}"
    return commands


_CONTROL_WORDS = {
    "if", "then", "else", "elif", "while", "until", "do", "done", "fi", "!", "{", "}",
}


def _argv_statements(shell_text):
    """셸 텍스트를 최상위 연산자로 나눠 shlex argv 목록으로 만든다."""
    out = []
    for seg in _split_top_level(shell_text, ["&&", "||", ";"]):
        tokens = shlex.split(seg)
        while tokens and tokens[0] in _CONTROL_WORDS:
            tokens = tokens[1:]
        while tokens and tokens[-1] in _CONTROL_WORDS:
            tokens = tokens[:-1]
        if tokens:
            out.append(tokens)
    return out


def _workflow_pr_step_argv():
    """봇 PR 단계의 모든 셸 명령을 구조화된 argv로 돌려준다(히어독 본문 제외)."""
    wf = (ROOT / ".github/workflows/readme-results.yml").read_text(encoding="utf-8")
    block = _extract_step_run_block(wf, "Open or update bot PR if changed")
    argvs = []
    for cmd in _shell_commands(block):
        argvs.extend(_argv_statements(cmd))
        for sub in _command_substitutions(cmd):
            argvs.extend(_argv_statements(sub))
    return argvs


def test_workflow_opens_bot_pr_never_pushes_develop():
    """C안(2026-12-25): 고정 봇 브랜치 + PR 생성/갱신, develop 직푸시 금지."""
    wf = (ROOT / ".github/workflows/readme-results.yml").read_text(encoding="utf-8")
    # 양성: 최소 권한 2종, 고정 봇 브랜치(dev/<type>-<slug>), PR 생성/갱신/종료,
    # mission 라벨, 6섹션 본문, lease 제한 force push, diff 없음 처리.
    assert "contents: write" in wf
    assert "pull-requests: write" in wf
    assert "dev/docs-readme-results-bot" in wf
    assert "gh pr create" in wf and "gh pr edit" in wf and "gh pr close" in wf
    assert "gh pr list" in wf  # 중복 PR 방지: 기존 봇 PR 조회 후 갱신
    assert "mission:M0-spec" in wf
    for section in [
        "## 1. Issue & Mission",
        "## 2. 30s Human Review Brief",
        "## 3. Spec Impact",
        "## 4. Silent-Bug Checklist",
        "## 5. Verification Evidence",
        "## 6. Security / Mention Clean",
    ]:
        assert section in wf, section
    assert "--force-with-lease" in wf
    assert "git diff --quiet -- README.md" in wf
    assert "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1" in wf
    assert "concurrency:" in wf
    # 음성: develop/main 직푸시, [skip ci](봇 PR CI 차단), 무제한 force 금지.
    assert "git push origin develop" not in wf
    assert "git push origin main" not in wf
    assert "[skip ci]" not in wf
    assert "git push --force " not in wf and "git push -f" not in wf
    # 봇 커밋 트레일러·작성자 규칙(COMMIT_RULES §4~§5).
    assert "Agent-Session:" in wf and "Verified-By:" in wf
    assert "noreply@github.com" not in wf

    # validNB-1: 부분 문자열이 아니라 argv 전체를 구조적으로 고정한다.
    # (P7 --base main, P8 --state closed, P15/P16 라벨 인자 제거,
    #  P6b/P6c 라벨 값 변경, P18 checkout -B→-b, P19 새 브랜치 푸시 --force)
    argvs = _workflow_pr_step_argv()
    pr_list = [a for a in argvs if a[:3] == ["gh", "pr", "list"]]
    assert pr_list == [[
        "gh", "pr", "list",
        "--base", "develop",
        "--head", "$BOT_BRANCH",
        "--state", "open",
        "--json", "number",
        "--jq", ".[0].number // empty",
    ]], pr_list
    pr_create = [a for a in argvs if a[:3] == ["gh", "pr", "create"]]
    assert pr_create == [[
        "gh", "pr", "create",
        "--base", "develop",
        "--head", "$BOT_BRANCH",
        "--title", "$title",
        "--body-file", "$body_file",
        "--label", "mission:M0-spec",
    ]], pr_create
    pr_edit = [a for a in argvs if a[:3] == ["gh", "pr", "edit"]]
    assert pr_edit == [[
        "gh", "pr", "edit", "$existing",
        "--title", "$title",
        "--body-file", "$body_file",
        "--add-label", "mission:M0-spec",
    ]], pr_edit
    pr_close = [a for a in argvs if a[:3] == ["gh", "pr", "close"]]
    assert len(pr_close) == 1 and pr_close[0][:4] == ["gh", "pr", "close", "$existing"], pr_close
    assert len(pr_close[0]) == 6 and pr_close[0][4] == "--comment", pr_close
    checkouts = [a for a in argvs if a[:2] == ["git", "checkout"]]
    assert checkouts == [["git", "checkout", "-B", "$BOT_BRANCH"]], checkouts
    pushes = [a for a in argvs if a[:2] == ["git", "push"]]
    assert pushes == [
        [
            "git", "push",
            "--force-with-lease=refs/heads/$BOT_BRANCH:$lease",
            "origin", "HEAD:refs/heads/$BOT_BRANCH",
        ],
        ["git", "push", "origin", "HEAD:refs/heads/$BOT_BRANCH"],
    ], pushes

    # 조용한 성공 금지: 단계 스크립트는 `set -euo pipefail`로 시작해 gh pr create
    # 실패(예: 저장소 설정으로 PR 생성 거부)가 rc≠0으로 그대로 전파되어야 한다.
    block = _extract_step_run_block(wf, "Open or update bot PR if changed")
    first = _argv_statements(_shell_commands(block)[0])
    assert first == [["set", "-euo", "pipefail"]], first

if __name__ == "__main__":
    test_render_tables()
    test_idempotent_and_outside_unchanged()
    test_empty_problems_honest()
    test_bool_coverage_count_rejected()
    test_sensitive_scan()
    test_backslash_sequences_preserved_verbatim()
    test_workflow_opens_bot_pr_never_pushes_develop()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        raise SystemExit(1)
    print("all tests passed")

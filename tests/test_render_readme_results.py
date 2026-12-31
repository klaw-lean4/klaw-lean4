#!/usr/bin/env python3
"""render_readme_results / extract_corpus_metrics 테스트.

기존 렌더 검사 + INV-10 대조 검사(양성/음성 쌍, 뮤턴트 사망 대조).
실행: python3 tests/test_render_readme_results.py
"""
import datetime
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
from render_readme_results import apply_to_readme, esc, render, scan_sensitive  # noqa: E402

def ADJ(tp, fp=10, ind=3):
    return {"adjudication": "adjudicated", "true_positives": tp,
            "false_positives": fp, "indeterminate": ind}


FIXTURE = {
    "snapshot_date": "2026-12-18",
    "build_status": "running",
    "updated_at": "2026-12-25",
    "documents": [
        {"label": "법령·행정규칙 (law)", "count": 29546, "coverage": 0.9981, "note": "1차 확정치"}
    ],
    "problems_by_type": [{"label": "인용 단절", "count": 123}],
    "findings_summary": ADJ(123),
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
    # bool 정탐 건수는 합계 대조에서 거부된다(0으로 통과 금지).
    try:
        render(m)
        raise AssertionError("bool problem count must be rejected")
    except ValueError:
        pass
    docs_only = dict(m, problems_by_type=[])
    out = render(docs_only)
    assert "| 법률 | — | — |" in out
    assert "1.0000" not in out
    # 대조군: 실제 int 1 / float 1.0은 그대로 표시된다.
    ctrl = dict(
        FIXTURE,
        documents=[{"label": "법률", "count": 1, "coverage": 1.0, "note": ""}],
        problems_by_type=[{"label": "p", "count": 1}],
        findings_summary=ADJ(1),
    )
    assert "| 법률 | 1 | 1.0000 |" in render(ctrl)


def test_sensitive_scan():
    assert scan_sensitive(render(FIXTURE)) == []
    assert scan_sensitive("host 192.168.0.1 path /data/klaw/x") != []


def test_backslash_sequences_preserved_verbatim():
    # BLK-1 (INV-10): re.Pattern.subn 평문 치환 시 \1(PatternError), \g<0>(이전 구간 복제),
    # \n/\t/\\(이스케이프 변형) 재해석이 일어나지 않고 바이트 그대로 보존되어야 한다.
    raw_section = "원시 \\1 \\g<0> \\n \\t \\\\ 끝\n"
    raw_once = apply_to_readme(README, raw_section)
    assert apply_to_readme(raw_once, raw_section) == raw_once
    assert raw_section in raw_once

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
        findings_summary=ADJ(2),
        confirmed_cases=[
            {"law": r"법\1", "article": r"제5조\n아님", "finding": r"참조 \g<0> \\ 끝"}
        ],
        source_note=r"출처 \1 \g<0> \n \t \\",
    )
    section = render(m)
    once = apply_to_readme(README, section)
    twice = apply_to_readme(once, section)
    assert once == twice
    assert section in once
    assert "old" not in once
    assert once.count("<!-- klaw-results:start -->") == 1
    assert once.count("<!-- klaw-results:end -->") == 1
    assert r"법령 \\1 그룹" in once
    assert r"줄\\n바꿈아님 탭\\t아님 역슬래시\\\\두개" in once
    assert r"참조 \\g<0> \\\\ 끝" in once
    assert r"출처 \\1 \\g<0> \\n \\t \\\\" in once
    # 음성 대조: 마커 누락 README는 여전히 거부되어야 한다.
    for broken in ("# no markers\n", "<!-- klaw-results:start -->\nonly start\n"):
        raised = False
        try:
            apply_to_readme(broken, section)
        except SystemExit:
            raised = True
        assert raised


def _split_gfm_table_cells(row):
    """GFM 테이블 행을 비이스케이프 파이프(직전 연속 역슬래시 수가 짝수인 `|`)로 분할한다."""
    stripped = row.strip()
    assert stripped.startswith("|") and stripped.endswith("|"), row
    inner = stripped[1:-1]
    cells = []
    buf = []
    bs_run = 0
    for ch in inner:
        if ch == "\\":
            bs_run += 1
            buf.append(ch)
        elif ch == "|" and bs_run % 2 == 0:
            cells.append("".join(buf).strip())
            buf = []
            bs_run = 0
        else:
            bs_run = 0
            buf.append(ch)
    cells.append("".join(buf).strip())
    return cells


def test_pre_escaped_pipes_and_backslashes_do_not_split_cells():
    # validNB-2 (INV-10): 사전 이스케이프 `a\|b`·`a\\|b`·후행 `\`가 짝수 역슬래시+파이프로
    # 변질돼 GFM 셀을 쪼개지 않아야 한다(백슬래시 선행 치환).
    # 음성 대조(토크나이저 자체 검증): `a\\|b`는 짝수 역슬래시 뒤 파이프라 셀이 쪼개진다.
    assert _split_gfm_table_cells(r"| a\\|b | 1 |") == [r"a\\", "b", "1"]
    assert _split_gfm_table_cells(r"| a\\\|b | 1 |") == [r"a\\\|b", "1"]

    assert esc("일반 텍스트") == "일반 텍스트"
    assert esc("a|b") == r"a\|b"
    assert esc(r"a\|b") == r"a\\\|b"
    assert esc(r"a\\|b") == r"a\\\\\|b"
    assert esc("tail\\") == "tail\\\\"

    m = dict(
        FIXTURE,
        documents=[
            {"label": r"a\|b", "count": 10, "coverage": 0.5, "note": "비고\\|1\\"},
            {"label": r"c\\|d|e\\", "count": 20, "coverage": None, "note": "정상"},
        ],
        problems_by_type=[
            {"label": r"문제\|유형", "count": 3},
            {"label": r"이중\\|파이프\\", "count": 4},
        ],
        findings_summary=ADJ(7),
        confirmed_cases=[
            {"law": r"법\|명\\", "article": r"제1조\|제2항", "finding": r"사례\|내용\\|끝"}
        ],
    )
    out = render(m)
    section_cols = None
    table_rows = 0
    for line in out.splitlines():
        if line.startswith("### 문서 종류별 건수"):
            section_cols = 4
        elif line.startswith("### 오탐 판정 후 정탐 통계"):
            section_cols = 2
        elif line.startswith("### 원문 대조로 확인된 대표 사례"):
            section_cols = 3
        elif line.startswith("|"):
            cells = _split_gfm_table_cells(line)
            assert len(cells) == section_cols, (section_cols, line, cells)
            table_rows += 1
    assert table_rows == 11, table_rows
    assert r"| a\\\|b | 10 | 0.5000 | 비고\\\|1\\ |" in out


def test_document_note_none_renders_empty_cell():
    # validNB-3 (INV-10): note=None(JSON null)은 리터럴 'None'이 아니라 키 누락/''과 동일하게 빈칸으로 렌더된다.
    m = dict(
        FIXTURE,
        documents=[
            {"label": "법률Null", "count": 10, "coverage": 0.95, "note": None},
            {"label": "법률Omit", "count": 20, "coverage": None},
            {"label": "법률Empty", "count": 30, "coverage": 1.0, "note": ""},
            {"label": "법률Text", "count": 40, "coverage": 0.99, "note": "1차 확정치"},
        ],
    )
    out = render(m)
    assert "| 법률Null | 10 | 0.9500 |  |" in out
    assert "| 법률Omit | 20 | — |  |" in out
    assert "| 법률Empty | 30 | 1.0000 |  |" in out
    assert "| 법률Text | 40 | 0.9900 | 1차 확정치 |" in out
    assert "None" not in out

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
    "findings_summary": ADJ(45),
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
    "findings_summary": ADJ(2),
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
        "adjudication": "adjudicated",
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
        r"문서\\1" in rendered_bs
        and r"\\n\\t\\\\" in rendered_bs
        and r"근거 \\1 \\g<0> \\n" in rendered_bs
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


def _assert_pr_create_fail_closed(wf_text):
    """validNB-1 (M7): `gh pr create` 실패 시 오류 출력 후 `exit 1`로 닫히는 가드를 구조적으로 단언한다."""
    block = _extract_step_run_block(wf_text, "Open or update bot PR if changed")
    cmds = _shell_commands(block)
    create_indices = [
        i for i, c in enumerate(cmds)
        if any(a[:3] == ["gh", "pr", "create"] for a in _argv_statements(c))
    ]
    assert len(create_indices) == 1, f"expected single gh pr create command, got: {create_indices}"
    idx = create_indices[0]
    guard_head = cmds[idx]
    assert idx > 0 and cmds[idx - 1] == "else", f"gh pr create must live in else branch: {cmds[max(0, idx - 1):idx + 2]}"
    assert guard_head.startswith("if ! gh pr create ") and guard_head.endswith("; then"), (
        f"gh pr create must be wrapped in 'if ! gh pr create ...; then': {guard_head}"
    )
    assert "||" not in _split_top_level(guard_head, [";"])[0] and "||" not in guard_head, (
        f"gh pr create guard must not swallow errors with ||: {guard_head}"
    )
    end_fi = None
    depth = 1
    for j in range(idx + 1, len(cmds)):
        c = cmds[j]
        if c.startswith("if ") or c.endswith("; then") or c == "then":
            depth += 1
        elif c == "fi":
            depth -= 1
            if depth == 0:
                end_fi = j
                break
    assert end_fi is not None and end_fi > idx + 1, f"unclosed or empty fail-closed if block: {cmds[idx:]}"
    guard_body = cmds[idx + 1:end_fi]
    assert any("ERROR:" in c and ">&2" in c for c in guard_body), (
        f"fail-closed block must log ERROR to stderr (>&2): {guard_body}"
    )
    body_argvs = []
    for c in guard_body:
        body_argvs.extend(_argv_statements(c))
    assert ["exit", "1"] in body_argvs, f"fail-closed block must execute 'exit 1': {body_argvs}"
    assert ["exit", "0"] not in body_argvs, f"fail-closed block must not exit 0: {body_argvs}"


def test_workflow_pr_create_fail_closed_guard_mutations():
    """INV-10: 실제 워크플로는 통과(양성)하고, M7 가드 제거/약화 변이 5종은 모두 거부(음성)된다."""
    wf = (ROOT / ".github/workflows/readme-results.yml").read_text(encoding="utf-8")
    _assert_pr_create_fail_closed(wf)

    plain_cmd = '            gh pr create --base develop --head "$BOT_BRANCH" --title "$title" --body-file "$body_file" --label "mission:M0-spec"'
    guard_re = re.compile(
        r"^            if ! gh pr create [^\n]+\n(?:            [^\n]+\n)+?            fi$",
        re.MULTILINE,
    )
    m7_stripped, n = guard_re.subn(lambda _m: plain_cmd, wf, count=1)
    assert n == 1, "failed to locate fail-closed guard block in workflow for M7 self-check"
    mutants = [
        ("M7a-strip-if-guard", m7_stripped),
        ("M7b-drop-negation", wf.replace("if ! gh pr create ", "if gh pr create ", 1)),
        ("M7c-exit-0", guard_re.sub(lambda m: m.group(0).replace("exit 1", "exit 0"), wf, count=1)),
        ("M7d-drop-exit-1", guard_re.sub(lambda m: m.group(0).replace("              exit 1\n", ""), wf, count=1)),
        ("M7e-drop-stderr", guard_re.sub(lambda m: m.group(0).replace(" >&2", ""), wf, count=1)),
    ]
    for name, mutated in mutants:
        assert mutated != wf, name
        failed = False
        try:
            _assert_pr_create_fail_closed(mutated)
        except AssertionError:
            failed = True
        assert failed, f"mutant SURVIVED: {name}"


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

    # 조용한 성공 금지: 단계 스크립트는 `set -euo pipefail`로 시작하고, `gh pr create`
    # 실패는 명시적 `if ! gh pr create ...; then echo ERROR >&2; exit 1; fi` fail-closed
    # 가드로 잡혀 rc=1로 종료되어야 한다(validNB-1 / M7).
    block = _extract_step_run_block(wf, "Open or update bot PR if changed")
    first = _argv_statements(_shell_commands(block)[0])
    assert first == [["set", "-euo", "pipefail"]], first
    _assert_pr_create_fail_closed(wf)

KPI_README = """# Title

<!-- AUTO_KPI_START -->
<table>
<tr><td>
<h3>30건</h3>
<strong>규범 분석 완료 법령</strong><br />
<sub>법령·행정규칙 20 + 자치법규 10</sub>
</td></tr>
</table>

> 입력 스냅샷 기준일: **2026-12-09** · 코퍼스 재분석 완료: **2026-12-12**
<!-- AUTO_KPI_END -->

<!-- klaw-results:start -->
old
<!-- klaw-results:end -->
"""

DONE_MATCH = {
    **BASE,
    "snapshot_date": "2026-12-09",
    "build_status": "completed",
    "documents": [
        {"label": "법령·행정규칙 (law)", "count": 20, "coverage": 0.99, "note": ""},
        {"label": "자치법규 (ordin)", "count": 10, "coverage": 0.98, "note": ""},
    ],
}

RUNNING_DOCS = [
    {"label": "법령·행정규칙 (law)", "count": 21, "coverage": 0.99, "note": "1차 확정치"},
    {"label": "자치법규 (ordin)", "count": 11, "coverage": 0.98, "note": "1차 확정치"},
]


def _run_render_with_kpi(td, metrics):
    return _run_render_text(td, KPI_README, metrics)


def _run_render_text(td, readme_text, metrics):
    readme = td / "README.md"
    readme.write_text(readme_text, encoding="utf-8")
    m = td / "metrics.json"
    m.write_text(json.dumps(metrics, ensure_ascii=False), encoding="utf-8")
    r = subprocess.run(
        [sys.executable, str(ROOT / "scripts/render_readme_results.py"),
         str(m), str(readme)],
        capture_output=True, text=True,
    )
    return r, readme.read_text(encoding="utf-8")


def test_consistency_snapshot_pairs():
    """INV-10: klaw-results↔AUTO_KPI 스냅샷·수치 정합성 양성/음성 쌍(P0-1/P0-3)."""
    # (1) completed: 날짜·수치 모두 일치 → 통과(양성)
    with tempfile.TemporaryDirectory() as td:
        r, text = _run_render_with_kpi(Path(td), DONE_MATCH)
        check(
            "consistency-completed-match-accepted",
            r.returncode == 0
            and "| 법령·행정규칙 (law) | 20 | 0.9900 |" in text
            and "| 자치법규 (ordin) | 10 | 0.9800 |" in text
            and "old" not in text,
        )

    # (2) completed: AUTO_KPI보다 새 스냅샷 → 통과(양성, #1203).
    # 각 구간이 기준일을 명시하므로 수치 차이는 스냅샷 차이로 설명된다.
    with tempfile.TemporaryDirectory() as td:
        newer = {
            **DONE_MATCH,
            "snapshot_date": "2026-12-18",
            "documents": RUNNING_DOCS,
        }
        r, text = _run_render_with_kpi(Path(td), newer)
        check(
            "consistency-completed-newer-snapshot-accepted",
            r.returncode == 0
            and "2026-12-18" in text
            and "| 법령·행정규칙 (law) | 21 |" in text
            and "old" not in text,
        )

    # (2b) completed: AUTO_KPI보다 오래된 스냅샷 → 실패, 두 날짜 병기, README 그대로(음성)
    with tempfile.TemporaryDirectory() as td:
        bad = {**DONE_MATCH, "snapshot_date": "2026-12-08"}
        r, text = _run_render_with_kpi(Path(td), bad)
        check(
            "consistency-completed-stale-snapshot-rejected",
            r.returncode != 0
            and "2026-12-08" in r.stderr
            and "2026-12-09" in r.stderr,
        )
        check("consistency-completed-stale-snapshot-untouched", "old" in text)

    # (2c) completed: 새 스냅샷이어도 AUTO_KPI 법령 수 HTML이 깨지면 거부(음성, INV-03)
    with tempfile.TemporaryDirectory() as td:
        broken = KPI_README.replace("법령·행정규칙 20 + 자치법규 10", "법령 수 미상")
        newer = {**DONE_MATCH, "snapshot_date": "2026-12-18", "documents": RUNNING_DOCS}
        r, text = _run_render_text(Path(td), broken, newer)
        check(
            "consistency-completed-newer-broken-kpi-rejected",
            r.returncode != 0 and "old" in text,
        )

    # (3) completed: law 수치 불일치 → 실패(음성)
    with tempfile.TemporaryDirectory() as td:
        bad = {
            **DONE_MATCH,
            "documents": [
                {**DONE_MATCH["documents"][0], "count": 21},
                DONE_MATCH["documents"][1],
            ],
        }
        r, text = _run_render_with_kpi(Path(td), bad)
        check(
            "consistency-completed-law-count-mismatch-rejected",
            r.returncode != 0 and "law 21" in r.stderr and "law 20" in r.stderr,
        )
        check("consistency-completed-law-count-mismatch-untouched", "old" in text)

    # (4) completed: ordin 수치 불일치 → 실패(음성)
    with tempfile.TemporaryDirectory() as td:
        bad = {
            **DONE_MATCH,
            "documents": [
                DONE_MATCH["documents"][0],
                {**DONE_MATCH["documents"][1], "count": 11},
            ],
        }
        r, text = _run_render_with_kpi(Path(td), bad)
        check(
            "consistency-completed-ordin-count-mismatch-rejected",
            r.returncode != 0 and "ordin 11" in r.stderr and "ordin 10" in r.stderr,
        )
        check("consistency-completed-ordin-count-mismatch-untouched", "old" in text)

    # (5) running: 최신 기준일(2026-12-18 > 2026-12-09) + 한정어 → 통과(양성)
    with tempfile.TemporaryDirectory() as td:
        run = {
            **BASE,
            "snapshot_date": "2026-12-18",
            "build_status": "running",
            "documents": RUNNING_DOCS,
        }
        r, text = _run_render_with_kpi(Path(td), run)
        check(
            "consistency-running-newer-accepted",
            r.returncode == 0
            and "코퍼스 빌드 진행 중" in text
            and "1차 확정치" in text,
        )

    # (6) running: 기준일이 AUTO_KPI 보다 오래됨 → 실패, 두 날짜 병기(음성)
    with tempfile.TemporaryDirectory() as td:
        stale = {
            **BASE,
            "snapshot_date": "2026-12-08",
            "build_status": "running",
            "documents": RUNNING_DOCS,
        }
        r, text = _run_render_with_kpi(Path(td), stale)
        check(
            "consistency-running-stale-rejected",
            r.returncode != 0
            and "2026-12-08" in r.stderr
            and "2026-12-09" in r.stderr,
        )
        check("consistency-running-stale-untouched", "old" in text)

    # (7) running: 같은 날짜는 허용(경계 양성)
    with tempfile.TemporaryDirectory() as td:
        same = {
            **BASE,
            "snapshot_date": "2026-12-09",
            "build_status": "running",
            "documents": RUNNING_DOCS,
        }
        r, _text = _run_render_with_kpi(Path(td), same)
        check("consistency-running-equal-accepted", r.returncode == 0)

    # (8) build_status unknown → 거부(음성)
    with tempfile.TemporaryDirectory() as td:
        unknown = {**DONE_MATCH, "build_status": "unknown"}
        r, text = _run_render_with_kpi(Path(td), unknown)
        check(
            "consistency-unknown-status-rejected",
            r.returncode != 0 and "old" in text,
        )

    # (8b) validNB1: completed 미래 스냅샷(klaw-results 와 AUTO_KPI 둘 다 미래) → 거부, README 그대로
    today_kst = datetime.datetime.now(datetime.timezone(datetime.timedelta(hours=9))).date()
    future_30 = (today_kst + datetime.timedelta(days=30)).isoformat()
    for label, future_date in [("9999", "9999-12-31"), ("plus30d", future_30)]:
        with tempfile.TemporaryDirectory() as td:
            readme_text = KPI_README.replace("2026-12-09", future_date)
            completed_future = {**DONE_MATCH, "snapshot_date": future_date}
            r, text = _run_render_text(Path(td), readme_text, completed_future)
            check(
                f"consistency-completed-future-snapshot-{label}-rejected",
                r.returncode != 0
                and future_date in r.stderr
                and "미래" in r.stderr
                and "old" in text,
            )
    # (8c) validNB1 양성 대조: completed 오늘(KST)은 미래가 아니므로 통과(경계)
    with tempfile.TemporaryDirectory() as td:
        today_iso = today_kst.isoformat()
        readme_text = KPI_README.replace("2026-12-09", today_iso)
        completed_today = {**DONE_MATCH, "snapshot_date": today_iso}
        r, text = _run_render_text(Path(td), readme_text, completed_today)
        check(
            "consistency-completed-today-snapshot-accepted",
            r.returncode == 0 and "old" not in text,
        )

    # (9) runining 한정어는 렌더 본문에 반드시 둘 다 있어야 한다(양성 대조: completed 엔 1차 확정치 없음)
    run_out = render_mod.render({**BASE, "build_status": "running"})
    done_out = render_mod.render({**BASE, "build_status": "completed"})
    check(
        "render-running-both-qualifiers",
        "코퍼스 빌드 진행 중" in run_out and "1차 확정치" in run_out,
    )
    check(
        "render-completed-no-running-qualifiers",
        "진행 중" not in done_out and "1차 확정치" not in done_out,
    )


def test_klaw_results_guard_rejects_duplicates_fake_labels_bad_metadata_and_markers():
    """Blk1·validNB2 (INV-10): 렌더러 가드가 중복·유사 라벨·잘못된 updated_at·표지 2쌍·미래 running 날짜를 거부한다."""
    # (1) 양성 대조: 정확 라벨·유일 행·유효 updated_at·1쌍 표지 → 통과
    with tempfile.TemporaryDirectory() as td:
        r, text = _run_render_with_kpi(Path(td), DONE_MATCH)
        check(
            "guard-positive-exact-labels-and-updated-at-accepted",
            r.returncode == 0
            and "old" not in text
            and "| 법령·행정규칙 (law) | 20 | 0.9900 |" in text,
        )

    # (2) 음성: law 행 중복(20 뒤 999) → 거부, README 그대로(중복 행의 999 가 쓰이지 않음)
    with tempfile.TemporaryDirectory() as td:
        dup = {
            **DONE_MATCH,
            "documents": DONE_MATCH["documents"]
            + [{"label": "법령·행정규칙 (law)", "count": 999, "coverage": 0.99, "note": ""}],
        }
        r, text = _run_render_with_kpi(Path(td), dup)
        check(
            "guard-duplicate-law-row-rejected",
            r.returncode != 0 and "old" in text and "999" not in text,
        )

    # (2b) 음성: ordin 행 중복 → 거부
    with tempfile.TemporaryDirectory() as td:
        dup = {
            **DONE_MATCH,
            "documents": DONE_MATCH["documents"]
            + [{"label": "자치법규 (ordin)", "count": 11, "coverage": 0.98, "note": ""}],
        }
        r, text = _run_render_with_kpi(Path(td), dup)
        check("guard-duplicate-ordin-row-rejected", r.returncode != 0 and "old" in text)

    # (2c) validNB-2 음성: 라벨 내부 개행(LF/CRLF/CR) 및 외곽 개행 중복 행 → esc() 정규화 후 중복으로 거부
    for tag, dup_doc in [
        ("law-lf", {"label": "법령·행정규칙\n(law)", "count": 999, "coverage": 0.99, "note": ""}),
        ("law-crlf-pad", {"label": "\r\n법령·행정규칙\r\n(law) ", "count": 999, "coverage": 0.99, "note": ""}),
        ("ordin-cr", {"label": "자치법규\r(ordin)", "count": 777, "coverage": 0.98, "note": ""}),
    ]:
        with tempfile.TemporaryDirectory() as td:
            dup_nl = {
                **DONE_MATCH,
                "documents": DONE_MATCH["documents"] + [dup_doc],
            }
            r, text = _run_render_with_kpi(Path(td), dup_nl)
            check(
                f"guard-duplicate-newline-normalized-{tag}-rejected",
                r.returncode != 0
                and "행이 2개임" in r.stderr
                and "old" in text
                and "999" not in text
                and "777" not in text,
            )

    # (2d) validNB-2 양성 대조: 단일 행의 내부 개행이 esc() 후 정확 라벨 1개로 정규화되면 렌더 결과도 단일 정확 라벨과 일치
    with tempfile.TemporaryDirectory() as td:
        single_nl = {
            **DONE_MATCH,
            "documents": [
                {"label": "\n법령·행정규칙\n(law)\r\n", "count": 20, "coverage": 0.99, "note": ""},
                DONE_MATCH["documents"][1],
            ],
        }
        r, text = _run_render_with_kpi(Path(td), single_nl)
        check(
            "guard-single-newline-normalized-law-label-consistent",
            r.returncode == 0
            and "old" not in text
            and text.count("법령·행정규칙 (law)") >= 1,
        )

    # (3) 음성: 유사 라벨(가짜 (law)) — 정확 라벨 행이 없어 거부, 양성 대조는 (1)
    with tempfile.TemporaryDirectory() as td:
        fake = {
            **DONE_MATCH,
            "documents": [
                {"label": "가짜 (law)", "count": 20, "coverage": 0.99, "note": ""},
                DONE_MATCH["documents"][1],
            ],
        }
        r, text = _run_render_with_kpi(Path(td), fake)
        check(
            "guard-fake-law-label-rejected",
            r.returncode != 0 and "old" in text and "law" in r.stderr,
        )

    # (4) 음성: updated_at 누락 → 거부
    with tempfile.TemporaryDirectory() as td:
        missing = {k: v for k, v in DONE_MATCH.items() if k != "updated_at"}
        r, text = _run_render_with_kpi(Path(td), missing)
        check(
            "guard-updated-at-missing-rejected",
            r.returncode != 0 and "updated_at" in r.stderr and "old" in text,
        )

    # (5) 음성: updated_at 무효 달력 날짜(2026-02-30) → 거부
    with tempfile.TemporaryDirectory() as td:
        bad_date = {**DONE_MATCH, "updated_at": "2026-02-30"}
        r, text = _run_render_with_kpi(Path(td), bad_date)
        check(
            "guard-updated-at-invalid-calendar-rejected",
            r.returncode != 0 and "2026-02-30" in r.stderr and "old" in text,
        )

    # (6) 음성: klaw-results 표지 2쌍 → 첫 쌍만 바꾸고 성공하지 않고 거부, 두 블록 모두 그대로
    two_pairs = (
        KPI_README
        + "\n<!-- klaw-results:start -->\nOLD_SECOND\n<!-- klaw-results:end -->\n"
    )
    raised = False
    try:
        apply_to_readme(two_pairs, "new section\n")
    except SystemExit:
        raised = True
    check("guard-two-marker-pairs-rejected", raised)
    with tempfile.TemporaryDirectory() as td:
        readme = Path(td) / "README.md"
        readme.write_text(two_pairs, encoding="utf-8")
        m = Path(td) / "metrics.json"
        m.write_text(json.dumps(DONE_MATCH, ensure_ascii=False), encoding="utf-8")
        r = subprocess.run(
            [sys.executable, str(ROOT / "scripts/render_readme_results.py"),
             str(m), str(readme)],
            capture_output=True, text=True,
        )
        text = readme.read_text(encoding="utf-8")
        check(
            "guard-two-marker-pairs-cli-untouched",
            r.returncode != 0 and text == two_pairs and "OLD_SECOND" in text,
        )

    # (6b) 음성: 표지 순서 뒤바뀜(end 가 먼저) → 거부
    reversed_markers = KPI_README.replace(
        "<!-- klaw-results:start -->\nold\n<!-- klaw-results:end -->",
        "<!-- klaw-results:end -->\nOLD_REV\n<!-- klaw-results:start -->",
    )
    assert reversed_markers != KPI_README
    raised = False
    try:
        apply_to_readme(reversed_markers, "new section\n")
    except SystemExit:
        raised = True
    check("guard-reversed-markers-rejected", raised)

    # (7) validNB2: running 미래 스냅샷(9999-12-31·today+30d) → 거부, README 그대로
    today_kst = datetime.datetime.now(datetime.timezone(datetime.timedelta(hours=9))).date()
    future_30 = (today_kst + datetime.timedelta(days=30)).isoformat()
    for label, future_date in [("9999", "9999-12-31"), ("plus30d", future_30)]:
        with tempfile.TemporaryDirectory() as td:
            future = {
                **BASE,
                "snapshot_date": future_date,
                "build_status": "running",
                "documents": RUNNING_DOCS,
            }
            r, text = _run_render_with_kpi(Path(td), future)
            check(
                f"guard-running-future-snapshot-{label}-rejected",
                r.returncode != 0
                and future_date in r.stderr
                and "미래" in r.stderr
                and "old" in text,
            )

    # (8) 양성 대조: running 오늘(KST) 스냅샷은 통과(오늘 >= AUTO_KPI 2026-12-09)
    with tempfile.TemporaryDirectory() as td:
        today_run = {
            **BASE,
            "snapshot_date": today_kst.isoformat(),
            "build_status": "running",
            "documents": RUNNING_DOCS,
        }
        r, text = _run_render_with_kpi(Path(td), today_run)
        check(
            "guard-running-today-snapshot-accepted",
            r.returncode == 0 and "old" not in text,
        )



def test_findings_summary_adjudicated_only():
    # 양성: 판정 완료 수치만 정탐/오탐/판정불가/오탐률로 렌더된다.
    m = {**BASE, "problems_by_type": [{"label": "danglingArticle", "count": 7262}],
         "findings_summary": {**ADJ(7262, 17166, 2781),
             "audit_sample_size": 455, "audit_weighted_error_rate_pct": 8.9,
             "audit_ci_low_pct": 6.2, "audit_ci_high_pct": 11.5}}
    out = render_mod.render(m)
    check("summary-tp-rendered", "정탐은 **7,262건**" in out)
    check("summary-fp-rate-rendered", "오탐 17,166건" in out and "**70.3%**" in out)
    check("summary-ind-excluded", "판정불가 2,781건" in out and "확정 수치에서 제외" in out)
    check("summary-tp-upper-bound", "정탐 7,262건은 상한" in out and "8.9%" in out)
    check("summary-no-legacy-claims",
          "전체 탐지" not in out and "grade" not in out and "법령별" not in out)
    # 음성: 레거시 총건수/grade/top_laws는 렌더 거부(fail-closed).
    for label, bad in (
        ("legacy-total", {**BASE, "findings_summary": {"total": 27209,
            "laws_with_findings": 7177, "dangling_total": 15017,
            "deleted_total": 2489, "by_grade": {"A": 18000, "M": 9209}}}),
        ("legacy-top-laws", {**BASE, "top_laws": [{"law": "갑법", "count": 465}]}),
        ("legacy-example-cases", {**BASE, "example_cases":
            [{"kind": "delegationUnreceived", "law": "갑법"}]}),
        ("partial-audit", {**BASE, "findings_summary":
            {**ADJ(45), "audit_sample_size": 455}}),
        ("unadjudicated-problems", {**BASE, "findings_summary":
            {"adjudication": "unadjudicated"}}),
        ("tp-sum-mismatch", {**BASE, "findings_summary": ADJ(44)}),
    ):
        try:
            render_mod.render(bad)
            check(f"summary-{label}-rejected", False)
        except ValueError:
            check(f"summary-{label}-rejected", True)
    # 음성: 판정 전 metrics는 확정 건수 없이 정직하게 표시된다.
    pending = {**BASE, "problems_by_type": [],
               "findings_summary": {"adjudication": "unadjudicated"}}
    out_p = render_mod.render(pending)
    check("summary-unadjudicated-honest",
          "오탐 판정이 끝나지 않아" in out_p and "인용오류" not in out_p)
    # 음성: extract는 원시 탐지 총건수를 metrics에 넣지 않는다.
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        raw = td / "raw.jsonl"
        raw.write_text(json.dumps({"kind": "itemJump", "grade": "A",
            "law": "000001", "law_name": "갑법", "art": 1000}) + "\n",
            encoding="utf-8")
        out_json = td / "metrics.json"
        r = subprocess.run(
            [sys.executable, str(ROOT / "scripts/extract_corpus_metrics.py"),
             "--snapshot-date", "2026-12-18", "--build-status", "completed",
             "--structural-findings", str(raw), "--out", str(out_json)],
            capture_output=True, text=True)
        data = json.loads(out_json.read_text(encoding="utf-8")) if r.returncode == 0 else {}
        check("extract-raw-not-published",
              r.returncode == 0 and data.get("problems_by_type") == []
              and data.get("findings_summary", {}).get("adjudication") == "unadjudicated"
              and "total" not in data.get("findings_summary", {})
              and "top_laws" not in data)


if __name__ == "__main__":
    test_render_tables()
    test_idempotent_and_outside_unchanged()
    test_empty_problems_honest()
    test_bool_coverage_count_rejected()
    test_sensitive_scan()
    test_backslash_sequences_preserved_verbatim()
    test_pre_escaped_pipes_and_backslashes_do_not_split_cells()
    test_document_note_none_renders_empty_cell()
    test_workflow_opens_bot_pr_never_pushes_develop()
    test_workflow_pr_create_fail_closed_guard_mutations()
    test_consistency_snapshot_pairs()
    test_klaw_results_guard_rejects_duplicates_fake_labels_bad_metadata_and_markers()
    test_findings_summary_adjudicated_only()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        raise SystemExit(1)
    print("all tests passed")

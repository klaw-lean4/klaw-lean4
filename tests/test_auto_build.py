"""자동 빌드 감시 기능 시험."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest import mock


ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import auto_build


with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    (root / "main.py").write_text("print('ok')\n", encoding="utf-8")
    (root / ".git").mkdir()
    (root / ".git" / "HEAD").write_text("ref: refs/heads/test\n", encoding="utf-8")
    (root / ".lake").mkdir()
    (root / ".lake" / "output.txt").write_text("ignored\n", encoding="utf-8")
    (root / "__pycache__").mkdir()
    (root / "__pycache__" / "main.pyc").write_bytes(b"ignored")

    first = auto_build.snapshot(root)
    assert set(first) == {"main.py"}, first

    (root / ".git" / "HEAD").write_text("changed\n", encoding="utf-8")
    (root / ".lake" / "output.txt").write_text("changed\n", encoding="utf-8")
    assert auto_build.snapshot(root) == first
    (root / "README.md").write_text("report\n", encoding="utf-8")
    assert auto_build.snapshot(root, ignore={"README.md"}) == first

    (root / "main.py").write_text("print('changed')\n", encoding="utf-8")
    changed = auto_build.snapshot(root)
    assert changed != first

    stable = auto_build.wait_for_stable_snapshot(
        root,
        first,
        interval=0.01,
        debounce=0.02,
    )
    assert stable == changed

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    marker = root / "build.txt"
    rc = auto_build.run_command(
        [sys.executable, "-c", f"open({str(marker)!r}, 'w').write('ran')"],
        root,
    )
    assert rc == 0
    assert marker.read_text(encoding="utf-8") == "ran"
    previous_log = auto_build.run_command.last_log
    rc = auto_build.run_command([str(root / "missing-command")], root)
    assert rc == 127
    assert not previous_log.exists()
    assert "실행 파일을 찾을 수 없습니다" in auto_build.run_command.last_log.read_text(
        encoding="utf-8"
    )

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    log = root / "failure.log"
    log.write_text("build failed\n", encoding="utf-8")

    def missing_gh(command, **kwargs):
        if command[0] == "git":
            return subprocess.CompletedProcess(command, 0, stdout="test\n", stderr="")
        raise FileNotFoundError("gh")

    with mock.patch.object(auto_build.subprocess, "run", side_effect=missing_gh):
        assert not auto_build.register_failure_issue(log, ["bash"], 1, "124")
    with mock.patch.object(
        auto_build.subprocess, "run", side_effect=FileNotFoundError("git")
    ):
        body = auto_build.format_failure_issue(log, ["bash"], 1)
    assert "- 브랜치: `unknown`" in body

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    log = root / "failure.log"
    log.write_text("build failed\n", encoding="utf-8")

    def malformed_issue_list(command, **kwargs):
        if command[0] == "git":
            return subprocess.CompletedProcess(command, 0, stdout="test\n", stderr="")
        return subprocess.CompletedProcess(command, 0, stdout="{}", stderr="")

    with mock.patch.object(
        auto_build.subprocess, "run", side_effect=malformed_issue_list
    ):
        assert not auto_build.register_failure_issue(log, ["bash"], 1, None)

with tempfile.TemporaryDirectory() as td:
    log = Path(td) / "failure.log"
    log.write_text(
        "error: /home/alice/private/repo/Main.lean:5\n"
        r"error: C:\Users\alice\repo\Other.lean:8" + "\n",
        encoding="utf-8",
    )
    body = auto_build.format_failure_issue(
        log,
        ["/home/alice/private/venv/bin/python", "scripts/check.sh"],
        1,
    )
    assert "/home/alice" not in body
    assert r"C:\Users\alice" not in body
    assert "Main.lean" in body
    assert "Other.lean" in body
    redacted = auto_build.redact_local_paths("FAIL(/tmp/tmp.abc/sample/lean)")
    assert redacted == "FAIL(<local-path>/lean)", redacted

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    run_count = [0]
    wait_count = [0]

    def fake_run_command(command, cwd):
        run_count[0] += 1
        if run_count[0] == 2:
            (root / "during-build.py").write_text("changed\n", encoding="utf-8")
            return 0
        if run_count[0] == 3:
            raise KeyboardInterrupt
        return 0

    def fake_wait_for_change(path, previous, *, interval, debounce, ignore):
        wait_count[0] += 1
        if wait_count[0] == 1:
            (root / "trigger.py").write_text("changed\n", encoding="utf-8")
        current = auto_build.snapshot(path, ignore=ignore)
        if wait_count[0] == 2:
            assert auto_build.changed_files(previous, current) == {"during-build.py"}
        return current

    with (
        mock.patch.object(auto_build, "ROOT", root),
        mock.patch.object(auto_build, "run_command", side_effect=fake_run_command),
        mock.patch.object(
            auto_build,
            "wait_for_stable_snapshot",
            side_effect=fake_wait_for_change,
        ),
    ):
        assert auto_build.main(
            ["--interval", "0.01", "--debounce", "0", "--", "fake-command"]
        ) == 0
    assert run_count[0] == 3
    assert wait_count[0] == 2

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    (root / "README.md").write_text("initial report\n", encoding="utf-8")
    (root / "source.py").write_text("initial\n", encoding="utf-8")
    run_count = [0]
    wait_count = [0]

    def fake_run_command(command, cwd):
        run_count[0] += 1
        return 0

    fake_run_command.last_log = root / "check.log"
    fake_run_command.last_elapsed = 1

    def fake_update_report(readme_path, log_path, elapsed):
        readme_path.write_text(f"report {run_count[0]}\n", encoding="utf-8")
        return True

    def fake_wait_for_one_change(path, previous, *, interval, debounce, ignore):
        wait_count[0] += 1
        current = auto_build.snapshot(path, ignore=ignore)
        if wait_count[0] == 1:
            (root / "source.py").write_text("changed\n", encoding="utf-8")
            return auto_build.snapshot(path, ignore=ignore)
        assert current == previous
        raise KeyboardInterrupt

    with (
        mock.patch.object(auto_build, "ROOT", root),
        mock.patch.object(auto_build, "run_command", fake_run_command),
        mock.patch.object(
            auto_build,
            "wait_for_stable_snapshot",
            side_effect=fake_wait_for_one_change,
        ),
        mock.patch.object(
            auto_build, "update_readme_build_report", side_effect=fake_update_report
        ),
    ):
        assert auto_build.main(["--interval", "0.01", "--debounce", "0"]) == 0
    assert run_count[0] == 2
    assert wait_count[0] == 2

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    readme = root / "README.md"
    readme.write_text(
        "앞\n\n"
        "코퍼스 스냅샷: 2026-12-09; 코드 검증: "
        "<!-- AUTO_BUILD_DATE -->2020-01-01<!-- /AUTO_BUILD_DATE -->\n\n"
        "### 최근 전체 빌드 결과\n\n이전 내용\n\n---\n\n뒤\n",
        encoding="utf-8",
    )
    log = root / "check.log"
    log.write_text(
        "PASS: 회귀 시험 (1s)\n"
        "PASS: 분석 시험 (1s)\n"
        "DONE: 1. 빌드 (12s)\n"
        "DONE: 2. 검증 (8s)\n"
        "총 실행 시간: 20s\n"
        "info: axiom audit ok: 837 declarations\n"
        "lean warnings: 3\n"
        "CHECK OK\n",
        encoding="utf-8",
    )
    assert auto_build.update_readme_build_report(readme, log, 20)
    report = readme.read_text(encoding="utf-8")
    assert "`CHECK OK`" in report
    assert "전체 20초" in report
    assert "837개 선언 통과" in report
    assert "성공한 `PASS:` 항목 2개" in report
    assert "`1. 빌드`: 12초" in report
    assert "코퍼스 스냅샷: 2026-12-09" in report
    assert "<!-- AUTO_BUILD_DATE -->2020-01-01" not in report
    assert "<!-- AUTO_BUILD_DATE -->" in report
    assert "전체 코드 검증 실행일:" in report

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    corpus_out = root / "build"
    for name in ("law", "law_admrul", "ordin"):
        directory = corpus_out / name
        directory.mkdir(parents=True)
        laws = 15 if name == "law_admrul" else 5
        (directory / "summary.json").write_text(
            json.dumps({
                "laws": laws,
                "refs": 12,
                "refs_ok": 10,
                "roundtrip_checked": 20,
                "roundtrip_ok": 19,
                "faults": {"A/danglingArticle": 2, "M/delegationUnreceived": 1},
            }),
            encoding="utf-8",
        )
        (directory / "coverage.json").write_text(
            '{"units": 100, "parsed": 90, "resolved": 3, '
            '"quantity_conflicts": 1, "definition_conflicts": 2, '
            '"typing_candidates": 4}',
            encoding="utf-8",
        )
        if name == "law_admrul":
            (directory / "lake.log").write_text(
                "info: axiom audit ok: 12 declarations\n",
                encoding="utf-8",
            )
        for filename in (
            "conflicts.jsonl",
            "resolved.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "typing.jsonl",
        ):
            count = (
                4 if name == "law"
                else 2 if name == "law_admrul"
                else 1
            ) if filename == "resolved.jsonl" else 1
            contents = "".join(
                json.dumps({"why": "묵시적 특별규정"}) + "\n"
                for _ in range(count)
            )
            (directory / filename).write_text(contents, encoding="utf-8")
    readme = root / "README.md"
    readme.write_text(
        "## 📊 한눈에 보는 검증 결과\n\n"
        "| 검증 대상 코퍼스 | 규모 | 핵심 지표 | Lean 4 커널 검증 결과 |\n"
        "|---|---|---|---|\n"
        "| **법령·행정규칙 통합 (`law` + `admrul`)** | old |\n"
        "| **법률 등** | stale |\n"
        "| **자치법규 (1차분)** | stale |\n"
        "<details>\n<summary><b>통합 코퍼스(legacy)</b></summary>\n"
        "old counts\n</details>\n",
        encoding="utf-8",
    )
    assert auto_build.update_readme_corpus_report(
        readme,
        Path("/data/snap/2026-12-09"),
        corpus_out,
        completed_date="2026-12-11",
    )
    assert auto_build.update_readme_corpus_report(
        readme,
        Path("/data/snap/2026-12-09"),
        corpus_out,
        completed_date="2026-12-11",
    )
    report = readme.read_text(encoding="utf-8")
    assert "입력 스냅샷: **2026-12-09**" in report
    assert "코퍼스 재분석 완료: **2026-12-11**" in report
    assert "90/100 (90.00%)" in report
    assert "**2**" in report
    assert "| **법령·행정규칙 통합 (`law` + `admrul`)** | **15건** |" in report
    assert "Lean 감사 **12개 선언**" in report
    assert "**법률 등**" not in report
    assert "자치법규 (1차분)" not in report
    assert "통합 코퍼스(legacy)" not in report
    assert "전체 코퍼스의 논리·배타 조건 해소 세부 내역 (2건)" in report
    assert "`묵시적 특별규정`: **2건**" in report
    assert "`묵시적 특별규정`: **4건**" not in report
    assert "| old |" not in report

with tempfile.TemporaryDirectory() as td:
    corpus_out = Path(td)
    law_admrul = corpus_out / "law_admrul"
    law_admrul.mkdir()
    for shard_name in ("p00", "p01"):
        shard = law_admrul / shard_name
        shard.mkdir()
        (shard / "summary.json").write_text(
            json.dumps({
                "laws": 9,
                "refs": 10,
                "refs_ok": 8,
                "roundtrip_checked": 7,
                "roundtrip_ok": 6,
                "faults": {"A/danglingArticle": 2},
            }),
            encoding="utf-8",
        )
        (shard / "coverage.json").write_text(
            '{"units": 5, "parsed": 4}',
            encoding="utf-8",
        )
        (shard / "lake.log").write_text(
            "info: axiom audit ok: 12 declarations\n",
            encoding="utf-8",
        )
        for filename in (
            "conflicts.jsonl",
            "resolved.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "typing.jsonl",
        ):
            (shard / filename).write_text("", encoding="utf-8")
    metrics = auto_build._corpus_metrics(corpus_out, "law")
    assert metrics["laws"] == 9
    assert metrics["refs"] == 20
    assert metrics["structural_faults"] == 4
    assert metrics["audit_declarations"] == 24
    (law_admrul / "p02").mkdir()
    assert auto_build._corpus_metrics(corpus_out, "law") == {}
    try:
        auto_build._format_corpus_row("test", {})
    except ValueError as exc:
        assert "laws" in str(exc)
    else:
        raise AssertionError("missing corpus metrics should fail explicitly")

assert auto_build.mode_command("lean", {"lean/KLawC/Core.lean"})[0:2] == [
    "bash",
    "scripts/lake_gate.sh",
]
assert auto_build.mode_command("guide", {"docs/guide/ko/test.md"}) == [
    "python3",
    "scripts/guide_check.py",
    "--strict",
]
assert auto_build.mode_command("auto", {"lean/KLawC/Core.lean"})[0:2] == [
    "bash",
    "scripts/lake_gate.sh",
]
assert auto_build.mode_command("auto", {"docs/guide/ko/test.md"}) == [
    "python3",
    "scripts/guide_check.py",
    "--strict",
]
assert auto_build.mode_command("auto", {"ksem/ksem.py"}) == ["__KLAW_CORPUS__"]

print("자동 빌드 감시 시험 ok")

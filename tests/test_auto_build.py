"""자동 빌드 감시 기능 시험."""

from __future__ import annotations

import os
import sys
import tempfile
from pathlib import Path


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

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    readme = root / "README.md"
    readme.write_text(
        "앞\n\n### 최근 전체 빌드 결과\n\n이전 내용\n\n---\n\n뒤\n",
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

print("자동 빌드 감시 시험 ok")

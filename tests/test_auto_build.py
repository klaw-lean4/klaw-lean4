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

print("자동 빌드 감시 시험 ok")

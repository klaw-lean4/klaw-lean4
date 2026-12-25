#!/usr/bin/env python3
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))
from render_readme_results import apply_to_readme, render, scan_sensitive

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


def test_sensitive_scan():
    assert scan_sensitive(render(FIXTURE)) == []
    assert scan_sensitive("host 192.168.0.1 path /data/klaw/x") != []


if __name__ == "__main__":
    test_render_tables()
    test_idempotent_and_outside_unchanged()
    test_empty_problems_honest()
    test_sensitive_scan()
    print("all tests passed")

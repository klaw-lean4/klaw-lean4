#!/usr/bin/env python3
"""aggregate_findings 테스트 (INV-10 양성/음성 대조).

실행: python3 tests/test_aggregate_findings.py
"""
import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import aggregate_findings as agg  # noqa: E402

ROWS = [
    {"grade": "A", "kind": "danglingArticle", "law": "000001",
     "law_name": "갑법", "art": 2000, "para": 1, "item": 2000,
     "msg": "없는 조 인용"},
    {"grade": "A", "kind": "danglingArticle", "law": "000001",
     "law_name": "갑법", "art": 3000, "para": 0, "item": 0,
     "msg": "없는 조 인용 2"},
    {"grade": "M", "kind": "itemJump", "law": "000002",
     "law_name": "을법", "art": 19003, "para": 2, "item": 0,
     "msg": "호 번호 건너뜀"},
    {"grade": "A", "kind": "deletedPara", "law": "000002",
     "law_name": "을법", "art": 5000, "para": 3, "item": 0,
     "msg": "삭제된 항 인용"},
]


def check(name, cond):
    print(("PASS " if cond else "FAIL ") + name)
    if not cond:
        raise SystemExit(1)


def main():
    s = agg.aggregate(ROWS)
    check("total", s["total"] == 4)
    check("unadjudicated", s["adjudication"] == "unadjudicated")
    check("laws", s["laws_with_findings"] == 2)
    check("by_grade", s["by_grade"] == {"A": 3, "M": 1})
    check("dangling_total", s["dangling_total"] == 2)
    check("deleted_total", s["deleted_total"] == 1)
    check("kind order desc", [k["kind"] for k in s["by_kind"]] ==
          ["danglingArticle", "deletedPara", "itemJump"])
    check("kind grades", s["by_kind"][0]["grades"] == {"A": 2})
    check("top laws tie by code",
          [(x["law"], x["count"]) for x in s["top_laws"]] ==
          [("갑법", 2), ("을법", 2)])
    ex = {e["kind"]: e for e in s["examples"]}
    check("example article", ex["danglingArticle"]["article"] == "제2조제1항제2호")
    check("example sub-article", ex["itemJump"]["article"] == "제19조의3제2항")
    check("deterministic", agg.aggregate(ROWS) == s)
    check("format zero", agg.format_article(0, 0, 0) == "")
    check("item sub decode", agg.format_article(2000, 1, 1002) == "제2조제1항제1호의2")
    uneven = agg.aggregate(ROWS + [dict(ROWS[0])])
    check("top laws order by count",
          [(x["law"], x["count"]) for x in uneven["top_laws"]] ==
          [("갑법", 3), ("을법", 2)])
    check("sensitive cgnat", bool(agg.scan_sensitive("host 100.106.44.95")))
    check("sensitive clean", agg.scan_sensitive("제주특별법 465건") == [])

    # 음성: 빈 입력은 공허 통과 금지 (INV-03)
    try:
        agg.aggregate([])
        check("empty raises", False)
    except ValueError:
        check("empty raises", True)

    # CLI 양성/음성
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        src = td / "findings.jsonl"
        src.write_text(
            "\n".join(json.dumps(r, ensure_ascii=False) for r in ROWS) + "\n",
            encoding="utf-8")
        out = td / "summary.json"
        md = td / "summary.md"
        r = subprocess.run(
            [sys.executable, str(ROOT / "scripts/aggregate_findings.py"),
             "--findings", str(src), "--snapshot-date", "2026-12-18",
             "--out-json", str(out), "--out-md", str(md)],
            capture_output=True, text=True)
        check("cli rc0", r.returncode == 0)
        data = json.loads(out.read_text(encoding="utf-8"))
        check("cli total", data["total"] == 4)
        check("cli snapshot", data["snapshot_date"] == "2026-12-18")
        md_text = md.read_text(encoding="utf-8")
        check("md has kind", "danglingArticle" in md_text)
        check("md candidate wording",
              "오탐 판정 전" in md_text and "문제 탐지 법령" not in md_text
              and "법령별 문제 건수" not in md_text)

        empty = td / "empty.jsonl"
        empty.write_text("", encoding="utf-8")
        r = subprocess.run(
            [sys.executable, str(ROOT / "scripts/aggregate_findings.py"),
             "--findings", str(empty), "--out-json", str(td / "x.json")],
            capture_output=True, text=True)
        check("cli empty rc1", r.returncode == 1)
        check("cli empty no output", not (td / "x.json").exists())

        broken = td / "broken.jsonl"
        broken.write_text("{not json}\n", encoding="utf-8")
        r = subprocess.run(
            [sys.executable, str(ROOT / "scripts/aggregate_findings.py"),
             "--findings", str(broken), "--out-json", str(td / "y.json")],
            capture_output=True, text=True)
        check("cli broken rc1", r.returncode == 1)
        check("cli broken line no", ":1:" in r.stderr)
        check("cli broken no traceback", "Traceback" not in r.stderr)

        edges = td / "edges.jsonl"
        edges.write_text("", encoding="utf-8")
        r = subprocess.run(
            [sys.executable, str(ROOT / "scripts/aggregate_findings.py"),
             "--findings", str(src), "--citation-edges", str(edges),
             "--out-json", str(td / "z.json")],
            capture_output=True, text=True)
        check("cli empty edges rc1", r.returncode == 1)
    print("all aggregate_findings tests passed")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""프로젝트 사이트(site/)가 쓰는 생성 파일을 만든다 (#216).

사이트에 숫자와 변경 기록을 손으로 옮겨 적지 않기 위해, 빌드할 때마다 저장소의 원본에서 다시 뽑는다.
  README.md    AUTO_CORPUS_REPORT 블록(자동 빌드 #135 가 고치는 곳), AUTO_BUILD_DATE
  CHANGELOG.md 첫 '## ' 절부터 끝까지
  VERSION      코드 버전
  assets/*.svg 로고·배너
쓰는 곳(모두 .gitignore): site/_data/generated/, site/_includes/generated/, site/assets/img/{logo,banner-*}.svg

  python3 scripts/site_data.py [--root .] [--commit <sha>] [--check]
--check 는 파일을 쓰지 않고 뽑기만 해 본다(README 블록 모양이 바뀌면 실패).
"""
from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

REPO_URL = "https://github.com/klaw-lean4/klaw-lean4"
BLOCK = re.compile(r"<!-- AUTO_CORPUS_REPORT_START -->(.*?)<!-- AUTO_CORPUS_REPORT_END -->", re.S)
BUILD_DATE = re.compile(r"<!-- AUTO_BUILD_DATE -->(.*?)<!-- /AUTO_BUILD_DATE -->")
SNAP = re.compile(r"입력 스냅샷:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*")
REANALYZED = re.compile(r"코퍼스 재분석 완료:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*")
# 상대 링크를 GitHub 의 파일 주소로 바꾼다. 사이트에는 저장소 파일이 없다
REL_LINK = re.compile(r"\]\((?!https?:|mailto:|#)([^)\s]+)\)")


def num(cell: str) -> int | None:
    m = re.match(r"\s*([\d,]+)", cell)
    return int(m.group(1).replace(",", "")) if m else None


def parse_table(lines: list[str]) -> tuple[list[str], list[list[str]]]:
    # 블록의 첫 연속 표만 읽는다. 블록에는 원문 유형별 표처럼 다른 표가 뒤따를 수 있다(#246)
    rows: list[str] = []
    for ln in lines:
        if ln.lstrip().startswith("|"):
            rows.append(ln)
        elif rows:
            break
    if len(rows) < 3:
        raise ValueError("코퍼스 보고 블록에 표가 없음")
    split = lambda ln: [c.strip() for c in ln.strip().strip("|").split("|")]
    header = split(rows[0])
    body = [split(r) for r in rows[2:]]
    for r in body:
        if len(r) != len(header):
            raise ValueError(f"표의 열 수가 다름: {r[0]}")
    return header, body


def rel_to_github(md: str) -> str:
    return REL_LINK.sub(lambda m: f"]({REPO_URL}/blob/main/{m.group(1).lstrip('./')})", md)


def raw(md: str) -> str:
    # Liquid 가 원본 안의 {{ }} 나 {% %} 를 해석하지 않게 감싼다
    return "{% raw %}\n" + md.replace("{% endraw %}", "") + "\n{% endraw %}\n"


def corpus(readme: str) -> dict:
    m = BLOCK.search(readme)
    if not m:
        raise ValueError("README.md 에 AUTO_CORPUS_REPORT 블록이 없음")
    block = m.group(1).strip("\n")
    lines = block.splitlines()
    header, rows = parse_table(lines)
    table_md = "\n".join(ln for ln in lines if ln.lstrip().startswith("|"))
    after = lines[max(i for i, ln in enumerate(lines) if ln.lstrip().startswith("|")) + 1:]
    note = " ".join(ln.strip() for ln in after if ln.strip())
    snap = SNAP.search(block)
    re_done = REANALYZED.search(block)
    col = {h: i for i, h in enumerate(header)}

    def total(prefix: str) -> int | None:
        i = next((j for h, j in col.items() if h.startswith(prefix)), None)
        if i is None:
            return None
        vals = [num(r[i]) for r in rows]
        return sum(v for v in vals if v is not None)

    return {
        "header": header,
        "rows": rows,
        "table_md": table_md,
        "note": note,
        "snapshot": snap.group(1) if snap else None,
        "reanalyzed": re_done.group(1) if re_done else None,
        "totals": {
            "laws": total("법령"),
            "valid_refs": total("유효 인용"),
            "roundtrip": total("원문 왕복"),
            "ir": total("IR 파싱"),
            "audited": total("Lean 감사"),
        },
    }


def changelog(text: str) -> str:
    i = text.find("\n## ")
    body = text[i + 1:] if i >= 0 else text
    # 사이트 쪽의 '변경 기록' 절 아래에 들어가므로 제목을 한 단계 내린다
    body = re.sub(r"^(#{2,5}) ", r"#\1 ", body, flags=re.M)
    return rel_to_github(body)


def head_commit(root: Path) -> str:
    try:
        return subprocess.run(["git", "-C", str(root), "rev-parse", "HEAD"], capture_output=True,
                              text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return ""


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=Path(__file__).resolve().parent.parent, type=Path)
    ap.add_argument("--commit", default="")
    ap.add_argument("--check", action="store_true")
    a = ap.parse_args()
    root: Path = a.root
    readme = (root / "README.md").read_text(encoding="utf-8")
    c = corpus(readme)
    bd = BUILD_DATE.search(readme)
    meta = {
        "version": (root / "VERSION").read_text(encoding="utf-8").strip(),
        "snapshot": c["snapshot"],
        "reanalyzed": c["reanalyzed"],
        "check_date": bd.group(1).strip() if bd else None,
        "commit": a.commit or head_commit(root),
        "totals": c["totals"],
        "totals_fmt": {k: (f"{v:,}" if v is not None else "?") for k, v in c["totals"].items()},
    }
    log = changelog((root / "CHANGELOG.md").read_text(encoding="utf-8"))
    if a.check:
        print(json.dumps(meta, ensure_ascii=False, indent=1))
        return 0

    site = root / "site"
    data, inc, img = site / "_data/generated", site / "_includes/generated", site / "assets/img"
    for d in (data, inc, img):
        d.mkdir(parents=True, exist_ok=True)
    (data / "meta.json").write_text(json.dumps(meta, ensure_ascii=False, indent=1), encoding="utf-8")
    (data / "corpus.json").write_text(json.dumps({k: c[k] for k in ("header", "rows", "note")},
                                                 ensure_ascii=False, indent=1), encoding="utf-8")
    (inc / "corpus-note.md").write_text(raw(c["note"]), encoding="utf-8")
    (inc / "changelog.md").write_text(raw(log), encoding="utf-8")
    for svg in ("logo.svg", "banner-light.svg", "banner-dark.svg"):
        src = root / "assets" / svg
        if src.exists():
            shutil.copyfile(src, img / svg)
    print(f"site_data: 코드 v{meta['version']}, 스냅샷 {meta['snapshot']}, 법령 {meta['totals']['laws']:,}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

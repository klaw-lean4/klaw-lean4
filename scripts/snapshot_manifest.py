#!/usr/bin/env python3
"""법령 스냅샷 목록: 릴리스의 입력이 무엇이었는지 원문 없이 적어 두고, 다시 받은 스냅샷과 맞춰 본다 (#155).

릴리스에는 법령 원문을 넣지 않습니다. 대신
  - 요약 data/snapshots/<날짜>.json (유형별 본문 수·바이트·합산 해시, 전체 해시)은 저장소에,
  - 파일별 목록 snapshot-files-<날짜>.jsonl.gz (유형, 일련번호, 바이트, sha256)는 릴리스 자산으로 냅니다.

  python3 scripts/snapshot_manifest.py build  <스냅샷> --date 2026-12-09 \\
      --out data/snapshots/2026-12-09.json --files snapshot-files-2026-12-09.jsonl.gz
  python3 scripts/snapshot_manifest.py verify <스냅샷> data/snapshots/2026-12-09.json \\
      [--files snapshot-files-2026-12-09.jsonl.gz]

스냅샷 구조는 scripts/fetch/fetch_law.py 가 만드는 것(<유형>/body/<일련번호>.xml, <유형>/catalog.jsonl)입니다.
해시는 파일 바이트에서 다시 셉니다. 같은 파일들이면 언제 어디서 돌려도 같은 결과가 나옵니다.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import gzip
import hashlib
import json
import os
import sys
from pathlib import Path

SCHEMA = 1


def sha256_and_size(path: Path) -> tuple[str, int]:
    h = hashlib.sha256()
    size = 0
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
            size += len(chunk)
    return h.hexdigest(), size


def count_lines(path: Path) -> int:
    if not path.exists():
        return 0
    with open(path, "rb") as f:
        return sum(1 for ln in f if ln.strip())


def scan(snap: Path, jobs: int = 4) -> dict[str, list[tuple[str, int, str]]]:
    """유형마다 (일련번호, 바이트, sha256) 를 일련번호 순으로."""
    out: dict[str, list[tuple[str, int, str]]] = {}
    for tdir in sorted(p for p in snap.iterdir() if p.is_dir() and not p.name.startswith((".", "_"))):
        body = tdir / "body"
        files = sorted(body.glob("*.xml")) if body.is_dir() else []
        with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, jobs)) as ex:
            results = list(ex.map(sha256_and_size, files))
        out[tdir.name] = [(f.stem, size, h) for f, (h, size) in zip(files, results)]
    return out


def aggregate(rows: list[tuple[str, int, str]]) -> str:
    h = hashlib.sha256()
    for serial, size, sha in rows:
        h.update(f"{serial}\t{size}\t{sha}\n".encode())
    return h.hexdigest()


def summarize(snap: Path, date: str, rows: dict[str, list[tuple[str, int, str]]]) -> dict:
    targets = {}
    for t, rs in rows.items():
        targets[t] = {
            "bodies": len(rs),
            "bytes": sum(r[1] for r in rs),
            "sha256": aggregate(rs),
            "catalog": count_lines(snap / t / "catalog.jsonl"),
        }
    overall = hashlib.sha256()
    for t in sorted(targets):
        overall.update(f"{t}\t{targets[t]['bodies']}\t{targets[t]['sha256']}\n".encode())
    return {
        "schema": SCHEMA,
        "date": date,
        "source": "law.go.kr Open API (scripts/fetch/fetch_law.py)",
        "targets": targets,
        "bodies": sum(v["bodies"] for v in targets.values()),
        "bytes": sum(v["bytes"] for v in targets.values()),
        "sha256": overall.hexdigest(),
    }


def write_files(path: Path, rows: dict[str, list[tuple[str, int, str]]]) -> None:
    # mtime=0 으로 gzip 머리를 고정해 같은 입력이면 같은 바이트가 나오게 한다
    with open(path, "wb") as raw, gzip.GzipFile(fileobj=raw, mode="wb", mtime=0, filename="") as gz:
        for t in sorted(rows):
            for serial, size, sha in rows[t]:
                gz.write((json.dumps({"target": t, "serial": serial, "bytes": size, "sha256": sha},
                                     ensure_ascii=False, sort_keys=True) + "\n").encode())


def read_files(path: Path) -> dict[tuple[str, str], tuple[int, str]]:
    out = {}
    with gzip.open(path, "rt", encoding="utf-8") as f:
        for ln in f:
            r = json.loads(ln)
            out[(r["target"], r["serial"])] = (r["bytes"], r["sha256"])
    return out


def verify(snap: Path, summary: dict, rows: dict[str, list[tuple[str, int, str]]],
           files: dict[tuple[str, str], tuple[int, str]] | None, limit: int = 20) -> list[str]:
    """차이 목록. 비면 같은 입력."""
    mine = summarize(snap, summary.get("date", ""), rows)
    diffs: list[str] = []
    want, got = summary["targets"], mine["targets"]
    for t in sorted(set(want) | set(got)):
        a, b = want.get(t), got.get(t)
        if a is None:
            diffs.append(f"{t}: 릴리스 목록에 없는 유형 ({b['bodies']}건)")
        elif b is None:
            diffs.append(f"{t}: 받은 스냅샷에 없음 (릴리스 {a['bodies']}건)")
        elif a["sha256"] != b["sha256"]:
            diffs.append(f"{t}: 다름 (릴리스 {a['bodies']}건 {a['bytes']}B, 받은 것 {b['bodies']}건 {b['bytes']}B)")
    if diffs and files is not None:
        local = {(t, s): (n, h) for t, rs in rows.items() for s, n, h in rs}
        missing = sorted(set(files) - set(local))
        extra = sorted(set(local) - set(files))
        changed = sorted(k for k in set(files) & set(local) if files[k] != local[k])
        for name, ks in (("없음", missing), ("더 있음", extra), ("내용 다름", changed)):
            if ks:
                diffs.append(f"파일 {name} {len(ks)}건: " + ", ".join(f"{t}/{s}" for t, s in ks[:limit])
                             + (" …" if len(ks) > limit else ""))
    return diffs


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    b = sub.add_parser("build")
    b.add_argument("snapshot", type=Path)
    b.add_argument("--date", required=True)
    b.add_argument("--out", type=Path, required=True)
    b.add_argument("--files", type=Path)
    b.add_argument("--jobs", type=int, default=4)
    v = sub.add_parser("verify")
    v.add_argument("snapshot", type=Path)
    v.add_argument("summary", type=Path)
    v.add_argument("--files", type=Path)
    v.add_argument("--jobs", type=int, default=4)
    a = ap.parse_args(argv)

    if not a.snapshot.is_dir():
        print(f"스냅샷 디렉터리가 없음: {a.snapshot}", file=sys.stderr)
        return 2
    rows = scan(a.snapshot, a.jobs)
    if a.cmd == "build":
        s = summarize(a.snapshot, a.date, rows)
        a.out.parent.mkdir(parents=True, exist_ok=True)
        a.out.write_text(json.dumps(s, ensure_ascii=False, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        if a.files:
            write_files(a.files, rows)
        print(f"{a.out}: 본문 {s['bodies']}건, {s['bytes']}B, sha256 {s['sha256'][:16]}…")
        return 0
    summary = json.loads(a.summary.read_text(encoding="utf-8"))
    files = read_files(a.files) if a.files else None
    diffs = verify(a.snapshot, summary, rows, files)
    for d in diffs:
        print("DIFF " + d)
    print("SNAPSHOT SAME" if not diffs else f"SNAPSHOT DIFFERS ({len(diffs)})")
    return 0 if not diffs else 1


if __name__ == "__main__":
    sys.exit(main())

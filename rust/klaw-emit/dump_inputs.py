#!/usr/bin/env python3
"""klaw-emit 입력 만들기: 파이썬 파이프라인을 check 단계까지 돌리고 laws/refs/faults 를 JSONL 로 쓴다.

python3 rust/klaw-emit/dump_inputs.py --out DIR [--every N] [--limit N] 원문디렉터리...
디렉터리마다 *.xml 을 이름순으로 모아 N개마다 하나를 고른다(결정적 표본). DIR@N 이면 그 디렉터리만 N. DIR 에 laws.jsonl, refs.jsonl, faults.jsonl.
"""
import argparse, glob, json, os, sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "ksem"))
import klawc  # noqa: E402

PRE = ("prepare", "parse", "resolve", "check")


def collect(dirs, every, limit):
    files = []
    for d in dirs:
        step = every
        if "@" in d:  # DIR@N: 이 디렉터리만 N개마다 하나
            d, step = d.rsplit("@", 1)
            step = int(step)
        fs = sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True))
        fs = fs[::step]
        if limit:
            fs = fs[:limit]
        files += fs
    return files


def build_inputs(files, work, jobs=1, ctx_files=()):
    """Build 를 check 단계까지 돌린 Build 를 돌려준다. --no-sem 이라 문장층은 돌지 않는다.
    ctx_files 는 문맥 전용 법령(--context): emit 에서 context=True 인 법령이 된다."""
    args = ["all", "--raw", ",".join(sorted({os.path.dirname(f) for f in files})), "--out", work, "--no-sem"]
    if ctx_files:
        args += ["--context", ",".join(sorted({os.path.dirname(f) for f in ctx_files}))]
    if jobs:
        args += ["--jobs", str(jobs)]
    b = klawc.Build(klawc.make_parser().parse_args(args), files=files, ctx_files=list(ctx_files))
    klawc.run_build(b, [s for s in klawc.STAGES if s[0] in PRE])
    return b


def dump(b, out):
    os.makedirs(out, exist_ok=True)
    for name, rows in (("laws", b.laws), ("refs", b.refs), ("faults", b.faults)):
        with open(os.path.join(out, f"{name}.jsonl"), "w", encoding="utf-8") as fo:
            for r in rows:
                fo.write(json.dumps(r, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    ap.add_argument("--every", type=int, default=1)
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--jobs", type=int, default=1)
    ap.add_argument("--context", action="append", default=[], help="문맥 전용 원문 디렉터리 (DIR@N)")
    ap.add_argument("dirs", nargs="+")
    a = ap.parse_args()
    files = collect(a.dirs, a.every, a.limit)
    b = build_inputs(files, os.path.join(a.out, "work"), a.jobs, collect(a.context, a.every, a.limit))
    dump(b, a.out)
    print(f"laws={len(b.laws)} refs={len(b.refs)} faults={len(b.faults)}")

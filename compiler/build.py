"""전체 빌드: 원문 XML → units → IR → 이름 해석/링크 → 진단 + 커버리지.

사용: python3 compiler/build.py [--snapshot raw/2026-12-09] [--target law] [--out build]
수집 중인 스냅샷에도 돌릴 수 있다(.part 파일과 manifest에 없는 파일은 건너뜀).
"""
import argparse, collections, json, os, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ingest import units_of
from parser import parse_unit
import resolve, report


def load_manifest(d):
    p = os.path.join(d, "manifest.jsonl")
    out = []
    if os.path.exists(p):
        for line in open(p, encoding="utf-8"):
            try:
                out.append(json.loads(line))
            except Exception:
                pass
    return out


def main():
    ap = argparse.ArgumentParser()
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    ap.add_argument("--snapshot", default=os.path.join(root, "raw", "2026-12-09"))
    ap.add_argument("--target", default="law")
    ap.add_argument("--out", default=os.path.join(root, "build"))
    ap.add_argument("--limit", type=int, default=0)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    d = os.path.join(a.snapshot, a.target)
    man = load_manifest(d)
    if a.limit:
        man = man[:a.limit]
    t0 = time.time()
    laws, units, irs = {}, [], []
    for m in man:
        path = os.path.join(d, "body", m["serial"] + ".xml")
        if not os.path.exists(path):
            continue
        try:
            law, us = units_of(path, m["serial"])
        except Exception as e:
            print("XML 오류", path, e, file=sys.stderr)
            continue
        laws[law["법령ID"] or m["serial"]] = law
        units += us
    for u in units:
        irs.append(parse_unit(u))
    t1 = time.time()
    st = resolve.Linker(laws, units, irs)
    diags = st.run()
    t2 = time.time()
    with open(os.path.join(a.out, "laws.json"), "w", encoding="utf-8") as f:
        json.dump(laws, f, ensure_ascii=False)
    with open(os.path.join(a.out, "units.jsonl"), "w", encoding="utf-8") as f:
        for u in units:
            f.write(json.dumps({k: v for k, v in u.items() if k != "raw"}, ensure_ascii=False) + "\n")
    with open(os.path.join(a.out, "ir.jsonl"), "w", encoding="utf-8") as f:
        for r in irs:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")
    with open(os.path.join(a.out, "diagnostics.jsonl"), "w", encoding="utf-8") as f:
        for x in diags:
            f.write(json.dumps(x, ensure_ascii=False) + "\n")
    md = report.coverage(laws, units, irs, diags, st, timing=(t1 - t0, t2 - t1))
    open(os.path.join(a.out, "coverage.md"), "w", encoding="utf-8").write(md)
    print(md)


if __name__ == "__main__":
    main()

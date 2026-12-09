"""전체 빌드: 원문 XML → units → IR → 이름 해석/링크 → 진단 + 커버리지.

사용: python3 compiler/build.py [--snapshot raw/2026-12-09] [--target law] [--out build]
수집 중인 스냅샷에도 돌릴 수 있다(.part 파일과 manifest에 없는 파일은 건너뜀).
"""
import argparse, collections, json, os, sys, time
from multiprocessing import Pool

try:
    import orjson as _orjson
    _loads = _orjson.loads
    def _encode_jsonl(rows):
        return b"".join(_orjson.dumps(r) + b"\n" for r in rows)
    def _dump_json_file(path, obj):
        with open(path, "wb") as f:
            f.write(_orjson.dumps(obj))
    def _dump_jsonl_file(path, rows):
        with open(path, "wb") as f:
            f.writelines(_orjson.dumps(r) + b"\n" for r in rows)
except ImportError:
    _orjson = None
    _loads = json.loads
    def _encode_jsonl(rows):
        return "".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows).encode("utf-8")
    def _dump_json_file(path, obj):
        with open(path, "w", encoding="utf-8") as f:
            json.dump(obj, f, ensure_ascii=False)
    def _dump_jsonl_file(path, rows):
        with open(path, "w", encoding="utf-8") as f:
            for r in rows:
                f.write(json.dumps(r, ensure_ascii=False) + "\n")

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ingest import units_of
from parser import parse_unit
import resolve, report


def load_manifest(d):
    p = os.path.join(d, "manifest.jsonl")
    out = []
    if os.path.exists(p):
        with open(p, "rb") as fh:
            for line in fh:
                try:
                    out.append(_loads(line))
                except Exception:
                    pass
    return out


def _ingest_parse_worker(task):
    path, serial = task
    if not os.path.exists(path):
        return serial, None, None, None, None, None, None
    try:
        law, us = units_of(path, serial)
        irs = []
        u_slim = []
        for u in us:
            irs.append(parse_unit(u))
            u.pop("raw", None)
            u_slim.append((u["id"], u["law"], u["level"], bool(u.get("deleted"))))
        us_bytes = _encode_jsonl(us)
        irs_bytes = _encode_jsonl(irs)
        return serial, law, u_slim, us_bytes, irs, irs_bytes, None
    except Exception as e:
        return serial, None, None, None, None, None, (path, str(e))


def main():
    ap = argparse.ArgumentParser()
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    ap.add_argument("--snapshot", default=os.path.join(root, "raw", "2026-12-09"))
    ap.add_argument("--target", default="law")
    ap.add_argument("--out", default=os.path.join(root, "build"))
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--jobs", type=int, default=0)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    d = os.path.join(a.snapshot, a.target)
    man = load_manifest(d)
    if a.limit:
        man = man[:a.limit]
    t0 = time.time()
    laws, u_slims, irs = {}, [], []
    tasks = [(os.path.join(d, "body", m["serial"] + ".xml"), m["serial"]) for m in man]
    units_path = os.path.join(a.out, "units.jsonl")
    ir_path = os.path.join(a.out, "ir.jsonl")
    with open(units_path, "wb") as u_fh, open(ir_path, "wb") as ir_fh:
        if len(tasks) >= 16 and (a.jobs == 0 or a.jobs > 1):
            n_workers = min(a.jobs or (os.cpu_count() or 4), len(tasks))
            with Pool(n_workers) as pool:
                for serial, law, u_slim, us_b, law_irs, irs_b, err in pool.imap(_ingest_parse_worker, tasks, chunksize=16):
                    if err is not None:
                        print("XML 오류", err[0], err[1], file=sys.stderr)
                        continue
                    if law is None:
                        continue
                    laws[law["법령ID"] or serial] = law
                    u_slims += u_slim
                    irs += law_irs
                    u_fh.write(us_b)
                    ir_fh.write(irs_b)
        else:
            for t in tasks:
                serial, law, u_slim, us_b, law_irs, irs_b, err = _ingest_parse_worker(t)
                if err is not None:
                    print("XML 오류", err[0], err[1], file=sys.stderr)
                    continue
                if law is None:
                    continue
                laws[law["법령ID"] or serial] = law
                u_slims += u_slim
                irs += law_irs
                u_fh.write(us_b)
                ir_fh.write(irs_b)
    t1 = time.time()
    st = resolve.Linker(laws, u_slims, irs)
    diags = st.run()
    t2 = time.time()
    _dump_json_file(os.path.join(a.out, "laws.json"), laws)
    _dump_jsonl_file(os.path.join(a.out, "diagnostics.jsonl"), diags)
    md = report.coverage(laws, u_slims, irs, diags, st, timing=(t1 - t0, t2 - t1))
    open(os.path.join(a.out, "coverage.md"), "w", encoding="utf-8").write(md)
    print(md)


if __name__ == "__main__":
    main()

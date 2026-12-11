#!/usr/bin/env python3
"""klaw-norm 과 파이썬 ksemcheck.run_checks + group_conflicts 를 같은 샤드에서 돌려 견준다.

  python3 rust/klaw-norm/compare.py [--jobs N] [--bin PATH] OUT...      OUT 은 OUT/shards/ 가 있는 빌드 출력
  python3 rust/klaw-norm/compare.py --py-only OUT [--jobs N]            파이썬만 (메모리 재기용)
  python3 rust/klaw-norm/compare.py --py-shard SHARD                    샤드 파일 하나만 파이썬으로 (메모리 재기용)

파일마다 줄 수, 줄마다 디코드한 값(첫 차이의 JSON 경로)과 json.dumps(…, ensure_ascii=False) 바이트를 견준다.
cases=N mismatches=M 을 찍고, 불일치가 있으면 종료 코드 1.
"""
import json, os, subprocess, sys, tempfile, shutil
from collections import Counter

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "ksem"))
import ksemcheck as S

def default_bin():
    exe = "klaw-norm" + (".exe" if os.name == "nt" else "")
    for cand in (
        os.path.join(ROOT, "rust", "target", "release", exe),
        os.path.join(HERE, "target", "release", exe),
        os.path.join(ROOT, "rust", "target", "release", "klaw-norm"),
        os.path.join(HERE, "target", "release", "klaw-norm"),
    ):
        if os.path.exists(cand):
            return cand
    return os.path.join(ROOT, "rust", "target", "release", exe)


def dumps(o):
    return json.dumps(o, ensure_ascii=False)

def strip(r, keys):
    return {k: v for k, v in r.items() if k not in keys}

def python_files(out, jobs):
    conflicts, res_pairs, certs, qconf, dconf, fconf, st = S.run_checks(out, jobs)
    cgroups = S.group_conflicts(conflicts)
    cg = Counter((c["grade"], c["kind"], c["scope"]) for c in conflicts)
    files = {
        "conflicts.jsonl": [dumps(strip(c, ("a_full", "b_full"))) for c in conflicts],
        "conflicts.full.jsonl": [dumps(c) for c in conflicts],
        "conflict_groups.jsonl": [dumps(g) for g in cgroups],
        "resolved.jsonl": [dumps(strip(r, ("a_full", "b_full", "g_full", "s_full"))) for r in res_pairs],
        "resolved.full.jsonl": [dumps(r) for r in res_pairs],
        "certs.jsonl": [dumps(list(c)) for c in certs],
        "quantity_conflicts.jsonl": [dumps(q) for q in qconf],
        "definition_conflicts.jsonl": [dumps(d) for d in dconf],
        "farkas_conflicts.jsonl": [dumps(f) for f in fconf],
    }
    stats = {"conflicts": len(conflicts), "resolved": len(res_pairs), "certs": len(certs),
             "quantity_conflicts": len(qconf), "definition_conflicts": len(dconf), "farkas_conflicts": len(fconf),
             "conflict_groups": len(cgroups),
             "conflict_counts": {f"{g}/{k}/{sc}": v for (g, k, sc), v in cg.items()},
             "group_size": {str(k): v for k, v in st["group_size"].items()},
             "sig_pairs": st["sig_pairs"], "capped_pairs": st["capped_pairs"]}
    return files, stats

def first_diff(a, b, path="$"):
    if type(a) is not type(b):
        return f"{path}: 형 {type(a).__name__} != {type(b).__name__}"
    if isinstance(a, dict):
        if list(a) != list(b):
            return f"{path}: 키 {list(a)} != {list(b)}"
        for k in a:
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        return None
    if isinstance(a, list):
        if len(a) != len(b):
            return f"{path}: 길이 {len(a)} != {len(b)}"
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        return None
    return None if a == b else f"{path}: {a!r} != {b!r}"

def compare(out, jobs, binp):
    files, stats = python_files(out, jobs)
    tmp = tempfile.mkdtemp(prefix="klaw-norm-cmp-")
    try:
        subprocess.run([binp, "check", "--shards", os.path.join(out, "shards"), "--out", tmp, "--jobs", str(jobs), "--full"], check=True)
        cases = mism = 0
        for name, exp in files.items():
            with open(os.path.join(tmp, name), encoding="utf-8") as fh:
                got = [l.rstrip("\n") for l in fh]
            cases += max(len(exp), len(got))
            if len(exp) != len(got):
                mism += abs(len(exp) - len(got))
                print(f"  {name}: 줄 수 {len(exp)} (파이썬) != {len(got)} (rust)")
            for k, (e, g) in enumerate(zip(exp, got)):
                ev, gv = json.loads(e), json.loads(g)
                d = first_diff(ev, gv)
                if d or e != g:
                    mism += 1
                    if mism <= 5:
                        print(f"  {name}:{k + 1}: {d or '값은 같고 바이트가 다름'}")
        rs = json.load(open(os.path.join(tmp, "check_stats.json"), encoding="utf-8"))
        for k, v in stats.items():
            cases += 1
            if rs.get(k) != v or (isinstance(v, dict) and list(rs.get(k, {})) != list(v)):
                mism += 1
                print(f"  stats.{k}: {v!r} (파이썬) != {rs.get(k)!r} (rust)")
        print(f"{out}: cases={cases} mismatches={mism} (rust: 집합 순서 후보 {rs['qual_order_ambiguous']}, 가장 큰 그룹 {rs['max_group']})")
        return cases, mism
    finally:
        shutil.rmtree(tmp)

def _strings(x, acc):
    if isinstance(x, str):
        if any(c.isdigit() for c in x):
            acc.add(x)
    elif isinstance(x, list):
        for y in x:
            _strings(y, acc)
    elif isinstance(x, dict):
        for y in x.values():
            _strings(y, acc)

def qty_probe(outs, binp):
    """샤드 레코드의 숫자가 든 문자열마다 qual_template·quantities_ex·qual_window 를 견준다."""
    import glob
    acc = set()
    for o in outs:
        for p in sorted(glob.glob(os.path.join(o, "shards", "*.jsonl"))):
            for line in open(p, "rb"):
                _strings(json.loads(line), acc)
    xs = sorted(acc)
    fr = lambda f: [f.numerator, f.denominator]
    exp = [dumps([S.qual_template(t), [[k, fr(lo), None if hi is None else fr(hi), lo_o, hi_o] for k, (lo, hi, lo_o, hi_o) in S.quantities_ex(t).items()],
                  [[k, lo, hi] for k, (lo, hi) in S.qual_window(t).items()]]) for t in xs]
    r = subprocess.run([binp, "probe-qty"], input="".join(dumps(t) + "\n" for t in xs), capture_output=True, text=True, encoding="utf-8", check=True)
    got = r.stdout.splitlines()
    mism = sum(1 for e, g in zip(exp, got) if e != g) + abs(len(exp) - len(got))
    for t, e, g in [(t, e, g) for t, e, g in zip(xs, exp, got) if e != g][:5]:
        print(f"  {t!r}\n    파이썬 {e}\n    rust   {g}")
    print(f"cases={len(xs)} mismatches={mism}")
    return 1 if mism else 0

def main(argv):
    jobs, binp, outs, mode = 1, default_bin(), [], None
    it = iter(argv)
    for a in it:
        if a == "--jobs":
            jobs = int(next(it))
        elif a == "--bin":
            binp = next(it)
        elif a in ("--py-only", "--py-shard", "--qty-probe"):
            mode = a
        else:
            outs.append(a)
    if mode == "--py-only":
        # stage_norm_checks 와 같은 일만: run_checks, group_conflicts, dump_jsonl 로 쓰기 (메모리 재기용)
        import klawc
        for o in outs:
            tmp = tempfile.mkdtemp(prefix="klaw-norm-py-")
            try:
                conflicts, res_pairs, certs, qconf, dconf, fconf, st = S.run_checks(o, jobs)
                cgroups = S.group_conflicts(conflicts)
                klawc.dump_jsonl(os.path.join(tmp, "conflicts.jsonl"), conflicts, ("a_full", "b_full"))
                klawc.dump_jsonl(os.path.join(tmp, "conflict_groups.jsonl"), cgroups)
                klawc.dump_jsonl(os.path.join(tmp, "resolved.jsonl"), res_pairs, ("a_full", "b_full", "g_full", "s_full"))
                print(o, len(conflicts), len(res_pairs), len(cgroups))
            finally:
                shutil.rmtree(tmp)
        return 0
    if mode == "--py-shard":
        for p in outs:
            st = {"group_size": Counter(), "sig_pairs": 0, "capped_pairs": 0}
            c, r, ce = S.check_norm_shard(p, st)
            print(p, len(c), len(r), len(ce), st["sig_pairs"])
        return 0
    if mode == "--qty-probe":
        return qty_probe(outs, binp)
    tc = tm = 0
    for o in outs:
        c, m = compare(o, jobs, binp)
        tc += c; tm += m
    print(f"cases={tc} mismatches={tm}")
    return 1 if tm else 0

if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

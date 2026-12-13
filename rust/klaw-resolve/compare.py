#!/usr/bin/env python3
"""파이썬 klawc.resolve·annex_refs 와 Rust klaw-resolve 의 출력을 견준다.

python3 rust/klaw-resolve/compare.py --raw DIR[:N] [--raw DIR[:N] ...] [--context DIR[:N] ...]
        [--part K/N] [--jobs N] [--work DIR] [--wrapped] [--keep]

--raw·--context 는 디렉터리 아래 *.xml 을 이름순으로 모은다(:N 이면 앞의 N개). 여러 번 주면 그 순서로 잇는다.
파이썬 stage_prepare·stage_parse 로 b.laws 를 만들고(빌드와 같이 문맥 전용 법령이 섞인 목록),
그것을 JSONL 로 내보내 Rust 에 넘긴다. 같은 b.laws 로 파이썬 resolve(b.laws, jobs) 와 annex_refs(b.laws) 를 돌린다.
--wrapped 이면 klaw-xml parse 출력(문맥 전용은 --ctx)을 그대로 Rust 에 넣는 길도 견준다.
목록마다 길이, 원소마다 디코드한 값의 첫 차이 자리와 json.dumps(ensure_ascii=False) 바이트(키 순서)를 본다.
불일치가 하나라도 있으면 종료 코드 1.

python3 rust/klaw-resolve/compare.py --fuzz N [--seed S]
  손으로 옮긴 정규식(CITE·ANNEX 의 뒤보기, REL_PI, mask_quotes)을 무작위 문자열로 파이썬 re 와 견준다.

python3 rust/klaw-resolve/compare.py --bench-py LAWS.jsonl [--jobs N]
  JSONL 을 읽어 resolve 만 재고 걸린 시간과 최대 RSS(자식 프로세스 포함)를 적는다.
"""
import argparse, glob, json, os, resource, shutil, subprocess, sys, tempfile, time

def _ws_bin(name, crate_dir=None):
    exe = name + (".exe" if os.name == "nt" else "")
    ws = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "target", "release", exe)
    if os.path.isfile(ws):
        return ws
    cd = crate_dir or os.path.dirname(os.path.abspath(__file__))
    cr = os.path.join(cd, "target", "release", exe)
    return cr if os.path.isfile(cr) else ws


HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "ksem"))
import klawc  # noqa: E402


def first_diff(a, b, path="$"):
    """처음 다른 자리(JSON 경로)와 이유."""
    if isinstance(a, tuple):
        a = list(a)
    if type(a) is not type(b):
        return path, f"type {type(a).__name__} != {type(b).__name__}"
    if isinstance(a, dict):
        ka, kb = list(a), list(b)
        for k in ka:
            if k not in b:
                return f"{path}.{k}", "missing in rust"
        for k in kb:
            if k not in a:
                return f"{path}.{k}", "extra in rust"
        for k in ka:
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        if ka != kb:
            return path, f"key order {ka} != {kb}"
        return None
    if isinstance(a, list):
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        if len(a) != len(b):
            return path, f"len {len(a)} != {len(b)}"
        return None
    if a != b:
        return path, f"{repr(a)[:160]} != {repr(b)[:160]}"
    return None


def collect(specs):
    out = []
    for s in specs:
        d, _, n = s.partition(":")
        fs = sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True))
        out += fs[: int(n)] if n else fs
    return out


def compare_list(name, py, path, show):
    with open(path, encoding="utf-8") as fh:
        rs = [json.loads(x) for x in fh if x.strip()]
    bad = 0
    for k, (a, b) in enumerate(zip(py, rs)):
        why = first_diff(a, b)
        if why is None and json.dumps(a, ensure_ascii=False) != json.dumps(b, ensure_ascii=False):
            why = ("$", "json.dumps bytes differ")
        if why:
            bad += 1
            if bad <= show:
                print(f"MISMATCH {name}[{k}] {a.get('src') or a.get('law')} {why[0]}: {why[1]}")
    if len(py) != len(rs):
        bad += 1
        print(f"MISMATCH {name}: len python={len(py)} rust={len(rs)}")
    print(f"{name}: python={len(py)} rust={len(rs)} mismatches={bad}")
    return bad


def run_rust(binp, inputs, out, jobs):
    t = time.time()
    subprocess.run([binp, "--jobs", str(jobs), "--annex", "--out", out] + inputs, check=True)
    return time.time() - t


def bench_py(path, jobs):
    laws = []
    with open(path, "rb") as fh:
        for line in fh:
            laws.append(klawc._loads(line))
    t = time.time()
    refs, deleg, jun = klawc.resolve(laws, jobs)
    dt = time.time() - t
    me = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    ch = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    print(f"python resolve jobs={jobs}: {dt:.2f} s, refs={len(refs)} deleg={len(deleg)} junyong={len(jun)}, "
          f"max RSS self={me / 1024:.0f} MB, largest child={ch / 1024:.0f} MB")


FUZZ_PIECES = ["제", "조", "항", "호", "목", "의", "1", "2", "12", "٣", " ", "\n", "\x1c", "가", "나", "같은", "이", "동", "법", "영",
               "규칙", "조례", "시행령", "시행규칙", "중", "「", "」", "(", ")", "서식", "증", "표", "별표", "별지", "[", "]", "<", ">",
               "\"", "“", "”", "개정", "종전", "이동", "민법", "갑", "준용한다",
               "제1조", "제2조의3", "제1항", "제2항", "제3호", "제12호의2", "의3", "가목", "이 법 ", "같은 법 ", "같은 항 ", "이조",
               "동항", "법 ", "영 ", "규칙 ", "제1조(정의)", "「민법」 ", "부터 ", "및 "]


def fuzz(binp, n, seed):
    """손으로 옮긴 정규식(CITE 뒤보기, REL_PI, ANNEX_A/B 뒤보기, mask_quotes)을 무작위 문자열로 파이썬 re 와 견준다."""
    import random
    rnd = random.Random(seed)
    cases = ["".join(rnd.choice(FUZZ_PIECES) for _ in range(rnd.randint(0, 40))) for _ in range(n)]
    p = subprocess.run([binp, "probe"], input="".join(json.dumps(c) + "\n" for c in cases).encode(),
                       stdout=subprocess.PIPE, check=True)
    bad = 0
    for c, line in zip(cases, p.stdout.decode().splitlines()):
        r = json.loads(line)
        py = {
            "cite": [[m.start(), m.end()] + [m.group(g) for g in ("law", "rel", "a", "ab", "p", "i", "ib", "m")]
                     for m in klawc.CITE.finditer(c)],
            "relpi": [[m.start(), m.end()] + [m.group(g) for g in ("same", "p", "i", "ib", "m1", "i2", "ib2", "m2")]
                      for m in klawc.REL_PI.finditer(c)],
            "annex_a": [[m.start(), m.end(), m.group(1), m.group(2)] for m in klawc.ANNEX_A.finditer(c)],
            "annex_b": [[m.start(), m.end(), m.group(1), m.group(2)] for m in klawc.ANNEX_B.finditer(c)],
            "mask": klawc.mask_quotes(c),
        }
        for k in py:
            if py[k] != r[k]:
                bad += 1
                if bad <= 10:
                    print(f"FUZZ MISMATCH {k} {c!r}: python={py[k]!r} rust={r[k]!r}")
    print(f"fuzz cases={n} mismatches={bad}")
    return bad


def fold_stats(laws, jobs, new):
    """#179 전후 비교: lookup_law 를 옛 동작(byname_id.get)으로 바꿔 다시 풀고, 목록마다 달라진 줄 수를 적는다."""
    from collections import Counter
    keep = klawc.lookup_law
    klawc.lookup_law = lambda byname_id, fold_id, name: byname_id.get(name)
    try:
        old = klawc.resolve(laws, jobs)
    finally:
        klawc.lookup_law = keep
    print(f"fold_index keys={len(klawc.fold_index({klawc.norm(l['name']): l['id'] for l in laws}))}")
    for name, o, n in zip(("refs", "deleg", "junyong"), old, new):
        co = Counter(json.dumps(x, ensure_ascii=False) for x in o)
        cn = Counter(json.dumps(x, ensure_ascii=False) for x in n)
        gone, added = sum((co - cn).values()), sum((cn - co).values())
        line = f"fold-stats {name}: old={len(o)} new={len(n)} removed={gone} added={added}"
        if name == "refs" and len(o) == len(n):
            ch = [(x, y) for x, y in zip(o, n) if x != y]
            filled = sum(1 for x, y in ch if x.get("dst") is None and y.get("dst") is not None)
            line += f" changed_in_place={len(ch)} dst_None_to_id={filled}"
            for x, y in ch[:3]:
                print("  e.g.", {k: x[k] for k in x if x[k] != y.get(k)}, "->", {k: y[k] for k in y if y[k] != x.get(k)})
        print(line)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--raw", action="append", default=[])
    ap.add_argument("--context", action="append", default=[])
    ap.add_argument("--part", default="")
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--work", default="")
    ap.add_argument("--keep", action="store_true", help="작업 디렉터리를 지우지 않는다")
    ap.add_argument("--wrapped", action="store_true", help="klaw-xml parse 출력을 그대로 넣는 길도 견준다")
    ap.add_argument("--bin", default=_ws_bin("klaw-resolve"))
    ap.add_argument("--xml-bin", default=_ws_bin("klaw-xml", os.path.join(ROOT, "rust", "klaw-xml")))
    ap.add_argument("--show", type=int, default=10)
    ap.add_argument("--bench-py")
    ap.add_argument("--fuzz", type=int, default=0, help="무작위 문자열 N개로 손으로 옮긴 정규식만 견준다")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--fold-stats", action="store_true",
                    help="가운뎃점 접기(#179) 전의 이름 찾기(byname_id.get)로도 파이썬 resolve 를 돌려 바뀐 줄 수를 센다")
    a = ap.parse_args()
    if a.fuzz:
        sys.exit(1 if fuzz(a.bin, a.fuzz, a.seed) else 0)
    if a.bench_py:
        bench_py(a.bench_py, a.jobs)
        return
    files, ctx_files = collect(a.raw), collect(a.context)
    work = a.work or tempfile.mkdtemp(prefix="kresolve-")
    os.makedirs(work, exist_ok=True)
    try:
        argv = ["all", "--raw", ",".join(a.raw) or "-", "--out", os.path.join(work, "build"), "--no-lean",
                "--jobs", str(a.jobs)]
        if a.part:
            argv += ["--part", a.part]
        b = klawc.Build(klawc.make_parser().parse_args(argv), files=files, ctx_files=ctx_files)
        klawc.stage_prepare(b)
        klawc.stage_parse(b)
        lj = os.path.join(work, "laws.jsonl")
        with open(lj, "w", encoding="utf-8") as fo:
            for l in b.laws:
                fo.write(json.dumps(l, ensure_ascii=False) + "\n")
        t = time.time()
        refs, deleg, jun = klawc.resolve(b.laws, a.jobs)
        tp = time.time() - t
        annex = klawc.annex_refs(b.laws)
        print(f"python resolve {tp:.2f} s")
        if a.fold_stats:
            fold_stats(b.laws, a.jobs, (refs, deleg, jun))
        bad = 0
        ways = [("laws", [lj])]
        if a.wrapped:
            wl = os.path.join(work, "wrapped.jsonl")
            with open(wl, "wb") as fo:
                for fl, extra in ((files, []), (ctx_files, ["--ctx"])):
                    if not fl:
                        continue
                    cmd = [a.xml_bin, "parse", "--jobs", str(a.jobs), "--list", "-"] + extra
                    if a.part and not extra:
                        cmd += ["--part", a.part]
                    subprocess.run(cmd, input="".join(f + "\n" for f in fl).encode(), stdout=fo, check=True)
            ways.append(("wrapped", [wl]))
        for way, inputs in ways:
            out = os.path.join(work, "rust_" + way)
            tr = run_rust(a.bin, inputs, out, a.jobs)
            print(f"[{way}] rust {tr:.2f} s")
            for name, py in (("refs", refs), ("deleg", deleg), ("junyong", jun), ("annex", annex)):
                bad += compare_list(f"{way}.{name}", py, os.path.join(out, name + ".jsonl"), a.show)
        print(f"TOTAL mismatches={bad}")
        sys.exit(1 if bad else 0)
    finally:
        if not a.keep and not a.work:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()

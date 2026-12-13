#!/usr/bin/env python3
"""klaw-tables 대조기: 파이썬 stage_tables 와 Rust(klaw-tables run + 파이썬 kcap) 출력을 바이트 단위로 견준다.

쓰임:
  python3 compare.py WORK  --files LIST.txt | --raw DIR [--raw DIR ...]  [--no-lean] [--bin PATH]

WORK 에 laws.jsonl(파이프라인 prepare·parse·resolve 뒤의 b.laws), py/, rs/ 를 만든다.
- 파이썬: klawc.stage_tables(b) 를 OUT=py 로 돌린다 (표준 출력과 b.mods 를 잡는다).
- Rust: stage_tables_rust(b, laws.jsonl) 를 OUT=rs 로 돌린다 (klaw-tables + 파이썬 kcap, 같은 출력 줄).
- 두 OUT 의 모든 파일(jsonl 은 줄마다 값과 바이트), 표준 출력, b.mods 를 견준다.
cases=N mismatches=M 을 찍고, 어긋나면 첫 JSON 경로를 보이고 1 로 끝난다.
파이썬은 python3 (-I 아님: kiwipiepy 가 사용자 site 에 있다).
"""
import argparse, contextlib, io, json, os, subprocess, sys, time
from collections import Counter

def _ws_bin(name, crate_dir=None):
    exe = name + (".exe" if os.name == "nt" else "")
    ws = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "target", "release", exe)
    if os.path.isfile(ws):
        return ws
    cd = crate_dir or os.path.dirname(os.path.abspath(__file__))
    cr = os.path.join(cd, "target", "release", exe)
    return cr if os.path.isfile(cr) else ws


HERE = os.path.dirname(os.path.abspath(__file__))
WT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(WT, "ksem"))
import klawc  # noqa: E402

BIN = _ws_bin("klaw-tables")


def stage_tables_rust(b, laws_jsonl, binary=BIN, jobs=None):
    """klawc.stage_tables 와 같은 출력·b.mods 를 내는 대체: ktax·kequiv·kmirror 는 Rust, kcap 은 파이썬."""
    import kcap
    cmd = [binary, "run", "--laws", laws_jsonl, "--out", b.out] + (["--no-lean"] if b.a.no_lean else [])
    if jobs:
        cmd += ["--jobs", str(jobs)]
    s = json.loads(subprocess.run(cmd, check=True, stdout=subprocess.PIPE).stdout)
    wif = None if b.a.no_lean else klawc.write_if_changed
    b.mods += s["tmods"]
    b.mods += s["emods"]
    e = s["equiv"]
    print(f"[4c equiv] 명시 세율표 {e['pairs']}쌍: 동치 {e['ok']}, 반례 {e['counterexample']}, 보류 {e['hold']}")
    cps, cwhy, cmods = kcap.run(b.laws, b.out, wif)
    b.mods += cmods
    print(f"[4c cap] 한도를 둔 위임 {len(cps)}쌍 대조, 한도 위반 {sum(not c['ok'] for c in cps)}"
          + (" (짝짓지 못함: " + ", ".join(f"{k} {v}" for k, v in sorted(cwhy.items())) + ")" if cwhy else ""))
    b.mods += s["mmods"]
    mst = Counter(s["mirror"])
    print(f"[4d mirror] 국세 대응 조문 {mst['paired']}개 · 값 {mst['items']}개 대조, 어긋남 {mst['unmatched']}"
          f" ({mst['articlesFlagged']}개 조문, 일몰 지남 {mst['sunsetPassed']}, 대응 없음 {mst['noCounterpart']})")
    tst, tg = s["tax"], s["tax_grades"]
    print(f"[4b tax] 누진 구간표 {tst['tables']}개 중 {tst['read']}개 형식화 ({tst['rows']}행, 못 읽은 행 {tst['row_failed']}), "
          f"결함 {tst['faults']}" + (": " + ", ".join(f"{k} {v}" for k, v in tg) if tg else ""))


def build_laws(files, work):
    b = klawc.Build(klawc.make_parser().parse_args(["all", "--raw", os.path.dirname(files[0]), "--out", os.path.join(work, "_prep"), "--no-sem"]),
                    files=files)
    with contextlib.redirect_stdout(io.StringIO()):
        klawc.run_build(b, [s for s in klawc.STAGES if s[0] in ("prepare", "parse", "resolve")])
    return b


def first_diff(a, b, path="$"):
    if type(a) is not type(b):
        return f"{path}: 형 {type(a).__name__} != {type(b).__name__} ({a!r:.80} / {b!r:.80})"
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
    return None if a == b else f"{path}: {a!r:.120} != {b!r:.120}"


def compare_dirs(pa, pb):
    cases, mism, shown = 0, 0, 0
    files = set()
    for root in (pa, pb):
        for d, _, fs in os.walk(root):
            for f in fs:
                files.add(os.path.relpath(os.path.join(d, f), root))
    for rel in sorted(files):
        if rel == "build_stages.json":
            continue
        fa, fb = os.path.join(pa, rel), os.path.join(pb, rel)
        if not (os.path.exists(fa) and os.path.exists(fb)):
            cases += 1; mism += 1
            print(f"  파일 한쪽에만: {rel} (py {os.path.exists(fa)}, rs {os.path.exists(fb)})")
            continue
        A, B = open(fa, "rb").read(), open(fb, "rb").read()
        if rel.endswith(".jsonl"):
            la, lb = A.decode().splitlines(), B.decode().splitlines()
            if len(la) != len(lb):
                mism += 1
                print(f"  {rel}: 줄 수 {len(la)} != {len(lb)}")
            for i, (x, y) in enumerate(zip(la, lb)):
                cases += 1
                if x != y:
                    mism += 1
                    if shown < 5:
                        shown += 1
                        d = first_diff(json.loads(x), json.loads(y)) or "값은 같고 바이트가 다름"
                        print(f"  {rel}:{i + 1}: {d}")
        else:
            cases += 1
            if A != B:
                mism += 1
                if shown < 5:
                    shown += 1
                    al, bl = A.decode().split("\n"), B.decode().split("\n")
                    k = next((i for i, (x, y) in enumerate(zip(al, bl)) if x != y), min(len(al), len(bl)))
                    print(f"  {rel}: {k + 1}째 줄\n    py {al[k] if k < len(al) else None!r:.200}\n    rs {bl[k] if k < len(bl) else None!r:.200}")
    return cases, mism


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("work")
    ap.add_argument("--files")
    ap.add_argument("--raw", action="append", default=[])
    ap.add_argument("--no-lean", action="store_true")
    ap.add_argument("--bin", default=BIN)
    ap.add_argument("--jobs", type=int, default=0)
    a = ap.parse_args()
    files = []
    if a.files:
        files += [l.strip() for l in open(a.files) if l.strip()]
    for d in a.raw:
        for dp, _, fs in os.walk(d):
            files += [os.path.join(dp, f) for f in sorted(fs) if f.endswith(".xml")]
    os.makedirs(a.work, exist_ok=True)
    t0 = time.time()
    b = build_laws(files, a.work)
    laws_jsonl = os.path.join(a.work, "laws.jsonl")
    with open(laws_jsonl, "w", encoding="utf-8") as f:
        for l in b.laws:
            f.write(json.dumps(l, ensure_ascii=False) + "\n")
    print(f"법령 {len(b.laws)}개 ({time.time() - t0:.1f}초)")
    res = {}
    for side in ("py", "rs"):
        out = os.path.join(a.work, side)
        subprocess.run(["rm", "-rf", out], check=True)
        os.makedirs(out)
        b.out, b.mods = out, []
        b.a.no_lean = a.no_lean
        if b.a.out is not None:
            b.a.out = out
        t0 = time.time()
        with contextlib.redirect_stdout(io.StringIO()) as s:
            if side == "py":
                klawc.stage_tables(b)
            else:
                stage_tables_rust(b, laws_jsonl, a.bin, a.jobs)
        res[side] = (s.getvalue(), list(b.mods), time.time() - t0)
        print(f"{side}: {res[side][2]:.2f}초")
    cases, mism = compare_dirs(os.path.join(a.work, "py"), os.path.join(a.work, "rs"))
    cases += 2
    if res["py"][0] != res["rs"][0]:
        mism += 1
        print("  표준 출력이 다름:\n" + res["py"][0] + "----\n" + res["rs"][0])
    if res["py"][1] != res["rs"][1]:
        mism += 1
        print(f"  b.mods 가 다름: {res['py'][1][:5]} / {res['rs'][1][:5]}")
    print(res["py"][0], end="")
    print(f"cases={cases} mismatches={mism}")
    sys.exit(1 if mism else 0)


if __name__ == "__main__":
    main()

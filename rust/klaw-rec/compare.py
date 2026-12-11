#!/usr/bin/env python3
"""klaw-rec 대조기: ksemcheck 의 레코드 추출(law_records, _stats, run_sem.absorb 의 샤드 쓰기)을
파이썬과 Rust 로 같은 입력에 돌려 값과 바이트를 견준다 (#180).

  python3 rust/klaw-rec/compare.py --work 작업폴더 [--every N] [--jobs 2] [--rust-jobs 2] 경로...

경로는 XML 파일이나 디렉터리(그 아래 *.xml 을 이름순으로, --every N 이면 N 번째마다). 작업폴더에
파이썬 빌드(prepare·parse·resolve·sem 단계)가 없으면 먼저 돌린다. 그다음
  1. 법령마다 _worker 의 sem 뒤 부분(law_ctx → law_records → _stats)을 파이썬으로 돌려 기대값을 만들고,
     그동안 명사구 층(knp.analyze) 호출을 기록해 knp.jsonl 로 둔다,
  2. run_sem 을 다시 돌려(sem 캐시를 쓰고 샤드만 새로 씀) 진짜 샤드 파일을 얻고,
  3. klaw-rec 를 돌려 법령별 줄과 샤드 파일을 내고,
  4. 법령별 값(디코드한 값 + json.dumps 바이트)과 샤드 파일 바이트를 견준다.
불일치가 있으면 종료 코드 1.
"""
import argparse, glob, json, os, shutil, subprocess, sys, time
from collections import Counter

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "ksem"))


def default_bin():
    exe = "klaw-rec" + (".exe" if os.name == "nt" else "")
    for cand in (
        os.path.join(ROOT, "rust", "target", "release", exe),
        os.path.join(HERE, "target", "release", exe),
        os.path.join(ROOT, "rust", "target", "release", "klaw-rec"),
        os.path.join(HERE, "target", "release", "klaw-rec"),
    ):
        if os.path.exists(cand):
            return cand
    return os.path.join(ROOT, "rust", "target", "release", exe)


def collect(paths, every):
    files = []
    for p in paths:
        if os.path.isdir(p):
            fs = sorted(glob.glob(os.path.join(p, "*.xml")))
            files += fs[::every] if every > 1 else fs
        else:
            files.append(p)
    return files


def build(work, files, jobs):
    import klawc
    out = os.path.join(work, "out")
    args = ["all", "--raw", os.path.dirname(files[0]), "--out", out, "--no-lean", "--jobs", str(jobs)]
    b = klawc.Build(klawc.make_parser().parse_args(args), files=files)
    stages = [s for s in klawc.STAGES if s[0] in ("prepare", "parse", "resolve", "sem")]
    t0 = time.time()
    klawc.run_build(b, stages)
    print(f"python build {len(b.laws)} laws {time.time() - t0:.0f}s", file=sys.stderr)
    import ksemcheck as S
    chains = S.delegation_chains(b.laws, b.refs)
    with open(os.path.join(work, "laws.jsonl"), "w", encoding="utf-8") as f:
        for l in b.laws:
            if not l.get("context"):
                f.write(json.dumps(l, ensure_ascii=False) + "\n")
    with open(os.path.join(work, "chains.json"), "w", encoding="utf-8") as f:
        json.dump(chains, f, ensure_ascii=False)


def mutate(work, src, seed):
    """파이썬 의미의 함정(유니코드 숫자, 끝 줄바꿈과 `$`, U+001C 공백, 전각 공백)을 실데이터에 심은 합성 입력.
    src 작업폴더의 sem 줄의 글을 결정적으로 바꿔 work 에 둔다. 기준일에 따라 바뀌는(volatile) 법령은 뺀다
    (run_sem 이 sem 캐시를 읽지 않으므로 파이썬 샤드가 바뀐 입력을 보지 않는다)."""
    import random
    rnd = random.Random(seed)
    def m(x):
        if isinstance(x, str):
            if not x:
                return x
            r = rnd.random()
            if r < 0.15:
                x = "".join(chr(0x660 + int(c)) if c.isascii() and c.isdigit() and rnd.random() < 0.5 else c for c in x)
            elif r < 0.25:
                x = x + "\n"
            elif r < 0.35:
                x = x.replace(" ", rnd.choice(["\x1c", "\u3000", "  ", "\u00a0"]))
            elif r < 0.40:
                x = "  " + x + " "
            return x
        if isinstance(x, list):
            return [m(i) for i in x]
        if isinstance(x, dict):
            return {k: (m(v) if k not in ("unit", "role", "mod", "law", "_meta", "sha256", "version") else v) for k, v in x.items()}
        return x
    os.makedirs(os.path.join(work, "out", "sem"), exist_ok=True)
    shutil.copy(os.path.join(src, "chains.json"), os.path.join(work, "chains.json"))
    with open(os.path.join(work, "laws.jsonl"), "w", encoding="utf-8") as fo:
        for line in open(os.path.join(src, "laws.jsonl"), encoding="utf-8"):
            l = json.loads(line)
            if any(x.get("future") for x in l["articles"]):
                continue
            p = os.path.join(src, "out", "sem", f"{l['id']}.jsonl")
            if not os.path.exists(p):
                continue
            fo.write(line)
            with open(p, encoding="utf-8") as fi, open(os.path.join(work, "out", "sem", f"{l['id']}.jsonl"), "w", encoding="utf-8") as fw:
                fw.write(fi.readline())
                for r in fi:
                    fw.write(json.dumps(m(json.loads(r)), ensure_ascii=False) + "\n")


def st_json(st):
    """_stats 결과의 JSON 형: Counter 는 [[열쇠, 수], …] (삽입 순서, 튜플 열쇠는 배열), examples 는 dict."""
    o = {}
    for k, v in st.items():
        if isinstance(v, Counter):
            o[k] = [[list(kk) if isinstance(kk, tuple) else kk, n] for kk, n in v.items()]
        elif k == "examples":
            o[k] = dict(v)
        else:
            o[k] = v
    return o


def python_expected(work):
    import ksemcheck as S
    knp = S._knp
    seen = {}
    if knp.available():
        orig = knp.analyze
        def rec(text):
            r = orig(text)
            if text not in seen:
                ks = sorted({knp.np_key(x) for x in r["readings"]}) if r["ok"] else []
                seen[text] = {"text": text, "ok": r["ok"], "truncated": r.get("truncated", False),
                              "heads": r.get("heads", []), "keys": ks}
            return r
        knp.analyze = rec
    chains = json.load(open(os.path.join(work, "chains.json"), encoding="utf-8"))
    laws = [json.loads(l) for l in open(os.path.join(work, "laws.jsonl"), encoding="utf-8")]
    exp = []
    t0 = time.time()
    for l in laws:
        ctx = S.law_ctx(l, chains)
        path = os.path.join(work, "out", "sem", f"{l['id']}.jsonl")
        if not os.path.exists(path):
            # 기준일에 따라 결과가 달라지는(volatile) 법령은 run_sem 이 sem 캐시를 쓰지 않는다.
            # Rust 쪽 입력으로 쓰도록 여기서 sem_law 결과를 같은 형식으로 둔다 (run_sem 은 이 파일을 읽지 않는다).
            res = S.sem_law(l)
            with open(path, "wb") as f:
                f.write(S._dumps_bytes_line({"_meta": True, "sha256": l["sha256"], "version": S.VERSION}))
                f.writelines(S._dumps_bytes_line(r) for r in res)
        try:
            with open(path, "rb") as f:
                f.readline()
                res = [S._loads(x) for x in f]
            q0 = S.QTY_DROPPED
            recs = S.law_records(l, res, ctx)
            st = S._stats(l, res, ctx["level"])
            st["qty_drop"] = S.QTY_DROPPED - q0
            st["examples"] = dict(st["examples"])
            exp.append({"id": l["id"], "st": st_json(st), "recs": [list(x) for x in recs], "err": None})
        except Exception as e:
            exp.append({"id": l["id"], "st": None, "recs": [[], [], [], [], []], "err": f"{type(e).__name__}: {e}"})
    t_py = time.time() - t0
    if knp.available():
        knp.analyze = orig
    with open(os.path.join(work, "knp.jsonl"), "w", encoding="utf-8") as f:
        for v in seen.values():
            f.write(json.dumps(v, ensure_ascii=False) + "\n")
    return laws, chains, exp, t_py


def python_shards(work, laws, chains):
    """진짜 run_sem 으로 샤드를 쓴다 (sem/ 캐시와 레코드 캐시를 다시 씀)."""
    import ksemcheck as S
    out = os.path.join(work, "out")
    S.run_sem(laws, out, 1, chains)
    d = os.path.join(work, "py_shards")
    shutil.rmtree(d, ignore_errors=True)
    shutil.copytree(os.path.join(out, "shards"), d)
    return d


def tuples_to_lists(x):
    if isinstance(x, (list, tuple)):
        return [tuples_to_lists(i) for i in x]
    if isinstance(x, dict):
        return {k: tuples_to_lists(v) for k, v in x.items()}
    return x


def first_diff(a, b, path="$"):
    if type(a) is not type(b):
        return f"{path}: type {type(a).__name__} != {type(b).__name__} ({a!r:.120} vs {b!r:.120})"
    if isinstance(a, dict):
        if list(a) != list(b):
            return f"{path}: keys {list(a)} != {list(b)}"
        for k in a:
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        return None
    if isinstance(a, list):
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        if len(a) != len(b):
            return f"{path}: len {len(a)} != {len(b)}"
        return None
    return None if a == b else f"{path}: {a!r:.200} != {b!r:.200}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", required=True)
    ap.add_argument("--every", type=int, default=1)
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--rust-jobs", type=int, default=2)
    ap.add_argument("--bin", default=default_bin())
    ap.add_argument("--no-knp", action="store_true", help="명사구 층 없이 견준다 (knp.available() 이 False 인 환경)")
    ap.add_argument("--build-only", action="store_true")
    ap.add_argument("--mutate", default="", help="이 작업폴더의 입력을 바꿔 합성 입력을 만든다 (--work 에)")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("paths", nargs="*")
    a = ap.parse_args()
    os.makedirs(a.work, exist_ok=True)
    if a.mutate and not os.path.exists(os.path.join(a.work, "laws.jsonl")):
        mutate(a.work, a.mutate, a.seed)
    if not os.path.exists(os.path.join(a.work, "laws.jsonl")):
        files = collect(a.paths, a.every)
        build(a.work, files, a.jobs)
    if a.build_only:
        return
    if a.no_knp:
        import knp
        knp._avail = False
    laws, chains, exp, t_py = python_expected(a.work)
    pyd = python_shards(a.work, laws, chains)
    rsd = os.path.join(a.work, "rs_shards")
    os.makedirs(rsd, exist_ok=True)
    per = os.path.join(a.work, "rs_laws.jsonl")
    raw_cmd = [a.bin, "records", "--laws", os.path.join(a.work, "laws.jsonl"),
               "--sem-dir", os.path.join(a.work, "out", "sem"), "--chains", os.path.join(a.work, "chains.json"),
               "--shards", rsd, "--out", per, "--jobs", str(a.rust_jobs)]
    if not a.no_knp:
        raw_cmd += ["--knp", os.path.join(a.work, "knp.jsonl")]
    cmd = (["/usr/bin/time", "-f", "%e s %M KB"] + raw_cmd) if os.path.exists("/usr/bin/time") else raw_cmd
    t_r0 = time.time()
    r = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    sys.stderr.write(r.stderr)
    if not os.path.exists("/usr/bin/time"):
        print(f"rust records {time.time() - t_r0:.2f} s", file=sys.stderr)
    if r.returncode != 0:
        print("rust failed", r.returncode)
        sys.exit(2)
    got = [json.loads(l) for l in open(per, encoding="utf-8")]
    cases, mism, shown = 0, 0, 0
    if len(got) != len(exp):
        print(f"law count {len(got)} != {len(exp)}")
        mism += 1
    for e, g in zip(exp, got):
        cases += 1
        e = tuples_to_lists(e)
        if e["err"] is not None or g["err"] is not None:
            ok = (e["err"] is None) == (g["err"] is None)
            if not ok:
                mism += 1
                if shown < 5:
                    print(f"[{e['id']}] err: py={e['err']!r} rs={g['err']!r}"); shown += 1
            continue
        d = first_diff(e, g)
        if d is None and json.dumps(e, ensure_ascii=False) != json.dumps(g, ensure_ascii=False):
            d = "json bytes differ"
        if d:
            mism += 1
            if shown < 5:
                print(f"[{e['id']}] {d}"); shown += 1
    pyf = sorted(os.listdir(pyd)); rsf = sorted(os.listdir(rsd))
    if pyf != rsf:
        print(f"shard file sets differ: py-only {sorted(set(pyf) - set(rsf))} rs-only {sorted(set(rsf) - set(pyf))}")
        mism += 1
    import ksemcheck as S
    has_orjson = getattr(S, "_orjson", None) is not None
    for fn in sorted(set(pyf) & set(rsf)):
        cases += 1
        pb = open(os.path.join(pyd, fn), "rb").read(); rb = open(os.path.join(rsd, fn), "rb").read()
        if has_orjson:
            if pb != rb:
                mism += 1
                pl, rl = pb.split(b"\n"), rb.split(b"\n")
                i = next((i for i, (x, y) in enumerate(zip(pl, rl)) if x != y), min(len(pl), len(rl)))
                if shown < 10:
                    print(f"shard {fn}: line {i} differs (py {len(pl)} lines, rs {len(rl)} lines)")
                    print("  py:", pl[i][:300].decode("utf-8", "replace") if i < len(pl) else None)
                    print("  rs:", rl[i][:300].decode("utf-8", "replace") if i < len(rl) else None)
                    shown += 1
        else:
            pl, rl = pb.splitlines(), rb.splitlines()
            if len(pl) != len(rl):
                mism += 1
                if shown < 10:
                    print(f"shard {fn}: line count {len(pl)} != {len(rl)}")
                    shown += 1
                continue
            for i, (px, rx) in enumerate(zip(pl, rl)):
                po = json.loads(px.decode("utf-8"))
                ro = json.loads(rx.decode("utf-8"))
                d = first_diff(po, ro, f"{fn}[{i}]")
                cp = json.dumps(po, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
                if d or cp != rx:
                    mism += 1
                    if shown < 10:
                        print(f"shard {fn}: line {i} differs: {d or 'compact bytes differ'}")
                        print("  py:", cp[:300].decode("utf-8", "replace"))
                        print("  rs:", rx[:300].decode("utf-8", "replace"))
                        shown += 1
                    break
    errs = sum(1 for e in exp if e["err"])
    print(f"python law_records+_stats {t_py:.1f}s, laws={len(exp)} py_errors={errs} knp_texts="
          f"{sum(1 for _ in open(os.path.join(a.work, 'knp.jsonl'), encoding='utf-8'))} shard_files={len(pyf)}")
    print(f"cases={cases} mismatches={mism}")
    sys.exit(1 if mism else 0)


if __name__ == "__main__":
    main()

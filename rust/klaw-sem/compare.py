#!/usr/bin/env python3
"""klaw-sem 대조기: 문장층 단계(klawc.stage_sem, 곧 delegation_chains → run_sem → propagate_junyong → coverage)와
penalty_targets 를 파이썬과 Rust 로 같은 입력에 돌려 산출물을 견준다 (#180).

  python3 rust/klaw-sem/compare.py --work W [--every N] [--ctx DIR --ctx-every M] [--jobs 2] [--modes ...] 경로...

1. W/laws.jsonl·refs.jsonl·junyong.jsonl 이 없으면 파이썬 prepare·parse·resolve 단계로 만든다(b.laws 전체, 문맥 전용 포함).
2. 모드마다(기본: knp, cached, std)
   knp    : 파이썬(python3, orjson·kiwipiepy 있음) stage_sem 을 빈 출력 폴더에서 jobs 로 돌리고, 명사구 층 호출을
            기록한 knp.jsonl 을 만든 뒤 Rust(--knp, --json orjson) 를 빈 폴더에서 돌린다.
   cached : 위 두 출력 폴더에서 한 번 더 돌린다(sem 캐시를 읽는 길, 캐시 재사용 수).
   std    : python3 -I (orjson·kiwipiepy 없음: json.dumps 꼴, 명사구 층 꺼짐) 와 Rust(--json std, knp 없음).
3. OUT/sem/*.jsonl(피클 캐시 제외), OUT/shards/*.jsonl, junyong_audit.jsonl, coverage.json, typing.jsonl,
   penalty_targets(행과 집계), 위임 사슬, 캐시 재사용 수·준용 이동 수를 바이트와 디코드한 값으로 견준다.
   `cases=N mismatches=M`, 불일치가 있으면 종료 코드 1. 시간과 최대 RSS 는 /usr/bin/time 으로 잰다.

penalty_targets 는 develop 의 klawc.py 에만 있어 `git show origin/develop:ksem/klawc.py` 에서 그 부분을 꺼내 쓴다.
"""
import argparse, glob, json, os, re, shutil, subprocess, sys, time

def _ws_bin(name, crate_dir=None):
    exe = name + (".exe" if os.name == "nt" else "")
    ws = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "target", "release", exe)
    if os.path.isfile(ws):
        return ws
    cd = crate_dir or os.path.dirname(os.path.abspath(__file__))
    cr = os.path.join(cd, "target", "release", exe)
    return cr if os.path.isfile(cr) else ws


HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
KSEM = os.path.join(ROOT, "ksem")
BIN = _ws_bin("klaw-sem")
sys.path.insert(0, KSEM)


def collect(paths, every):
    files = []
    for p in paths:
        if os.path.isdir(p):
            fs = sorted(glob.glob(os.path.join(p, "*.xml")))
            files += fs[::every] if every > 1 else fs
        else:
            files.append(p)
    return files


def dump_jsonl(path, rows):
    with open(path, "w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")


def load_jsonl(path):
    with open(path, encoding="utf-8") as f:
        return [json.loads(l) for l in f if l.strip()]


def prep(work, files, ctx_files, jobs):
    import klawc
    out = os.path.join(work, "prep_out")
    args = ["all", "--raw", os.path.dirname(files[0]), "--out", out, "--no-lean", "--jobs", str(jobs)]
    b = klawc.Build(klawc.make_parser().parse_args(args), files=files, ctx_files=ctx_files)
    t0 = time.time()
    klawc.run_build(b, [s for s in klawc.STAGES if s[0] in ("prepare", "parse", "resolve")])
    print(f"python prep {len(b.laws)} laws ({sum(1 for l in b.laws if l.get('context'))} context) "
          f"refs={len(b.refs)} junyong={len(b.junyong)} {time.time() - t0:.0f}s", file=sys.stderr)
    dump_jsonl(os.path.join(work, "laws.jsonl"), b.laws)
    dump_jsonl(os.path.join(work, "refs.jsonl"), b.refs)
    dump_jsonl(os.path.join(work, "junyong.jsonl"), b.junyong)
    shutil.rmtree(out, ignore_errors=True)


def penalty_fn(klawc):
    """develop 의 klawc.penalty_targets 를 klawc 이름공간에 넣는다 (dev/rust 의 klawc.py 에는 아직 없음)."""
    if hasattr(klawc, "penalty_targets"):
        return klawc.penalty_targets
    src = subprocess.run(["git", "-C", ROOT, "show", "origin/develop:ksem/klawc.py"], capture_output=True, text=True, check=True).stdout
    a = src.index("_PEN_MODS = ")
    z = src.index("def emit_penalty_targets")
    exec(compile(src[a:z], "klawc_develop_penalty", "exec"), klawc.__dict__)
    return klawc.penalty_targets


def pysem(work, out, jobs, keep):
    """파이썬 stage_sem 을 out 에서 돌리고 산출물을 out 옆에 둔다 (부모가 /usr/bin/time 으로 감싼다)."""
    import klawc, types
    import ksemcheck as S
    laws = load_jsonl(os.path.join(work, "laws.jsonl"))
    refs = load_jsonl(os.path.join(work, "refs.jsonl"))
    junyong = load_jsonl(os.path.join(work, "junyong.jsonl"))
    if not keep:
        shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out, exist_ok=True)
    got = {}
    o_run, o_prop, o_ch = S.run_sem, S.propagate_junyong, S.delegation_chains
    def run_sem(*a, **k):
        r = o_run(*a, **k); got["cached"] = r[2]; return r
    def prop(*a, **k):
        r = o_prop(*a, **k); got["moved"] = r; return r
    def ch(*a, **k):
        r = o_ch(*a, **k); got["chains"] = r; return r
    S.run_sem, S.propagate_junyong, S.delegation_chains = run_sem, prop, ch
    b = types.SimpleNamespace(a=types.SimpleNamespace(no_sem=False), laws=laws, refs=refs, junyong=junyong, out=out, jobs=jobs,
                              np_layer=bool(S._knp.available()), rep=None, typing=None)
    t0 = time.time()
    import contextlib, io
    with contextlib.redirect_stdout(io.StringIO()):
        klawc.stage_sem(b)
    t_sem = time.time() - t0
    pt = penalty_fn(klawc)
    pens, pst = pt(os.path.join(out, "sem"), laws)
    side = out + ".side"
    os.makedirs(side, exist_ok=True)
    with open(os.path.join(side, "coverage.json"), "w", encoding="utf-8") as f:
        json.dump(b.rep, f, ensure_ascii=False, indent=1, default=list)
    klawc.dump_jsonl(os.path.join(side, "typing.jsonl"), b.typing)
    klawc.dump_jsonl(os.path.join(side, "penalty.jsonl"), pens)
    with open(os.path.join(side, "penalty_stats.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(pst, ensure_ascii=False))
    with open(os.path.join(side, "chains.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(got["chains"], ensure_ascii=False))
    with open(os.path.join(side, "report.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps({"cached": got["cached"], "junyong_moved": got["moved"], "errors": len(b.rep["law_errors"]),
                            "np_layer": b.rep["np_layer"], "sem_seconds": round(t_sem, 3)}, ensure_ascii=False))
    print(f"pysem {out}: {t_sem:.1f}s units={b.rep['units']} cached={got['cached']} moved={got['moved']} "
          f"errors={len(b.rep['law_errors'])} np={b.rep['np_layer']}", file=sys.stderr)


def knp_table(work, src_out):
    """명사구 층 호출을 기록한다: sem 캐시를 복사한 폴더에서 run_sem(jobs=1, 레코드 캐시 없음)과 propagate_junyong 을 돌린다."""
    import ksemcheck as S
    knp = S._knp
    assert knp.available(), "kiwipiepy 가 필요합니다 (python3 로 돌리세요, -I 아님)"
    seen = {}
    orig = knp.analyze
    def rec(text):
        r = orig(text)
        if text not in seen:
            ks = sorted({knp.np_key(x) for x in r["readings"]}) if r["ok"] else []
            seen[text] = {"text": text, "ok": r["ok"], "truncated": r.get("truncated", False), "heads": r.get("heads", []), "keys": ks}
        return r
    knp.analyze = rec
    laws = load_jsonl(os.path.join(work, "laws.jsonl"))
    refs = load_jsonl(os.path.join(work, "refs.jsonl"))
    junyong = load_jsonl(os.path.join(work, "junyong.jsonl"))
    tmp = os.path.join(work, "knp_out")
    shutil.rmtree(tmp, ignore_errors=True)
    os.makedirs(os.path.join(tmp, "sem"))
    for p in glob.glob(os.path.join(src_out, "sem", "*.jsonl")):
        shutil.copy(p, os.path.join(tmp, "sem"))
    chains = S.delegation_chains(laws, refs)
    S.run_sem([l for l in laws if not l.get("context")], tmp, 1, chains)
    S.propagate_junyong(laws, junyong, tmp, chains)
    knp.analyze = orig
    dump_jsonl(os.path.join(work, "knp.jsonl"), seen.values())
    shutil.rmtree(tmp, ignore_errors=True)
    return len(seen)


def timed(cmd, log):
    t = subprocess.run(["/usr/bin/time", "-f", "TIME %e s %M KB"] + cmd, capture_output=True, text=True)
    sys.stderr.write(t.stderr.replace("TIME", f"  [{log}]"))
    if t.returncode != 0:
        sys.stderr.write(t.stdout)
        raise SystemExit(f"{log} failed ({t.returncode})")
    m = re.search(r"TIME ([\d.]+) s (\d+) KB", t.stderr)
    return float(m.group(1)), int(m.group(2))


def first_diff(a, b, path="$"):
    if type(a) is not type(b):
        return f"{path}: type {type(a).__name__} != {type(b).__name__} ({a!r:.120} vs {b!r:.120})"
    if isinstance(a, dict):
        if list(a) != list(b):
            return f"{path}: keys {list(a)[:20]} != {list(b)[:20]}"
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


class Cmp:
    def __init__(self):
        self.cases = 0
        self.bad = []

    def file(self, name, pa, pb, jsonl=True):
        self.cases += 1
        ea, eb = os.path.exists(pa), os.path.exists(pb)
        if ea != eb:
            self.bad.append(f"{name}: exists py={ea} rust={eb}")
            return
        if not ea:
            return
        ba, bb = open(pa, "rb").read(), open(pb, "rb").read()
        if ba == bb:
            return
        msg = f"{name}: bytes differ ({len(ba)} vs {len(bb)})"
        try:
            if jsonl:
                la, lb = ba.decode().splitlines(), bb.decode().splitlines()
                for i, (x, y) in enumerate(zip(la, lb)):
                    if x != y:
                        d = first_diff(json.loads(x), json.loads(y), f"line{i + 1}")
                        msg += f"; first line {i + 1}: {d or 'same value, bytes differ: ' + repr(x[:200]) + ' vs ' + repr(y[:200])}"
                        break
                else:
                    msg += f"; lines {len(la)} vs {len(lb)}"
            else:
                msg += "; " + str(first_diff(json.loads(ba), json.loads(bb)))
        except Exception as e:
            msg += f" ({e})"
        self.bad.append(msg)

    def value(self, name, a, b):
        self.cases += 1
        d = first_diff(a, b, name)
        if d:
            self.bad.append(d)


def compare(work, pa, ra, cmp, unordered_chains=True):
    """pa: 파이썬 출력 폴더, ra: Rust 출력 폴더 (각각 옆에 .side)"""
    names = lambda d, pat: sorted(os.path.basename(p) for p in glob.glob(os.path.join(d, pat)))
    sa, sb = names(os.path.join(pa, "sem"), "*.jsonl"), names(os.path.join(ra, "sem"), "*.jsonl")
    cmp.value("sem file list", sa, sb)
    for n in sa:
        if n in sb:
            cmp.file(f"sem/{n}", os.path.join(pa, "sem", n), os.path.join(ra, "sem", n))
    ha, hb = names(os.path.join(pa, "shards"), "*.jsonl"), names(os.path.join(ra, "shards"), "*.jsonl")
    cmp.value("shard file list", ha, hb)
    for n in ha:
        if n in hb:
            cmp.file(f"shards/{n}", os.path.join(pa, "shards", n), os.path.join(ra, "shards", n))
    cmp.file("junyong_audit.jsonl", os.path.join(pa, "junyong_audit.jsonl"), os.path.join(ra, "junyong_audit.jsonl"))
    A, B = pa + ".side", ra + ".side"
    cmp.file("coverage.json", os.path.join(A, "coverage.json"), os.path.join(B, "coverage.json"), jsonl=False)
    cmp.file("typing.jsonl", os.path.join(A, "typing.jsonl"), os.path.join(B, "typing.jsonl"))
    cmp.file("penalty_targets.jsonl", os.path.join(A, "penalty.jsonl"), os.path.join(B, "penalty.jsonl"))
    cmp.file("penalty stats", os.path.join(A, "penalty_stats.json"), os.path.join(B, "penalty_stats.json"), jsonl=False)
    ca = json.load(open(os.path.join(A, "chains.json"), encoding="utf-8"))
    cb = json.load(open(os.path.join(B, "chains.json"), encoding="utf-8"))
    # 파이썬 dict 순서는 set 순회(PYTHONHASHSEED)에 달렸다: 열쇠로 견준다
    cmp.value("chains", dict(sorted(ca.items())), dict(sorted(cb.items())))
    pr = json.load(open(os.path.join(A, "report.json")))
    rr = json.load(open(os.path.join(B, "report.json")))
    for k in ("cached", "junyong_moved", "errors"):
        cmp.value(f"report.{k}", pr[k], rr[k])
    return pr, rr


def penalty_synth(work, src_out, seed):
    """penalty_targets 의 합성 입력: 실데이터 sem 줄의 양상·ok·refs 를 결정적으로 바꾸고, 벌칙 줄에 '⟦Rk⟧를 위반' 을 심는다.
    파이썬 penalty_targets 와 `klaw-sem penalty` 의 행·집계를 바이트로 견준다."""
    import random, klawc
    rnd = random.Random(seed)
    d = os.path.join(work, f"pen_{seed}")
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(os.path.join(d, "sem"))
    mods = ["DEF", "DELEG", "PURPOSE", "ENUM", "DEEM", "OBL", "PROH", "PERM", "APPLY", None, "NOAPPLY", "PRESUME"]
    labs = ["제{a}조", "제{a}조제{p}항", "제{p}항", "제 {a} 조", "「민법」 제{a}조", "제{a}조의2", "제{a}조제{p}항제1호",
            "제\u0663조", "제{a}조\n제{p}항", "제99999999999999999999조"]
    for p in sorted(glob.glob(os.path.join(src_out, "sem", "*.jsonl"))):
        lines = open(p, encoding="utf-8").read().splitlines()
        rows = [json.loads(x) for x in lines[1:]]
        arts = sorted({r["art"] for r in rows}) or [1000]
        for r in rows:
            x = rnd.random()
            if x < 0.25:
                r["mod"] = "PENALTY" if rnd.random() < 0.7 else "SANCTION"
                refs = list(r.get("refs") or [])
                k = len(refs)
                a = rnd.choice(arts)
                refs.append(rnd.choice(labs).format(a=a // 1000, p=rnd.choice([0, 1, 2, r.get("para") or 1])))
                r["refs"] = refs
                for rd in r.get("ir") or []:
                    if rnd.random() < 0.5:
                        rd["subj"] = f"⟦R{k}⟧{rnd.choice(['를', '을', '의 규정을', '의규정을 '])} 위반한 자"
                    else:
                        rd["conds"] = list(rd.get("conds") or []) + [f"⟦R{k}⟧를 위반한 경우", {"x": f"⟦R{k}⟧를 위반"}]
                if rnd.random() < 0.1:
                    r["ok"] = False
            elif x < 0.8:
                m = rnd.choice(mods)
                if m is None:
                    r.pop("mod", None)
                else:
                    r["mod"] = m
                for rd in r.get("ir") or []:
                    rd["mod"] = rnd.choice([m, m, "DEF", "OBL"]) if m else None
                if rnd.random() < 0.05:
                    r["ok"] = False
        with open(os.path.join(d, "sem", os.path.basename(p)), "w", encoding="utf-8") as f:
            f.write(lines[0] + "\n")
            for r in rows:
                f.write(json.dumps(r, ensure_ascii=False) + "\n")
    laws = load_jsonl(os.path.join(work, "laws.jsonl"))
    pens, pst = penalty_fn(klawc)(os.path.join(d, "sem"), laws)
    klawc.dump_jsonl(os.path.join(d, "py_pen.jsonl"), pens)
    open(os.path.join(d, "py_pst.json"), "w", encoding="utf-8").write(json.dumps(pst, ensure_ascii=False))
    subprocess.run([BIN, "penalty", "--laws", os.path.join(work, "laws.jsonl"), "--sem-dir", os.path.join(d, "sem"), "--jobs", "2",
                    "--out", os.path.join(d, "rs_pen.jsonl"), "--stats", os.path.join(d, "rs_pst.json")], check=True)
    cmp = Cmp()
    cmp.file("penalty rows", os.path.join(d, "py_pen.jsonl"), os.path.join(d, "rs_pen.jsonl"))
    cmp.file("penalty stats", os.path.join(d, "py_pst.json"), os.path.join(d, "rs_pst.json"), jsonl=False)
    print(f"[penalty synth seed={seed}] rows={len(pens)} stats={pst} mismatches={len(cmp.bad)}", file=sys.stderr)
    shutil.rmtree(d, ignore_errors=True)
    return cmp


def rust(work, out, jobs, style, knp, keep):
    if not keep:
        shutil.rmtree(out, ignore_errors=True)
    side = out + ".side"
    os.makedirs(side, exist_ok=True)
    import ksemcheck as S
    cmd = [BIN, "run", "--laws", os.path.join(work, "laws.jsonl"), "--refs", os.path.join(work, "refs.jsonl"),
           "--junyong", os.path.join(work, "junyong.jsonl"), "--out", out, "--version", S.VERSION, "--json", style,
           "--jobs", str(jobs), "--coverage", os.path.join(side, "coverage.json"), "--typing", os.path.join(side, "typing.jsonl"),
           "--report", os.path.join(side, "report.json"), "--chains-out", os.path.join(side, "chains.json"),
           "--penalty", os.path.join(side, "penalty.jsonl"), "--penalty-stats", os.path.join(side, "penalty_stats.json")]
    if knp:
        cmd += ["--knp", os.path.join(work, "knp.jsonl")]
    return timed(cmd, f"rust {os.path.basename(out)} jobs={jobs}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="*")
    ap.add_argument("--work", required=True)
    ap.add_argument("--every", type=int, default=1)
    ap.add_argument("--ctx", action="append", default=[], help="문맥 전용 법령 디렉터리")
    ap.add_argument("--ctx-every", type=int, default=1)
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--modes", default="knp,cached,std")
    ap.add_argument("--rust-jobs", default="2", help="쉼표로 여러 값: 첫 값으로 견주고 나머지는 시간만 잰다")
    ap.add_argument("--_pysem", nargs=2, help=argparse.SUPPRESS)
    ap.add_argument("--_keep", action="store_true", help=argparse.SUPPRESS)
    ap.add_argument("--_knp", help=argparse.SUPPRESS)
    ap.add_argument("--penalty-synth", type=int, default=0, help="합성 penalty 입력 seed 개수 (작업폴더의 py_std 또는 py_knp sem 을 바꿈)")
    a = ap.parse_args()
    if a._pysem:
        pysem(a.work, a._pysem[0], int(a._pysem[1]), a._keep)
        return 0
    if a._knp:
        n = knp_table(a.work, a._knp)
        print(f"knp texts {n}", file=sys.stderr)
        return 0
    if a.penalty_synth:
        src = os.path.join(a.work, "py_std") if os.path.isdir(os.path.join(a.work, "py_std")) else os.path.join(a.work, "py_knp")
        bad = 0
        for seed in range(1, a.penalty_synth + 1):
            c = penalty_synth(a.work, src, seed)
            bad += len(c.bad)
            for m in c.bad[:5]:
                print("MISMATCH", m)
        print(f"cases={2 * a.penalty_synth} mismatches={bad}")
        return 1 if bad else 0
    os.makedirs(a.work, exist_ok=True)
    if not os.path.exists(os.path.join(a.work, "junyong.jsonl")):
        files = collect(a.paths, a.every)
        ctx = collect(a.ctx, a.ctx_every)
        prep(a.work, files, ctx, a.jobs)
    me = os.path.abspath(__file__)
    W = a.work
    cmp = Cmp()
    rj = [int(x) for x in a.rust_jobs.split(",")]
    numbers = []
    modes = a.modes.split(",")
    def py(py_args, out, keep=False):
        cmd = py_args + [me, "--work", W, "--_pysem", out, str(a.jobs)] + (["--_keep"] if keep else [])
        return timed(cmd, f"python {' '.join(py_args)} {os.path.basename(out)} jobs={a.jobs}")
    if "knp" in modes:
        numbers.append(("python knp fresh", py(["python3"], os.path.join(W, "py_knp"))))
        t = timed(["python3", me, "--work", W, "--_knp", os.path.join(W, "py_knp")], "knp table")
        for j in rj[1:]:
            numbers.append((f"rust knp fresh jobs={j}", rust(W, os.path.join(W, f"rs_knp_j{j}"), j, "orjson", True, False)))
        numbers.append((f"rust knp fresh jobs={rj[0]}", rust(W, os.path.join(W, "rs_knp"), rj[0], "orjson", True, False)))
        pr, rr = compare(W, os.path.join(W, "py_knp"), os.path.join(W, "rs_knp"), cmp)
        print(f"[knp fresh] cases={cmp.cases} mismatches={len(cmp.bad)} py={pr} rust={rr}", file=sys.stderr)
        if "cached" in modes:
            numbers.append(("python knp cached", py(["python3"], os.path.join(W, "py_knp"), keep=True)))
            numbers.append((f"rust knp cached jobs={rj[0]}", rust(W, os.path.join(W, "rs_knp"), rj[0], "orjson", True, True)))
            pr, rr = compare(W, os.path.join(W, "py_knp"), os.path.join(W, "rs_knp"), cmp)
            print(f"[knp cached] cases={cmp.cases} mismatches={len(cmp.bad)} py={pr} rust={rr}", file=sys.stderr)
    if "std" in modes:
        numbers.append(("python -I fresh", py(["python3", "-I"], os.path.join(W, "py_std"))))
        numbers.append((f"rust std fresh jobs={rj[0]}", rust(W, os.path.join(W, "rs_std"), rj[0], "std", False, False)))
        pr, rr = compare(W, os.path.join(W, "py_std"), os.path.join(W, "rs_std"), cmp)
        print(f"[std fresh] cases={cmp.cases} mismatches={len(cmp.bad)} py={pr} rust={rr}", file=sys.stderr)
    for n, (s, kb) in numbers:
        print(f"  {n:28s} {s:8.1f} s {kb / 1024:8.0f} MB")
    for m in cmp.bad[:20]:
        print("MISMATCH", m)
    print(f"cases={cmp.cases} mismatches={len(cmp.bad)}")
    return 1 if cmp.bad else 0


if __name__ == "__main__":
    sys.exit(main())

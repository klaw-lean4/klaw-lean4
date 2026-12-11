#!/usr/bin/env python3
"""파이썬 ksemcheck.emit_checks·klawc.stage_shards 와 Rust `klaw-emit checks`·`klaw-emit shards` 를 바이트 단위로 견준다.

python3 rust/klaw-emit/compare_checks.py [--jobs N] [--bin PATH] [--work DIR] [--keep] 원문디렉터리[@N]...
  원문을 문장층(sem)까지 포함한 파이썬 파이프라인(shards 앞까지)에 돌리고, norm_checks 단계가 emit_checks 에 넘기는
  인자를 그대로 붙잡는다(깊은 사본). 그 인자로
  1) 새 디렉터리에 파이썬 emit_checks → A, Rust checks → B: Checks/*.lean, check_symbols.json 바이트, 반환값,
     결과 dict 에 붙은 lean·cover (파이썬이 고친 목록의 json.dumps 와 Rust 가 낸 변경을 JSON 에 적용한 것)
  2) 무변경 재실행(교차): 다시 쓴 .lean 이 없는지(mtime·inode). check_symbols.json 은 둘 다 늘 다시 쓴다
  3) 같은 손질(남는 Z9999.lean, .lean 이 아닌 파일, 한 파일 내용 바꿈, CRLF) 뒤 같은 파일만 다시 쓰고 지우는지
  4) 항목을 늘린 입력(목록마다 400개를 넘게 되풀이): 여러 덩어리와 낡은 덩어리 지우기
  5) stage_shards: 파이프라인의 b.mods, 빈 목록, 합성 목록(1000개 + Core·Theories 섞기)으로 Shards/*.lean, KLawC.lean
경우마다 견준 것을 세어 cases=N mismatches=M 을 찍는다. 불일치가 있으면 종료 코드 1.

python3 rust/klaw-emit/compare_checks.py --bench-py DUMPDIR OUT   # 덤프에서 파이썬 emit_checks 만 (시간·RSS)
"""
import argparse, copy, hashlib, json, os, shutil, subprocess, sys, tempfile, time, types

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "ksem"))
sys.path.insert(0, HERE)
import klawc  # noqa: E402
import ksemcheck  # noqa: E402
import dump_inputs  # noqa: E402

LISTS = ("conflicts", "certs", "qconf", "typing", "res_pairs", "fines", "farkas")
MUT = ("conflicts", "qconf", "typing", "res_pairs", "fines", "farkas")


def default_bin():
    exe = "klaw-emit" + (".exe" if os.name == "nt" else "")
    for cand in (
        os.path.join(ROOT, "rust", "target", "release", exe),
        os.path.join(HERE, "target", "release", exe),
        os.path.join(ROOT, "rust", "target", "release", "klaw-emit"),
        os.path.join(HERE, "target", "release", "klaw-emit"),
    ):
        if os.path.exists(cand):
            return cand
    return os.path.join(ROOT, "rust", "target", "release", exe)


def snapshot(root):
    out = {}
    for d, _, fs in os.walk(root):
        for f in fs:
            p = os.path.join(d, f)
            st = os.stat(p)
            rel = os.path.relpath(p, root).replace("\\", "/")
            out[rel] = (hashlib.sha256(open(p, "rb").read()).hexdigest(), st.st_mtime_ns, st.st_ino)
    return out


def dumps(x):
    return json.dumps(x, ensure_ascii=False)


def write_dump(args, d):
    os.makedirs(d, exist_ok=True)
    for name in LISTS:
        with open(os.path.join(d, f"{name}.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
            for r in args[name]:
                fo.write(dumps(r) + "\n")


def load_dump(d):
    out = {}
    for name in LISTS:
        with open(os.path.join(d, f"{name}.jsonl"), encoding="utf-8") as f:
            out[name] = [json.loads(x) for x in f if x.strip()]
    return out


def run_py(args, out):
    """args 를 고친다(파이썬 emit_checks 처럼)."""
    os.makedirs(out, exist_ok=True)
    t0 = time.perf_counter()
    r = ksemcheck.emit_checks(args["conflicts"], args["certs"], args["qconf"], args["typing"], out, klawc.write_if_changed,
                              args["res_pairs"], args["fines"], args["farkas"])
    return {"mods": r[0], "certs_ok": r[1], "certs_skipped": r[2]}, time.perf_counter() - t0


def run_rs(binp, dump, out, mut):
    os.makedirs(out, exist_ok=True)
    t0 = time.perf_counter()
    r = subprocess.run([binp, "checks", "--in", dump, "--out", out, "--mutations", mut], capture_output=True, text=True, encoding="utf-8")
    dt = time.perf_counter() - t0
    if r.returncode != 0:
        raise SystemExit(f"klaw-emit checks 실패: {r.stderr}")
    return json.loads(r.stdout), dt


def apply_mut(args, mut):
    with open(mut, encoding="utf-8") as f:
        for line in f:
            name, i, d = json.loads(line)
            args[name][i].update(d)


class Cmp:
    def __init__(self):
        self.cases = self.mism = 0

    def check(self, what, ok, detail=""):
        self.cases += 1
        if not ok:
            self.mism += 1
            print(f"MISMATCH {what}: {detail}")

    def trees(self, what, a, b, sub):
        sa = {k: v for k, v in snapshot(a).items() if any(k.startswith(s) for s in sub)}
        sb = {k: v for k, v in snapshot(b).items() if any(k.startswith(s) for s in sub)}
        if set(sa) != set(sb):
            self.check(what + " 파일 목록", False, f"파이썬만 {sorted(set(sa) - set(sb))[:5]} Rust만 {sorted(set(sb) - set(sa))[:5]}")
        for k in sorted(set(sa) & set(sb)):
            if sa[k][0] != sb[k][0]:
                pa, pb = open(os.path.join(a, k), "rb").read(), open(os.path.join(b, k), "rb").read()
                i = next((i for i, (x, y) in enumerate(zip(pa, pb)) if x != y), min(len(pa), len(pb)))
                self.check(f"{what} {k}", False, f"바이트 {i}: py={pa[max(0, i - 80):i + 80].decode('utf-8', 'replace')!r} "
                                                  f"rs={pb[max(0, i - 80):i + 80].decode('utf-8', 'replace')!r}")
            else:
                self.check(f"{what} {k}", True)
        return sa, sb

    def values(self, what, a, b):
        if a == b and dumps(a) == dumps(b):
            self.check(what, True)
            return
        path = first_diff(a, b)
        self.check(what, False, f"처음 다른 곳 {path}")


def first_diff(a, b, path="$"):
    if type(a) is not type(b):
        return f"{path}: {type(a).__name__} vs {type(b).__name__}"
    if isinstance(a, dict):
        if list(a) != list(b):
            return f"{path}: 키 {list(a)} vs {list(b)}"
        for k in a:
            if dumps(a[k]) != dumps(b[k]):
                return first_diff(a[k], b[k], f"{path}.{k}")
    if isinstance(a, (list, tuple)):
        if len(a) != len(b):
            return f"{path}: 길이 {len(a)} vs {len(b)}"
        for i, (x, y) in enumerate(zip(a, b)):
            if dumps(x) != dumps(y):
                return first_diff(x, y, f"{path}[{i}]")
    return f"{path}: {dumps(a)[:200]} vs {dumps(b)[:200]}"


def touched(before, after):
    changed = {k for k in after if k not in before or before[k][1:] != after[k][1:]}
    return changed, set(before) - set(after)


SUB_CHECKS = ("lean/KLawC/Checks/", "check_symbols.json")
SUB_SHARDS = ("lean/KLawC/Shards/", "lean/KLawC.lean")


def tamper_checks(root):
    C = os.path.join(root, "lean", "KLawC", "Checks")
    os.makedirs(C, exist_ok=True)
    open(os.path.join(C, "Z9999.lean"), "w", encoding="utf-8", newline="\n").write("-- stale\n")
    open(os.path.join(C, "keep.txt"), "w", encoding="utf-8", newline="\n").write("not lean\n")
    fs = sorted(f for f in os.listdir(C) if f.endswith(".lean") and f != "Z9999.lean")
    if fs:
        with open(os.path.join(C, fs[0]), "a", encoding="utf-8", newline="\n") as f:
            f.write("-- edited\n")
    if len(fs) > 1:
        p = os.path.join(C, fs[-1])
        open(p, "wb").write(open(p, "rb").read().replace(b"\n", b"\r\n"))
        old = os.stat(p).st_mtime_ns - 10_000_000_000
        os.utime(p, ns=(old, old))


def compare_checks(c, binp, args0, work, tag):
    """args0: 파이썬이 받은 인자(고치기 전). 한 묶음을 1)~3) 으로 견준다."""
    dump = os.path.join(work, f"dump-{tag}")
    write_dump(args0, dump)
    A, B = os.path.join(work, f"A-{tag}"), os.path.join(work, f"B-{tag}")
    for d in (A, B):
        shutil.rmtree(d, ignore_errors=True)
    pa = copy.deepcopy(args0)
    rp, tp = run_py(pa, A)
    mut = os.path.join(work, f"mut-{tag}.jsonl")
    rr, tr = run_rs(binp, dump, B, mut)
    print(f"[{tag}] " + ", ".join(f"{n} {len(args0[n])}" for n in LISTS) + f" | mods {len(rp['mods'])} | python {tp:.2f}s rust {tr:.2f}s")
    c.values(f"[{tag}] 반환값", rp, rr)
    rj = load_dump(dump)
    apply_mut(rj, mut)
    for n in MUT:
        c.values(f"[{tag}] 고친 {n}", json.loads(dumps(pa[n])), rj[n])
    sa, sb = c.trees(f"[{tag}] 새 트리", A, B, SUB_CHECKS)
    # 2) 무변경 재실행 (교차)
    time.sleep(0.05)
    rr2, _ = run_rs(binp, dump, A, os.path.join(work, "mut2.jsonl"))
    rp2, _ = run_py(copy.deepcopy(args0), B)
    c.values(f"[{tag}] 재실행 반환값", [rr2, rp2], [rp, rp])
    sa2 = {k: v for k, v in snapshot(A).items() if k.startswith(SUB_CHECKS)}
    sb2 = {k: v for k, v in snapshot(B).items() if k.startswith(SUB_CHECKS)}
    ca, cb = touched(sa, sa2), touched(sb, sb2)
    c.check(f"[{tag}] 무변경 재실행: Rust 가 다시 쓴 것은 check_symbols.json 뿐", ca == ({"check_symbols.json"}, set()), ca)
    c.check(f"[{tag}] 무변경 재실행: 파이썬이 다시 쓴 것은 check_symbols.json 뿐", cb == ({"check_symbols.json"}, set()), cb)
    # 3) 손질
    tamper_checks(A)
    tamper_checks(B)
    sa, sb = snapshot(A), snapshot(B)
    time.sleep(0.05)
    run_py(copy.deepcopy(args0), A)
    run_rs(binp, dump, B, os.path.join(work, "mut2.jsonl"))
    sa2, sb2 = c.trees(f"[{tag}] 손질 뒤 트리", A, B, SUB_CHECKS + ("lean/KLawC/Checks/keep.txt",))
    ta, tb = touched(sa, snapshot(A)), touched(sb, snapshot(B))
    c.check(f"[{tag}] 손질 뒤 다시 쓴 파일과 지운 파일", ta == tb, f"py={ta} rs={tb}")
    return A, B, rp


def shrink(c, binp, args0, work):
    A, B = os.path.join(work, "A-amp"), os.path.join(work, "B-amp")
    dump = os.path.join(work, "dump-base")
    sa, sb = snapshot(A), snapshot(B)
    time.sleep(0.05)
    run_py(copy.deepcopy(args0), A)
    run_rs(binp, dump, B, os.path.join(work, "mut2.jsonl"))
    c.trees("[shrink] 줄인 뒤 트리", A, B, SUB_CHECKS + ("lean/KLawC/Checks/keep.txt",))
    ta, tb = touched(sa, snapshot(A)), touched(sb, snapshot(B))
    c.check("[shrink] 다시 쓴 파일과 지운 파일", ta == tb, f"py={ta} rs={tb}")
    print(f"[shrink] 지운 파일 {len(ta[1])}개, 다시 쓴 파일 {len(ta[0])}개")


def synthetic():
    """손으로 만든 극단 입력: 반대 리터럴·조건-예외·예외-조건·자기 모순·원자 13개(건너뜀)·12개, 0/1 정수 부정 표지,
    True 와 1 이 같은 원자, 음수·큰 조 번호와 항·호, 주석 토큰과 제어 문자, 200자 넘는 본문(코드포인트로 자르기),
    한 해소 쌍이 여러 갈래(F·S·V)에 드는 경우, 위임 원자(deleg)와 None, 지방자치법 상한 상수, unit 있음·None,
    음수 분모와 hi None·[] 인 수치 구간, 구간 증인 None, 상한과 같은 금액."""
    long = "가/-나-/다\b\x01" + "라" * 250 + "😀" * 10

    def norm(mod="PERM", conds=(), excs=(), art=5000, para=0, item=0, act="행위|하다", deleg=(), text="본문 /- x -/"):
        return {"law": "000001", "law_name": "시험 /-법-/", "level": 1, "fam": "f", "art": art, "para": para, "item": item,
                "subj": "주체", "act": act, "text": text, "mod": mod, "conds": [list(c) for c in conds], "excs": list(excs),
                "deleg": list(deleg)}
    A = norm("PERM", [("갑", False), ("을", True), (True, False)], ["병"], art=-5, para=3, item=2000, text=long)
    B = norm("PROH", [("갑", True), (1, False)], ["정"], art=10 ** 20 + 1, text=None or "")
    conflicts = [
        {"grade": "B", "kind": "허용-금지", "scope": "같은 위계", "subj": "주/-체", "act": "x|y", "a_full": A, "b_full": B},
        {"grade": "C", "kind": "k", "scope": "s", "subj": None, "act": "x|y", "a_full": norm("OBL"), "b_full": norm("NOPOWER")},
        {"grade": "C", "kind": "k", "scope": "s", "subj": "", "act": "z", "a_full": norm("OBL", [("가", 0), ("나", 1)], ["다"]),
         "b_full": norm("PROH", [("다", 0)])},
        {"grade": "C", "kind": "k", "scope": "s", "subj": "s", "act": "z", "lean": "old", "a_full": norm("OBL", [("가", 0)]),
         "b_full": norm("PROH", [("가", 0)], ["가"])},
    ]
    many = [(f"원자{i}", False) for i in range(13)]
    certs = [
        [norm("PERM", [("갑", False)]), norm("PROH", [("갑", True)])],            # contra
        [norm("PERM", [("갑", 1)]), norm("PROH", [("갑", 0)])],                    # contra, s 가 정수
        [norm("PERM", [("x", False)]), norm("PROH", [], ["x"])],                   # cond_exc
        [norm("PERM", [], ["y"]), norm("PROH", [("y", False)])],                   # exc_cond
        [norm("PERM", [("z", False), ("z", True)]), norm("PROH")],                 # self
        [norm("PERM", [("w", False)], ["w"]), norm("PROH")],                       # self (예외)
        [norm("PERM", many[:7]), norm("PROH", many[7:])],                          # 원자 13개: 건너뜀
        [norm("PERM", many[:6]), norm("PROH", many[6:12])],                        # 12개: 받음
        [norm("PERM", [(True, False)]), norm("PROH", [(1, True)])],                # True == 1
    ]
    fx = norm("PERM", [("이 법에 적합한 경우", False)])
    dl = norm("PERM", [("아무", False)], deleg=["위임:대통령령"])
    res_pairs = [
        {"a_full": fx, "b_full": norm("PROH"), "act": "x|y", "why": SPEC, "g_full": norm("PERM"), "s_full": norm("PROH"), "marker": True},
        {"a_full": dl, "b_full": norm("PROH", [("이\x1c법에 맞게", False)]), "act": "x|y", "why": "w"},
        {"a_full": norm("PERM"), "b_full": norm("PROH"), "act": "q", "why": "w"},              # deleg 없음: 원자 None
        {"a_full": None, "why": RESTRICT, "qa": ["한정1", "한정2"], "qb": [],
         "a": {"law": "법 /-", "art": "제1조", "text": long}, "b": {"law": "", "art": "제2조", "text": ""}},
        {"why": WIN, "win": {"pos": "가 -/", "neg": None, "t": 30, "kind": "day", "wa": [10, None], "wb": [0, 20]},
         "a": {"law": "법", "art": "제1조", "text": "t"}, "b": {"law": "법", "art": "제2조", "text": "u"}},
        {"why": SPEC, "act": "a", "g_full": norm("OBL", [("p", False)]), "s_full": norm("PROH", [("p", False), ("q", False)])},
        {"why": "원문 /- 표지", "marker": 1, "act": "a", "g_full": norm("OBL"), "s_full": norm("PROH")},
        {"why": "x", "marker": 0, "act": "a"},
    ]
    qconf = [
        {"grade": "B", "unit": "day", "subj": "s", "a": {**norm(), "lo": [1, 3], "hi": [5, -6], "lo_open": True},
         "b": {**norm(), "lo": [-7, 4], "hi": None, "hi_open": 1}},
        {"grade": "C", "unit": "won", "subj": "s", "a": {**norm(), "lo": [10 ** 15, 1], "hi": []}, "b": {**norm(), "lo": [3, 2], "hi": [9, 2]}},
    ]
    typing = [{**norm("OBL", art=2001, para=1, item=3000), "level": 4}, {**norm("NOPOWER", text=long), "level": 3}]
    fines = [
        {"law_name": "조례 /-", "art": 1000, "para": 0, "item": 0, "amount": 20000000, "cap": 10000000, "src": "local",
         "text": long, "auths": [500000, 10000000], "auth_srcs": ["local-facility", "local-ordinance"]},
        {"law_name": "l", "art": 1000, "amount": 10, "cap": 10, "src": "cited", "text": "t"},
        {"law_name": "l", "art": 1000, "amount": 9, "cap": 10, "src": "cited", "text": "t", "auths": [], "auth_srcs": ["local-evasion"]},
        {"law_name": "l", "art": 1000, "amount": 50, "cap": 5, "src": "e", "text": "t", "auths": [5], "auth_srcs": ["local-evasion"], "unit": "배"},
        {"law_name": "l", "art": 1000, "amount": 50, "cap": 5, "src": "e", "text": "t", "unit": None},
    ]
    farkas = [{"lin": [[[-1, 1], -10], [[1, -1, 0], 5]], "lam": [1, 2], "constraints": [{"law": "법 /-", "art": "제1조", "text": long}]}]
    return {"conflicts": conflicts, "certs": certs, "qconf": qconf, "typing": typing, "res_pairs": res_pairs, "fines": fines, "farkas": farkas}


SPEC, RESTRICT, WIN = ksemcheck.SPECIALIS_WHY, ksemcheck.RESTRICT_WHY, ksemcheck.RESTRICT_WIN_WHY


def run_py_shards(mods, out):
    b = types.SimpleNamespace(a=types.SimpleNamespace(no_lean=False), mods=list(mods), out=out)
    import contextlib, io
    with contextlib.redirect_stdout(io.StringIO()):
        klawc.stage_shards(b)


def run_rs_shards(binp, mods, out, work):
    p = os.path.join(work, "mods.json")
    with open(p, "w", encoding="utf-8", newline="\n") as f:
        json.dump(mods, f, ensure_ascii=False)
    r = subprocess.run([binp, "shards", "--mods", p, "--out", out], capture_output=True, text=True, encoding="utf-8")
    if r.returncode != 0:
        raise SystemExit(f"klaw-emit shards 실패: {r.stderr}")


def compare_shards(c, binp, mods, work, tag):
    A, B = os.path.join(work, f"SA-{tag}"), os.path.join(work, f"SB-{tag}")
    for d in (A, B):
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
    run_py_shards(mods, A)
    run_rs_shards(binp, mods, B, work)
    sa, sb = c.trees(f"[shards {tag}] 새 트리", A, B, SUB_SHARDS)
    time.sleep(0.05)
    run_rs_shards(binp, mods, A, work)
    run_py_shards(mods, B)
    ca = touched(sa, {k: v for k, v in snapshot(A).items() if k.startswith(SUB_SHARDS)})
    cb = touched(sb, {k: v for k, v in snapshot(B).items() if k.startswith(SUB_SHARDS)})
    c.check(f"[shards {tag}] 무변경 재실행", ca == (set(), set()) and cb == (set(), set()), (ca, cb))
    for root in (A, B):
        S = os.path.join(root, "lean", "KLawC", "Shards")
        open(os.path.join(S, "S999.lean"), "w", encoding="utf-8", newline="\n").write("-- stale\n")
        open(os.path.join(S, "x.txt"), "w", encoding="utf-8", newline="\n").write("x\n")
        p = os.path.join(root, "lean", "KLawC.lean")
        open(p, "wb").write(open(p, "rb").read().replace(b"\n", b"\r\n"))
        with open(os.path.join(S, "S000.lean"), "a", encoding="utf-8", newline="\n") as f:
            f.write("-- edited\n")
    sa, sb = snapshot(A), snapshot(B)
    time.sleep(0.05)
    run_py_shards(mods, A)
    run_rs_shards(binp, mods, B, work)
    c.trees(f"[shards {tag}] 손질 뒤 트리", A, B, SUB_SHARDS)
    ta, tb = touched(sa, snapshot(A)), touched(sb, snapshot(B))
    c.check(f"[shards {tag}] 손질 뒤 다시 쓴 파일과 지운 파일", ta == tb, f"py={ta} rs={tb}")


def amplify(args, want=850):
    """목록마다 want 개를 넘도록 되풀이(깊은 사본): 덩어리 여러 개(400개씩), 낡은 덩어리 지우기, 원자·행위 번호가 이어지는 경우"""
    return {n: [copy.deepcopy(x) for _ in range(-(-want // len(v)) if v else 0) for x in v] for n, v in args.items()}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--bin", default=default_bin())
    ap.add_argument("--work")
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--bench-py", nargs=2)
    ap.add_argument("--no-amplify", action="store_true")
    ap.add_argument("--synthetic", action="store_true")
    ap.add_argument("--files", help="원문 파일 경로 목록(한 줄에 하나): 같은 법령 가족을 모아 충돌이 나오게 고를 때")
    ap.add_argument("dirs", nargs="*")
    a = ap.parse_args()
    if a.bench_py:
        d, out = a.bench_py
        t0 = time.perf_counter()
        args = load_dump(d)
        t1 = time.perf_counter()
        r, dt = run_py(args, out)
        print(f"load {t1 - t0:.2f}s emit_checks {dt:.2f}s mods={len(r['mods'])}")
        return 0
    work = a.work or tempfile.mkdtemp(prefix="kchecks-")
    os.makedirs(work, exist_ok=True)
    if a.synthetic:
        c = Cmp()
        syn = synthetic()
        compare_checks(c, a.bin, syn, work, "base")
        compare_checks(c, a.bin, amplify(syn), work, "amp")
        shrink(c, a.bin, syn, work)
        print(f"cases={c.cases} mismatches={c.mism}")
        return 1 if c.mism else 0
    files = dump_inputs.collect(a.dirs, 1, 0)
    if a.files:
        files += [x.strip() for x in open(a.files, encoding="utf-8") if x.strip()]
    cli = ["all", "--raw", ",".join(sorted({os.path.dirname(f) for f in files})), "--out", os.path.join(work, "build"),
           "--jobs", str(a.jobs)]
    b = klawc.Build(klawc.make_parser().parse_args(cli), files=files)
    captured = {}
    orig = ksemcheck.emit_checks

    def spy(conflicts, certs, qconf, typing, out, write, res_pairs=(), fines=(), farkas=()):
        captured.update(copy.deepcopy({"conflicts": list(conflicts), "certs": list(certs), "qconf": list(qconf),
                                       "typing": list(typing), "res_pairs": list(res_pairs), "fines": list(fines),
                                       "farkas": list(farkas)}))
        return orig(conflicts, certs, qconf, typing, out, write, res_pairs, fines, farkas)
    ksemcheck.emit_checks = spy
    t0 = time.perf_counter()
    import contextlib, io
    with contextlib.redirect_stdout(io.StringIO()):
        klawc.run_build(b, [s for s in klawc.STAGES if s[0] not in ("shards", "state")])
    ksemcheck.emit_checks = orig
    print(f"files={len(files)} laws={len(b.laws)} 파이프라인 {time.perf_counter() - t0:.0f}s")
    if not captured:
        raise SystemExit("emit_checks 가 불리지 않았다 (sem 이 꺼졌나?)")
    c = Cmp()
    compare_checks(c, a.bin, captured, work, "base")
    if not a.no_amplify:
        compare_checks(c, a.bin, amplify(captured), work, "amp")
        # 덩어리가 줄어든 뒤 같은 디렉터리에 다시: 남는 덩어리를 지우는지 (A-amp, B-amp 에 base 입력)
        shrink(c, a.bin, captured, work)
    compare_shards(c, a.bin, b.mods, work, "pipeline")
    compare_shards(c, a.bin, [], work, "empty")
    syn = [f"KLawC.M{i}" for i in range(1000)]
    syn[3:3] = ["KLawC.Core"]
    syn[700:700] = ["KLawC.Theories", "KLawC.Core"]
    compare_shards(c, a.bin, syn, work, "synthetic")
    print(f"cases={c.cases} mismatches={c.mism}")
    if not a.work and not a.keep:
        shutil.rmtree(work, ignore_errors=True)
    return 1 if c.mism else 0


if __name__ == "__main__":
    sys.exit(main())

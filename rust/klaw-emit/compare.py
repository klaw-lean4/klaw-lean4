#!/usr/bin/env python3
"""파이썬 klawc.emit 과 Rust klaw-emit 이 쓴 Lean 트리를 바이트 단위로 견준다.

python3 rust/klaw-emit/compare.py [--every N] [--limit N] [--jobs N] [--bin PATH] [--work DIR] [--context DIR@N] 원문디렉터리[@N]...
  원문을 파이썬 파이프라인(prepare, parse, resolve, check)에 돌려 laws/refs/faults 를 얻고,
  1) 새 디렉터리에 파이썬 emit → A, Rust emit → B: 파일 목록·바이트·mods 가 같은지
  2) 무변경 재실행: A 에 Rust, B 에 파이썬을 다시 돌려 아무 파일도 다시 쓰지 않는지(mtime·inode 그대로)
  3) 낡은 파일과 바뀐 파일: 양쪽에 같은 손질(남는 B99/R99, .lean 이 아닌 파일, 한 파일 내용 바꿈, CRLF 로 바꾼 파일)을 한 뒤
     두 도구가 같은 파일만 다시 쓰고 같은 파일만 지우는지
경우마다 견준 파일 수를 세고 cases=N mismatches=M 을 찍는다. 불일치가 있으면 종료 코드 1.

python3 rust/klaw-emit/compare.py --bench-py DUMPDIR OUT
  dump_inputs.py 가 쓴 JSONL 을 읽어 파이썬 emit 만 돌린다(시간·RSS 재기용).
"""
import argparse, hashlib, json, os, shutil, subprocess, sys, tempfile, time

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
sys.path.insert(0, HERE)
import klawc  # noqa: E402
import dump_inputs  # noqa: E402

KERNEL = os.path.join(ROOT, "lean", "KLawC")


def snapshot(root):
    """상대경로 → (sha256, mtime_ns, inode)"""
    out = {}
    for d, _, fs in os.walk(root):
        for f in fs:
            p = os.path.join(d, f)
            st = os.stat(p)
            out[os.path.relpath(p, root)] = (hashlib.sha256(open(p, "rb").read()).hexdigest(), st.st_mtime_ns, st.st_ino)
    return out


def load_jsonl(p):
    with open(p, encoding="utf-8") as f:
        return [json.loads(x) for x in f if x.strip()]


def run_py(b, out):
    t0 = time.perf_counter()
    mods = klawc.emit(b.laws, b.refs, b.faults, out)
    return mods, time.perf_counter() - t0


def run_rs(binp, dump, out, jobs):
    t0 = time.perf_counter()
    r = subprocess.run([binp, "--laws", os.path.join(dump, "laws.jsonl"), "--refs", os.path.join(dump, "refs.jsonl"),
                        "--faults", os.path.join(dump, "faults.jsonl"), "--out", out, "--kernel", KERNEL, "--jobs", str(jobs)],
                       capture_output=True, text=True)
    dt = time.perf_counter() - t0
    if r.returncode != 0:
        raise SystemExit(f"klaw-emit 실패: {r.stderr}")
    return json.loads(r.stdout), dt


class Cmp:
    def __init__(self):
        self.cases = self.mism = 0

    def check(self, what, ok, detail=""):
        self.cases += 1
        if not ok:
            self.mism += 1
            print(f"MISMATCH {what}: {detail}")

    def trees(self, what, a, b):
        sa, sb = snapshot(a), snapshot(b)
        if set(sa) != set(sb):
            self.check(what + " 파일 목록", False, f"파이썬만 {sorted(set(sa) - set(sb))[:5]} Rust만 {sorted(set(sb) - set(sa))[:5]}")
        for k in sorted(set(sa) & set(sb)):
            if sa[k][0] != sb[k][0]:
                pa, pb = open(os.path.join(a, k), "rb").read(), open(os.path.join(b, k), "rb").read()
                i = next((i for i, (x, y) in enumerate(zip(pa, pb)) if x != y), min(len(pa), len(pb)))
                self.check(f"{what} {k}", False, f"바이트 {i}: py={pa[max(0, i - 60):i + 60]!r} rs={pb[max(0, i - 60):i + 60]!r}")
            else:
                self.check(f"{what} {k}", True)
        return sa, sb


def touched(before, after):
    """다시 쓰였거나 새로 생긴 파일, 지워진 파일"""
    changed = {k for k in after if k not in before or before[k][1:] != after[k][1:]}
    return changed, set(before) - set(after)


def tamper(root):
    """두 트리에 똑같이 하는 손질"""
    L = os.path.join(root, "lean", "KLawC")
    open(os.path.join(L, "Laws", "B99.lean"), "w").write("-- stale\n")
    open(os.path.join(L, "Refs", "R99.lean"), "w").write("-- stale\n")
    open(os.path.join(L, "Laws", "keep.txt"), "w").write("not lean\n")
    laws = sorted(f for f in os.listdir(os.path.join(L, "Laws")) if f.startswith("B") and f != "B99.lean")
    if laws:
        with open(os.path.join(L, "Laws", laws[0]), "a") as f:
            f.write("-- edited\n")
    # CRLF: 파이썬 텍스트 모드 읽기는 같은 내용으로 본다 → 다시 쓰지 않아야 한다
    p = os.path.join(L, "Core.lean")
    data = open(p, "rb").read().replace(b"\n", b"\r\n")
    open(p, "wb").write(data)
    old = os.stat(p).st_mtime_ns - 10_000_000_000
    os.utime(p, ns=(old, old))


def synthetic():
    """손으로 만든 극단 입력: 숫자가 아닌 id(md5), 아주 큰 조 번호, 같은 번호의 사본, 삭제된 항·호·목, 32개를 넘는 목록,
    dst_mok 없음·None, 결함 종류마다 하나와 모르는 종류, 같은 내용 결함(_2), 주석 토큰, 제어 문자, 늦게 필요해지는 문맥 법령."""
    def art(code, deleted=False, paras=()):
        return {"code": code, "title": "t", "text": "본문 /- -/", "deleted": deleted, "paras": list(paras), "effective": ""}

    def para(no, deleted=False, items=()):
        return {"no": no, "text": "x", "items": list(items), "deleted": deleted}

    def item(no, subs=None):
        d = {"no": no, "text": "y"}
        if subs is not None:
            d["subs"] = [{"no": s, "text": "z"} for s in subs]
        return d
    big = 10 ** 30 + 7
    many = [para(i, i % 5 == 0, [item(j * 1000, list(range(0, 40))) for j in range(0, 37)]) for i in range(0, 70)]
    laws = [
        {"id": "ctxonly", "name": "문맥 /-법-/", "kind": "법률", "effective": "20260101", "sha256": "ab" * 32,
         "articles": [art(1000)], "annexes": [], "context": True},
        {"id": "000010", "name": "가법\b\f\x01", "kind": "법률", "effective": 20260101, "sha256": "f" * 64,
         "articles": [art(3000, True), art(1000, paras=many), art(3000, False, [para(1), para(1, True), para(2, True)]),
                      art(big), art(-5), art(2000, True, [para(1)]), art(2000, True, [para(1), para(2)])]
         + [art(5000 + k, k % 3 == 0, [para(1, items=[item(1000)])]) for k in range(80)],
         "annexes": [{"kind": 1, "code": 2000}, {"kind": 2, "code": 0}]},
        {"id": "법-가 1", "name": None, "kind": "", "effective": None, "sha256": "0123", "articles": [], "context": False},
        {"id": "000011", "name": "나법", "kind": "대통령령", "effective": "", "sha256": "e" * 64, "articles": [art(1000)],
         "annexes": [], "context": True},
        {"id": "ctxonly", "name": "본법", "kind": "법률", "effective": "20260101", "sha256": "cd" * 32, "articles": [art(2000)]},
    ]
    refs = []
    for k in range(70):
        r = {"src": "000010", "src_art": 1000 + k, "dst": ["000011", "법-가 1", "ctxonly"][k % 3], "dst_name": "대상 /-",
             "dst_art": 1000, "dst_para": k % 4, "dst_item": 0, "status": "ok" if k % 7 else "fault"}
        if k % 5 == 0:
            r["dst_mok"] = None
        elif k % 5 == 1:
            r["dst_mok"] = 3
        refs.append(r)
    refs.append({"src": "법-가 1", "src_art": big, "dst": "000010", "dst_name": None, "dst_art": big, "dst_para": 0, "dst_item": 0, "status": "ok"})
    kinds = ["danglingArticle", "addendumDangling", "deletedArticle", "danglingPara", "deletedPara", "danglingItem", "danglingMok",
             "danglingAnnex", "duplicateArticle", "somethingElse"]
    faults = []
    for k, kd in enumerate(kinds * 2):
        for para_ in (0, 2):
            for item_ in (0, 3000):
                faults.append({"grade": "A", "kind": kd, "law": "000010", "art": [0, 2001, big][k % 3], "para": 1, "item": 0,
                               "dst": ["000011", "", None][k % 3], "dst_art": 4000, "dst_para": para_, "dst_item": item_,
                               "dst_mok": 2, "annex_kind": 1, "annex_code": 3000, "quote": ["인용 /- \n", None][k % 2],
                               "msg": "메시지 -/"})
    faults += [dict(faults[3]), dict(faults[3])]  # 같은 내용: 이름 꼬리 _2, _3
    faults.append({"grade": "B", "kind": "danglingArticle", "law": "000010", "art": 1000, "dst": "000012", "msg": "m"})
    faults.append({"grade": "A", "kind": "danglingArticle", "law": "ctxonly", "art": 1000, "dst": "000011", "dst_art": 1,
                   "quote": "q", "msg": "m"})
    # 달력에 없는 날짜 (#142): 겹치는 날짜, 차례가 뒤섞인 날짜 → KLawC/Dates.lean
    for y, m, d in ([2023, 2, 30], [1999, 4, 31], [2023, 2, 30], [2000, 2, 30], [2023, 13, 1], [1999, 4, 31], [2023, 2, 29]):
        faults.append({"grade": "M", "kind": "invalidDate", "law": "000010", "law_name": "가법", "art": 1000, "para": 0,
                       "item": 0, "date": [y, m, d], "text": f"{y}년 {m}월 {d}일", "quote": "q", "msg": "m"})
    return laws, refs, faults


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--every", type=int, default=1)
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--bin", default=_ws_bin("klaw-emit"))
    ap.add_argument("--work")
    ap.add_argument("--bench-py", nargs=2)
    ap.add_argument("--synthetic", action="store_true", help="손으로 만든 극단 입력으로 견준다")
    ap.add_argument("--context", action="append", default=[], help="문맥 전용 원문 디렉터리 (DIR@N)")
    ap.add_argument("dirs", nargs="*")
    a = ap.parse_args()
    if a.bench_py:
        d, out = a.bench_py

        class B:
            pass
        b = B()
        t0 = time.perf_counter()
        b.laws, b.refs, b.faults = (load_jsonl(os.path.join(d, f"{n}.jsonl")) for n in ("laws", "refs", "faults"))
        t1 = time.perf_counter()
        mods, dt = run_py(b, out)
        print(f"load {t1 - t0:.2f}s emit {dt:.2f}s mods={len(mods)}")
        return 0
    work = a.work or tempfile.mkdtemp(prefix="kemit-")
    if a.synthetic:
        class B:
            pass
        b = B()
        b.laws, b.refs, b.faults = synthetic()
        files = []
    else:
        files = dump_inputs.collect(a.dirs, a.every, a.limit)
        b = dump_inputs.build_inputs(files, os.path.join(work, "build"), a.jobs, dump_inputs.collect(a.context, a.every, a.limit))
    dump = os.path.join(work, "dump")
    dump_inputs.dump(b, dump)
    print(f"files={len(files)} context={sum(bool(l.get('context')) for l in b.laws)} laws={len(b.laws)} refs={len(b.refs)} faults={len(b.faults)}")
    A, Bd = os.path.join(work, "A"), os.path.join(work, "B")
    for d in (A, Bd):
        shutil.rmtree(d, ignore_errors=True)
    c = Cmp()
    mp, tp = run_py(b, A)
    mr, tr = run_rs(a.bin, dump, Bd, a.jobs)
    print(f"emit: python {tp:.2f}s rust {tr:.2f}s (rust 는 JSONL 읽기 포함)")
    c.check("mods", mp == mr, f"{mp[:5]} vs {mr[:5]}")
    sa, sb = c.trees("새 트리", A, Bd)
    # 2) 무변경 재실행 (교차: A 에 Rust, B 에 파이썬)
    time.sleep(0.05)
    mr2, _ = run_rs(a.bin, dump, A, a.jobs)
    mp2, _ = run_py(b, Bd)
    c.check("재실행 mods", mr2 == mp and mp2 == mp)
    sa2, sb2 = snapshot(A), snapshot(Bd)
    ca, _ = touched(sa, sa2)
    cb, _ = touched(sb, sb2)
    c.check("무변경 재실행: Rust 가 다시 쓴 파일 없음", not ca, sorted(ca)[:5])
    c.check("무변경 재실행: 파이썬이 다시 쓴 파일 없음", not cb, sorted(cb)[:5])
    # 3) 같은 손질 뒤 같은 파일만 다시 쓰고 지우는지
    tamper(A)
    tamper(Bd)
    sa, sb = snapshot(A), snapshot(Bd)
    time.sleep(0.05)
    run_py(b, A)
    run_rs(a.bin, dump, Bd, a.jobs)
    sa2, sb2 = c.trees("손질 뒤 트리", A, Bd)
    ta, tb = touched(sa, sa2), touched(sb, sb2)
    c.check("손질 뒤 다시 쓴 파일과 지운 파일", ta == tb, f"py={ta} rs={tb}")
    print(f"손질 뒤 다시 쓴 파일 {sorted(ta[0])}, 지운 파일 {sorted(ta[1])}")
    # 4) 달력에 없는 날짜가 사라진 입력: 두 도구가 KLawC/Dates.lean 을 같이 지우는지
    nd = sum(f.get("kind") == "invalidDate" for f in b.faults)
    print(f"invalidDate 결함 {nd}개")
    if nd:
        class B2:
            pass
        b2 = B2()
        b2.laws, b2.refs, b2.faults = b.laws, b.refs, [f for f in b.faults if f.get("kind") != "invalidDate"]
        dump2 = os.path.join(work, "dump2")
        dump_inputs.dump(b2, dump2)
        sa, sb = snapshot(A), snapshot(Bd)
        mp3, _ = run_py(b2, A)
        mr3, _ = run_rs(a.bin, dump2, Bd, a.jobs)
        c.check("날짜 없앤 뒤 mods", mp3 == mr3 and "KLawC.Dates" not in mr3, f"{mp3[-3:]} vs {mr3[-3:]}")
        sa2, sb2 = c.trees("날짜 없앤 뒤 트리", A, Bd)
        ta, tb = touched(sa, sa2), touched(sb, sb2)
        c.check("날짜 없앤 뒤 다시 쓴 파일과 지운 파일", ta == tb and "lean/KLawC/Dates.lean" in ta[1], f"py={ta} rs={tb}")
    print(f"cases={c.cases} mismatches={c.mism}")
    if not a.work:
        shutil.rmtree(work, ignore_errors=True)
    return 1 if c.mism else 0


if __name__ == "__main__":
    sys.exit(main())

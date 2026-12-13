#!/usr/bin/env python3
"""파이썬 klawc.emit_penalty_targets 와 Rust `klaw-emit penalty` 를 바이트 단위로 견준다 (#141).

python3 rust/klaw-emit/compare_penalty.py [--jobs N] [--bin PATH] [--work DIR] [--keep] 원문디렉터리[@N]...
python3 rust/klaw-emit/compare_penalty.py --synthetic
  원문을 파이썬 파이프라인(prepare, parse, resolve, check, sem)에 돌리고 klawc.penalty_targets(sem, laws) 의 후보 행을
  얻는다(그 함수는 아직 파이썬). 그 행으로
  1) 새 디렉터리에 파이썬 → A, Rust → B: KLawC/PenaltyTargets.lean 바이트와 반환값(mods)
  2) 무변경 재실행(교차): 다시 쓴 파일이 없는지(mtime·inode)
  3) 같은 손질(내용 바꿈, CRLF) 뒤 같은 파일만 다시 쓰는지
  4) 빈 행: 두 도구 모두 파일을 지우고 [] 를 돌려주는지
--synthetic 은 손으로 만든 행(모르는 양상, 주석 토큰, 큰 조 번호, 가지 조, 빈 양상 목록, 이름 None)을 쓴다.
경우마다 견준 것을 세어 cases=N mismatches=M 을 찍는다. 불일치가 있으면 종료 코드 1.
"""
import argparse, contextlib, hashlib, io, json, os, shutil, subprocess, sys, tempfile, time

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

PRE = ("prepare", "parse", "resolve", "check", "sem")


def snapshot(root):
    out = {}
    for d, _, fs in os.walk(root):
        for f in fs:
            p = os.path.join(d, f)
            st = os.stat(p)
            out[os.path.relpath(p, root)] = (hashlib.sha256(open(p, "rb").read()).hexdigest(), st.st_mtime_ns, st.st_ino)
    return out


def touched(before, after):
    return {k for k in after if k not in before or before[k][1:] != after[k][1:]}, set(before) - set(after)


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
        self.check(what + " 파일 목록", set(sa) == set(sb), f"py={sorted(sa)} rs={sorted(sb)}")
        for k in sorted(set(sa) & set(sb)):
            pa, pb = open(os.path.join(a, k), "rb").read(), open(os.path.join(b, k), "rb").read()
            i = next((i for i, (x, y) in enumerate(zip(pa, pb)) if x != y), min(len(pa), len(pb)))
            self.check(f"{what} {k}", pa == pb, f"바이트 {i}: py={pa[max(0, i - 80):i + 80]!r} rs={pb[max(0, i - 80):i + 80]!r}")
        return sa, sb


def run_py(rows, out):
    return klawc.emit_penalty_targets(rows, out, klawc.write_if_changed)


def run_rs(binp, rows_path, out):
    r = subprocess.run([binp, "penalty", "--rows", rows_path, "--out", out], capture_output=True, text=True)
    if r.returncode != 0:
        raise SystemExit(f"klaw-emit penalty 실패: {r.stderr}")
    return json.loads(r.stdout)


def write_rows(rows, path):
    with open(path, "w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")


def compare(c, binp, rows, work, tag):
    A, B = os.path.join(work, f"A-{tag}"), os.path.join(work, f"B-{tag}")
    for d in (A, B):
        shutil.rmtree(d, ignore_errors=True)
    rp = os.path.join(work, f"rows-{tag}.jsonl")
    write_rows(rows, rp)
    mp, mr = run_py(rows, A), run_rs(binp, rp, B)
    c.check(f"{tag} mods", mp == mr, f"{mp} vs {mr}")
    sa, sb = c.trees(f"{tag} 새 트리", A, B)
    # 무변경 재실행 (교차)
    time.sleep(0.05)
    run_rs(binp, rp, A)
    run_py(rows, B)
    ta, tb = touched(sa, snapshot(A)), touched(sb, snapshot(B))
    c.check(f"{tag} 무변경 재실행", ta == (set(), set()) and tb == (set(), set()), f"rs={ta} py={tb}")
    if rows:
        # 손질: 한쪽은 내용 바꿈, 다른 하나는 CRLF(텍스트 모드로 같은 내용 → 다시 쓰지 않음)
        for mode in ("edit", "crlf"):
            for root in (A, B):
                p = os.path.join(root, "lean", "KLawC", "PenaltyTargets.lean")
                data = open(p, "rb").read()
                data = data + b"-- edited\n" if mode == "edit" else data.replace(b"\n", b"\r\n")
                open(p, "wb").write(data)
                old = os.stat(p).st_mtime_ns - 10_000_000_000
                os.utime(p, ns=(old, old))
            sa, sb = snapshot(A), snapshot(B)
            time.sleep(0.05)
            run_py(rows, A)
            run_rs(binp, rp, B)
            sa2, sb2 = c.trees(f"{tag} 손질({mode}) 뒤", A, B)
            c.check(f"{tag} 손질({mode}) 뒤 다시 쓴 파일", touched(sa, sa2) == touched(sb, sb2),
                    f"py={touched(sa, sa2)} rs={touched(sb, sb2)}")
    # 빈 행: 지우기
    ep = os.path.join(work, "rows-empty.jsonl")
    write_rows([], ep)
    mp, mr = run_py([], A), run_rs(binp, ep, B)
    c.check(f"{tag} 빈 행 mods", mp == mr == [], f"{mp} vs {mr}")
    c.trees(f"{tag} 빈 행 뒤", A, B)


def synthetic():
    base = {"grade": "M", "kind": "penaltyTargetNoDuty", "law": "001", "law_name": "가법 /- 주석 -/", "para": 0, "item": 0,
            "target_art": 3000, "target_para": 0, "target_units": 1, "quote": "q",
            "msg": "벌칙 조문이 인용한 제3조의 IR에 의무·금지 양상이 없다 (양상: DEF)"}
    rows = []
    mods = [["DEF"], ["DEF", "OBL"], ["PROH", "PERM", "NOPOWER", "DELEG"], [], ["X", "APPLY", "obl"], ["PERM"] * 40]
    arts = [1000, 3002, 10 ** 25 + 7, 0, 999]
    for i in range(30):
        r = dict(base)
        r["art"] = arts[i % len(arts)]
        r["target_mods"] = mods[i % len(mods)]
        if i % 7 == 3:
            r["law_name"] = None
        if i % 5 == 4:
            r["msg"] = "끝 -/ 시작 /- \n줄"
        rows.append(r)
    return rows


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--bin", default=_ws_bin("klaw-emit"))
    ap.add_argument("--work")
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--synthetic", action="store_true")
    ap.add_argument("dirs", nargs="*")
    a = ap.parse_args()
    work = a.work or tempfile.mkdtemp(prefix="kpen-")
    os.makedirs(work, exist_ok=True)
    c = Cmp()
    if a.synthetic:
        compare(c, a.bin, synthetic(), work, "syn")
    else:
        files = dump_inputs.collect(a.dirs, 1, 0)
        cli = ["all", "--raw", ",".join(sorted({os.path.dirname(f) for f in files})), "--out", os.path.join(work, "build"),
               "--jobs", str(a.jobs), "--no-lean"]
        b = klawc.Build(klawc.make_parser().parse_args(cli), files=files)
        t0 = time.perf_counter()
        with contextlib.redirect_stdout(io.StringIO()):
            klawc.run_build(b, [s for s in klawc.STAGES if s[0] in PRE])
        rows, st = klawc.penalty_targets(os.path.join(work, "build", "sem"), b.laws)
        print(f"files={len(files)} laws={len(b.laws)} 파이프라인 {time.perf_counter() - t0:.0f}s 후보 {len(rows)} 집계 {st}")
        compare(c, a.bin, rows, work, "pipeline")
    print(f"cases={c.cases} mismatches={c.mism}")
    if not a.work and not a.keep:
        shutil.rmtree(work, ignore_errors=True)
    return 1 if c.mism else 0


if __name__ == "__main__":
    sys.exit(main())

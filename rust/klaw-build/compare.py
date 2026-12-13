"""klaw-build(Rust 구동기)가 `python3 ksem/klawc.py all` 과 같은 출력을 내는지 견준다 (#180).

실행: python3 rust/klaw-build/compare.py [samples] [incremental] [kbuild] [corpus-law] [corpus-ordin] [--jobs N] [--keep DIR]
  samples      tests/samples 견본(tests/test_rust_pipeline.py 와 같은 8개) × (Lean, --no-lean):
               순수 파이썬, 파이썬+KLAW_RUST=all, klaw-build 세 빌드를 scripts/compare_build.py 로 견주고, 로그(Rust·시간 줄을 뺀 것)도 견준다
  incremental  sample_ext 를 복사한 디렉터리로 --incremental 세 번(처음, 바뀐 것 없음 → fast_unchanged 에서 멈춤, 법령 하나를 고침)
  kbuild       견본으로 만든 가짜 스냅샷에 kbuild.py full 을 KLAW_DRIVER=python·rust 로(rust 는 두 번: 증분 무변경)
  corpus-law   스냅샷 law 30번째마다 + admrul 60번째마다 (--detc 없이, --date 스냅샷 날짜)
  corpus-ordin 스냅샷 ordin 300번째마다 + 문맥 law 전체 (corpus-* 는 KLAW_SNAP 에 스냅샷 폴더를 준다)
  knp-full     KLAW_KNP_FULL(전체 빌드 크기의 _knp_cache.pkl)의 사본에 knp-add 로 덧붙인 것이 파이썬 update 와 같은지(파이썬이 통째로 읽으므로 수 GB)
순수 파이썬, KLAW_RUST=all(sem_rec 길), KLAW_RUST=all,sem(klaw-sem 길), klaw-build 를 견준다. 명사구 층은 KLAW_KIWI_LIB 이 있으면
libkiwi(klaw-knp), KLAW_KIWI=0 이면 kiwipiepy 표로 간다.
cases=N mismatches=M 을 찍고, 어긋나면 1 로 끝난다. 빌드마다 프로세스별 최대 RSS(VmHWM)를 0.1초마다 모아
구동 프로세스(뿌리)·가장 큰 프로세스·합과 시간을 적는다.
"""
import contextlib, io, json, os, shutil, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import compare_build

def _default_driver():
    exe = "klaw-build" + (".exe" if os.name == "nt" else "")
    for cand in (
        os.path.join(ROOT, "rust", "target", "release", exe),
        os.path.join(HERE, "target", "release", exe),
    ):
        if os.path.isfile(cand):
            return cand
    return os.path.join(ROOT, "rust", "target", "release", exe)

DRIVER = _default_driver()
SNAP = os.environ.get("KLAW_SNAP", "")  # corpus-* 에 쓰는 스냅샷 폴더(law/, admrul/, ordin/ 아래 body/)
S = os.path.join(ROOT, "tests", "samples")
OFF = {"KLAW_RUST": "", "KLAW_RUST_XML": "", "KLAW_DRIVER": ""}


def _hwm(pid):
    try:
        with open(f"/proc/{pid}/status") as fh:
            for ln in fh:
                if ln.startswith("VmHWM:"):
                    return int(ln.split()[1])
    except OSError:
        pass
    return None


def _children(pid):
    out = []
    try:
        for tid in os.listdir(f"/proc/{pid}/task"):
            with open(f"/proc/{pid}/task/{tid}/children") as fh:
                out += [int(x) for x in fh.read().split()]
    except OSError:
        pass
    return out


def _name(pid):
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as fh:
            parts = [x.decode(errors="replace") for x in fh.read().split(b"\0") if x]
        if not parts:
            return "?"
        exe = os.path.basename(parts[0])
        if exe.startswith("python") and len(parts) > 1:
            return exe + " " + " ".join(os.path.basename(x) for x in parts[1:3])
        return exe + (" " + parts[1] if len(parts) > 1 else "")
    except OSError:
        return "?"


def measured(cmd, env):
    """cmd 를 돌리며 프로세스 나무의 최대 RSS 를 모은다. (stdout, stderr, rc, 초, {뿌리, 최대, 합, 이름별})"""
    t0 = time.time()
    with tempfile.TemporaryFile() as fo, tempfile.TemporaryFile() as fe:
        pr = subprocess.Popen(cmd, env=env, stdout=fo, stderr=fe)
        peaks, names = {}, {}
        while pr.poll() is None:
            todo, seen = [pr.pid], set()
            while todo:
                q = todo.pop()
                if q in seen:
                    continue
                seen.add(q)
                h = _hwm(q)
                if h is not None:
                    peaks[q] = max(peaks.get(q, 0), h)
                    names[q] = _name(q)  # exec 전후로 이름이 바뀌므로 마지막에 본 이름
                todo += _children(q)
            time.sleep(0.1)
        dt = time.time() - t0
        fo.seek(0); fe.seek(0)
        out, err = fo.read().decode(), fe.read().decode()
    by = {}
    for q, h in peaks.items():
        n = names.get(q, "?")
        by[n] = max(by.get(n, 0), h)
    st = {"root_mb": peaks.get(pr.pid, 0) // 1024, "max_mb": max(peaks.values(), default=0) // 1024,
          "sum_mb": sum(peaks.values()) // 1024, "procs": len(peaks),
          "top": sorted(((v // 1024, k) for k, v in by.items()), reverse=True)[:6]}
    return out, err, pr.returncode, dt, st


def build(kind, args, out, jobs):
    env = {**os.environ, **OFF}
    if kind == "py":
        cmd = [sys.executable, os.path.join(ROOT, "ksem", "klawc.py"), "all"]
    elif kind == "pyrs":
        cmd = [sys.executable, os.path.join(ROOT, "ksem", "klawc.py"), "all"]
        env["KLAW_RUST"] = "all"
    elif kind == "pysem":  # 문장층 전체를 klaw-sem 으로(구동기와 같은 길)
        cmd = [sys.executable, os.path.join(ROOT, "ksem", "klawc.py"), "all"]
        env["KLAW_RUST"] = "all,sem"
    else:
        cmd = [DRIVER, "all", "--python", sys.executable]
    cmd += list(args) + ["--out", out, "--jobs", str(jobs)]
    o, e, rc, dt, st = measured(cmd, env)
    if rc != 0:
        raise SystemExit(f"{kind} 빌드 실패 rc={rc}: {' '.join(cmd)}\n{e[-3000:]}")
    return o, dt, st


def strip_log(s, out):
    return [ln.replace(out, "OUT") for ln in s.splitlines() if "Rust" not in ln and "초)" not in ln]


def same_dirs(a, b):
    with contextlib.redirect_stdout(io.StringIO()) as log:
        rc = compare_build.main(a, b)
    return rc == 0, log.getvalue()


class Tally:
    def __init__(self):
        self.cases = self.bad = 0
        self.rows = []

    def check(self, tag, ok, detail=""):
        self.cases += 1
        if not ok:
            self.bad += 1
            print(f"  MISMATCH {tag}\n{detail[-3000:]}")
        else:
            print(f"  ok {tag}")


def triple(T, tag, args, tmp, jobs, kinds=("py", "pyrs", "pysem", "rs")):
    outs, logs = {}, {}
    for k in kinds:
        o = os.path.join(tmp, f"{k}-{tag}")
        logs[k], dt, st = build(k, args, o, jobs)
        outs[k] = o
        T.rows.append((tag, k, dt, st))
        print(f"  {tag} {k}: {dt:.1f} s, 뿌리 {st['root_mb']} MB, 최대 {st['max_mb']} MB, 합 {st['sum_mb']} MB ({st['procs']} 프로세스)")
    for ref in [k for k in kinds if k != "rs"]:
        ok, d = same_dirs(outs[ref], outs["rs"])
        T.check(f"{tag} {ref}=rs", ok, d)
    if "py" in kinds:
        a, b = strip_log(logs["py"], outs["py"]), strip_log(logs["rs"], outs["rs"])
        T.check(f"{tag} log", a == b, "\n".join(f"py: {x}\nrs: {y}" for x, y in zip(a + ["<끝>"] * 3, b + ["<끝>"] * 3) if x != y)[:3000])
    return outs, logs


def samples(T, tmp, jobs):
    cases = [(s, ["--raw", os.path.join(S, s)]) for s in ("sample", "sample_ext", "sample_checks", "sample_tax", "equiv", "sample_admrul", "amend")]
    cases.append(("sample_detc", ["--raw", os.path.join(S, "sample"), "--detc", os.path.join(S, "sample_detc"), "--date", "20261209"]))
    for name, args in cases:
        for extra in ([], ["--no-lean"]):
            triple(T, name + ("-nolean" if extra else ""), args + extra, tmp, jobs)
    # 해석 실패(깨진 XML → 파이썬으로 다시 읽어 오류 문구), 같은 법령ID 중복, --part
    edge = os.path.join(tmp, "edge-raw")
    shutil.copytree(os.path.join(S, "sample_ext"), edge)
    first = sorted(x for x in os.listdir(edge) if x.endswith(".xml"))[0]
    shutil.copy(os.path.join(edge, first), os.path.join(edge, "zz_dup.xml"))
    with open(os.path.join(edge, "broken.xml"), "w", encoding="utf-8") as fo:
        fo.write("<법령><조문>깨짐</법령>\n")
    triple(T, "edge", ["--raw", edge], tmp, jobs)
    triple(T, "part", ["--raw", os.path.join(S, "sample_tax"), "--part", "0/2", "--no-lean"], tmp, jobs)
    # 캐시가 있는 OUT 에 다시(파싱 캐시·sem 캐시 재사용), 그리고 서로의 OUT 을 이어 쓰기
    args = cases[1][1]
    for k in ("py", "rs"):
        build(k, args, os.path.join(tmp, f"{k}-sample_ext"), jobs)
    T.check("sample_ext 두 번째 py=rs", *same_dirs(os.path.join(tmp, "py-sample_ext"), os.path.join(tmp, "rs-sample_ext")))
    for k in ("py", "rs"):  # 옛 단일 레코드 캐시(_rec_cache.pkl)는 어느 쪽이든 지운다(#186)
        with open(os.path.join(tmp, f"{k}-sample_ext", "sem", "_rec_cache.pkl"), "wb") as fo:
            fo.write(b"old")
    build("py", args, os.path.join(tmp, "rs-sample_ext"), jobs)   # Rust 가 만든 캐시를 파이썬이
    build("rs", args, os.path.join(tmp, "py-sample_ext"), jobs)   # 파이썬이 만든 캐시를 Rust 가
    T.check("sample_ext 서로 이어 쓰기", *same_dirs(os.path.join(tmp, "py-sample_ext"), os.path.join(tmp, "rs-sample_ext")))
    # 같은 파일이 문맥으로도 쓰일 때(뼈대를 캐시의 전체 AST 에서 만드는 길): 파이썬으로 전체를 캐시한 OUT 에 문맥으로 다시
    for k in ("py", "rs"):
        o = os.path.join(tmp, f"{k}-ctxswap")
        build("py", ["--raw", os.path.join(S, "sample")], o, jobs)
        build(k, ["--raw", os.path.join(S, "sample_ext"), "--context", os.path.join(S, "sample")], o, jobs)
    T.check("ctxswap py=rs", *same_dirs(os.path.join(tmp, "py-ctxswap"), os.path.join(tmp, "rs-ctxswap")))


def incremental(T, tmp, jobs):
    raw = os.path.join(tmp, "inc-raw")
    shutil.copytree(os.path.join(S, "sample_ext"), raw)
    args = ["--raw", raw, "--incremental"]
    logs = {}
    for step in ("first", "same", "changed"):
        if step == "changed":
            f = sorted(x for x in os.listdir(raw) if x.endswith(".xml"))[0]
            fp = os.path.join(raw, f)
            txt = open(fp, encoding="utf-8").read()
            i = txt.find("</조문내용>")
            assert i > 0, f
            open(fp, "w", encoding="utf-8").write(txt[:i] + " 다만, 고친 문장이다." + txt[i:])
        for k in ("py", "rs"):
            o = os.path.join(tmp, f"inc-{k}")
            logs[k], dt, st = build(k, args, o, jobs)
            stages = json.load(open(os.path.join(o, "build_stages.json")))
            print(f"  inc {step} {k}: {dt:.1f} s stopped_at={stages['stopped_at']}")
            logs[k + "_stop"] = stages["stopped_at"]
        T.check(f"incremental {step} stop", logs["py_stop"] == logs["rs_stop"] and (step != "same" or logs["rs_stop"] == "fast_unchanged"),
                f"{logs['py_stop']} {logs['rs_stop']}")
        T.check(f"incremental {step} log", strip_log(logs["py"], os.path.join(tmp, "inc-py")) == strip_log(logs["rs"], os.path.join(tmp, "inc-rs")),
                logs["py"] + "\n----\n" + logs["rs"])
        T.check(f"incremental {step} py=rs", *same_dirs(os.path.join(tmp, "inc-py"), os.path.join(tmp, "inc-rs")))


def kbuild_full(T, tmp, jobs):
    """kbuild.py full 이 KLAW_DRIVER=rust 로 klaw-build 를 부르고, python 과 같은 출력을 내는가(두 번째는 증분 무변경)."""
    snap = os.path.join(tmp, "kb-snap-2026-12-09")
    for kind, src in (("law", "sample"), ("admrul", "sample_admrul"), ("ordin", "sample_tax")):
        os.makedirs(os.path.join(snap, kind, "body"))
        for f in sorted(os.listdir(os.path.join(S, src))):
            if f.endswith(".xml"):
                shutil.copy(os.path.join(S, src, f), os.path.join(snap, kind, "body", f))
    outs = {}
    def kb(drv):
        o = os.path.join(tmp, "kb-" + drv)
        r = subprocess.run([sys.executable, os.path.join(ROOT, "ksem", "kbuild.py"), "full", "--snap", snap, "--out", o, "--jobs", str(jobs)],
                           env={**os.environ, **OFF, "KLAW_DRIVER": drv}, capture_output=True, text=True)
        if r.returncode != 0:
            raise SystemExit(f"kbuild {drv} 실패: {r.stderr[-3000:]}")
        st = json.load(open(os.path.join(o, "build_status.json")))
        cmds = [s["cmd"][0] for s in st["steps"] if s["name"] in ("law+admrul", "ordin")]
        T.check(f"kbuild {drv} 구동기", all((c == DRIVER) == (drv == "rust") for c in cmds) and len(cmds) == 2, str(cmds))
        outs[drv] = o
    kb("python")
    kb("rust")
    for sub in ("law", "ordin"):
        T.check(f"kbuild full {sub} python=rust", *same_dirs(os.path.join(outs["python"], sub), os.path.join(outs["rust"], sub)))
    kb("rust")
    st = json.load(open(os.path.join(outs["rust"], "law", "build_stages.json")))
    T.check("kbuild rust 두 번째 fast_unchanged", st["stopped_at"] == "fast_unchanged", str(st))
    # kbuild.py slice 도 KLAW_DRIVER=rust 로 klaw-build 를 부르고 python 과 같은 출력을 내는가
    sl_outs = {}
    for drv in ("python", "rust"):
        so = os.path.join(tmp, "kb-slice-" + drv)
        r = subprocess.run([sys.executable, os.path.join(ROOT, "ksem", "kbuild.py"), "slice",
                            "--base", os.path.join(outs[drv], "law"), "--target", "정보공개시험법 시행령",
                            "--out", so, "--jobs", str(jobs)],
                           env={**os.environ, **OFF, "KLAW_DRIVER": drv}, capture_output=True, text=True)
        if r.returncode != 0:
            raise SystemExit(f"kbuild slice {drv} 실패: {r.stderr[-3000:]}")
        sst = json.load(open(os.path.join(so, "build_status.json")))
        scmd = [s["cmd"][0] for s in sst["steps"] if s["name"] == "slice"]
        T.check(f"kbuild slice {drv} 구동기", len(scmd) == 1 and ((scmd[0] == DRIVER) == (drv == "rust")), str(scmd))
        sl_outs[drv] = so
    # slice 는 매 실행마다 OUT 아래 stage-<임시> 디렉터리를 만들어 state.json 의 원문 경로만 다르므로 그 경로만 맞춰 견준다
    import re as _re
    for drv in ("python", "rust"):
        sp = os.path.join(sl_outs[drv], "build", "state.json")
        s = open(sp, encoding="utf-8").read()
        s = _re.sub(r"[^\"']*stage-[^/\"'\\]+", "STAGE", s)
        open(sp, "w", encoding="utf-8", newline="\n").write(s)
    T.check("kbuild slice python=rust", *same_dirs(os.path.join(sl_outs["python"], "build"), os.path.join(sl_outs["rust"], "build")))


def _linkdir(d, files):
    os.makedirs(d, exist_ok=True)
    for f in files:
        os.symlink(f, os.path.join(d, os.path.basename(f)))
    return d


def corpus_law(T, tmp, jobs):
    law = sorted(os.path.join(SNAP, "law", "body", f) for f in os.listdir(os.path.join(SNAP, "law", "body")) if f.endswith(".xml"))[::30]
    adm = sorted(os.path.join(SNAP, "admrul", "body", f) for f in os.listdir(os.path.join(SNAP, "admrul", "body")) if f.endswith(".xml"))[::60]
    d = os.path.join(tmp, "snap-2026-12-09")
    raw = [_linkdir(os.path.join(d, "law"), law), _linkdir(os.path.join(d, "admrul"), adm)]
    print(f"  corpus-law: law {len(law)} + admrul {len(adm)}")
    for extra in (["--no-lean"], []):
        triple(T, "corpus-law" + ("-nolean" if extra else ""), ["--raw", ",".join(raw), "--date", "20261209"] + extra, tmp, jobs)


def corpus_ordin(T, tmp, jobs):
    ordin = sorted(os.path.join(SNAP, "ordin", "body", f) for f in os.listdir(os.path.join(SNAP, "ordin", "body")) if f.endswith(".xml"))[::300]
    raw = _linkdir(os.path.join(tmp, "snap-ordin", "ordin"), ordin)
    print(f"  corpus-ordin: ordin {len(ordin)} + 문맥 law 전체")
    triple(T, "corpus-ordin-nolean", ["--raw", raw, "--context", os.path.join(SNAP, "law", "body"), "--date", "20261209", "--no-lean"], tmp, jobs)


_DIGEST = r"""
import pickle, json, sys, hashlib
p, tpl = sys.argv[1], (sys.argv[2] if len(sys.argv) > 2 else None)
ver, d = pickle.load(open(p, "rb"))
if tpl:  # ksemcheck._knp_templates 와 같은 거르기
    new = {}
    for ln in open(tpl, encoding="utf-8"):
        r = json.loads(ln); k = tuple(r["key"])
        if k not in d and k not in new:
            new[k] = r["res"]
    d.update(new)
h = hashlib.sha256()
for k in sorted(d, key=repr):
    h.update(repr(k).encode()); h.update(repr(d[k]).encode())
print(repr(ver), len(d), h.hexdigest())
"""


_MAKE_TPL = r"""
import pickle, json, sys, random
ver, d = pickle.load(open(sys.argv[1], "rb"))
random.seed(1)
with open(sys.argv[2], "w", encoding="utf-8") as f:
    for k in random.sample(list(d), 500):
        nk = (k[0] + " 새",) + tuple(k[1:])
        for key, res in ((k, d[k]), (nk, d[k]), (nk, {"ok": False})):
            f.write(json.dumps({"text": "", "key": list(key), "res": res}, ensure_ascii=False) + "\n")
print(json.dumps(list(ver)))
"""


def knp_full(T, tmp, jobs):
    """KLAW_KNP_FULL(전체 빌드의 _knp_cache.pkl)의 사본에 klaw-build knp-add 로 템플릿을 덧붙이고, 파이썬이 통째로 읽어
    _knp_templates·update 한 것과 내용(정렬한 repr 의 sha256)이 같은지 본다. 원본은 고치지 않는다."""
    src = os.environ.get("KLAW_KNP_FULL", "")
    if not src:
        raise SystemExit("knp-full 에는 KLAW_KNP_FULL 이 필요합니다")
    cp, tpl = os.path.join(tmp, "knp_full.pkl"), os.path.join(tmp, "knp_tpl.jsonl")
    shutil.copy(src, cp)
    # 템플릿 줄 만들기(통째로 읽으므로 따로 프로세스): 있는 열쇠(건너뜀), 새 열쇠, 같은 새 열쇠 다시(앞 것이 남음)
    ver = json.loads(subprocess.run([sys.executable, "-c", _MAKE_TPL, cp, tpl], capture_output=True, text=True, check=True).stdout)
    ref = subprocess.run([sys.executable, "-c", _DIGEST, cp, tpl], capture_output=True, text=True, check=True).stdout
    o, e, rc, dt, st = measured([DRIVER, "knp-add", cp, tpl, ver[0], ver[1]], os.environ.copy())
    print(f"  knp-add: {dt:.1f} s, {st['max_mb']} MB, {o.strip()}")
    got = subprocess.run([sys.executable, "-c", _DIGEST, cp], capture_output=True, text=True, check=True).stdout
    T.check("knp-full 덧붙이기 = 파이썬 update", rc == 0 and ref == got, f"{ref}\n{got}\n{e}")


def main():
    argv = sys.argv[1:]
    jobs = int(argv[argv.index("--jobs") + 1]) if "--jobs" in argv else 2
    keep = argv[argv.index("--keep") + 1] if "--keep" in argv else None
    what = [x for x in argv if x in ("samples", "incremental", "kbuild", "corpus-law", "corpus-ordin", "knp-full")] or ["samples", "incremental", "kbuild"]
    if any(w.startswith("corpus") for w in what) and not SNAP:
        raise SystemExit("corpus-* 에는 KLAW_SNAP(스냅샷 폴더)이 필요합니다")
    tmp = keep or tempfile.mkdtemp(prefix="kbuild-cmp-")
    os.makedirs(tmp, exist_ok=True)
    T = Tally()
    try:
        for w in what:
            print(f"== {w}")
            {"samples": samples, "incremental": incremental, "kbuild": kbuild_full, "corpus-law": corpus_law, "corpus-ordin": corpus_ordin,
             "knp-full": knp_full}[w](T, tmp, jobs)
    finally:
        if not keep:
            shutil.rmtree(tmp, ignore_errors=True)
    for tag, k, dt, st in T.rows:
        if tag.startswith("corpus"):
            print(f"RSS {tag} {k}: {dt:.1f} s root {st['root_mb']} MB max {st['max_mb']} MB sum {st['sum_mb']} MB top {st['top']}")
    print(f"cases={T.cases} mismatches={T.bad}")
    sys.exit(1 if T.bad else 0)


if __name__ == "__main__":
    main()

"""같은 출력에 다시 빌드할 때 옛 결과를 다시 쓰지 않는다(#300). 실행: python3 -I tests/test_incremental_stale.py

1. 원문이 같아도 파서가 법령 AST 를 다르게 내면 문장층 캐시(sem/*.jsonl, _rec)를 다시 쓰지 않는다.
2. 증분 판(_PIPELINE_VER)은 ksem/ 의 모든 소스(kcase·ktrty 포함)를 본다.
3. 파스 캐시는 이번 원문에 없는 판을 지운다.
4. 깨진 state.json 은 증분 빌드를 죽이지 않는다.
"""
import contextlib, copy, io, os, pickle, shutil, subprocess, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
KSEM = os.path.join(HERE, "..", "ksem")
sys.path.insert(0, KSEM)
import klawc, ksemcheck

SAMPLE = os.path.join(HERE, "samples", "sample")
KLAWC = os.path.join(KSEM, "klawc.py")

def build(src, out, *extra):
    r = subprocess.run([sys.executable, "-I", KLAWC, "all", "--raw", src, "--out", out, "--no-lean", "--jobs", "1", *extra],
                       capture_output=True, text=True)
    assert r.returncode == 0, r.stdout[-1500:] + r.stderr[-1500:]
    return r.stdout

def laws_of(src):
    out = []
    for f in sorted(os.listdir(src)):
        if f.endswith(".xml"):
            l = klawc.parse_law_xml(os.path.join(src, f))
            if l and l.get("id"):
                out.append(l)
    return out

def run_sem(laws, out):
    os.makedirs(out, exist_ok=True)
    with contextlib.redirect_stdout(io.StringIO()):
        total, errs, cached, _ = ksemcheck.run_sem(laws, out, jobs=1)
    assert not errs, errs
    return ksemcheck.coverage(total, errs)

tmp = tempfile.mkdtemp(prefix="kstale-")
try:
    # 1) 파서가 마지막 조를 버린 꼴: 원문 해시(sha256)는 같고 AST 만 다르다
    laws = laws_of(SAMPLE)
    big = max(laws, key=lambda l: len(l["articles"]))
    assert len(big["articles"]) >= 2
    same = os.path.join(tmp, "s1")
    run_sem(copy.deepcopy(laws), same)
    cut = copy.deepcopy(laws)
    for l in cut:
        if l["id"] == big["id"]:
            l["articles"] = l["articles"][:-1]
    again = run_sem(copy.deepcopy(cut), same)
    fresh = run_sem(copy.deepcopy(cut), os.path.join(tmp, "s2"))
    assert again["units"] == fresh["units"], (again["units"], fresh["units"])
    assert ksemcheck.law_input_sig(laws[0]) == ksemcheck.law_input_sig(copy.deepcopy(laws[0]))
    assert ksemcheck.law_input_sig({**laws[0], "file": "x.xml"}) == ksemcheck.law_input_sig(laws[0])

    # 2) kcase.py·ktrty.py 만 바꿔도 _PIPELINE_VER 이 바뀐다
    kd = os.path.join(tmp, "repo", "ksem"); shutil.copytree(KSEM, kd, ignore=shutil.ignore_patterns("__pycache__", "*.so"))
    os.symlink(os.path.abspath(os.path.join(HERE, "..", "lean")), os.path.join(tmp, "repo", "lean"))  # kernel_tree 가 읽는다
    ver = lambda: subprocess.run([sys.executable, "-I", "-c", f"import sys; sys.path.insert(0, {kd!r}); import klawc; print(klawc._PIPELINE_VER)"],
                                 capture_output=True, text=True, check=True).stdout.strip()
    v0 = ver()
    for fn in ("kcase.py", "ktrty.py"):
        with open(os.path.join(kd, fn), "a", encoding="utf-8") as f:
            f.write("\n# test\n")
        v1 = ver()
        assert v1 != v0, fn
        v0 = v1

    # 3) 파스 캐시는 지금 원문의 판만 남긴다
    src = os.path.join(tmp, "src"); shutil.copytree(SAMPLE, src)
    n_xml = len([f for f in os.listdir(src) if f.endswith(".xml")])
    o = os.path.join(tmp, "o")
    build(src, o)
    g = os.path.join(src, sorted(f for f in os.listdir(src) if f.endswith(".xml"))[0])
    for i in range(3):
        with open(g, "a", encoding="utf-8") as f:
            f.write(f"\n<!-- {i} -->\n")
        build(src, o)
    pc = os.path.join(o, "_parse_cache.pkl")
    with open(pc, "rb") as f:
        _, data = pickle.load(f)
    assert len(data) <= n_xml, (len(data), n_xml)

    # 4) 반쪽 state.json 뒤에도 증분 빌드가 끝난다
    build(src, o, "--incremental")
    st = os.path.join(o, "state.json")
    with open(st, "r+b") as f:
        f.truncate(max(1, os.path.getsize(st) // 2))
    log = build(src, o, "--incremental")
    assert "state.json 을 읽지 못해" in log, log[-800:]
    build(src, o, "--incremental")  # 다시 쓴 state.json 은 온전하다
    print("ok", again["units"], fresh["units"])
finally:
    shutil.rmtree(tmp, ignore_errors=True)

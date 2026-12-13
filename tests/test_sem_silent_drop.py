"""문장층 결과가 조용히 빠지지 않는다(#299). 실행: python3 -I tests/test_sem_silent_drop.py

- 기준일 뒤 시행 조가 있는 법령(volatile)도 sem/<id>.jsonl 을 써서, 그 파일을 읽는 벌칙 대상 검사에서 빠지지 않는다.
- 같은 출력에 다른 기준일로 먼저 쓴 결과를 기준일을 준 실행이 다시 쓰지 않는다(시행 전 조가 섞이지 않는다).
- 법령 하나의 문장층 실패는 klawc 를 0 이 아닌 코드로 끝내고 state.json 을 남기지 않는다.
"""
import contextlib, io, json, os, re, shutil, subprocess, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ksem"))
import klawc, ksem

SAMPLE = os.path.join(HERE, "samples", "sample")
LAW_G = os.path.join(SAMPLE, "law_G.xml")
assert os.path.exists(LAW_G)

KLAWC = os.path.join(HERE, "..", "ksem", "klawc.py")

def build(src, out, *extra):
    # 따로 띄운다: 한 프로세스에서 거듭 빌드하면 파싱 결과에 붙인 future 표시가 다음 빌드로 새어 실제 실행과 달라진다
    r = subprocess.run([sys.executable, "-I", KLAWC, "all", "--raw", src, "--out", out, "--no-lean", "--jobs", "1", *extra],
                       capture_output=True, text=True)
    assert r.returncode == 0, r.stderr[-2000:]
    return r, r.stdout

def penalty_line(log):
    m = re.search(r"^\[7 penalty\].*$", log, re.M)
    assert m, log[-2000:]
    return m.group(0)

tmp = tempfile.mkdtemp(prefix="ksemdrop-")
try:
    src = os.path.join(tmp, "src"); shutil.copytree(SAMPLE, src)
    _, base_log = build(src, os.path.join(tmp, "o0"), "--date", "20260101")
    base_pen = penalty_line(base_log)
    out_nodate = os.path.join(tmp, "o0n"); build(src, out_nodate)
    gid = klawc.parse_law_xml(LAW_G)["id"]
    assert os.path.exists(os.path.join(out_nodate, "sem", f"{gid}.jsonl")), gid

    g = os.path.join(src, "law_G.xml")
    x = open(g, encoding="utf-8").read()
    tag = "<조문번호>3</조문번호><조문여부>조문</조문여부>"
    assert x.count(tag) == 1
    open(g, "w", encoding="utf-8").write(x.replace(tag, tag + "<조문시행일자>20270101</조문시행일자>"))

    # 1) 새 출력: volatile 법령도 sem 파일이 있고, 그 파일에는 시행 전 조(제3조)가 없다
    o1 = os.path.join(tmp, "o1")
    _, log1 = build(src, o1, "--date", "20260101")
    p1 = os.path.join(o1, "sem", f"{gid}.jsonl")
    assert os.path.exists(p1), "volatile 법령의 sem 파일이 없다"
    meta = json.loads(open(p1, encoding="utf-8").readline())
    assert meta.get("volatile") is True, meta
    assert '"art": 3000' not in open(p1, encoding="utf-8").read().replace('"art":3000', '"art": 3000')
    pen1 = penalty_line(log1)
    assert pen1 != "", pen1

    # 2) 같은 출력에 시행 뒤 기준일로 먼저 빌드한 뒤 시행 전 기준일을 주면, 옛 파일(제3조 포함)을 그대로 쓰지 않는다
    o2 = os.path.join(tmp, "o2")
    build(src, o2, "--date", "20280101")
    assert '"art": 3000' in open(os.path.join(o2, "sem", f"{gid}.jsonl"), encoding="utf-8").read().replace('"art":3000', '"art": 3000')
    _, log2 = build(src, o2, "--date", "20260101")
    t2 = open(os.path.join(o2, "sem", f"{gid}.jsonl"), encoding="utf-8").read().replace('"art":3000', '"art": 3000')
    assert '"art": 3000' not in t2, "다른 기준일에 쓴 옛 sem 파일을 다시 썼다"
    assert penalty_line(log2) == pen1, (penalty_line(log2), pen1)

    # 3) volatile 로 쓴 파일은 다른 기준일의 다음 실행이 캐시로 쓰지 않는다
    build(src, o2, "--date", "20280101")
    assert '"art": 3000' in open(os.path.join(o2, "sem", f"{gid}.jsonl"), encoding="utf-8").read().replace('"art":3000', '"art": 3000')

    # 4) 문장층 실패: 끝까지 돌되 0 이 아닌 코드로 끝나고 state.json 을 남기지 않는다
    # (파이썬 인프로세스 몽키패치로 예외를 주입하므로 KLAW_RUST="" 로 파이썬 경로를 밟는다)
    o3 = os.path.join(tmp, "o3")
    orig = ksem.analyze_text
    prev_rust = os.environ.get("KLAW_RUST")
    os.environ["KLAW_RUST"] = ""
    def boom(t, *a, **k):
        if "신고하여야" in t:
            raise MemoryError("TEST")
        return orig(t, *a, **k)
    ksem.analyze_text = boom
    try:
        code = None
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as err:
            try:
                klawc.main(["all", "--raw", SAMPLE, "--out", o3, "--no-lean", "--jobs", "1", "--incremental"])
            except SystemExit as e:
                code = e.code
    finally:
        ksem.analyze_text = orig
        if prev_rust is None:
            os.environ.pop("KLAW_RUST", None)
        else:
            os.environ["KLAW_RUST"] = prev_rust
    cov = json.load(open(os.path.join(o3, "coverage.json"), encoding="utf-8"))
    assert cov["law_errors"], "재현 입력이 실패를 만들지 못함"
    assert code == 3, code
    assert "실패한 법령" in err.getvalue()
    assert not os.path.exists(os.path.join(o3, "state.json"))
    print("ok", base_pen, "|", pen1)
finally:
    shutil.rmtree(tmp, ignore_errors=True)

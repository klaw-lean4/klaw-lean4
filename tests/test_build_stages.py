"""빌드 단계 분리(#82) 시험. 실행: python3 -I tests/test_build_stages.py

- 단계 순서가 정해져 있고, 증분 무변경이면 fast_unchanged 에서 멈춘다.
- 파일 목록을 직접 넘긴 Build 가 디렉터리를 훑은 Build 와 같은 결과를 낸다(부분 빌드가 기댈 성질).
- 단계 하나만 골라 돌릴 수 있다(앞 단계 산출물을 Build 에 채운 뒤).
"""
import contextlib, glob, io, json, os, shutil, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ksem"))
sys.path.insert(0, os.path.join(HERE, "..", "scripts"))
import klawc, compare_build

SAMPLE = os.path.join(HERE, "samples", "sample")
# 견본을 더해도 깨지지 않게 기대 법령 수는 견본 XML 수로 센다 (#195)
N_SAMPLE = len(glob.glob(os.path.join(SAMPLE, "*.xml")))
assert N_SAMPLE > 0
names = [n for n, _ in klawc.STAGES]
assert names == ["prepare", "fast_unchanged", "parse", "resolve", "incremental", "check", "emit",
                 "tables", "sem", "norm_checks", "shards", "state"], names
# state 는 마지막: 중간에 실패한 빌드가 state.json 을 남겨 다음 증분이 "변경 없음"으로 건너뛰지 않게
assert names[-1] == "state"

def quiet(fn, *a):
    with contextlib.redirect_stdout(io.StringIO()) as s:
        r = fn(*a)
    return r, s.getvalue()

tmp = tempfile.mkdtemp(prefix="kstages-")
try:
    src = os.path.join(tmp, "src"); os.makedirs(src)
    for f in glob.glob(os.path.join(SAMPLE, "*.xml")):
        shutil.copy(f, src)
    out = os.path.join(tmp, "out")
    args = ["all", "--raw", src, "--out", out, "--incremental", "--no-lean"]

    b = klawc.Build(klawc.make_parser().parse_args(args))
    stopped, log = quiet(klawc.run_build, b)
    assert stopped is None, stopped
    st = json.load(open(os.path.join(out, "build_stages.json"), encoding="utf-8"))
    assert [s["name"] for s in st["stages"]] == names and st["completed"] and st["stopped_at"] is None
    assert f"[1 parse] {N_SAMPLE}개 법령" in log, log

    # 무변경: 원문 해시만 보고 멈춘다
    b2 = klawc.Build(klawc.make_parser().parse_args(args))
    stopped, log = quiet(klawc.run_build, b2)
    assert stopped == "fast_unchanged", stopped
    assert "변경 없음" in log and b2.laws == []
    st = json.load(open(os.path.join(out, "build_stages.json"), encoding="utf-8"))
    assert st["stopped_at"] == "fast_unchanged" and st["completed"]

    # 파일 목록을 직접 넘겨도 같은 출력 (부분 빌드가 심볼릭 링크 없이 쓸 길)
    out_a, out_b = os.path.join(tmp, "A"), os.path.join(tmp, "B")
    files = sorted(glob.glob(os.path.join(src, "*.xml")))
    quiet(klawc.run_build, klawc.Build(klawc.make_parser().parse_args(["all", "--raw", src, "--out", out_a, "--no-lean"])))
    quiet(klawc.run_build, klawc.Build(klawc.make_parser().parse_args(["all", "--raw", src, "--out", out_b, "--no-lean"]), files=files))
    r, cmp_log = quiet(compare_build.main, out_a, out_b)
    assert r == 0, cmp_log

    # 단계 골라 돌리기: parse·resolve 만
    b3 = klawc.Build(klawc.make_parser().parse_args(["all", "--raw", src, "--out", os.path.join(tmp, "C"), "--no-lean"]))
    stopped, _ = quiet(klawc.run_build, b3, [s for s in klawc.STAGES if s[0] in ("prepare", "parse", "resolve")])
    assert stopped is None and len(b3.laws) == N_SAMPLE and b3.refs is not None and b3.faults is None
    assert not os.path.exists(os.path.join(tmp, "C", "state.json"))
    # sem 없이 norm_checks 를 고르면 AttributeError 가 아니라 이유를 밝힌 오류로 멈춘다 (#83 리뷰)
    try:
        quiet(klawc.run_build, b3, [s for s in klawc.STAGES if s[0] in ("check", "norm_checks")])
        raise AssertionError("norm_checks 가 sem 없이 돌았다")
    except RuntimeError as e:
        assert "sem" in str(e)
    # compare_build 는 문장층 IR(sem/*.jsonl)도 견준다: 한 줄을 바꾸면 DIFFERENT (#83 리뷰)
    semf = sorted(glob.glob(os.path.join(out_a, "sem", "*.jsonl")))[0]
    with open(semf, encoding="utf-8") as fh:
        lines = fh.readlines()
    with open(semf, "w", encoding="utf-8") as fh:
        fh.writelines(lines[:-1])
    r, cmp_log = quiet(compare_build.main, out_a, out_b)
    assert r == 1 and "sem" in cmp_log, cmp_log
finally:
    shutil.rmtree(tmp)
print("ok")

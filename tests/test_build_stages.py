"""빌드 단계 분리(#82) 시험. 실행: python3 -I tests/test_build_stages.py

- 단계 순서가 정해져 있고, 증분 무변경이면 fast_unchanged 에서 멈춘다.
- 파일 목록을 직접 넘긴 Build 가 디렉터리를 훑은 Build 와 같은 결과를 낸다(부분 빌드가 기댈 성질).
- 단계 하나만 골라 돌릴 수 있다(앞 단계 산출물을 Build 에 채운 뒤).
- build_stages.json 은 단계마다 다시 써서, SIGKILL(OOM)로 죽어도 끝난 단계와 죽은 단계가 남는다 (#180).
- kmem.Pool 은 fork 전에 gc.freeze 하고 닫을 때 unfreeze 한다 (#180).
"""
import contextlib, glob, io, json, os, shutil, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ksem"))
sys.path.insert(0, os.path.join(HERE, "..", "scripts"))
import klawc, compare_build, kmem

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
    N = len(glob.glob(os.path.join(src, "*.xml")))  # 견본 수는 세어서 쓴다 (#195: 견본을 더하면 깨졌다)
    args = ["all", "--raw", src, "--out", out, "--incremental", "--no-lean"]

    b = klawc.Build(klawc.make_parser().parse_args(args))
    stopped, log = quiet(klawc.run_build, b)
    assert stopped is None, stopped
    st = json.load(open(os.path.join(out, "build_stages.json"), encoding="utf-8"))
    assert [s["name"] for s in st["stages"]] == names and st["completed"] and st["stopped_at"] is None
    assert f"[1 parse] {N_SAMPLE}개 법령" in log, log

    # 레코드 캐시는 법령별 파일 + 색인 (#180). 옛 단일 파일은 남지 않는다
    import pickle
    assert not os.path.exists(os.path.join(out, "sem", "_rec_cache.pkl"))
    _, rec_idx = pickle.load(open(os.path.join(out, "sem", "_rec_index.pkl"), "rb"))
    assert len(rec_idx) == N_SAMPLE and len(glob.glob(os.path.join(out, "sem", "_rec", "*.pkl"))) == N_SAMPLE, rec_idx
    # 옛 _rec_cache.pkl 이 있으면 지우고, 레코드 캐시 없이도 같은 출력이 나온다
    pickle.dump(("old", {}), open(os.path.join(out, "sem", "_rec_cache.pkl"), "wb"))
    sem_args = ["all", "--raw", src, "--out", os.path.join(tmp, "R"), "--no-lean"]
    quiet(klawc.run_build, klawc.Build(klawc.make_parser().parse_args(sem_args)))
    shutil.copy(os.path.join(out, "sem", "_rec_cache.pkl"), os.path.join(tmp, "R", "sem", "_rec_cache.pkl"))
    _, log = quiet(klawc.run_build, klawc.Build(klawc.make_parser().parse_args(sem_args)))  # 두 번째: 레코드 캐시 재사용
    assert f"캐시 재사용 법령 {N_SAMPLE}" in log, log
    assert not os.path.exists(os.path.join(tmp, "R", "sem", "_rec_cache.pkl"))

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
    # 단계별 메모리 칸: 끝난 단계마다 snapshot 이 있다
    st = json.load(open(os.path.join(out_a, "build_stages.json"), encoding="utf-8"))
    assert st["running"] is None and all(set(r["mem"]) >= {"rss", "maxrss", "cgroup_peak", "pss_total_peak", "worker_private_peak"}
                                          for r in st["stages"]), st

    # SIGKILL: finally 를 거치지 않아도 앞 단계 기록과 죽은 단계 이름이 남는다
    import subprocess
    out_k = os.path.join(tmp, "K")
    code = ("import os,signal,sys; sys.path.insert(0, sys.argv[1]); import klawc\n"
            "b = klawc.Build(klawc.make_parser().parse_args(['all','--raw',sys.argv[2],'--out',sys.argv[3],'--no-lean']))\n"
            "kill = lambda b: os.kill(os.getpid(), signal.SIGKILL)\n"
            "klawc.run_build(b, [s for s in klawc.STAGES if s[0] in ('prepare','parse')] + [('boom', kill)])\n")
    r = subprocess.run([sys.executable, "-I", "-c", code, os.path.join(HERE, "..", "ksem"), src, out_k],
                       capture_output=True, text=True)
    assert r.returncode == -9, (r.returncode, r.stderr)
    st = json.load(open(os.path.join(out_k, "build_stages.json"), encoding="utf-8"))
    assert [x["name"] for x in st["stages"]] == ["prepare", "parse"] and st["running"] == "boom", st

    # 예외로 끝나도 그 단계 이름이 남는다
    def fail(b):
        raise ValueError("x")
    b4 = klawc.Build(klawc.make_parser().parse_args(["all", "--raw", src, "--out", os.path.join(tmp, "E"), "--no-lean"]))
    try:
        quiet(klawc.run_build, b4, [klawc.STAGES[0], ("fail", fail)])
        raise AssertionError("예외가 새지 않았다")
    except ValueError:
        pass
    st = json.load(open(os.path.join(tmp, "E", "build_stages.json"), encoding="utf-8"))
    assert st["running"] == "fail" and [x["name"] for x in st["stages"]] == ["prepare"], st
finally:
    shutil.rmtree(tmp)

# kmem.Pool: 결과는 multiprocessing.Pool 과 같고, 닫힌 뒤 freeze 가 풀린다
import gc
with kmem.Pool(2) as p:
    assert gc.get_freeze_count() > 0
    assert p.map(abs, [-3, -1, 2]) == [3, 1, 2]
assert gc.get_freeze_count() == 0

# kmem.Sampler: 작업자의 고유 메모리를 따로 잰다. 작업자가 64MB 를 새로 잡으면 worker_private_peak 가 그만큼 오른다
import time as _time
def _hold(n):
    b = bytearray(n)
    for i in range(0, n, 4096):
        b[i] = 1
    _time.sleep(1.0)
    return len(b)
with kmem.Sampler(interval=0.2) as smp:
    with kmem.Pool(1) as p:
        assert p.apply(_hold, (64 << 20,)) == 64 << 20
pk = smp.peak
assert pk["workers_peak"] >= 1 and pk["worker_private_peak"] >= 60 << 20 and pk["pss_total_peak"] >= pk["worker_private_peak"], pk
print("ok")

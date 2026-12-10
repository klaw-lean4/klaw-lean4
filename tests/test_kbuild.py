"""전체·부분 빌드 시험 (#78). 실행: python3 -I tests/test_kbuild.py"""
import json, os, shutil, subprocess, sys, tempfile
ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
sys.path.insert(0, os.path.join(ROOT, "ksem"))
import kbuild as K

# 위로 닫힌 묶음: 같은·상위 위계로만 따라가고, 이름 부모와 헌법을 더한다
meta = {"C": {"name": "대한민국헌법", "level": 0}, "L": {"name": "갑법", "level": 1}, "D": {"name": "갑법 시행령", "level": 2},
        "R": {"name": "갑법 시행규칙", "level": 3}, "M": {"name": "을법", "level": 1}, "O": {"name": "갑시 조례", "level": 5},
        "X": {"name": "병법 시행령", "level": 2}}
edges = [("R", "M"), ("R", "X"), ("M", "X"), ("O", "R"), ("L", "D")]
s, ctx = K.upward_slice(["R"], edges, meta)
# R 이 인용한 을법(상위), 을법이 인용한 병법 시행령(하위라 묶음 밖·문맥), R 이 인용한 병법 시행령(같은 위계 아님: 2 < 3 이라 상위)
assert s == {"R", "D", "L", "M", "X", "C"}, s
assert ctx == set(), ctx  # L→D(하위)는 문맥 후보지만 D 가 이미 묶음 안
s2, ctx2 = K.upward_slice(["L"], edges, meta)
assert s2 == {"L", "C"} and ctx2 == {"D"}, (s2, ctx2)  # 법률이 인용한 시행령은 아래라 문맥으로만
s3, _ = K.upward_slice(["R"], edges, meta, down=True)
assert "O" in s3  # --down: 대상을 인용하는 조례
assert K.upward_slice(["R"], edges, meta) == K.upward_slice(["R"], list(reversed(edges)), meta)  # 순서 무관
# 대상 찾기: 공백 무시, 이름이 겹치면 오류
assert K.find_targets("갑법시행령", meta) == ["D"] and K.find_targets("L, M", meta) == ["L", "M"]
for bad in ("없는법",):
    try:
        K.find_targets(bad, meta); assert False
    except SystemExit:
        pass
try:
    K.find_targets("갑법", {**meta, "L2": {"name": "갑 법", "level": 1}}); assert False
except SystemExit as e:
    assert "법령ID" in str(e)
assert K.snap_date("/x/snap/2026-12-09") == "20261209" and K.snap_date("/x/y") == ""

# 끝에서 끝까지: 견본 4개로 full(문장층 포함, Lean 생성 생략) → slice
with tempfile.TemporaryDirectory() as d:
    snap = os.path.join(d, "snap", "2026-12-09")
    os.makedirs(os.path.join(snap, "law"))
    os.symlink(os.path.join(ROOT, "tests", "samples", "sample"), os.path.join(snap, "law", "body"))
    out = os.path.join(d, "out")
    py = [sys.executable, os.path.join(ROOT, "ksem", "kbuild.py")]
    subprocess.run(py + ["full", "--snap", snap, "--out", out, "--no-lean"], check=True, capture_output=True)
    st = json.load(open(os.path.join(out, "build_status.json"), encoding="utf-8"))
    assert st["result"] == "ok" and [x["name"] for x in st["steps"]] == ["law+admrul"] and st["date"] == "20261209", st
    out2 = os.path.join(d, "out2")
    r = subprocess.run(py + ["slice", "--base", os.path.join(out, "law"), "--target", "정보공개시험법 시행령", "--out", out2, "--no-lean"],
                       check=True, capture_output=True, text=True)
    st2 = json.load(open(os.path.join(out2, "build_status.json"), encoding="utf-8"))
    assert st2["result"] == "ok" and sorted(x["name"] for x in st2["slice"]) == ["정보공개시험법", "정보공개시험법 시행령"], st2
    summ = json.load(open(os.path.join(out2, "build", "summary.json"), encoding="utf-8"))
    assert summ["laws"] == 2, summ
    # 기준 빌드의 기준일을 이어받고(#79 리뷰), 실행 뒤 stage-* 를 남기지 않는다
    assert st2["date"] == "20261209", st2
    sst = json.load(open(os.path.join(out2, "build", "state.json"), encoding="utf-8"))
    assert sst["args_sig"][4] == "20261209", sst["args_sig"]
    assert not [x for x in os.listdir(out2) if x.startswith("stage-")], os.listdir(out2)
    # --date 로 덮어쓰면 그 날짜를 쓰고 다르다고 알린다
    out3 = os.path.join(d, "out3")
    r3 = subprocess.run(py + ["slice", "--base", os.path.join(out, "law"), "--target", "000004", "--out", out3, "--no-lean", "--date", "20300101"],
                        check=True, capture_output=True, text=True)
    assert "기준일 20261209 와 다릅니다" in r3.stdout, r3.stdout
    assert json.load(open(os.path.join(out3, "build", "state.json"), encoding="utf-8"))["args_sig"][4] == "20300101"
    # 같은 OUT 에 두 번째 실행이 겹치면 잠금으로 막는다
    import fcntl
    with open(os.path.join(out2, ".kbuild.lock"), "w") as lk:
        fcntl.flock(lk, fcntl.LOCK_EX)
        r = subprocess.run(py + ["slice", "--base", os.path.join(out, "law"), "--target", "000004", "--out", out2, "--no-lean"],
                           capture_output=True, text=True)
        assert r.returncode != 0 and "kbuild.lock" in r.stderr, r
# 기준 빌드에 법령ID 중복이 있으면 files_sha256 이 없다: 원문 디렉터리를 다시 훑어 짝짓는다 (서버 admrul 중복 495개)
with tempfile.TemporaryDirectory() as d:
    src = os.path.join(d, "src"); os.makedirs(src)
    for f in sorted(os.listdir(os.path.join(ROOT, "tests", "samples", "sample"))):
        shutil.copy(os.path.join(ROOT, "tests", "samples", "sample", f), src)
    with open(os.path.join(src, "law_A.xml"), encoding="utf-8") as fh:
        dup = fh.read().replace("<조문내용>", "<조문내용> ", 1)
    with open(os.path.join(src, "zz_dup_A.xml"), "w", encoding="utf-8") as fh:
        fh.write(dup)  # 같은 법령ID, 다른 바이트: klawc 는 먼저 읽은 law_A.xml 을 쓴다
    base = os.path.join(d, "base")
    subprocess.run([sys.executable, os.path.join(ROOT, "ksem", "klawc.py"), "all", "--raw", src, "--out", base, "--no-lean"],
                   check=True, capture_output=True)
    assert json.load(open(os.path.join(base, "state.json"), encoding="utf-8"))["files_sha256"] is None
    edges, meta, _ = K.load_base(base)
    assert sorted(meta) == ["000001", "000002", "000003", "000004"], sorted(meta)
    assert os.path.basename(meta["000001"]["file"]) == "law_A.xml", meta["000001"]
print("ok")

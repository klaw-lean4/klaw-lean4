"""전체·부분 빌드 시험 (#78). 실행: python3 -I tests/test_kbuild.py"""
from pathlib import Path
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
    assert st["result"] == "ok" and [x["name"] for x in st["steps"]] == ["all-source-xml-audit", "law+admrul"] and st["date"] == "20261209", st
    assert st["driver"] in ("rust", "python") and st.get("head_commit"), st
    if st["driver"] == "rust":
        assert (st.get("driver_build") or {}).get("rust_tree_sha256") == K.rust_tree_sha256(), st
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
    lk = K._acquire_lock(os.path.join(out2, ".kbuild.lock"))
    try:
        r = subprocess.run(py + ["slice", "--base", os.path.join(out, "law"), "--target", "000004", "--out", out2, "--no-lean"],
                           capture_output=True, text=True)
        assert r.returncode != 0 and "kbuild.lock" in r.stderr, r
    finally:
        K._release_lock(lk)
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
    edges, meta, _own, _ = K.load_base(base)
    assert sorted(meta) == ["000001", "000002", "000003", "000004", "000007"]  # law_G.xml(000007)은 d4b813b 에서 더해진 견본, sorted(meta)
    assert os.path.basename(meta["000001"]["file"]) == "law_A.xml", meta["000001"]
# 자치법규 조각 (#178): 시·도로 묶고, 시·도 하나는 쪼개지 않으며, 같은 입력이면 같은 조각
by = {"가도": ["g3", "g1", "g2"], "나도": ["n1"], "다도": ["d1", "d2"]}
assert K.ordin_shards(by, 3) == [["g1", "g2", "g3"], ["d1", "d2", "n1"]], K.ordin_shards(by, 3)
assert K.ordin_shards(by, 2) == [["g1", "g2", "g3"], ["d1", "d2"], ["n1"]]  # 상한보다 큰 시·도도 한 조각
assert K.ordin_shards(dict(reversed(list(by.items()))), 3) == K.ordin_shards(by, 3)
ORD = os.path.join(ROOT, "tests", "samples", "sample_ordin")
assert K.ordin_region(os.path.join(ORD, "900003.xml")) == "가도" and K.ordin_region(os.path.join(ORD, "900004.xml")) == "나도"

# 끝에서 끝까지: 자치법규를 조각으로 나눠 돌린 결과를 합치면 나누지 않은 실행과 줄 단위로 같다.
# 나도 조례가 가도 조례를 인용하므로 조각 사이 인용이 문맥으로 풀려야 같다.
def _rows(outs, name):
    rows = []
    for o in outs:
        p = os.path.join(o, name)
        if os.path.exists(p):
            rows += open(p, encoding="utf-8").read().splitlines()
    return sorted(rows)

with tempfile.TemporaryDirectory() as d:
    snap = os.path.join(d, "snap", "2026-12-09")
    for c, src in (("law", "sample"), ("ordin", "sample_ordin")):
        os.makedirs(os.path.join(snap, c))
        os.symlink(os.path.join(ROOT, "tests", "samples", src), os.path.join(snap, c, "body"))
    py = [sys.executable, os.path.join(ROOT, "ksem", "kbuild.py")]
    whole, split = os.path.join(d, "whole"), os.path.join(d, "split")
    subprocess.run(py + ["full", "--snap", snap, "--out", whole, "--no-lean", "--ordin-shard-max", "0"], check=True, capture_output=True)
    subprocess.run(py + ["full", "--snap", snap, "--out", split, "--no-lean", "--ordin-shard-max", "3"], check=True, capture_output=True)
    st = json.load(open(os.path.join(split, "build_status.json"), encoding="utf-8"))
    assert st["result"] == "ok" and st["ordin_shards"] == ["p00", "p01"], st
    assert sorted(os.listdir(os.path.join(split, "ordin-stage", "p00"))) == ["900001.xml", "900002.xml", "900003.xml"]
    w = [os.path.join(whole, "ordin")]
    s_ = [os.path.join(split, "ordin", p) for p in ("p00", "p01")]
    for name in ("faults.jsonl", "typing.jsonl", "number_roles.jsonl", "junyong_audit.jsonl", "resolved.jsonl",
                 "conflicts.jsonl", "definition_conflicts.jsonl", "quantity_conflicts.jsonl", "fines.jsonl"):
        assert _rows(w, name) == _rows(s_, name), name
    assert any("9000004" in r and "dangling" in r for r in _rows(s_, "faults.jsonl"))  # 나도 조례의 없는 조 인용이 잡힌다
    ws = json.load(open(os.path.join(w[0], "summary.json"), encoding="utf-8"))
    ss = [json.load(open(os.path.join(o, "summary.json"), encoding="utf-8")) for o in s_]
    for k in ("refs", "refs_ok"):
        assert ws[k] == sum(x[k] for x in ss), (k, ws[k], [x[k] for x in ss])
    for k in ("laws", "roundtrip_checked", "roundtrip_ok"):  # 문맥을 포함한 값이라 조각마다 전체와 같다
        assert all(x[k] == ws[k] for x in ss), (k, ws[k], [x[k] for x in ss])
    # slice 는 조각 빌드에서도 나누지 않은 빌드와 같은 묶음을 낸다. 조각 하나를 줘도 같다 (#261)
    def plan(base, target, rc=0):
        r = subprocess.run(py + ["slice", "--base", base, "--target", target, "--out", os.path.join(d, "sl"), "--dry-run"], capture_output=True, text=True)
        assert (r.returncode == 0) == (rc == 0), (base, target, r.stdout, r.stderr)
        return r.stderr if rc else [x for x in r.stdout.splitlines() if x.startswith(("[kbuild] 대상", "         L"))]
    NA = next(x["name"] for x in K.load_bases(w[0])[1].values() if "나도" in x["name"])
    want = plan(w[0], NA)
    assert "묶음 2개" in want[0], want
    for b in (os.path.join(split, "ordin"), *s_):
        assert plan(b, NA) == want, b
    assert K.load_bases(os.path.join(split, "ordin"))[0] == K.load_bases(w[0])[0]
    LAW = next(m["name"] for i, m in K.load_bases(w[0])[1].items() if i not in K.load_bases(w[0])[2])
    assert "문맥으로만" in plan(w[0], LAW, rc=1)          # 법률은 자치법규 빌드의 문맥이라 거부한다
    sj = os.path.join(s_[1], "state.json")
    os.rename(sj, sj + ".x")
    assert "p01 이 끝나지 않았습니다" in plan(os.path.join(split, "ordin"), NA, rc=1)
    os.rename(sj + ".x", sj)
    # 워크플로 요약: 조각을 합쳐 적고, 내보낸 파일에 절대 경로가 없다 (#256)
    cs = [sys.executable, "-I", os.path.join(ROOT, "scripts", "corpus_summary.py"), split]
    txt = subprocess.run(cs, check=True, capture_output=True, text=True).stdout
    assert f"인용 {ws['refs']}," in txt and "조각 2/2개" in txt and "결과: ok" in txt, txt
    rep = os.path.join(d, "report")
    subprocess.run(cs + ["--export", rep], check=True, capture_output=True)
    assert os.path.isfile(os.path.join(rep, "ordin", "p01", "summary.json"))
    assert d not in open(os.path.join(rep, "build_status.json"), encoding="utf-8").read()
    # 같은 출력 폴더에서 나누지 않은 실행 뒤 조각 실행: 위에 남은 옛 요약을 지워 자동 보고가 조각 합을 읽는다 (#247 리뷰)
    subprocess.run(py + ["full", "--snap", snap, "--out", whole, "--no-lean", "--ordin-shard-max", "3"], check=True, capture_output=True)
    # 조각들이 함께 쓰는 파스 캐시(ordin/_parse_cache.pkl)는 조각 폴더가 아니므로 빼고 본다 (#328)
    assert sorted(n for n in os.listdir(os.path.join(whole, "ordin")) if n != "_parse_cache.pkl") == ["p00", "p01"], os.listdir(os.path.join(whole, "ordin"))
    sys.path.insert(0, os.path.join(ROOT, "scripts"))
    import auto_build
    assert auto_build._corpus_metrics(Path(whole), "ordin")["refs"] == ws["refs"]
    # 거꾸로 조각 실행 뒤 나누지 않은 실행: 조각 폴더를 지운다
    subprocess.run(py + ["full", "--snap", snap, "--out", whole, "--no-lean", "--ordin-shard-max", "0"], check=True, capture_output=True)
    assert not any(n.startswith("p0") for n in os.listdir(os.path.join(whole, "ordin")))

# --lake-batch: 모듈을 이름순으로 나눠 먼저 빌드하고 끝에 전체를 한 번 더. 실패하면 거기서 멈추고 실패로 남긴다 (#256)
with tempfile.TemporaryDirectory() as d:
    lean = os.path.join(d, "law", "lean")
    for m in ("B", "A", "Checks/C", "Checks/D", "E"):
        f = os.path.join(lean, "KLawC", m + ".lean")
        os.makedirs(os.path.dirname(f), exist_ok=True)
        open(f, "w").close()
    b = list(K.lake_batches(lean, 2))
    assert [c[2:] for c in b] == [["+KLawC.A", "+KLawC.B"], ["+KLawC.Checks.C", "+KLawC.Checks.D"], ["+KLawC.E"]], b
    assert list(K.lake_batches(lean, 0)) == []
    bindir, log = os.path.join(d, "bin"), os.path.join(d, "calls")
    os.makedirs(bindir)
    with open(os.path.join(bindir, "lake"), "w") as f:
        f.write(f'#!/bin/sh\necho "$*" >> "{log}"\ncase "$*" in *"$LAKE_FAIL"*) exit 3;; esac\n')
    os.chmod(os.path.join(bindir, "lake"), 0o755)
    old = os.environ["PATH"]
    os.environ["PATH"] = bindir + os.pathsep + old
    try:
        for fail, want_rc, want_calls in (("없음", 0, 4), ("Checks.C", 3, 2)):
            os.environ["LAKE_FAIL"] = fail
            if os.path.exists(log):
                os.remove(log)
            run = K.Run(os.path.join(d, "o" + str(want_rc)), "full", {})
            try:
                K.lake_step(run, lean, 2)
                rc = 0
            except SystemExit as e:
                rc = e.code
            calls = open(log).read().splitlines()
            assert rc == want_rc and len(calls) == want_calls, (fail, rc, calls)
            assert (calls[-1] == "build") == (want_rc == 0) and run.status["steps"][-1]["rc"] == want_rc, calls
    finally:
        os.environ["PATH"] = old
        del os.environ["LAKE_FAIL"]

# 오래된 Rust 구동기 감지 및 KLAW_STALE_RUST 정책 (#363)
with tempfile.TemporaryDirectory() as d:
    fake = os.path.join(d, "klaw-build")
    with open(fake, "w", encoding="utf-8") as fh:
        fh.write('#!/bin/sh\necho \'{"bin":"klaw-build","git_commit":"deadbeef","rust_tree_sha256":"0000000000000000"}\'\n')
    os.chmod(fake, 0o755)
    prev_stale = os.environ.get("KLAW_STALE_RUST")
    try:
        os.environ.pop("KLAW_STALE_RUST", None)
        try:
            K._check_driver_fresh(fake, force_rust=False)
            assert False, "오래된 바이너리에서 멈춰야 함"
        except SystemExit as e:
            assert "cargo build" in str(e), str(e)
        os.environ["KLAW_STALE_RUST"] = "python"
        assert K._check_driver_fresh(fake, force_rust=False) is None
        os.environ["KLAW_STALE_RUST"] = "warn"
        assert K._check_driver_fresh(fake, force_rust=False) == fake
    finally:
        if prev_stale is None:
            os.environ.pop("KLAW_STALE_RUST", None)
        else:
            os.environ["KLAW_STALE_RUST"] = prev_stale

print("ok")

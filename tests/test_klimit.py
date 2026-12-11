#!/usr/bin/env python3
"""공소시효 표와 법정형 견본 시험 (#210).

tests/samples/sample_limit 을 klawc 로 돌려 limitation.jsonl 과 생성 Lean 의 정리 이름을 본다.
군사절차법 제4호를 6년으로 바꾼 깨진 사본은 두 표가 다르다는 반례 정리를 내야 한다.
생성 Lean 의 커널 검사는 check.sh 가 lake 로 한다(인자로 출력 디렉터리를 주면 그 자리에 남긴다).
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
SAMPLE = os.path.join(ROOT, "tests", "samples", "sample_limit")


def build(raw, out):
    r = subprocess.run([sys.executable, os.path.join(ROOT, "ksem", "klawc.py"), "all", "--raw", raw, "--out", out, "--no-sem"],
                       capture_output=True, text=True)
    assert r.returncode == 0, r.stdout[-2000:] + r.stderr[-2000:]
    rows = [json.loads(l) for l in open(os.path.join(out, "limitation.jsonl"), encoding="utf-8")]
    lean = open(os.path.join(out, "lean", "KLawC", "Limitations.lean"), encoding="utf-8").read()
    return r.stdout, rows, lean


def main(base):
    good_out, bad_out = os.path.join(base, "good"), os.path.join(base, "bad")
    log, rows, lean = build(SAMPLE, good_out)
    assert "[4f limit] 공소시효 표 2개 중 2개 형식화" in log, log
    tables = [r for r in rows if r["kind"] == "table"]
    assert [t["law_name"] for t in tables] == ["형사절차법", "군사절차법"] or [t["law_name"] for t in tables] == ["군사절차법", "형사절차법"]
    for t in tables:
        assert t["readings"]["R1"]["uncovered_kinds"] == ["qualLoss"], t["readings"]
        assert t["readings"]["R2"]["uncovered_kinds"] == ["qualLoss", "fine", "petty", "confisc"], t["readings"]
        assert {tuple(o["periods"]) for o in t["readings"]["R1"]["overlaps"]} == {(7, 5), (5, 3)}, t["readings"]
        assert all(r["undefined"] == 0 for r in t["readings"].values())
    eq = [r for r in rows if r["kind"] == "tableEquiv"]
    assert len(eq) == 1 and eq[0]["R1"] == "same" and eq[0]["R2"] == "same", eq
    crimes = {(r["art"], r["para"]): r["limit"] for r in rows if r["kind"] == "crime"}
    want = {(100000, 0): (25, 25, 25, 25), (101000, 1): (5, 5, 5, 5), (101000, 2): (5, 5, 5, 5),
            (102000, 0): (5, 5, None, None), (103000, 0): (5, 10, 5, 10)}
    assert {k: (v["R1A"], v["R1B"], v["R2A"], v["R2B"]) for k, v in crimes.items()} == want, crimes
    assert crimes[(101000, 1)]["R1A_literal"] == [7, 5]   # 제4호와 제5호가 겹친다
    fails = [(r["art"], r["reason"]) for r in rows if r["kind"] == "penaltyFail"]
    assert fails == [(104000, "refOther")], fails
    ovs = [r for r in rows if r["kind"] == "override"]
    assert [(o["art"], o["months"], o["target_kind"], o["targets"], o["general_R1A"], o["vs_general"]) for o in ovs] == \
        [(105000, 120, "arts", 1, {"5": 1}, "longer")], ovs
    for name in ("_specR1 :", "_specR2 :", "_uncovR2_fine :", "_uncovR1_qualLoss :", "_overlapR1_0 :", "theorem sigs_ok"):
        assert name in lean, name
    assert lean.count("theorem same_") == 2 and "theorem diff_" not in lean
    # 깨진 사본: 군사절차법 제4호 7년 → 6년
    raw = os.path.join(base, "raw_bad")
    shutil.copytree(SAMPLE, raw)
    p = os.path.join(raw, "law_mil.xml")
    s = open(p, encoding="utf-8").read()
    assert s.count("범죄: 7년") == 1
    open(p, "w", encoding="utf-8").write(s.replace("범죄: 7년", "범죄: 6년"))
    _, rows, lean = build(raw, bad_out)
    eq = [r for r in rows if r["kind"] == "tableEquiv"][0]
    for tag in ("R1", "R2"):
        cex = eq[tag]["counterexample"]
        assert cex[0] == "imp" and 60 <= cex[1] < 120, eq   # 장기 5년 이상 10년 미만 징역에서만 다르다
        vals = sorted([eq[tag]["a"][1], eq[tag]["b"][1]])
        assert vals == [6, 7], eq
    assert lean.count("theorem diff_") == 2 and "theorem same_" not in lean
    print("klimit sample ok")


if __name__ == "__main__":
    if len(sys.argv) > 1:
        main(sys.argv[1])
    else:
        with tempfile.TemporaryDirectory() as d:
            main(d)

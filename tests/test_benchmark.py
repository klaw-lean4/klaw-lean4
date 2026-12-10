import sys, os, json, subprocess, tempfile, collections
from pathlib import Path

root = Path(__file__).resolve().parent.parent

def check(cond, msg):
    if not cond:
        failures.append(msg)
        print(f"FAIL: {msg}")

failures = []

with tempfile.TemporaryDirectory() as out:
    subprocess.run(
        [sys.executable, str(root / "ksem" / "klawc.py"), "all", "--raw",
         str(root / "tests" / "samples" / "sample_ext"), "--out", out],
        check=True, capture_output=True, text=True, cwd=root,
    )

    def jl(name):
        p = Path(out) / name
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    # (a) faults.jsonl — 정확 재현 및 정확도
    faults = jl("faults.jsonl")
    kind_counts = collections.Counter(f["kind"] for f in faults)
    check(kind_counts == {"danglingAnnex": 1, "danglingMok": 1, "deletedPara": 1},
          f"faults kind mismatch: {dict(kind_counts)}")
    check(all(f["grade"] == "A" for f in faults), "some fault not grade A")

    # (b) summary.json
    summary = json.loads((Path(out) / "summary.json").read_text(encoding="utf-8"))
    check(summary["roundtrip_checked"] > 0, "roundtrip_checked should be > 0")
    check(summary["roundtrip_checked"] == summary["roundtrip_ok"],
          "roundtrip_checked != roundtrip_ok")
    check(summary["refs_ok"] == 7, f"refs_ok expected 7, got {summary['refs_ok']}")

    # (c) fines.jsonl
    fines = jl("fines.jsonl")
    check(len(fines) == 5, f"fines count expected 5, got {len(fines)}")
    violating = [f for f in fines if f["amount"] > f["cap"]]
    check(len(violating) == 3, f"violating count expected 3, got {len(violating)}")
    viol_pairs = {(f["amount"], f["cap"]) for f in violating}
    check(viol_pairs == {(20000000, 10000000), (1000000, 500000), (15000000, 10000000)},
          f"violating (amount,cap) mismatch: {viol_pairs}")
    check(any(f["src"].startswith("annex-") for f in violating),
          "no violating record with src starting annex-")

    # (d) farkas_conflicts.jsonl
    farkas = jl("farkas_conflicts.jsonl")
    check(len(farkas) == 1, f"farkas_conflicts count expected 1, got {len(farkas)}")
    if farkas:
        fc = farkas[0]
        check(fc["fam"] == "기한시험법", f"fam mismatch: {fc['fam']}")
        check(fc["kind"] == "기한 모순", f"kind mismatch: {fc['kind']}")
        check(fc["lam"] == [1, 1], f"lam mismatch: {fc['lam']}")

    # (e) conflicts.jsonl
    conflicts = jl("conflicts.jsonl")
    check(len(conflicts) == 5, f"conflicts count expected 5, got {len(conflicts)}")
    pairs = {(c["a"]["law"], c["a"]["art"], c["b"]["law"], c["b"]["art"]) for c in conflicts}
    required = [
        ("접수시험법", "제2조 제1항 제2호", "접수시험법", "제3조"),
        ("접수시험법", "제4조 제1항", "접수시험법", "제4조 제1항"),
        ("준용시험법", "제4조", "준용시험법", "제3조"),
    ]
    for r in required:
        check(r in pairs, f"required conflict pair missing: {r}")
    anaphora_pair = ("접수시험법", "제4조 제1항", "접수시험법", "제4조 제1항")
    for c in conflicts:
        if (c["a"]["law"], c["a"]["art"], c["b"]["law"], c["b"]["art"]) == anaphora_pair:
            check(c.get("anaphoric") is False, "anaphora pair anaphoric should be False")

    # (f) coverage.json
    coverage = json.loads((Path(out) / "coverage.json").read_text(encoding="utf-8"))
    check(coverage["coverage"] >= 0.99, f"coverage {coverage['coverage']} < 0.99")

    # (g) Lean kernel
    lean_env = {**os.environ, "PATH": str(Path.home() / ".elan" / "bin") + os.pathsep + os.environ["PATH"]}
    lean_result = subprocess.run(
        ["lake", "build"], cwd=Path(out) / "lean",
        capture_output=True, text=True, env=lean_env,
    )
    check(lean_result.returncode == 0, f"lake build failed: {lean_result.stderr[:200]}")
    check("axiom audit ok" in lean_result.stdout + lean_result.stderr, "axiom audit ok not found in lake output")

    # (h) Official-text check for the pilot
    sys.path.insert(0, str(root / "ksem"))
    xml_path = root / "snap" / "2026-12-09" / "law" / "body" / "61603.xml"
    if xml_path.exists():
        import klawc
        tree = klawc.parse_law_xml(str(xml_path))
        import re
        circled = "①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳"
        def squash(s):
            return re.sub(r"[\s" + circled + r"]", "", s)
        parts = []
        for art in tree["articles"]:
            parts.append(art["text"])
            parts += [para["text"] for para in art["paras"]]
        squashed_body = squash("".join(parts))
        target = squash("국회는 헌법 또는 법률에 특별한 규정이 없는 한 재적의원 과반수의 출석과 출석의원 과반수의 찬성으로 의결한다.")
        check(target in squashed_body, "헌법 제49조 official text not found in body")

# (i) 샤드: 생성 모듈은 샤드 모듈로 묶여 루트가 샤드를 불러온다
with tempfile.TemporaryDirectory() as out_s:
    subprocess.run([sys.executable, str(root / "ksem" / "klawc.py"), "all", "--raw", str(root / "tests" / "samples" / "sample"),
                    "--out", out_s, "--no-sem"], check=True, capture_output=True, text=True, cwd=root)
    root_lean = (Path(out_s) / "lean" / "KLawC.lean").read_text(encoding="utf-8")
    check((Path(out_s) / "lean" / "KLawC" / "Shards" / "S000.lean").exists() and "KLawC.Shards.S000" in root_lean,
          "샤드 모듈이 없거나 루트가 불러오지 않음")

# (j) 문법 예문: tests/sentences.txt 의 문장은 모두 IR 이 된다
sys.path.insert(0, str(root / "ksem"))
import ksem
bad = [r["text"][:40] for line in (root / "tests" / "sentences.txt").read_text(encoding="utf-8").splitlines() if line.strip()
       for r in ksem.analyze_text(line) if not r["ok"]]
check(not bad, f"문법이 읽지 못한 예문: {bad}")

# (k) 증분: 법령 하나를 바꿔 --incremental 로 돌린 결과가 처음부터 돌린 결과와 같다. 바뀐 법령이 없으면 건너뛴다.
with tempfile.TemporaryDirectory() as tmp:
    src, a_dir, b_dir = Path(tmp) / "src", Path(tmp) / "inc", Path(tmp) / "clean"
    src.mkdir()
    for f in (root / "tests" / "samples" / "sample").glob("*.xml"):
        (src / f.name).write_text(f.read_text(encoding="utf-8"), encoding="utf-8")
    def run(extra, raw, out_dir):
        return subprocess.run([sys.executable, str(root / "ksem" / "klawc.py"), "all", "--raw", str(raw), "--out", str(out_dir), "--no-lean"] + extra,
                              check=True, capture_output=True, text=True, cwd=root).stdout
    run([], src, a_dir)
    check("변경 없음" in run(["--incremental"], src, a_dir), "바뀐 것이 없는데 증분 실행이 건너뛰지 않음")
    # #84: 명사구 층이 켜졌는지(args_sig 10번째 칸)만 달라도 증분이 "변경 없음"으로 건너뛰지 않는다.
    #       고치기 전에는 이 칸이 없어서 kiwipiepy 유무가 바뀌어도 이전 결과를 그대로 두었다.
    st_path = a_dir / "state.json"
    st_raw = st_path.read_bytes()
    st = json.loads(st_raw)
    check(len(st["args_sig"]) == 10 and st["args_sig"][9] in (True, False), f"args_sig 10번째 칸이 명사구 층 여부가 아님: {st['args_sig']}")
    st["args_sig"][9] = not st["args_sig"][9]
    st_path.write_text(json.dumps(st, ensure_ascii=False), encoding="utf-8")
    check("변경 없음" not in run(["--incremental"], src, a_dir), "명사구 층 여부가 바뀌었는데 증분 실행이 건너뜀")
    law_a = src / "law_A.xml"
    law_a.write_text(law_a.read_text(encoding="utf-8").replace("시험을 목적으로 한다", "시험을 위하여 둔다"), encoding="utf-8")
    run(["--incremental"], src, a_dir)
    run([], src, b_dir)
    for name in ("faults.jsonl", "conflicts.jsonl", "quantity_conflicts.jsonl", "fines.jsonl", "resolved.jsonl"):
        check((a_dir / name).read_bytes() == (b_dir / name).read_bytes(), f"증분 결과가 처음부터 돌린 결과와 다름: {name}")
    check(json.loads((a_dir / "incremental.json").read_text(encoding="utf-8"))["changed"] == ["000001"], "바뀐 법령이 000001 하나가 아님")

if failures:
    print(f"\n{len(failures)} check(s) failed")
    sys.exit(1)
else:
    print("ok")

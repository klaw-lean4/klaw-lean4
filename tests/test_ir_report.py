"""IR 보고서 시험 (#284 지표, #285 생성, #286 발견 목록). GitHub 과 빌드 없이 돈다.
실행: python3 -I tests/test_ir_report.py"""
import copy, json, re, shutil, subprocess, sys, tempfile
import xml.etree.ElementTree as ET
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
import auto_build, ir_findings as F, ir_metrics as M, ir_report as R

T = Path(tempfile.mkdtemp(prefix="ir-"))
C1, C2, C3 = "a" * 40, "b" * 40, "c" * 40
DAY = date(2026, 12, 12)


def raises(fn, word):
    try:
        fn()
    except (ValueError, SystemExit) as e:
        assert word in str(e), e
    else:
        raise AssertionError(f"막지 않음: {word}")


def jsonl(p, rows):
    p.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows), encoding="utf-8")


def part(d, k, shared, audit):
    """손으로 만든 결과 폴더. k 는 더해지는 수의 크기, shared 는 조각마다 같은 문맥의 수."""
    (d / "lean").mkdir(parents=True)
    (d / "summary.json").write_text(json.dumps({"laws": shared, "refs": 10 * k, "refs_ok": 9 * k, "roundtrip_checked": 5 * shared,
        "roundtrip_ok": 5 * shared, "faults": {"A/danglingPara": 2 * k, "M/danglingPara": k}}))
    (d / "coverage.json").write_text(json.dumps({"units": 20 * k, "parsed": 18 * k, "by_level": {"5": {"ok": 18 * k, "fail": 2 * k}},
        "fail_reason": {"grammar": 2 * k}, "next_grammar_work": {"unknown_predicate_tails": [["등", k], ["", 9], ["|", 9]]}}))
    side = {"law": "가짜시 조례", "art": "제2조 제1항"}
    jsonl(d / "conflicts.jsonl", [{"grade": "C", "kind": "권한 충돌", "a": side, "b": {**side, "art": "제3조"}}] * k)
    jsonl(d / "quantity_conflicts.jsonl", [{"grade": "C", "kind": "수치 불일치"}] * k)
    jsonl(d / "definition_conflicts.jsonl", [{"grade": "M", "kind": "정의 불일치", "term": "가", "variants": [side]}] * k)
    jsonl(d / "resolved.jsonl", [{}] * (3 * k))
    jsonl(d / "typing.jsonl", [])
    jsonl(d / "faults.jsonl", [{"grade": "A", "kind": "danglingPara", "law": "9001", "law_name": "가짜법", "art": 5002}])
    (d / "lean/lake.log").write_text(f"info: axiom audit ok: {audit} declarations\n")


def status(out, finished="2026-12-12T07:00:00+0900", **k):
    (out / "build_status.json").write_text(json.dumps({"date": "20261209", "result": "ok", "finished": finished,
        "steps": [{"name": "law+admrul", "seconds": 60.4}, {"name": "ordin p00", "seconds": 30}], **k}))


# ---------- #284 지표 ----------
whole, split = T / "whole", T / "split"
part(whole / "law", 4, 7, 100), part(whole / "ordin", 6, 8, 300), status(whole)
part(split / "law", 4, 7, 100)
for i, k in enumerate((1, 2, 3)):
    part(split / f"ordin/p0{i}", k, 8, 100)
(split / "ordin-stage/p00").mkdir(parents=True)
status(split, ordin_shards=["p00", "p01", "p02"])
row, det = M.collect(whole, C1)
row2, det2 = M.collect(split, C1)
# 조각 빌드와 나누지 않은 빌드의 지표가 같다. 공리 감사를 돌린 횟수만 다르다
assert row2["corpora"]["ordin"].pop("audit_runs") == 3 and row["corpora"]["ordin"].pop("audit_runs") == 1
assert row == row2 and det["levels"] == det2["levels"] and det["fail_reason"] == det2["fail_reason"], (row, row2)
row["corpora"]["ordin"]["audit_runs"] = 1
assert row["corpora"]["ordin"]["grade_a"] == 12 and row["corpora"]["ordin"]["grade_c"] == 12 and row["corpora"]["ordin"]["grade_m"] == 12
assert row["build"]["seconds"] == 90 and row["snapshot"]["date"] == "2026-12-09" and det["unknown_tails"]["law"] == [["등", 4]]
# README 표를 만드는 auto_build 와 같은 수
for out in (whole, split):
    for c in ("law", "ordin"):
        ours, theirs = M.collect(out, C1)[0]["corpora"][c], auto_build._corpus_metrics(out, c)
        same = [k for k in M.CORPUS_KEYS if k in theirs]
        assert len(same) >= 12 and all(ours[k] == theirs[k] for k in same), (out, c)
# 파일 하나가 없으면 그 파일에서 오는 열만 빈다
miss = T / "miss"
shutil.copytree(split, miss)
(miss / "ordin/p01/coverage.json").unlink()
m = M.collect(miss, C1)[0]["corpora"]
assert m["ordin"]["units"] is None and m["ordin"]["parsed"] is None and m["ordin"]["refs"] == 60 and m["law"]["units"] == 80
(miss / "law/conflicts.jsonl").unlink()
m = M.collect(miss, C1)[0]["corpora"]["law"]
assert m["conflicts"] is None and m["grade_c"] is None and m["refs"] == 40
# 조각이 통째로 빠지면 일부만 더한 수를 적지 않는다
shutil.rmtree(miss / "ordin/p02")
assert set(M.collect(miss, C1)[0]["corpora"]["ordin"].values()) == {None}
# 자치법규 단계의 기록이 없으면 빌드 시간은 모름
status(miss, steps=[{"name": "law+admrul", "seconds": 60}])
assert M.collect(miss, C1)[0]["build"]["seconds"] is None
status(miss, result="failed")
raises(lambda: M.collect(miss, C1), "성공한 빌드가 아님")
raises(lambda: M.collect(whole, "abc1234"), "40자")
# 같은 빌드를 두 번 기록하면 한 줄, 다른 커밋은 더한다
f = T / "metrics.jsonl"
M.upsert(f, row)
M.upsert(f, {**row, "build": {"seconds": 1, "peak_bytes": None}})
assert len(f.read_text().splitlines()) == 1 and M.read_rows(f)[0]["build"]["seconds"] == 1
later = {**copy.deepcopy(row), "commit": C2, "finished": "2026-12-13T07:00:00+09:00"}
M.upsert(f, later)
# 옛 스키마(열이 적음)와 나중 스키마(모르는 열)가 섞여도 읽고, 모르는 열은 지우지 않는다
old = {"schema": 1, "finished": "2026-12-01T07:00:00+09:00", "commit": C3, "snapshot": {"date": "2026-11-30"}, "corpora": {"law": {"laws": 3}}}
new = {**copy.deepcopy(row), "schema": 2, "commit": "d" * 40, "finished": "2026-12-14T07:00:00+09:00", "energy": 5}
f.write_text(json.dumps(old) + "\n" + f.read_text() + json.dumps(new) + "\n")
M.upsert(f, later)
rows = M.read_rows(f)
assert [r["commit"][0] for r in rows] == list("cabd") and rows[0]["corpora"]["law"]["refs"] is None and rows[3]["energy"] == 5
raises(lambda: (f.write_text(f.read_text() + "{\n"), M.read_rows(f)), ":5:")

# ---------- #286 발견 목록 ----------
good = {"kind": "danglingPara", "grade": "A", "fact": "없는 항을 인용한다", "verdict": "확인", "checked_by": "시험", "checked": "2026-12-10",
        "snapshot": "2026-12-09", "issue": 1, "places": [{"law": "가짜법", "law_id": "9001", "art": "제5조의2 제1항", "quote": "제9항에 | 따른 {{x}}"}]}
fid = lambda x: {**x, "id": F.make_id(x)}
conf = fid({**good, "kind": "권한 충돌", "grade": "C", "places": [{"law": "가짜시 조례", "law_id": "9", "art": a, "quote": "q"} for a in ("제2조", "제3조")]})
gone = fid({**good, "places": [{**good["places"][0], "art": "제7조"}], "fact": "사라진 발견"})
false = fid({**good, "verdict": "거짓", "places": [{**good["places"][0], "art": "제8조"}], "fact": "거짓인 발견", "regression": "test_x"})
hold = fid({**good, "verdict": "보류", "places": [{**good["places"][0], "art": "제9조"}], "fact": "보류한 발견"})
good = fid(good)
LIST = [good, conf, gone, false, hold]
assert F.check(LIST) == [] and good["id"] == "danglingPara:9001:제5조의2"
assert any("두 번" in e for e in F.check([good, good]))
assert any("인용이 비어" in e for e in F.check([{**good, "places": [{**good["places"][0], "quote": " "}]}]))
assert any("회귀 시험" in e for e in F.check([{k: v for k, v in false.items() if k not in ("regression", "issue")}]))
assert any("ID 는" in e for e in F.check([{**good, "id": "x"}])) and any("등급" in e for e in F.check([{**good, "grade": "S"}]))
for out in (whole, split):
    assert F.in_build(LIST, out) == {good["id"]: True, conf["id"]: True, gone["id"]: False, false["id"]: False, hold["id"]: False}
half = fid({**conf, "places": [conf["places"][0], {**conf["places"][1], "art": "제4조"}]})
assert not F.in_build([half], whole)[half["id"]], "한쪽 조문만 맞으면 같은 충돌이 아니다"
assert F.check(F.load()) == [], "저장소의 목록"
# 원문 대조: 띄어쓰기와 가운뎃점 글자꼴은 무시하고, 없는 글은 잡는다
snap = T / "2026-12-09"
(snap / "law/body").mkdir(parents=True)
jsonl(snap / "law/catalog.jsonl", [{"serial": "1", "law_id": "9001"}])
(snap / "law/body/1.xml").write_text("<a><b>제5조의2 ① 갑ㆍ을은</b><c>제9항에 따른다</c></a>", encoding="utf-8")
q = lambda s: F.verify([{**good, "places": [{**good["places"][0], "quote": s}]}], snap)
assert q("갑·을은 제9항에") == [] and q("제8항에") != []

# ---------- #285 보고서 ----------
iss = lambda n, created, closed=None, **k: {"number": n, "title": f"제목 {n} | <b> @x", "created": created, "closed": closed, "pr": False,
                                            "merged": None, "labels": [], "milestone": None, **k}
GH = {"at": "2026-12-12T08:00:00+09:00", "items": [
    iss(1, "2026-12-01T00:00:00Z", labels=["bug"], milestone="가"), iss(2, "2026-12-10T00:00:00Z", labels=["false-positive"]),
    iss(3, "2026-12-01T00:00:00Z", "2026-12-11T00:00:00Z", labels=["bug"], milestone="가"),
    iss(4, "2026-12-01T00:00:00Z", "2026-12-02T00:00:00Z"),
    iss(5, "2026-12-10T00:00:00Z", "2026-12-11T00:00:00Z", pr=True, merged="2026-12-11T00:00:00Z"),
    iss(6, "2026-12-10T00:00:00Z", "2026-12-11T00:00:00Z", pr=True)]}


def build(commit, finished, out=whole):
    r, d = M.collect(out, commit)
    return {"type": "build", "row": {**r, "finished": finished}, "detail": d, "findings_in_build": F.in_build(LIST, out)}


d = T / "r"
R.apply(d, [build(C1, "2026-12-11T07:00:00+09:00")])
text = R.render(d, DAY, GH, LIST)
assert text.count("첫 보고") == 3 and "사라진 발견" not in text and "거짓인 발견" not in text and "보류한 발견" not in text
assert text.count("### A · 없는 항 인용") == 1 and "### C · 권한 충돌" in text and "마지막 빌드에 없는 1건" in text
assert "제9항에 &#124; 따른 &#123;&#123;x" in text and "<b>" not in text and "@x" not in text
assert "| 열린 버그 이슈 | 2 | 변화 없음" in text and "### 머지된 PR 1건" in text and "/pull/5)" in text and "### 닫힌 이슈 1건" in text
assert "| 가 | 1 | 1 | 50% |" in text and (d / "reports/latest.md").read_bytes() == (d / "reports/2026-12-12.md").read_bytes()
marked = {x["id"]: x["in_build"] for x in M.records(d / "data/findings.jsonl")}
assert marked[gone["id"]] is False and marked[good["id"]] is True, "사라진 발견은 지우지 않고 표시한다"
for k in set(re.findall(r"\[\^(\w)\]", text)):
    assert f"[^{k}]: " in text, f"각주 {k}"
for svg in (d / "reports/charts/2026-12-12").iterdir():
    ET.parse(svg)
    assert f"charts/2026-12-12/{svg.name}" in text
# 같은 입력이면 파일 전체가 바이트까지 같다
tree = lambda p: {str(x.relative_to(p)): x.read_bytes() for x in sorted(p.rglob("*")) if x.is_file()}
before = tree(d)
R.apply(d, [build(C1, "2026-12-11T07:00:00+09:00")])
R.render(d, DAY, GH, LIST)
assert tree(d) == before
# 사람이 쓴 코멘트는 다시 만들어도 남는다. 표시 줄이 망가지면 지우지 않고 멈춘다
latest = d / "reports/latest.md"
note = "이번 주는 **링커**를 고쳤습니다.\n\n- \\1 {{date}} 그대로"
latest.write_text(latest.read_text().replace(R.START + "\n", R.START + "\n" + note))
R.render(d, date(2026, 12, 13), GH, LIST)
assert R.read_comment(latest) == note and note in (d / "reports/2026-12-13.md").read_text()
saved = latest.read_text()
latest.write_text(saved.replace(R.END, ""))
raises(lambda: R.render(d, DAY, GH, LIST), "코멘트")
assert note in latest.read_text()
latest.write_text(saved)
# 두 번째 빌드: 앞 빌드와 비교. 늦게 온 옛 빌드는 세부 값을 덮지 않는다
up = build(C2, "2026-12-12T07:00:00+09:00")
up["row"]["corpora"]["law"]["refs_ok"] -= 1
R.apply(d, [up, build(C3, "2026-12-01T07:00:00+09:00")])
assert M.load(d / "data/build.json")["commit"] == C2
text = R.render(d, DAY, GH, LIST)
assert "첫 보고" not in text and "-1.00%p · 앞 빌드(2026-12-11)" in text and "변화 없음 · 앞 빌드" in text
# GitHub 을 못 읽으면 그 자리만 "갱신 실패(시각)"
text = R.render(d, DAY, {"at": "2026-12-12T08:00:00+09:00", "error": "x"}, LIST)
assert text.count("갱신 실패(2026-12-12 08:00)") == 3 and "### C · 권한 충돌" in text
# 발견 목록이 비었거나, 빌드와 맞춰 보지 않았을 때
assert "대조 끝난 발견 없음" in R.render(d, DAY, GH, [])
fresh = fid({**good, "places": [{**good["places"][0], "art": "제6조"}]})
text = R.render(d, DAY, GH, [fresh])
assert "대조 끝난 발견 없음" in text and "맞춰 보지 않은 1건" in text
raises(lambda: R.render(d, DAY, GH, [good, good]), "두 번")
# 빌드 실패는 지표 없이 진행 상황에만. 다음 빌드가 성공하면 사라진다
n_rows = len(M.read_rows(d / "data/metrics.jsonl"))
R.apply(d, [{"type": "failure", "at": "2026-12-12T09:00:00+09:00", "commit": C3, "snapshot": "2026-12-09"}] * 2)
text = R.render(d, DAY, GH, LIST)
assert text.count("**전체 빌드 실패**") == 1 and len(M.read_rows(d / "data/metrics.jsonl")) == n_rows
R.apply(d, [build("e" * 40, "2026-12-12T10:00:00+09:00")])
assert "전체 빌드 실패" not in R.render(d, DAY, GH, LIST)
# 지표도 빌드도 없을 때, 값이 비었을 때
R.render(T / "empty", DAY, None, LIST)
hole = build(C1, "2026-12-11T07:00:00+09:00")
hole["row"]["corpora"]["law"] = dict.fromkeys(M.CORPUS_KEYS)
R.apply(T / "hole", [hole])
assert "| 유효 인용률 | 모름 | 첫 보고 |" in R.render(T / "hole", DAY, GH, LIST)
assert R.p2(99.9999) == "99.99%" and R.p2(100) == "100.00%"
assert R.known_limits((ROOT / "README.md").read_text(encoding="utf-8")).startswith("> "), "README 의 한계 절을 찾음"
# 민감 정보
assert R.guard(d) == []
(d / "reports/x.md").write_text("경로 /ho" + "me/someone/build")
assert any("reports/x.md" in h for h in R.guard(d))

# ---------- 견본 빌드로 끝에서 끝까지 ----------
out = T / "sample"
subprocess.run([sys.executable, str(ROOT / "ksem/klawc.py"), "all", "--raw", str(ROOT / "tests/samples/sample"), "--out", str(out / "law")],
               check=True, capture_output=True)
cli = lambda *a: subprocess.run([sys.executable, "-I", *map(str, a)], check=True, capture_output=True, text=True)
cli(ROOT / "scripts/ir_metrics.py", "pack", out, "--commit", C1, "--to", T / "in", "--snap", snap)
cli(ROOT / "scripts/ir_report.py", "apply", T / "s", *(T / "in").glob("*.json"))
cli(ROOT / "scripts/ir_metrics.py", "check", T / "s/data/metrics.jsonl")
cli(ROOT / "scripts/ir_report.py", "render", T / "s", "--date", DAY)
m = M.read_rows(T / "s/data/metrics.jsonl")[0]["corpora"]["law"]
assert m["laws"] > 0 and m["units"] > 0 and m["grade_a"] is not None and m["audit_declarations"] is None
shutil.rmtree(T)
print("PASS: IR 보고서 시험")

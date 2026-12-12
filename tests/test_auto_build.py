"""자동 빌드 감시 기능 시험."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest import mock


ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
sys.path.insert(0, str(ROOT / "ksem"))

import auto_build
import kbuild
import source_audit
import xml.etree.ElementTree as ET


with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    (root / "main.py").write_text("print('ok')\n", encoding="utf-8")
    (root / ".git").mkdir()
    (root / ".git" / "HEAD").write_text("ref: refs/heads/test\n", encoding="utf-8")
    (root / ".lake").mkdir()
    (root / ".lake" / "output.txt").write_text("ignored\n", encoding="utf-8")
    (root / "__pycache__").mkdir()
    (root / "__pycache__" / "main.pyc").write_bytes(b"ignored")

    first = auto_build.snapshot(root)
    assert set(first) == {"main.py"}, first

    (root / ".git" / "HEAD").write_text("changed\n", encoding="utf-8")
    (root / ".lake" / "output.txt").write_text("changed\n", encoding="utf-8")
    assert auto_build.snapshot(root) == first
    (root / "README.md").write_text("report\n", encoding="utf-8")
    assert auto_build.snapshot(root, ignore={"README.md"}) == first

    (root / "main.py").write_text("print('changed')\n", encoding="utf-8")
    changed = auto_build.snapshot(root)
    assert changed != first

    stable = auto_build.wait_for_stable_snapshot(
        root,
        first,
        interval=0.01,
        debounce=0.02,
    )
    assert stable == changed

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    snapshot = root / "snapshot"
    expected_roots = {
        "law": "법령",
        "admrul": "AdmRulService",
        "ordin": "LawService",
        "detc": "DetcService",
        "decc": "PrecService",
        "expc": "ExpcService",
        "licbyl": "ListService",
        "prec": "PrecService",
        "trty": "BothTrtyService",
    }
    for category, root_tag in expected_roots.items():
        directory = snapshot / category
        directory.mkdir(parents=True)
        (directory / "catalog.jsonl").write_text(
            '{"serial":"1"}\n' + ('{"serial":"2"}\n' if category == "licbyl" else ""),
            encoding="utf-8",
        )
        subdir = "list" if category == "licbyl" else "body"
        source_dir = directory / subdir
        source_dir.mkdir()
        (source_dir / "sample.xml").write_text(
            f"<{root_tag}><text>본문</text></{root_tag}>",
            encoding="utf-8",
        )
    dry_run = subprocess.run(
        [
            sys.executable,
            str(ROOT / "ksem" / "kbuild.py"),
            "full",
            "--snap",
            str(snapshot),
            "--out",
            str(root / "kbuild-output"),
            "--dry-run",
        ],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    )
    assert dry_run.returncode == 0, dry_run.stderr
    plan = json.loads(dry_run.stdout)
    assert set(plan["source_types"]) == set(expected_roots)
    assert plan["detc"] == str(snapshot / "detc" / "body")

    no_detc = subprocess.run(
        [
            sys.executable,
            str(ROOT / "ksem" / "kbuild.py"),
            "full",
            "--snap",
            str(snapshot),
            "--out",
            str(root / "kbuild-no-detc"),
            "--no-detc",
            "--dry-run",
        ],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    )
    assert no_detc.returncode == 0, no_detc.stderr
    assert json.loads(no_detc.stdout)["detc"] is None

    runs = []

    class FakeRun:
        def __init__(self, out, mode, info):
            self.steps = []
            runs.append(self)

        def step(self, name, command, cwd=None):
            self.steps.append((name, command))

        def finish(self):
            pass

    with mock.patch.object(kbuild, "Run", FakeRun):
        kbuild.cmd_full(
            argparse.Namespace(
                snap=str(snapshot),
                out=str(root / "full-output"),
                date="",
                jobs=2,
                no_lean=True,
                no_sem=True,
                lake=False,
                detc=True,
                dry_run=False,
                law_only=False,
            )
        )
    assert [name for name, _ in runs[0].steps] == [
        "all-source-xml-audit",
        "law+admrul",
        "ordin",
        "doc detc",
        "doc prec",
        "doc expc",
        "doc decc",
        "doc trty",
        "doc licbyl",
    ]
    # 법령 아닌 원문은 법령을 문맥으로, 법령 빌드의 규범을 비교 대상으로 받는다. 별표는 법령 원문을 다른 경로로 읽는다 (#258)
    by_name = dict(runs[0].steps)
    prec, byl = by_name["doc prec"], by_name["doc licbyl"]
    assert prec[prec.index("--doc") + 1] == "prec" and prec[prec.index("--norms-from") + 1] == str(root / "full-output" / "law")
    assert byl[byl.index("--raw") + 1] == str(root / "full-output" / "licbyl-src")
    assert (root / "full-output" / "licbyl-src").resolve() == (snapshot / "law" / "body").resolve()
    assert "--semantic-scope" in runs[0].steps[0][1]

    (snapshot / "prec" / "body" / "invalid.xml").write_text(
        "<PrecService>",
        encoding="utf-8",
    )
    output = root / "output"
    assert source_audit.main([
        "--snap",
        str(snapshot),
        "--out",
        str(output),
        "--jobs",
        "2",
        "--semantic-scope",
        "law+admrul",
    ]) == 1
    result = json.loads((output / "source_audit.json").read_text(encoding="utf-8"))
    assert result["category_count"] == 9
    assert result["invalid_xml_files"] == 1
    assert result["categories"]["law"]["body"]["root_tags"] == {"법령": 1}
    assert result["categories"]["licbyl"]["mode"] == "list-only"
    assert result["categories"]["licbyl"]["body_missing_records"] is None
    assert result["categories"]["licbyl"]["list"]["xml_valid"] == 1
    assert result["categories"]["prec"]["body"]["xml_invalid"] == 1
    assert result["semantic_scope"] == ["law+admrul"]

    # 글자 수는 읽기 단위 경계와 상관없이 ET.parse 로 센 값과 같아야 한다(tail 누락 방지, #129 리뷰)
    big = root / "big.xml"
    big.write_text(
        "<법령>" + "".join(f"<p>본문{i}<b>굵게</b>꼬리{i}문장</p>" for i in range(20000)) + "</법령>",
        encoding="utf-8",
    )
    exact = sum(
        len(text)
        for element in ET.parse(big).getroot().iter()
        for text in (element.text, element.tail)
        if text and text.strip()
    )
    assert source_audit._scan_xml(str(big))[1:] == (40001, exact, ""), source_audit._scan_xml(str(big))

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    marker = root / "build.txt"
    rc = auto_build.run_command(
        [sys.executable, "-c", f"open({str(marker)!r}, 'w').write('ran')"],
        root,
    )
    assert rc == 0
    assert marker.read_text(encoding="utf-8") == "ran"
    previous_log = auto_build.run_command.last_log
    rc = auto_build.run_command([str(root / "missing-command")], root)
    assert rc == 127
    assert not previous_log.exists()
    assert "실행 파일을 찾을 수 없습니다" in auto_build.run_command.last_log.read_text(
        encoding="utf-8"
    )

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    log = root / "failure.log"
    log.write_text("build failed\n", encoding="utf-8")

    def missing_gh(command, **kwargs):
        if command[0] == "git":
            return subprocess.CompletedProcess(command, 0, stdout="test\n", stderr="")
        raise FileNotFoundError("gh")

    with mock.patch.object(auto_build.subprocess, "run", side_effect=missing_gh):
        assert not auto_build.register_failure_issue(log, ["bash"], 1, "124")
    with mock.patch.object(
        auto_build.subprocess, "run", side_effect=FileNotFoundError("git")
    ):
        body = auto_build.format_failure_issue(log, ["bash"], 1)
    assert "- 브랜치: `unknown`" in body

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    log = root / "failure.log"
    log.write_text("build failed\n", encoding="utf-8")

    def malformed_issue_list(command, **kwargs):
        if command[0] == "git":
            return subprocess.CompletedProcess(command, 0, stdout="test\n", stderr="")
        return subprocess.CompletedProcess(command, 0, stdout="{}", stderr="")

    with mock.patch.object(
        auto_build.subprocess, "run", side_effect=malformed_issue_list
    ):
        assert not auto_build.register_failure_issue(log, ["bash"], 1, None)

with tempfile.TemporaryDirectory() as td:
    log = Path(td) / "failure.log"
    log.write_text(
        "error: /home/alice/private/repo/Main.lean:5\n"
        r"error: C:\Users\alice\repo\Other.lean:8" + "\n",
        encoding="utf-8",
    )
    body = auto_build.format_failure_issue(
        log,
        ["/home/alice/private/venv/bin/python", "scripts/check.sh"],
        1,
    )
    assert "/home/alice" not in body
    assert r"C:\Users\alice" not in body
    assert "Main.lean" in body
    assert "Other.lean" in body
    redacted = auto_build.redact_local_paths("FAIL(/tmp/tmp.abc/sample/lean)")
    assert redacted == "FAIL(<local-path>/lean)", redacted

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    run_count = [0]
    wait_count = [0]

    def fake_run_command(command, cwd):
        run_count[0] += 1
        if run_count[0] == 2:
            (root / "during-build.py").write_text("changed\n", encoding="utf-8")
            return 0
        if run_count[0] == 3:
            raise KeyboardInterrupt
        return 0

    def fake_wait_for_change(path, previous, *, interval, debounce, ignore):
        wait_count[0] += 1
        if wait_count[0] == 1:
            (root / "trigger.py").write_text("changed\n", encoding="utf-8")
        current = auto_build.snapshot(path, ignore=ignore)
        if wait_count[0] == 2:
            assert auto_build.changed_files(previous, current) == {"during-build.py"}
        return current

    with (
        mock.patch.object(auto_build, "ROOT", root),
        mock.patch.object(auto_build, "run_command", side_effect=fake_run_command),
        mock.patch.object(
            auto_build,
            "wait_for_stable_snapshot",
            side_effect=fake_wait_for_change,
        ),
    ):
        assert auto_build.main(
            ["--interval", "0.01", "--debounce", "0", "--", "fake-command"]
        ) == 0
    assert run_count[0] == 3
    assert wait_count[0] == 2

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    (root / "README.md").write_text("initial report\n", encoding="utf-8")
    (root / "source.py").write_text("initial\n", encoding="utf-8")
    run_count = [0]
    wait_count = [0]

    def fake_run_command(command, cwd):
        run_count[0] += 1
        return 0

    fake_run_command.last_log = root / "check.log"
    fake_run_command.last_elapsed = 1

    def fake_update_report(readme_path, log_path, elapsed):
        readme_path.write_text(f"report {run_count[0]}\n", encoding="utf-8")
        return True

    def fake_wait_for_one_change(path, previous, *, interval, debounce, ignore):
        wait_count[0] += 1
        current = auto_build.snapshot(path, ignore=ignore)
        if wait_count[0] == 1:
            (root / "source.py").write_text("changed\n", encoding="utf-8")
            return auto_build.snapshot(path, ignore=ignore)
        assert current == previous
        raise KeyboardInterrupt

    with (
        mock.patch.object(auto_build, "ROOT", root),
        mock.patch.object(auto_build, "run_command", fake_run_command),
        mock.patch.object(
            auto_build,
            "wait_for_stable_snapshot",
            side_effect=fake_wait_for_one_change,
        ),
        mock.patch.object(
            auto_build, "update_readme_build_report", side_effect=fake_update_report
        ),
    ):
        assert auto_build.main(["--interval", "0.01", "--debounce", "0"]) == 0
    assert run_count[0] == 2
    assert wait_count[0] == 2

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    readme = root / "README.md"
    readme.write_text(
        "앞\n\n"
        "코퍼스 스냅샷: 2026-12-09; 코드 검증: "
        "<!-- AUTO_BUILD_DATE -->2020-01-01<!-- /AUTO_BUILD_DATE -->\n\n"
        "### 최근 전체 빌드 결과\n\n이전 내용\n\n---\n\n뒤\n",
        encoding="utf-8",
    )
    log = root / "check.log"
    log.write_text(
        "PASS: 회귀 시험 (1s)\n"
        "PASS: 분석 시험 (1s)\n"
        "DONE: 1. 빌드 (12s)\n"
        "DONE: 2. 검증 (8s)\n"
        "총 실행 시간: 20s\n"
        "info: axiom audit ok: 837 declarations\n"
        "lean warnings: 3\n"
        "CHECK OK\n",
        encoding="utf-8",
    )
    assert auto_build.update_readme_build_report(readme, log, 20)
    report = readme.read_text(encoding="utf-8")
    assert "`CHECK OK`" in report
    assert "전체 20초" in report
    assert "837개 선언 통과" in report
    assert "성공한 `PASS:` 항목 2개" in report
    assert "`1. 빌드`: 12초" in report
    assert "코퍼스 스냅샷: 2026-12-09" in report
    assert "<!-- AUTO_BUILD_DATE -->2020-01-01" not in report
    assert "<!-- AUTO_BUILD_DATE -->" in report
    assert "전체 코드 검증 실행일:" in report

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    corpus_out = root / "build"
    for name in ("law", "law_admrul", "ordin"):
        directory = corpus_out / name
        directory.mkdir(parents=True)
        laws = 15 if name == "law_admrul" else 5
        (directory / "summary.json").write_text(
            json.dumps({
                "laws": laws,
                "refs": 12,
                "refs_ok": 10,
                "roundtrip_checked": 20,
                "roundtrip_ok": 19,
                "faults": {"A/danglingArticle": 2, "M/delegationUnreceived": 1},
            }),
            encoding="utf-8",
        )
        (directory / "coverage.json").write_text(
            '{"units": 100, "parsed": 90, "resolved": 3, '
            '"quantity_conflicts": 1, "definition_conflicts": 2, '
            '"typing_candidates": 4}',
            encoding="utf-8",
        )
        if name == "law_admrul":
            (directory / "lake.log").write_text(
                "info: axiom audit ok: 12 declarations\n",
                encoding="utf-8",
            )
        for filename in (
            "conflicts.jsonl",
            "resolved.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "typing.jsonl",
        ):
            count = (
                4 if name == "law"
                else 2 if name == "law_admrul"
                else 1
            ) if filename == "resolved.jsonl" else 1
            contents = "".join(
                json.dumps({"why": "묵시적 특별규정"}) + "\n"
                for _ in range(count)
            )
            (directory / filename).write_text(contents, encoding="utf-8")
    source_categories = {}
    for code in (
        "law",
        "admrul",
        "ordin",
        "detc",
        "decc",
        "expc",
        "licbyl",
        "prec",
        "trty",
    ):
        body_files = 0 if code == "licbyl" else 1
        list_files = 1 if code == "licbyl" else 0
        source_categories[code] = {
            "catalog_records": 1,
            "body_missing_records": None if code == "licbyl" else 0,
            "mode": "list-only" if code == "licbyl" else "body",
            "body": {
                "files": body_files,
                "xml_valid": body_files,
                "xml_invalid": 0,
                "text_characters": 10,
            },
            "list": {
                "files": list_files,
                "xml_valid": list_files,
                "xml_invalid": 0,
                "text_characters": 0,
            },
        }
    (corpus_out / "source_audit.json").write_text(
        json.dumps({
            "semantic_scope": ["law+admrul", "ordin", "detc"],
            "categories": source_categories,
        }),
        encoding="utf-8",
    )
    readme = root / "README.md"
    readme.write_text(
        "## 📊 한눈에 보는 검증 결과\n\n"
        "| 검증 대상 코퍼스 | 규모 | 핵심 지표 | Lean 4 커널 검증 결과 |\n"
        "|---|---|---|---|\n"
        "| **법령·행정규칙 통합 (`law` + `admrul`)** | old |\n"
        "| **법률 등** | stale |\n"
        "| **자치법규 (1차분)** | stale |\n"
        "<details>\n<summary><b>통합 코퍼스(legacy)</b></summary>\n"
        "old counts\n</details>\n",
        encoding="utf-8",
    )
    assert auto_build.update_readme_corpus_report(
        readme,
        Path("/data/snap/2026-12-09"),
        corpus_out,
        completed_date="2026-12-11",
    )
    assert auto_build.update_readme_corpus_report(
        readme,
        Path("/data/snap/2026-12-09"),
        corpus_out,
        completed_date="2026-12-11",
    )
    report = readme.read_text(encoding="utf-8")
    assert "입력 스냅샷: **2026-12-09**" in report
    assert "코퍼스 재분석 완료: **2026-12-11**" in report
    assert "90/100 (90.00%)" in report
    assert "**2**" in report
    assert "| **법령·행정규칙 통합 (`law` + `admrul`)** | **15건** |" in report
    assert "Lean 감사 **12개 선언**" in report
    assert "**법률 등**" not in report
    assert "자치법규 (1차분)" not in report
    assert "통합 코퍼스(legacy)" not in report
    # 원문 유형별 감사(source_audit.json)가 없는 예전 산출물도 보고는 갱신하고 그 절만 뺀다 (#129 리뷰)
    (corpus_out / "source_audit.json").rename(corpus_out / "source_audit.json.bak")
    assert auto_build.update_readme_corpus_report(
        readme,
        Path("/data/snap/2026-12-09"),
        corpus_out,
        completed_date="2026-12-11",
    )
    assert "전체 원문 분류 처리 현황" not in readme.read_text(encoding="utf-8")
    (corpus_out / "source_audit.json.bak").rename(corpus_out / "source_audit.json")
    assert "전체 코퍼스의 논리·배타 조건 해소 세부 내역 (2건)" in report
    assert "`묵시적 특별규정`: **2건**" in report
    assert "`묵시적 특별규정`: **4건**" not in report
    assert "| old |" not in report
    assert "전체 원문 분류 처리 현황" in report
    assert "| 헌재결정례 | 1 | 1/1 |" in report
    assert "| licbyl 목록 | 1 | 0/0 | 1/1 | — |" in report
    assert "licbyl은 목록 XML만 있어 본문 분석을 하지 않습니다." in report
    # 분할 수는 상수가 아니다 (#200): 빌드 로그가 없으면 분할 문장이 없고,
    # 빌드 로그의 감사 줄을 더했으면 첫 줄(법령) 뒤의 줄 수를 쓴다
    assert "16개 분할" not in report and "분할 빌드의 합계" not in report
    blog = corpus_out / "build.log"
    blog.write_text("axiom audit ok: 12 declarations\n" + "axiom audit ok: 5 declarations\n" * 3, encoding="utf-8")
    assert auto_build.update_readme_corpus_report(
        readme, Path("/data/snap/2026-12-09"), corpus_out, completed_date="2026-12-11", build_log=blog)
    report_log = readme.read_text(encoding="utf-8")
    assert "자치법규는 3개 분할 빌드의 합계라" in report_log, report_log[-800:]
    assert "법령 아닌 원문의 규범 분석" not in report_log
    # 판례 빌드가 있으면 표에 실리고, 그 감사 줄은 자치법규 수에 섞이지 않는다 (#258)
    prec_out = corpus_out / "prec"
    prec_out.mkdir()
    (prec_out / "summary.json").write_text(json.dumps({
        "laws": 5, "refs": 7, "refs_ok": 6, "doc": "prec", "doc_stats": {"docs": 4, "docs_read": 3},
        "faults": {"M/danglingArticle": 2, "M/citeOrder": 1}}), encoding="utf-8")
    (prec_out / "coverage.json").write_text(json.dumps({"units": 10, "parsed": 8}), encoding="utf-8")
    blog.write_text("axiom audit ok: 12 declarations\n" + "axiom audit ok: 5 declarations\n" * 3
                    + "[kbuild] lake build prec: lake build\naxiom audit ok: 9 declarations\n[kbuild] ok\n", encoding="utf-8")
    assert auto_build.update_readme_corpus_report(
        readme, Path("/data/snap/2026-12-09"), corpus_out, completed_date="2026-12-11", build_log=blog)
    report_doc = readme.read_text(encoding="utf-8")
    assert "자치법규는 3개 분할 빌드의 합계라" in report_doc
    assert "| 판례 | 3/4 | 6/7 | 8/10 (80.00%) | 2 | 0 | 0 |" in report_doc, report_doc[-2500:]
    assert "규범 분석(판결요지·주문), 인용 대조" in report_doc

with tempfile.TemporaryDirectory() as td:
    corpus_out = Path(td)
    law_admrul = corpus_out / "law_admrul"
    law_admrul.mkdir()
    for shard_name in ("p00", "p01"):
        shard = law_admrul / shard_name
        shard.mkdir()
        (shard / "summary.json").write_text(
            json.dumps({
                "laws": 9,
                "refs": 10,
                "refs_ok": 8,
                "roundtrip_checked": 7,
                "roundtrip_ok": 6,
                "faults": {"A/danglingArticle": 2},
            }),
            encoding="utf-8",
        )
        (shard / "coverage.json").write_text(
            '{"units": 5, "parsed": 4}',
            encoding="utf-8",
        )
        (shard / "lake.log").write_text(
            "info: axiom audit ok: 12 declarations\n",
            encoding="utf-8",
        )
        for filename in (
            "conflicts.jsonl",
            "resolved.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "typing.jsonl",
        ):
            (shard / filename).write_text("", encoding="utf-8")
    metrics = auto_build._corpus_metrics(corpus_out, "law")
    assert metrics["laws"] == 9
    assert metrics["refs"] == 20
    assert metrics["structural_faults"] == 4
    assert metrics["audit_declarations"] == 24
    (law_admrul / "p02").mkdir()
    assert auto_build._corpus_metrics(corpus_out, "law") == {}
    try:
        auto_build._format_corpus_row("test", {})
    except ValueError as exc:
        assert "laws" in str(exc)
    else:
        raise AssertionError("missing corpus metrics should fail explicitly")

assert auto_build.mode_command("lean", {"lean/KLawC/Core.lean"})[0:2] == [
    "bash",
    "scripts/lake_gate.sh",
]
assert auto_build.mode_command("guide", {"docs/guide/ko/test.md"}) == [
    "python3",
    "scripts/guide_check.py",
    "--strict",
]
assert auto_build.mode_command("auto", {"lean/KLawC/Examples/Yaksa.lean"})[0:2] == [
    "bash",
    "scripts/lake_gate.sh",
]
# 결과에 닿는 파일은 전체 코퍼스 (#135): 커널, 파이프라인 모듈, 의존성, 툴체인
for _name in ("lean/KLawC/Core.lean", "lean/KLawC/Theories/Fit.lean", "ksem/analysis.py", "ksem/knp.py",
              "ksem/kfine.py", "ksem/_ksem_fast.c", "requirements.txt", "lean-toolchain", "compiler/resolve.py"):
    assert auto_build.mode_command("auto", {_name}) == ["__KLAW_CORPUS__"], _name
assert auto_build.mode_command("auto", {"scripts/render_review.py"}) == ["bash", "scripts/check.sh"]
assert auto_build.mode_command("auto", {"docs/guide/ko/test.md"}) == [
    "python3",
    "scripts/guide_check.py",
    "--strict",
]
assert auto_build.mode_command("auto", {"ksem/ksem.py"}) == ["__KLAW_CORPUS__"]

print("자동 빌드 감시 시험 ok")

"""Python(KLAW_RUST=0) vs Rust(KLAW_RUST=1) 파이프라인 동등성·통합 시험.

실행:
  pytest -v tests/test_rust_pipeline.py
  python -I tests/test_rust_pipeline.py
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import pytest


ROOT = Path(__file__).resolve().parent.parent
SAMPLES = ROOT / "tests" / "samples"
KLAWC = ROOT / "ksem" / "klawc.py"
SOURCE_AUDIT = ROOT / "ksem" / "source_audit.py"
KBUILD = ROOT / "ksem" / "kbuild.py"

JSONL_FILES = (
    "faults.jsonl",
    "conflicts.jsonl",
    "conflict_groups.jsonl",
    "resolved.jsonl",
    "quantity_conflicts.jsonl",
    "definition_conflicts.jsonl",
    "typing.jsonl",
    "fines.jsonl",
    "farkas_conflicts.jsonl",
    "penalty_targets.jsonl",
    "brackets.jsonl",
    "equiv.jsonl",
    "caps.jsonl",
    "mirrors.jsonl",
    "deleg.jsonl",
    "amend_impact.jsonl",
    "quorum.jsonl",
)


def _rust_env(rust: bool, extra: dict[str, str] | None = None) -> dict[str, str]:
    env = os.environ.copy()
    env["KLAW_RUST"] = "1" if rust else "0"
    env.setdefault("PYTHONUTF8", "1")
    env.setdefault("PYTHONIOENCODING", "utf-8")
    if not rust:
        env.pop("KLAW_RUST_BIN", None)
    if extra:
        env.update(extra)
    return env


def _run_py(script: Path, args: list[str], *, rust: bool, extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(script), *args],
        cwd=ROOT,
        env=_rust_env(rust, extra_env),
        text=True,
        encoding="utf-8",
        capture_output=True,
        check=False,
    )


def _read_json(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def _read_jsonl(path: Path) -> list:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def _norm_path_map(obj: dict, *, ephemeral_stage: bool = False) -> dict:
    if ephemeral_stage:
        out = {}
        for k, v in obj.items():
            parts = Path(k).parts
            key = "/".join(parts[-2:]) if len(parts) >= 2 else Path(k).name
            out[key] = v
        return out
    return {os.path.normcase(str(Path(k).resolve())): v for k, v in obj.items()}


def _norm_sig(sig: list) -> list:
    out = list(sig)
    for idx in (1, 3, 6):
        if idx < len(out) and isinstance(out[idx], str) and out[idx]:
            parts = []
            for p in out[idx].split(","):
                if not p:
                    continue
                pp = Path(p)
                normed = str(pp.resolve()) if pp.exists() else os.path.abspath(p)
                parts.append(os.path.normcase(normed))
            out[idx] = ",".join(parts)
    return out


def assert_klawc_outputs_equivalent(
    py_out: Path,
    rs_out: Path,
    *,
    no_sem: bool = False,
    no_lean: bool = False,
    ephemeral_stage: bool = False,
) -> None:
    def walk_rel(base: Path) -> set[str]:
        found: set[str] = set()
        for cur, dirs, files in os.walk(base):
            dirs[:] = [d for d in dirs if d not in (".lake", "build", "_rec")]
            for name in files:
                if name in (
                    "build_stages.json",
                    "build_status.json",
                    "_parse_cache.pkl",
                    "_parse_cache.rust.jsonl",
                    "_rec_cache.pkl",
                    "_rec_index.pkl",
                    "_knp_cache.rust.jsonl",
                    "check_symbols.json",
                    "state.json",
                ):
                    continue
                rel = Path(cur).joinpath(name).relative_to(base).as_posix()
                found.add(rel)
        return found

    py_files = walk_rel(py_out)
    rs_files = walk_rel(rs_out)
    assert py_files == rs_files, f"file set mismatch:\n  only python: {sorted(py_files - rs_files)}\n  only rust: {sorted(rs_files - py_files)}"

    assert _read_json(py_out / "summary.json") == _read_json(rs_out / "summary.json")
    assert (py_out / "summary.json").read_bytes() == (rs_out / "summary.json").read_bytes()

    if not no_sem:
        py_cov = _read_json(py_out / "coverage.json")
        rs_cov = _read_json(rs_out / "coverage.json")
        py_cov.pop("grammar_version", None)
        rs_cov.pop("grammar_version", None)
        py_cov.pop("readings_truncated", None)
        rs_cov.pop("readings_truncated", None)
        assert py_cov == rs_cov

    for jf in JSONL_FILES:
        if no_sem and jf in (
            "conflicts.jsonl",
            "conflict_groups.jsonl",
            "resolved.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "typing.jsonl",
            "fines.jsonl",
            "farkas_conflicts.jsonl",
            "penalty_targets.jsonl",
        ):
            continue
        assert _read_jsonl(py_out / jf) == _read_jsonl(rs_out / jf), f"JSONL mismatch in {jf}"
        py_j = py_out / jf
        rs_j = rs_out / jf
        if py_j.exists() and rs_j.exists():
            assert py_j.read_bytes() == rs_j.read_bytes(), f"raw bytes mismatch in {jf}"

    if not no_sem and (py_out / "sem").is_dir():
        py_sems = sorted(p.name for p in (py_out / "sem").glob("*.jsonl"))
        rs_sems = sorted(p.name for p in (rs_out / "sem").glob("*.jsonl"))
        assert py_sems == rs_sems
        for name in py_sems:
            py_rows = _read_jsonl(py_out / "sem" / name)
            rs_rows = _read_jsonl(rs_out / "sem" / name)
            for row in py_rows:
                if row.get("_meta"):
                    row.pop("version", None)
                row.pop("readings_truncated", None)
            for row in rs_rows:
                if row.get("_meta"):
                    row.pop("version", None)
                row.pop("readings_truncated", None)
            assert py_rows == rs_rows, f"sem/{name} mismatch"

    py_state = _read_json(py_out / "state.json")
    rs_state = _read_json(rs_out / "state.json")
    assert py_state["sha256"] == rs_state["sha256"]
    assert py_state["edges"] == rs_state["edges"]
    if not ephemeral_stage:
        assert _norm_sig(py_state["args_sig"])[1:] == _norm_sig(rs_state["args_sig"])[1:]
    else:
        py_sig = _norm_sig(py_state["args_sig"])
        rs_sig = _norm_sig(rs_state["args_sig"])
        assert py_sig[2] == rs_sig[2]
        assert py_sig[4] == rs_sig[4]
        assert py_sig[5] == rs_sig[5]
        assert py_sig[7:] == rs_sig[7:]
    assert (py_state["files_sha256"] is None) == (rs_state["files_sha256"] is None)
    if py_state["files_sha256"] is not None:
        assert _norm_path_map(py_state["files_sha256"], ephemeral_stage=ephemeral_stage) == _norm_path_map(
            rs_state["files_sha256"], ephemeral_stage=ephemeral_stage
        )

    if not no_lean:
        lean_rels = sorted(r for r in py_files if r.startswith("lean/"))
        assert lean_rels, "expected generated lean files"
        for rel in lean_rels:
            assert (py_out / rel).read_bytes() == (rs_out / rel).read_bytes(), f"Lean file differs: {rel}"


@pytest.mark.parametrize(
    ("sample_name", "extra_args"),
    [
        ("sample", []),
        ("sample_ext", []),
        ("sample_tax", ["--no-sem"]),
        ("equiv", ["--no-sem"]),
        ("sample_checks", []),
    ],
)
def test_klawc_all_parity_samples(sample_name: str, extra_args: list[str]) -> None:
    raw = SAMPLES / sample_name
    assert raw.is_dir()
    no_sem = "--no-sem" in extra_args
    no_lean = "--no-lean" in extra_args

    with tempfile.TemporaryDirectory() as td:
        td_path = Path(td)
        py_out = td_path / "py"
        rs_out = td_path / "rs"
        args_base = ["all", "--raw", str(raw), "--jobs", "2", *extra_args]

        r_py = _run_py(KLAWC, [*args_base, "--out", str(py_out)], rust=False)
        assert r_py.returncode == 0, f"python failed ({sample_name}):\n{r_py.stdout}\n{r_py.stderr}"

        r_rs = _run_py(KLAWC, [*args_base, "--out", str(rs_out)], rust=True)
        assert r_rs.returncode == 0, f"rust failed ({sample_name}):\n{r_rs.stdout}\n{r_rs.stderr}"

        assert_klawc_outputs_equivalent(py_out, rs_out, no_sem=no_sem, no_lean=no_lean)


def test_klawc_incremental_part_and_date_parity() -> None:
    raw = SAMPLES / "sample_ext"
    with tempfile.TemporaryDirectory() as td:
        td_path = Path(td)

        # --part and --date parity
        for part in ("0/2", "1/2"):
            py_p = td_path / f"py_{part.replace('/', '_')}"
            rs_p = td_path / f"rs_{part.replace('/', '_')}"
            common = ["all", "--raw", str(raw), "--part", part, "--date", "2026-12-09", "--no-lean", "--jobs", "2"]
            assert _run_py(KLAWC, [*common, "--out", str(py_p)], rust=False).returncode == 0
            assert _run_py(KLAWC, [*common, "--out", str(rs_p)], rust=True).returncode == 0
            assert_klawc_outputs_equivalent(py_p, rs_p, no_lean=True)

        # Rust incremental fast_unchanged + XML modification rebuild
        inc_src = td_path / "inc_src"
        inc_src.mkdir()
        for src_xml in sorted((SAMPLES / "sample").glob("*.xml")):
            (inc_src / src_xml.name).write_bytes(src_xml.read_bytes())

        rs_inc = td_path / "rs_inc"
        inc_args = ["all", "--raw", str(inc_src), "--out", str(rs_inc), "--incremental", "--no-lean", "--jobs", "2"]
        r1 = _run_py(KLAWC, inc_args, rust=True)
        assert r1.returncode == 0, r1.stderr
        st1 = _read_json(rs_inc / "build_stages.json")
        assert st1["completed"] is True and st1["stopped_at"] is None
        assert (rs_inc / "_parse_cache.rust.jsonl").is_file()

        r2 = _run_py(KLAWC, inc_args, rust=True)
        assert r2.returncode == 0, r2.stderr
        st2 = _read_json(rs_inc / "build_stages.json")
        assert st2["completed"] is True and st2["stopped_at"] == "fast_unchanged"
        assert "변경 없음" in r2.stdout

        # Append a harmless comment so file sha256 changes -> incremental re-runs past fast_unchanged
        first_xml = sorted(inc_src.glob("*.xml"))[0]
        first_xml.write_bytes(first_xml.read_bytes() + b"\n<!-- touched -->\n")
        r3 = _run_py(KLAWC, inc_args, rust=True)
        assert r3.returncode == 0, r3.stderr
        st3 = _read_json(rs_inc / "build_stages.json")
        assert st3["completed"] is True and st3["stopped_at"] is None


def test_source_audit_parity() -> None:
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        snap = root / "snap"
        expected_roots = {
            "law": "법령",
            "admrul": "AdmRulService",
            "ordin": "LawService",
            "detc": "DetcService",
            "licbyl": "ListService",
            "prec": "PrecService",
        }
        for category, root_tag in expected_roots.items():
            d = snap / category
            d.mkdir(parents=True)
            (d / "catalog.jsonl").write_text('{"serial":"1"}\n', encoding="utf-8")
            sub = "list" if category == "licbyl" else "body"
            sd = d / sub
            sd.mkdir()
            (sd / "sample.xml").write_text(
                f"<{root_tag}><조><p>본문<!--c-->꼬리</p></조></{root_tag}>",
                encoding="utf-8",
            )

        # Valid snapshot -> exit code 0
        py_ok = root / "py_ok"
        rs_ok = root / "rs_ok"
        c_py = _run_py(SOURCE_AUDIT, ["--snap", str(snap), "--out", str(py_ok), "--jobs", "2", "--semantic-scope", "law+admrul"], rust=False)
        c_rs = _run_py(SOURCE_AUDIT, ["--snap", str(snap), "--out", str(rs_ok), "--jobs", "2", "--semantic-scope", "law+admrul"], rust=True)
        assert c_py.returncode == 0 and c_rs.returncode == 0

        a_py = _read_json(py_ok / "source_audit.json")
        a_rs = _read_json(rs_ok / "source_audit.json")
        assert os.path.normcase(str(Path(a_py.pop("snapshot")).resolve())) == os.path.normcase(str(Path(a_rs.pop("snapshot")).resolve()))
        assert a_py == a_rs

        # Invalid XML -> exit code 1 and matching metrics/files
        (snap / "prec" / "body" / "broken.xml").write_text("<PrecService>", encoding="utf-8")
        py_bad = root / "py_bad"
        rs_bad = root / "rs_bad"
        b_py = _run_py(SOURCE_AUDIT, ["--snap", str(snap), "--out", str(py_bad), "--jobs", "2"], rust=False)
        b_rs = _run_py(SOURCE_AUDIT, ["--snap", str(snap), "--out", str(rs_bad), "--jobs", "2"], rust=True)
        assert b_py.returncode == 1 and b_rs.returncode == 1

        j_py = _read_json(py_bad / "source_audit.json")
        j_rs = _read_json(rs_bad / "source_audit.json")
        j_py.pop("snapshot")
        j_rs.pop("snapshot")
        assert j_py["invalid_xml_files"] == j_rs["invalid_xml_files"] == 1
        assert [e["file"] for e in j_py["categories"]["prec"]["body"]["error_examples"]] == [
            e["file"] for e in j_rs["categories"]["prec"]["body"]["error_examples"]
        ]
        assert j_rs["categories"]["prec"]["body"]["error_examples"][0]["error"]
        j_py["categories"]["prec"]["body"]["error_examples"] = []
        j_rs["categories"]["prec"]["body"]["error_examples"] = []
        assert j_py == j_rs


def test_kbuild_full_and_slice_parity() -> None:
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        snap = root / "2026-12-09"
        law_body = snap / "law" / "body"
        ordin_body = snap / "ordin" / "body"
        detc_body = snap / "detc" / "body"
        law_body.mkdir(parents=True)
        ordin_body.mkdir(parents=True)
        detc_body.mkdir(parents=True)

        for src_xml in sorted((SAMPLES / "sample").glob("*.xml")):
            (law_body / src_xml.name).write_bytes(src_xml.read_bytes())

        (ordin_body / "ord1.xml").write_text(
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            "<LawService>\n"
            "  <법령정보>\n"
            "    <기본정보><법령ID>900001</법령ID><법령명_한글>서울특별시 시험 조례</법령명_한글><법종구분>조례</법종구분></기본정보>\n"
            "    <조문>\n"
            "      <조문단위><조문번호>1</조문번호><조문제목>목적</조문제목><조문내용>제1조(목적) 이 조례는 공공기관의 정보공개에 관한 법률 제1조를 따른다.</조문내용></조문단위>\n"
            "    </조문>\n"
            "  </법령정보>\n"
            "</LawService>\n",
            encoding="utf-8",
        )
        (detc_body / "detc1.xml").write_text(
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            "<DetcService><결정문><종국일자>2021. 1. 1.</종국일자><사건번호>2020헌가1</사건번호>"
            "<심판대상조문>「시험법」 제2조</심판대상조문>"
            "<주문>「시험법」 제2조는 헌법에 합치되지 아니한다. 2023. 12. 31.을 시한으로 개정할 때까지 계속 적용한다.</주문>"
            "</결정문></DetcService>\n",
            encoding="utf-8",
        )
        (detc_body / "detc2.xml").write_text(
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            "<DetcService><결정문><종국일자>2022. 5. 1.</종국일자><사건번호>2021헌마9</사건번호>"
            "<심판대상조문>「시험법」 제1조</심판대상조문>"
            "<주문>「시험법」 제1조는 헌법에 위반된다.</주문>"
            "</결정문></DetcService>\n",
            encoding="utf-8",
        )

        # Dry-run parity
        py_dry = _run_py(KBUILD, ["full", "--snap", str(snap), "--out", str(root / "dry_py"), "--dry-run"], rust=False)
        rs_dry = _run_py(KBUILD, ["full", "--snap", str(snap), "--out", str(root / "dry_rs"), "--dry-run"], rust=True)
        assert py_dry.returncode == 0 and rs_dry.returncode == 0
        p_py = json.loads(py_dry.stdout)
        p_rs = json.loads(rs_dry.stdout)
        assert p_py["date"] == p_rs["date"] == "20261209"
        assert p_py["source_types"] == p_rs["source_types"]
        assert os.path.normcase(str(Path(p_py["ordin"]).resolve())) == os.path.normcase(str(Path(p_rs["ordin"]).resolve()))

        # Full build parity
        py_full = root / "full_py"
        rs_full = root / "full_rs"
        f_py = _run_py(KBUILD, ["full", "--snap", str(snap), "--out", str(py_full), "--no-lean", "--jobs", "2"], rust=False)
        f_rs = _run_py(KBUILD, ["full", "--snap", str(snap), "--out", str(rs_full), "--no-lean", "--jobs", "2"], rust=True)
        assert f_py.returncode == 0, f"python kbuild full failed:\n{f_py.stdout}\n{f_py.stderr}"
        assert f_rs.returncode == 0, f"rust kbuild full failed:\n{f_rs.stdout}\n{f_rs.stderr}"

        st_py = _read_json(py_full / "build_status.json")
        st_rs = _read_json(rs_full / "build_status.json")
        assert st_py["mode"] == st_rs["mode"] == "full"
        assert st_py["result"] == st_rs["result"] == "ok"
        assert [s["name"] for s in st_py["steps"]] == [s["name"] for s in st_rs["steps"]] == [
            "all-source-xml-audit",
            "law+admrul",
            "ordin",
        ]
        assert_klawc_outputs_equivalent(py_full / "law", rs_full / "law", no_lean=True)
        assert_klawc_outputs_equivalent(py_full / "ordin", rs_full / "ordin", no_lean=True)
        law_faults = _read_jsonl(rs_full / "law" / "faults.jsonl")
        assert any(
            f.get("kind") in ("unconstitutionalInForce", "unconstitutionalAmendedAfter")
            for f in law_faults
        )
        assert sum(
            f.get("kind") in ("unconstitutionalInForce", "unconstitutionalAmendedAfter")
            for f in law_faults
        ) == 2

        # Slice build parity (including --down)
        first_law_id = sorted(_read_json(rs_full / "law" / "state.json")["sha256"].keys())[0]
        py_sl = root / "slice_py"
        rs_sl = root / "slice_rs"
        sl_py = _run_py(
            KBUILD,
            ["slice", "--base", str(py_full / "law"), "--target", first_law_id, "--out", str(py_sl), "--no-lean", "--down", "--jobs", "2"],
            rust=False,
        )
        sl_rs = _run_py(
            KBUILD,
            ["slice", "--base", str(rs_full / "law"), "--target", first_law_id, "--out", str(rs_sl), "--no-lean", "--down", "--jobs", "2"],
            rust=True,
        )
        assert sl_py.returncode == 0, f"python kbuild slice failed:\n{sl_py.stdout}\n{sl_py.stderr}"
        assert sl_rs.returncode == 0, f"rust kbuild slice failed:\n{sl_rs.stdout}\n{sl_rs.stderr}"
        assert_klawc_outputs_equivalent(py_sl / "build", rs_sl / "build", no_lean=True, ephemeral_stage=True)
        bs_py = _read_json(py_sl / "build_status.json")
        bs_rs = _read_json(rs_sl / "build_status.json")
        assert bs_py["slice"] == bs_rs["slice"]
        assert bs_py["context_count"] == bs_rs["context_count"]
        assert bs_py["result"] == bs_rs["result"] == "ok"

        # Invalid XML in snapshot must fail kbuild full cleanly on both Python and Rust
        (snap / "law" / "body" / "broken.xml").write_text("<law>", encoding="utf-8")
        bad_py = root / "full_bad_py"
        bad_rs = root / "full_bad_rs"
        bp = _run_py(KBUILD, ["full", "--snap", str(snap), "--out", str(bad_py), "--no-lean", "--jobs", "2"], rust=False)
        br = _run_py(KBUILD, ["full", "--snap", str(snap), "--out", str(bad_rs), "--no-lean", "--jobs", "2"], rust=True)
        assert bp.returncode != 0 and br.returncode != 0
        bps = _read_json(bad_py / "build_status.json")
        brs = _read_json(bad_rs / "build_status.json")
        assert bps["result"] == brs["result"] == "failed: all-source-xml-audit (rc 1)"
        assert [s["name"] for s in bps["steps"]] == [s["name"] for s in brs["steps"]] == ["all-source-xml-audit"]
        assert bps["steps"][0]["rc"] == brs["steps"][0]["rc"] == 1


def test_kbuild_slice_without_files_sha256_and_lock_contention() -> None:
    sys.path.insert(0, str(ROOT / "ksem"))
    import kbuild

    with tempfile.TemporaryDirectory() as td:
        root = Path(td).resolve()
        raw = root / "raw"
        raw.mkdir()
        src_xml = (SAMPLES / "sample" / "law_a.xml").read_bytes()
        (raw / "law_a.xml").write_bytes(src_xml)
        (raw / "law_a_dup.xml").write_bytes(src_xml)  # triggers files_sha256 = None

        base_py = root / "base_py"
        base_rs = root / "base_rs"
        assert _run_py(KLAWC, ["all", "--raw", str(raw), "--out", str(base_py), "--no-lean"], rust=False).returncode == 0
        assert _run_py(KLAWC, ["all", "--raw", str(raw), "--out", str(base_rs), "--no-lean"], rust=True).returncode == 0
        assert _read_json(base_py / "state.json")["files_sha256"] is None
        assert _read_json(base_rs / "state.json")["files_sha256"] is None

        sl_py = root / "sl_py"
        sl_rs = root / "sl_rs"
        assert _run_py(KBUILD, ["slice", "--base", str(base_py), "--target", "시험법", "--out", str(sl_py), "--no-lean"], rust=False).returncode == 0
        assert _run_py(KBUILD, ["slice", "--base", str(base_rs), "--target", "시험법", "--out", str(sl_rs), "--no-lean"], rust=True).returncode == 0
        assert_klawc_outputs_equivalent(sl_py / "build", sl_rs / "build", no_lean=True, ephemeral_stage=True)

        # Lock contention between Python kbuild.Run and Rust klaw-pipeline
        locked_out = root / "locked_out"
        snap = root / "snap"
        (snap / "law" / "body").mkdir(parents=True)
        (snap / "law" / "body" / "law_a.xml").write_bytes(src_xml)
        run = kbuild.Run(str(locked_out), "full", {"test": True})
        try:
            proc = _run_py(KBUILD, ["full", "--snap", str(snap), "--out", str(locked_out), "--dry-run"], rust=True)
            assert proc.returncode == 0  # dry-run does not acquire lock
            proc_locked = _run_py(KBUILD, ["full", "--snap", str(snap), "--out", str(locked_out), "--no-lean"], rust=True)
            assert proc_locked.returncode != 0
            assert ".kbuild.lock" in (proc_locked.stderr + proc_locked.stdout)
        finally:
            run.finish()


def test_missing_rust_binary_fails_loudly() -> None:
    with tempfile.TemporaryDirectory() as td:
        fake_bin = str(Path(td) / "nonexistent-klaw-pipeline")
        for script, args in [
            (KLAWC, ["all", "--raw", str(SAMPLES / "sample"), "--out", td, "--no-lean"]),
            (SOURCE_AUDIT, ["--snap", str(SAMPLES / "sample"), "--out", td]),
            (KBUILD, ["full", "--snap", str(SAMPLES / "sample"), "--out", td, "--dry-run"]),
        ]:
            proc = _run_py(script, args, rust=True, extra_env={"KLAW_RUST_BIN": fake_bin})
            assert proc.returncode != 0
            assert "KLAW_RUST_BIN" in proc.stderr


if __name__ == "__main__":
    raise SystemExit(pytest.main(["-v", __file__]))

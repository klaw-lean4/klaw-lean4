"""저장소 소스 변경을 감시하고 전체 빌드를 다시 실행한다."""

from __future__ import annotations

import argparse
import datetime
import ntpath
import shutil
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
import json
from collections.abc import Mapping
from collections.abc import Callable, Iterable, Sequence


ROOT = Path(__file__).resolve().parent.parent
EXCLUDED_DIRS = {
    ".git",
    ".lake",
    ".venv",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    ".pytest_cache",
}


def snapshot(
    root: Path,
    *,
    ignore: set[str] | frozenset[str] = frozenset(),
) -> dict[str, tuple[int, int, int]]:
    """감시 대상 파일의 크기와 변경 시각을 수집한다."""
    result: dict[str, tuple[int, int, int]] = {}
    root = root.resolve()
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(
            name for name in dirnames
            if name not in EXCLUDED_DIRS
        )
        base = Path(dirpath)
        for name in sorted(filenames):
            path = base / name
            if name.endswith((".pyc", ".pyo")) or path.is_symlink():
                continue
            try:
                stat = path.stat()
            except FileNotFoundError:
                continue
            relative = path.relative_to(root).as_posix()
            if relative in ignore:
                continue
            result[relative] = (stat.st_mtime_ns, stat.st_size, stat.st_mode)
    return result


def wait_for_stable_snapshot(
    root: Path,
    previous: dict[str, tuple[int, int, int]],
    *,
    interval: float,
    debounce: float,
    ignore: set[str] | frozenset[str] = frozenset(),
    external: Callable[[], bool] | None = None,
) -> dict[str, tuple[int, int, int]]:
    """변경을 감지하고 디바운스 기간 동안 상태가 고정된 스냅샷을 돌려준다.
    external 이 True 를 돌려주면(새 법령 스냅샷 등) 저장소가 그대로여도 previous 를 돌려준다."""
    while True:
        time.sleep(interval)
        current = snapshot(root, ignore=ignore)
        if current == previous:
            if external is not None and external():
                return previous
            continue
        stable_deadline = time.monotonic() + debounce
        stable = current
        while True:
            time.sleep(interval)
            candidate = snapshot(root, ignore=ignore)
            if candidate == stable:
                remaining = stable_deadline - time.monotonic()
                if remaining <= 0:
                    return candidate
                continue
            stable = candidate
            stable_deadline = time.monotonic() + debounce


def run_command(command: Sequence[str], cwd: Path) -> int:
    """빌드 명령을 실행하고 종료 코드를 돌려준다."""
    previous_log = getattr(run_command, "last_log", None)
    if previous_log is not None:
        try:
            previous_log.unlink(missing_ok=True)
        except OSError as exc:
            print(f"== 이전 자동 빌드 로그 정리 실패: {exc}", flush=True)
    print(f"\n== 자동 빌드 시작: {' '.join(command)}", flush=True)
    started = time.monotonic()
    log_file = tempfile.NamedTemporaryFile(
        mode="w+",
        prefix="klaw-auto-build-",
        suffix=".log",
        encoding="utf-8",
        delete=False,
    )
    log_path = Path(log_file.name)
    log_file.close()
    try:
        env = os.environ.copy()
        if command == ["bash", "scripts/check.sh"]:
            env["CHECK_JOBS"] = env.get("CHECK_JOBS", "4")
        try:
            process = subprocess.Popen(
                command,
                cwd=cwd,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                bufsize=1,
                env=env,
            )
        except FileNotFoundError as exc:
            returncode = 127
            message = f"실행 파일을 찾을 수 없습니다 ({command[0]}): {exc}\n"
            print(f"== 오류: {message.rstrip()}", flush=True)
            log_path.write_text(message, encoding="utf-8")
        except OSError as exc:
            returncode = 1
            message = f"명령 실행 중 시스템 오류: {exc}\n"
            print(f"== 오류: {message.rstrip()}", flush=True)
            log_path.write_text(message, encoding="utf-8")
        else:
            assert process.stdout is not None
            with log_path.open("w", encoding="utf-8") as log:
                for line in process.stdout:
                    print(line, end="", flush=True)
                    log.write(line)
            returncode = process.wait()
    except KeyboardInterrupt:
        if "process" in locals() and process.poll() is None:
            process.terminate()
            process.wait()
        print("\n== 자동 빌드 중단", flush=True)
        raise
    elapsed = time.monotonic() - started
    if returncode == 0:
        print(f"== 자동 빌드 성공 ({elapsed:.1f}s)", flush=True)
    else:
        print(f"== 자동 빌드 실패: exit {returncode} ({elapsed:.1f}s)", flush=True)
    run_command.last_log = log_path
    run_command.last_elapsed = elapsed
    return returncode


def parse_build_log(log_path: Path) -> dict[str, str]:
    """check.sh의 마지막 실행에서 갱신 가능한 결과만 추출한다."""
    text = log_path.read_text(encoding="utf-8", errors="replace")
    import re

    total = re.search(r"^총 실행 시간:\s*(\d+)s$", text, re.MULTILINE)
    audit = re.search(r"axiom audit ok:\s*(\d+)\s*declarations", text)
    warnings = re.search(r"^lean warnings:\s*(\d+)", text, re.MULTILINE)
    passed_tests = len(re.findall(r"^PASS:", text, re.MULTILINE))
    phases = re.findall(
        r"^DONE:\s*(.+?)\s*\((\d+)s\)$",
        text,
        re.MULTILINE,
    )
    check_ok = re.search(r"^CHECK OK$", text, re.MULTILINE) is not None
    check_failed = re.search(r"^CHECK FAILED$", text, re.MULTILINE) is not None
    status = "CHECK OK" if check_ok else ("CHECK FAILED" if check_failed else "비정상 종료")
    return {
        "status": status,
        "total": total.group(1) if total else "",
        "audit": audit.group(1) if audit else "",
        "warnings": warnings.group(1) if warnings else "",
        "passed_tests": str(passed_tests),
        "phases": "\n".join(
            f"- `{name}`: {duration}초"
            for name, duration in phases
        ),
    }


def update_readme_build_report(
    readme_path: Path,
    log_path: Path,
    elapsed: float,
) -> bool:
    """최근 전체 빌드 섹션만 성공 또는 실패 사실로 갱신한다."""
    result = parse_build_log(log_path)
    heading = "### 최근 전체 빌드 결과"
    divider = "\n---\n"
    text = readme_path.read_text(encoding="utf-8")
    current_date = datetime.datetime.now().astimezone().date().isoformat()
    text, date_substitutions = re.subn(
        r"(<!-- AUTO_BUILD_DATE -->).*?(<!-- /AUTO_BUILD_DATE -->)",
        rf"\g<1>{current_date}\g<2>",
        text,
    )
    start = text.find(heading)
    if start < 0:
        return False
    end = text.find(divider, start)
    if end < 0:
        return False

    total = result["total"] or f"{elapsed:.0f}"
    audit = result["audit"]
    warnings = result["warnings"]
    passed_tests = result["passed_tests"]
    phase_summary = result["phases"]
    status = result["status"]

    if status == "CHECK OK":
        outcome = "전체 검증 성공"
        audit_text = f"{audit}개 선언 통과" if audit else "개수 미확인"
        warning_text = f"{warnings}개" if warnings else "0개"
    else:
        outcome = "전체 검증 실패 또는 비정상 종료"
        audit_text = "실패 실행에서는 검증 통과로 표시하지 않음"
        warning_text = f"{warnings}개 기록" if warnings else "기록 없음"

    block = (
        f"{heading}\n\n"
        f"전체 코드 검증 실행일: **{current_date}**. "
        "코퍼스 통계 기준일은 상단 스냅샷 날짜를 따르며 전체 빌드에서 재산출되지 않습니다.\n\n"
        f"전체 검증은 `bash scripts/check.sh`로 실행해 "
        f"`{status}`를 확인했습니다.\n\n"
        "| 항목 | 검증 결과 |\n"
        "|---|---|\n"
        f"| 결과 | {outcome} |\n"
        f"| 실행 시간 | 전체 {total}초 |\n"
        f"| 독립 Python/분석 시험 | 성공한 `PASS:` 항목 {passed_tests}개 |\n"
        f"| Lean 공리 감사 | {audit_text} |\n"
        f"| Lean 경고 | {warning_text} |\n"
        "| 인용 구조 | 없는 조·항·호·목·별표, 삭제 항목, 항 없는 조의 호, 준용 순환과 지배자 위임 사슬 검사 |\n"
        "| 규범 충돌 | 양상 반대 규범과 모든 상황 충돌 또는 증인 상황 충돌을 Lean 커널로 재검사 |\n"
        "| 수치 모순 | 수치 구간과 기한 차이를 Farkas/수치 검사로 재검사하고 세법 견본 경계를 확인 |\n"
        "| 위임 범위 | 세법 견본의 위임 한도와 국세·지방세 위치 대응 검사 |\n"
        "| 단계 결과 | 아래 단계별 실행 시간을 이 실행의 로그에서 자동 추출 |\n"
    )
    if phase_summary:
        block += "\n완료 단계:\n\n" + phase_summary + "\n"
    block += "\n"
    text = text[:start] + block + text[end:]
    readme_path.write_text(text, encoding="utf-8")
    return date_substitutions > 0 or start >= 0


def _read_json(path: Path) -> dict:
    if not path.is_file():
        return {}
    try:
        with path.open(encoding="utf-8") as file:
            value = json.load(file)
    except json.JSONDecodeError as exc:
        print(f"== 코퍼스 통계 JSON을 읽지 못했습니다: {path.name}: {exc}", flush=True)
        return {}
    except OSError as exc:
        print(f"== 코퍼스 통계 파일을 읽지 못했습니다: {path.name}: {exc}", flush=True)
        return {}
    if not isinstance(value, dict):
        print(f"== 코퍼스 통계 JSON 형식이 객체가 아닙니다: {path.name}", flush=True)
        return {}
    return value


def _count_jsonl(path: Path) -> int:
    if not path.is_file():
        return 0
    with path.open(encoding="utf-8") as file:
        return sum(1 for line in file if line.strip())


def _audit_count(directory: Path) -> int:
    for path in (
        directory / "lake.log",
        directory / "lean" / "lake.log",
        directory / "lean" / ".lake" / "check.log",
    ):
        if path.is_file():
            matches = re.findall(
                r"axiom audit ok:\s*(\d+)\s*declarations",
                path.read_text(encoding="utf-8", errors="replace"),
            )
            if matches:
                return int(matches[-1])
    return 0


def _corpus_metrics(out: Path, name: str) -> dict[str, int | float]:
    directory = out / name
    if name == "law" and (out / "law_admrul").is_dir():
        directory = out / "law_admrul"
    elif not directory.is_dir() and name == "law":
        directory = out / "law_admrul"
    summary = _read_json(directory / "summary.json")
    coverage = _read_json(directory / "coverage.json")
    if not summary:
        shards = sorted(path for path in directory.glob("p*") if path.is_dir())
        shard_metrics = [_corpus_metrics(directory, shard.name) for shard in shards]
        if not shard_metrics or any(not metrics for metrics in shard_metrics):
            return {}
        additive = (
            "refs",
            "refs_ok",
            "structural_faults",
            "delegation_candidates",
            "units",
            "parsed",
            "conflicts",
            "resolved",
            "quantity_conflicts",
            "definition_conflicts",
            "typing_candidates",
            "audit_declarations",
        )
        required = (*additive, "laws", "roundtrip_checked", "roundtrip_ok")
        if any(any(key not in row for key in required) for row in shard_metrics):
            print(f"== 코퍼스 샤드 통계에 필수 항목이 없습니다: {directory}", flush=True)
            return {}
        combined = {
            key: sum(int(row.get(key, 0)) for row in shard_metrics)
            for key in additive
        }
        combined["laws"] = int(shard_metrics[0]["laws"])
        combined["roundtrip_checked"] = int(shard_metrics[0]["roundtrip_checked"])
        combined["roundtrip_ok"] = int(shard_metrics[0]["roundtrip_ok"])
        return combined
    faults = summary.get("faults", {})
    if not isinstance(faults, Mapping):
        faults = {}
    return {
        "laws": int(summary.get("laws", 0)),
        "refs": int(summary.get("refs", 0)),
        "refs_ok": int(summary.get("refs_ok", 0)),
        "roundtrip_checked": int(summary.get("roundtrip_checked", 0)),
        "roundtrip_ok": int(summary.get("roundtrip_ok", 0)),
        "structural_faults": sum(
            int(count) for key, count in faults.items() if str(key).startswith("A/")
        ),
        "delegation_candidates": int(faults.get("M/delegationUnreceived", 0)),
        "units": int(coverage.get("units", 0)),
        "parsed": int(coverage.get("parsed", 0)),
        "conflicts": _count_jsonl(directory / "conflicts.jsonl"),
        "resolved": _count_jsonl(directory / "resolved.jsonl"),
        "quantity_conflicts": _count_jsonl(directory / "quantity_conflicts.jsonl"),
        "definition_conflicts": _count_jsonl(directory / "definition_conflicts.jsonl"),
        "typing_candidates": _count_jsonl(directory / "typing.jsonl"),
        "audit_declarations": _audit_count(directory),
    }


def _format_corpus_row(label: str, metrics: Mapping[str, int | float]) -> str:
    required = (
        "laws",
        "refs",
        "refs_ok",
        "roundtrip_checked",
        "roundtrip_ok",
        "units",
        "parsed",
        "structural_faults",
        "conflicts",
        "resolved",
        "quantity_conflicts",
        "definition_conflicts",
        "delegation_candidates",
        "typing_candidates",
    )
    missing = [key for key in required if key not in metrics]
    if missing:
        raise ValueError(f"코퍼스 메트릭 항목이 없습니다: {', '.join(missing)}")
    laws = int(metrics["laws"])
    refs = int(metrics["refs"])
    refs_ok = int(metrics["refs_ok"])
    checked = int(metrics["roundtrip_checked"])
    roundtrip_ok = int(metrics["roundtrip_ok"])
    units = int(metrics["units"])
    parsed = int(metrics["parsed"])
    ref_pct = 100 * refs_ok / refs if refs else 0
    roundtrip_pct = 100 * roundtrip_ok / checked if checked else 0
    ir_pct = 100 * parsed / units if units else 0
    return (
        f"| {label} | {laws:,} | {refs_ok:,}/{refs:,} ({ref_pct:.2f}%) | "
        f"{roundtrip_ok:,}/{checked:,} ({roundtrip_pct:.3f}%) | "
        f"{parsed:,}/{units:,} ({ir_pct:.2f}%) | "
        f"{int(metrics['structural_faults']):,} | {int(metrics['conflicts']):,} | "
        f"{int(metrics['resolved']):,} | {int(metrics['quantity_conflicts']):,} | "
        f"{int(metrics['definition_conflicts']):,} | "
        f"{int(metrics['delegation_candidates']):,} | "
        f"{int(metrics['typing_candidates']):,} | "
        f"{int(metrics.get('audit_declarations', 0)):,} |"
    )


def _format_source_audit(audit: Mapping[str, object]) -> str:
    categories = audit.get("categories")
    if not isinstance(categories, Mapping) or not categories:
        raise ValueError("원문 유형별 메트릭이 없거나 객체 형식이 아닙니다")
    semantic_scope = audit.get("semantic_scope", [])
    if not isinstance(semantic_scope, list) or any(
        not isinstance(item, str) for item in semantic_scope
    ):
        raise ValueError("원문 유형별 분석 범위 형식이 올바르지 않습니다")
    labels = {
        "law": "법령",
        "admrul": "행정규칙",
        "ordin": "자치법규",
        "detc": "헌재결정례",
        "decc": "행정심판례",
        "expc": "법령해석례",
        "licbyl": "licbyl 목록",
        "prec": "판례",
        "trty": "조약",
    }
    rows = []
    for code, entry in sorted(categories.items()):
        if not isinstance(entry, Mapping):
            raise ValueError(f"{code} 원문 유형 메트릭 형식이 객체가 아닙니다")
        body = entry.get("body")
        listing = entry.get("list")
        if not isinstance(body, Mapping) or not isinstance(listing, Mapping):
            raise ValueError(f"{code} 본문/목록 XML 메트릭이 없습니다")
        values = (
            entry.get("catalog_records"),
            body.get("files"),
            body.get("xml_valid"),
            listing.get("files"),
            listing.get("xml_valid"),
            body.get("text_characters"),
            listing.get("text_characters"),
        )
        if any(not isinstance(value, int) or value < 0 for value in values):
            raise ValueError(f"{code} 원문 유형 메트릭에 음수나 비정수 값이 있습니다")
        catalog, body_files, body_valid, list_files, list_valid, body_chars, list_chars = values
        missing = entry.get("body_missing_records")
        if missing is not None and (not isinstance(missing, int) or missing < 0):
            raise ValueError(f"{code} 본문 미확보 건수가 올바르지 않습니다")
        if code in {"law", "admrul"} and "law+admrul" in semantic_scope:
            scope = "규범 분석"
        elif code == "ordin" and "ordin" in semantic_scope:
            scope = "규범 분석"
        elif code == "detc" and "detc" in semantic_scope:
            scope = "헌재 대조"
        elif entry.get("mode") == "list-only":
            scope = "목록 XML 점검 (본문 없음)"
        elif body_files:
            scope = "XML 구조·본문 점검"
        else:
            scope = "XML 입력 없음"
        missing_label = "—" if missing is None else f"{missing:,}"
        rows.append(
            f"| {labels.get(str(code), str(code))} | {catalog:,} | "
            f"{body_valid:,}/{body_files:,} | {list_valid:,}/{list_files:,} | "
            f"{missing_label} | {body_chars + list_chars:,} | {scope} |"
        )
    return (
        "#### 전체 원문 분류 처리 현황\n\n"
        "| 원문 유형 | 카탈로그 항목 | 본문 XML 정상/전체 | 목록 XML 정상/전체 | 본문 미확보 추정 | XML 텍스트 문자 | 처리 범위 |\n"
        "|---|---:|---:|---:|---:|---:|---|\n"
        + "\n".join(rows)
        + "\n\n"
        "XML 정상 수와 텍스트 문자는 원문 구조·입력 범위 점검값이며 법적 결론이 아닙니다. "
        "규범 분석은 법령·행정규칙·자치법규에 적용하고, 그 밖의 유형은 XML 구조와 본문 가용성만 점검합니다. "
        "licbyl은 목록 XML만 있어 본문 분석을 하지 않습니다.\n"
    )


def update_readme_corpus_report(
    readme_path: Path,
    snapshot: Path,
    out: Path,
    completed_date: str | None = None,
    build_log: Path | None = None,
) -> bool:
    """전체 코퍼스 산출물을 집계해 README 자동 통계 영역을 갱신한다."""
    law = _corpus_metrics(out, "law")
    ordinance = _corpus_metrics(out, "ordin")
    if not law.get("laws") or not ordinance.get("laws"):
        return False
    # source_audit.json 이 없는 산출물(이 감사가 생기기 전 전체 빌드)도 보고는 갱신하고, 유형별 절만 뺀다.
    # 파일이 있는데 형식이 틀리면 예전처럼 갱신하지 않는다.
    audit_path = out / "source_audit.json"
    if audit_path.is_file():
        source_audit = _read_json(audit_path)
        try:
            source_report = _format_source_audit(source_audit)
        except ValueError as exc:
            print(f"== 원문 유형별 코퍼스 통계를 갱신하지 못했습니다: {exc}", flush=True)
            return False
    else:
        print("== source_audit.json 이 없어 원문 유형별 절은 넣지 않습니다", flush=True)
        source_report = ""
    log_text = (
        build_log.read_text(encoding="utf-8", errors="replace")
        if build_log and build_log.is_file()
        else ""
    )
    audit_counts = [
        int(value)
        for value in re.findall(
            r"axiom audit ok:\s*(\d+)\s*declarations",
            log_text,
        )
    ]
    if not law.get("audit_declarations") and audit_counts:
        law["audit_declarations"] = audit_counts[0]
    if not ordinance.get("audit_declarations") and len(audit_counts) > 1:
        ordinance["audit_declarations"] = sum(audit_counts[1:])

    snapshot_date = re.search(r"\d{4}-?\d{2}-?\d{2}", snapshot.name)
    snap_label = snapshot_date.group(0) if snapshot_date else snapshot.name
    if len(snap_label) == 8 and snap_label.isdigit():
        snap_label = f"{snap_label[:4]}-{snap_label[4:6]}-{snap_label[6:]}"
    build_date = completed_date or datetime.datetime.now().astimezone().date().isoformat()
    heading = "### 최신 전체 코퍼스 빌드"
    generated = (
        "<!-- AUTO_CORPUS_REPORT_START -->\n"
        f"{heading}\n\n"
        f"입력 스냅샷: **{snap_label}** · 코퍼스 재분석 완료: **{build_date}**\n\n"
        "| 코퍼스 | 법령 | 유효 인용 / 전체 | 원문 왕복 | IR 파싱 | 구조 신호(A) | 충돌 후보 | 해소 쌍 | 수치 충돌 | 정의 충돌 | 위임 미이행 후보(M) | 법률유보 후보 | Lean 감사 선언(실행 합계) |\n"
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n"
        f"{_format_corpus_row('법령·행정규칙', law)}\n"
        f"{_format_corpus_row('자치법규', ordinance)}\n\n"
        f"{source_report}\n"
        "위임 미이행과 법률유보 수치는 기계적 후보이며, 법령상 결함으로 단정하지 않습니다. "
        "Lean 감사 선언은 각 빌드 실행의 검사 수를 합산하며, 자치법규는 16개 분할 빌드의 합계라 "
        "프로젝트 간 고유 선언 수와 같지 않습니다. "
        "전체 코드 검증(`scripts/check.sh`)은 코퍼스 재분석을 수행하지 않으므로 별도로 기록합니다.\n"
        "<!-- AUTO_CORPUS_REPORT_END -->\n"
    )
    text = readme_path.read_text(encoding="utf-8")
    pattern = re.compile(
        r"<!-- AUTO_CORPUS_REPORT_START -->.*?<!-- AUTO_CORPUS_REPORT_END -->",
        re.DOTALL,
    )
    if pattern.search(text):
        text = pattern.sub(lambda _: generated, text, count=1)
    else:
        insertion_point = text.find("\n| 검증 대상 코퍼스 |")
        if insertion_point < 0:
            return False
        text = (
            text[:insertion_point]
            + "\n\n"
            + generated
            + text[insertion_point:]
        )

    integrated_row = (
        f"| **법령·행정규칙 통합 (`law` + `admrul`)** | **{int(law['laws']):,}건** | "
        f"원문 왕복 **{int(law['roundtrip_ok']):,} / {int(law['roundtrip_checked']):,}** "
        f"({100 * int(law['roundtrip_ok']) / max(1, int(law['roundtrip_checked'])):.3f}%)<br>"
        f"유효 인용 **{int(law['refs_ok']):,} / {int(law['refs']):,}** "
        f"({100 * int(law['refs_ok']) / max(1, int(law['refs'])):.2f}%)<br>"
        f"문장·항목 IR **{int(law['parsed']):,} / {int(law['units']):,}** "
        f"({100 * int(law['parsed']) / max(1, int(law['units'])):.2f}%) | "
        f"구조 결함 신호(A) **{int(law['structural_faults']):,}**<br>"
        f"규범 충돌 후보 **{int(law['conflicts']):,}** · "
        f"해소 **{int(law['resolved']):,}**<br>"
        f"수치 충돌 **{int(law['quantity_conflicts']):,}** · "
        f"정의 충돌 **{int(law['definition_conflicts']):,}**<br>"
        f"위임 미이행 후보(M) **{int(law['delegation_candidates']):,}** · "
        f"법률유보 후보 **{int(law['typing_candidates']):,}** | "
        f"Lean 감사 **{int(law.get('audit_declarations', 0)):,}개 선언** 통과 |"
    )
    text = re.sub(
        r"(?m)^\| \*\*법령·행정규칙 통합 .*?$",
        lambda _: integrated_row,
        text,
        count=1,
    )
    text = re.sub(r"(?m)^\| \*\*법률 등\*\*.*\n", "", text, count=1)
    text = re.sub(r"(?m)^\| \*\*자치법규 \(1차분\)\*\*.*\n", "", text, count=1)

    resolved_dir = out / "law_admrul"
    if not resolved_dir.is_dir():
        resolved_dir = out / "law"
    resolution_labels = (
        ("Restrict.coexist", "Restrict.coexist"),
        ("묵시적 특별규정", "묵시적 특별규정"),
        ("같은 조 특칙", "같은 조 안의"),
        ("적합 조건", "'이 법에 적합'"),
        ("단서", "단서(다만)"),
        ("위임 범위 요건", "위임 범위 요건"),
        ("배타 조건", "조건이 서로 배타"),
    )
    resolution_counts: dict[str, int] = {}
    resolved_file = resolved_dir / "resolved.jsonl"
    if resolved_file.is_file():
        for line in resolved_file.open(encoding="utf-8"):
            if not line.strip():
                continue
            why = str(json.loads(line).get("why", ""))
            label = next(
                (name for name, marker in resolution_labels if marker in why),
                "기타",
            )
            resolution_counts[label] = resolution_counts.get(label, 0) + 1
    details_match = re.search(
        r"<details>\n<summary><b>(?:통합 코퍼스\(|"
        r"전체 코퍼스의 논리·배타 조건 해소 세부 내역)",
        text,
    )
    if details_match:
        details_start = details_match.start()
        details_end = text.find("</details>", details_start)
        if details_end >= 0:
            details_end += len("</details>")
            details = (
                "<details>\n"
                f"<summary><b>전체 코퍼스의 논리·배타 조건 해소 세부 내역 "
                f"({sum(resolution_counts.values()):,}건)</b></summary>\n\n"
                + "".join(
                    f"- `{label}`: **{count:,}건**\n"
                    for label, count in resolution_counts.items()
                )
                + "\n</details>"
            )
            text = text[:details_start] + details + text[details_end:]

    text = re.sub(
        r"Axioms_Audited-[^)]*",
        "Axioms_Audited-"
        f"{int(law.get('audit_declarations', 0)):,}-blueviolet.svg".replace(",", "%2C"),
        text,
        count=1,
    )
    text = re.sub(
        r"Across \*\*[\d,]+\*\* integrated statutes &amp; administrative rules, "
        r"it verified \*\*[\d,]+\*\* valid cross-references and audited "
        r"\*\*[\d,]+\*\* Lean 4 declarations",
        "Across **{laws:,}** integrated statutes &amp; administrative rules, "
        "it verified **{refs:,}** valid cross-references and audited "
        "**{audit:,}** Lean 4 declarations".format(
            laws=int(law["laws"]),
            refs=int(law["refs_ok"]),
            audit=int(law.get("audit_declarations", 0)),
        ),
        text,
        count=1,
    )

    heading_anchor = re.sub(r"[^\w가-힣 -]", "", heading).strip().lower().replace(" ", "-")
    text = re.sub(
        r"(\[한눈에 보는 결과\]\(#)[^)]+(\))",
        rf"\g<1>{heading_anchor}\2",
        text,
        count=1,
    )
    readme_path.write_text(text, encoding="utf-8")
    return True


def format_failure_issue(log_path: Path, command: Sequence[str], elapsed: float) -> str:
    """실패 로그를 이슈 본문에 넣을 수 있는 크기로 제한한다."""
    text = log_path.read_text(encoding="utf-8", errors="replace")
    lines = text.splitlines()
    if len(lines) > 220:
        lines = ["... 앞부분 생략 ..."] + lines[-220:]
    excerpt = redact_local_paths("\n".join(lines))
    if len(excerpt) > 60000:
        excerpt = excerpt[-60000:]
        excerpt = "... 앞부분 생략 ...\n" + excerpt
    try:
        branch = subprocess.run(
            ["git", "branch", "--show-current"],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        ).stdout.strip()
    except OSError as exc:
        print(f"== 현재 브랜치를 확인할 수 없습니다: {exc}", flush=True)
        branch = "unknown"
    timestamp = datetime.datetime.now(datetime.timezone.utc).isoformat()
    return (
        "## 자동 빌드 실패\n\n"
        f"- 브랜치: `{branch or 'unknown'}`\n"
        f"- 명령: `{redact_local_paths(' '.join(command))}`\n"
        f"- 시간: {elapsed:.1f}초\n"
        f"- UTC: `{timestamp}`\n\n"
        "### 실패 로그\n\n"
        "```text\n"
        f"{excerpt}\n"
        "```\n"
    )


def redact_local_paths(text: str) -> str:
    """이슈에 올리는 로그와 명령에서 로컬 절대 경로를 가린다."""
    known_roots = sorted(
        {str(ROOT), str(Path.home()), tempfile.gettempdir(), "/Users", "/Volumes"},
        key=len,
        reverse=True,
    )
    for root in known_roots:
        if root and root != "/":
            text = re.sub(
                re.escape(root) + r"(?=$|[/\\\s:])",
                "<local-path>",
                text,
            )

    def posix_path(match: re.Match[str]) -> str:
        raw = match.group(0)
        suffix = len(raw) - len(raw.rstrip(".,;)]}"))
        path = raw[:-suffix] if suffix else raw
        trailing = raw[-suffix:] if suffix else ""
        return f"<local-path>/{Path(path).name}{trailing}"

    def windows_path(match: re.Match[str]) -> str:
        raw = match.group(0)
        suffix = len(raw) - len(raw.rstrip(".,;)]}"))
        path = raw[:-suffix] if suffix else raw
        trailing = raw[-suffix:] if suffix else ""
        return f"<local-path>/{ntpath.basename(path)}{trailing}"

    text = re.sub(r"(?<![\w.:/])/(?:[^\s/:]+/)*[^\s/:]+", posix_path, text)
    text = re.sub(
        r"(?<![\w])(?:[A-Za-z]:\\(?:[^\\\s]+\\)*[^\\\s]+)",
        windows_path,
        text,
    )
    return re.sub(r"<local-path>(?:<local-path>)+", "<local-path>", text)


def register_failure_issue(
    log_path: Path,
    command: Sequence[str],
    elapsed: float,
    issue_number: str | None,
) -> bool:
    """실패 로그를 지정 이슈에 댓글로 남기고, 지정이 없으면 추적 이슈를 만든다."""
    if issue_number is None:
        issue_number = os.environ.get("KLAW_AUTO_ISSUE")

    body = format_failure_issue(log_path, command, elapsed)
    body_file = tempfile.NamedTemporaryFile(
        mode="w",
        prefix="klaw-failure-",
        suffix=".md",
        encoding="utf-8",
        delete=False,
    )
    body_file.write(body)
    body_file.close()

    try:
        last_result = None
        if issue_number:
            result = subprocess.run(
                ["gh", "issue", "comment", issue_number, "--body-file", body_file.name],
                cwd=ROOT,
                text=True,
                capture_output=True,
                check=False,
            )
            last_result = result
            if result.returncode == 0:
                print(f"== 실패 로그 이슈 #{issue_number}에 등록", flush=True)
                return True
        else:
            title = "[자동 빌드 실패] 추적 이슈"
            listed = subprocess.run(
                ["gh", "issue", "list", "--state", "open", "--search", title,
                 "--json", "number,title", "--limit", "20"],
                cwd=ROOT,
                text=True,
                capture_output=True,
                check=False,
            )
            last_result = listed
            if listed.returncode == 0:
                try:
                    issues = json.loads(listed.stdout)
                    if not isinstance(issues, list) or any(
                        not isinstance(issue, dict) for issue in issues
                    ):
                        print("== 실패 추적 이슈 목록의 JSON 형식이 올바르지 않습니다.", flush=True)
                        return False
                    for issue in issues:
                        if issue.get("title") == title:
                            number = str(issue["number"])
                            result = subprocess.run(
                                ["gh", "issue", "comment", number, "--body-file", body_file.name],
                                cwd=ROOT,
                                text=True,
                                capture_output=True,
                                check=False,
                            )
                            last_result = result
                            if result.returncode == 0:
                                print(f"== 실패 로그 이슈 #{number}에 등록", flush=True)
                                return True
                            break
                except json.JSONDecodeError as exc:
                    print(f"== 실패 추적 이슈 목록을 읽지 못했습니다: {exc}", flush=True)
                    return False

            created = subprocess.run(
                ["gh", "issue", "create", "--title", title, "--body-file", body_file.name],
                cwd=ROOT,
                text=True,
                capture_output=True,
                check=False,
            )
            last_result = created
            if created.returncode == 0:
                print("== 실패 추적 이슈 생성", flush=True)
                return True

        print("== 실패 로그 이슈 등록 실패", flush=True)
        if last_result is not None and last_result.returncode != 0:
            print(last_result.stderr.strip(), flush=True)
        return False
    except FileNotFoundError:
        print("== GitHub CLI(gh)가 설치되어 있지 않아 실패 로그를 등록할 수 없습니다.", flush=True)
        return False
    except OSError as exc:
        print(f"== 실패 로그 이슈 등록 중 시스템 오류: {exc}", flush=True)
        return False
    finally:
        try:
            Path(body_file.name).unlink(missing_ok=True)
        except OSError as exc:
            print(f"== 실패 이슈 임시 파일 정리 실패: {exc}", flush=True)


def changed_files(
    previous: dict[str, tuple[int, int, int]],
    current: dict[str, tuple[int, int, int]],
) -> set[str]:
    keys = set(previous) | set(current)
    return {key for key in keys if previous.get(key) != current.get(key)}


# 바뀌면 전체 코퍼스 결과가 달라질 수 있는 파일 (#135). 파이프라인이 import 하는 모듈, 의존성, Lean 판, 일반 정리
CORPUS_INPUT_FILES = frozenset({
    "ksem/ksem.py",
    "ksem/klawc.py",
    "ksem/ksemcheck.py",
    "ksem/kbuild.py",
    "ksem/source_audit.py",
    "ksem/analysis.py",
    "ksem/knp.py",
    "requirements.txt",
    "lean-toolchain",
    "lean/lean-toolchain",
})
CORPUS_INPUT_PREFIXES = ("compiler/", "lean/KLawC/Core/", "lean/KLawC/Theories/")


def corpus_affecting(files: Iterable[str]) -> bool:
    return any(
        name in CORPUS_INPUT_FILES or name.startswith(CORPUS_INPUT_PREFIXES)
        for name in files
    )


def mode_command(mode: str, files: set[str]) -> list[str]:
    """부분 빌드 모드에 맞는 짧은 결정적 명령을 선택한다."""
    if mode == "full":
        return ["bash", "scripts/check.sh"]
    if mode == "lean":
        return ["bash", "scripts/lake_gate.sh", "lean", "lean/.lake/check.log", ""]
    if mode == "guide":
        return ["python3", "scripts/guide_check.py", "--strict"]
    if mode == "incremental":
        return [
            "bash",
            "-c",
            "set -e; "
            "python3 ksem/klawc.py all --raw tests/samples/sample "
            "--out /tmp/klaw-auto-incremental --incremental; "
            "cd /tmp/klaw-auto-incremental/lean; lake build",
        ]
    if mode == "auto":
        # 코퍼스 결과를 바꿀 수 있는 파일이 하나라도 있으면 전체 코퍼스를 돌린다(#135).
        # lean/KLawC/Theories/ 도 여기 들므로 lean 전용 판정보다 먼저 본다
        if corpus_affecting(files):
            return ["__KLAW_CORPUS__"]
        lean_only = bool(files) and all(
            name.startswith("lean/")
            or name.startswith("pilot/")
            or name.endswith(".lake")
            for name in files
        )
        if lean_only:
            return ["bash", "scripts/lake_gate.sh", "lean", "lean/.lake/check.log", ""]
        guide_only = bool(files) and all(
            name.startswith("docs/guide/")
            or name.startswith("scripts/guide_")
            for name in files
        )
        if guide_only:
            return ["python3", "scripts/guide_check.py", "--strict"]
    return ["bash", "scripts/check.sh"]


SNAPSHOT_NAME = re.compile(r"^\d{4}-\d{2}-\d{2}$")
REQUIRED_KINDS = ("law", "admrul", "ordin")
DONE_PHASES = frozenset({"done", "done_list_only"})
# status.json 이 마지막으로 바뀐 뒤 이만큼 조용해야 받기가 끝났다고 본다.
# fetch_all.sh 는 분류를 하나씩 받으므로, 한 분류가 끝나고 다음 분류가 시작하기 전의 몇 초를 완료로 읽지 않게 한다
DEFAULT_SNAPSHOT_SETTLE = 600.0


def snapshot_roots(configured: str | None = None) -> list[Path]:
    """날짜별 스냅샷 디렉터리(YYYY-MM-DD)를 담은 상위 디렉터리 목록."""
    if configured:
        raw = [configured]
    elif os.environ.get("KLAW_SNAP_ROOT"):
        raw = os.environ["KLAW_SNAP_ROOT"].split(os.pathsep)
    else:
        raw = [str(ROOT / "raw"), str(ROOT / "snap"), str(ROOT.parent / "snap")]
    roots: list[Path] = []
    for item in raw:
        if not item:
            continue
        path = Path(item).expanduser().resolve()
        if path.is_dir() and path not in roots:
            roots.append(path)
    return roots


def snapshot_state(
    path: Path,
    *,
    settle: float = DEFAULT_SNAPSHOT_SETTLE,
    now: float | None = None,
) -> tuple[bool, str]:
    """스냅샷 받기가 끝났는지 status.json 으로 판정한다. (완료 여부, 이유)."""
    status_path = path / "status.json"
    if not status_path.is_file():
        return False, "status.json 없음"
    try:
        status = json.loads(status_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return False, f"status.json 을 읽지 못함: {exc}"
    if not isinstance(status, dict):
        return False, "status.json 형식이 객체가 아님"
    for kind in sorted(status):
        entry = status[kind]
        phase = entry.get("phase") if isinstance(entry, dict) else None
        if phase not in DONE_PHASES:
            return False, f"{kind} 받는 중 (phase {phase})"
    missing = [kind for kind in REQUIRED_KINDS if kind not in status or not (path / kind).is_dir()]
    if missing:
        return False, f"필수 분류 없음: {', '.join(missing)}"
    log = path / "fetch_all.log"
    if log.is_file():
        marks = [
            line for line in log.read_text(encoding="utf-8", errors="replace").splitlines()
            if line.startswith("=== fetch_all ")
        ]
        if marks and "finished" not in marks[-1]:
            return False, "fetch_all.log 가 아직 끝나지 않음"
    age = (time.time() if now is None else now) - status_path.stat().st_mtime
    if age < settle:
        return False, f"status.json 이 {age:.0f}초 전에 바뀜 ({settle:.0f}초 대기)"
    return True, "완료"


def latest_snapshot(
    roots: Sequence[Path],
    *,
    settle: float = DEFAULT_SNAPSHOT_SETTLE,
) -> Path | None:
    """받기가 끝난 스냅샷 가운데 날짜가 가장 늦은 것. 같은 날짜면 앞 root 의 것."""
    candidates: dict[str, Path] = {}
    for root in roots:
        try:
            children = sorted(root.iterdir())
        except OSError:
            continue
        for child in children:
            if SNAPSHOT_NAME.match(child.name) and child.is_dir():
                candidates.setdefault(child.name, child.resolve())
    for name in sorted(candidates, reverse=True):
        if snapshot_state(candidates[name], settle=settle)[0]:
            return candidates[name]
    return None


def snapshot_fingerprint(path: Path) -> str:
    """스냅샷 이름과 status.json 내용의 해시. 같은 날짜에 다시 받으면 updated_at 이 바뀌어 지문도 바뀐다."""
    import hashlib

    digest = hashlib.sha256(path.name.encode("utf-8") + b"\0")
    status_path = path / "status.json"
    if status_path.is_file():
        digest.update(status_path.read_bytes())
    return digest.hexdigest()


BUILD_INPUT_MARKER = "auto_build_input.json"


def snapshot_needs_build(snapshot_dir: Path, output: Path) -> bool:
    """이 스냅샷 지문으로 성공한 코퍼스 빌드가 output 에 없으면 True."""
    marker = _read_json(output / BUILD_INPUT_MARKER)
    return marker.get("fingerprint") != snapshot_fingerprint(snapshot_dir)


def record_build_input(snapshot_dir: Path, output: Path) -> None:
    """성공한 코퍼스 빌드의 입력(스냅샷 지문, 저장소 커밋)을 남긴다. 다음 감시에서 같은 입력을 다시 돌리지 않는다."""
    try:
        commit = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True, capture_output=True, check=False,
        ).stdout.strip()
    except OSError:
        commit = ""
    output.mkdir(parents=True, exist_ok=True)
    marker = output / BUILD_INPUT_MARKER
    tmp = marker.with_suffix(".tmp")
    tmp.write_text(json.dumps({
        "snapshot": snapshot_dir.name,
        "fingerprint": snapshot_fingerprint(snapshot_dir),
        "commit": commit,
        "finished": datetime.datetime.now().astimezone().isoformat(timespec="seconds"),
    }, ensure_ascii=False, indent=1), encoding="utf-8")
    os.replace(tmp, marker)


def resolve_snapshot(
    configured: str | None,
    snap_root: str | None = None,
    *,
    settle: float = DEFAULT_SNAPSHOT_SETTLE,
) -> Path:
    if configured:
        candidate = Path(configured).expanduser().resolve()
    elif os.environ.get("KLAW_SNAPSHOT"):
        candidate = Path(os.environ["KLAW_SNAPSHOT"]).expanduser().resolve()
    else:
        roots = snapshot_roots(snap_root)
        found = latest_snapshot(roots, settle=settle)
        if found is None:
            raise FileNotFoundError(
                "받기가 끝난 스냅샷(YYYY-MM-DD, status.json 의 모든 분류가 done)을 찾지 못했습니다. "
                f"찾은 곳: {', '.join(str(root) for root in roots) or '없음'}. "
                "--snap-root, KLAW_SNAP_ROOT, --snapshot 또는 KLAW_SNAPSHOT 으로 지정하세요."
            )
        candidate = found
    missing = [name for name in REQUIRED_KINDS if not (candidate / name).is_dir()]
    if missing:
        raise FileNotFoundError(
            f"전체 코퍼스 스냅샷 {candidate}에 디렉터리가 없습니다: {', '.join(missing)}. "
            "--snapshot 또는 KLAW_SNAPSHOT으로 전체 스냅샷 경로를 지정하세요."
        )
    return candidate


def default_jobs(per_job_gb: float | None = None) -> int:
    """코퍼스 빌드 병렬 수. CPU 수와, 지금 남은 메모리의 70% 를 작업당 메모리로 나눈 값 가운데 작은 것.
    서버에서 자치법규 빌드가 OOM 으로 죽은 적이 있어 메모리로도 묶는다(병렬 8, 상한 36GB에서 자치법규 의미 단계가 OOM). 결과는 병렬 수와 무관하다."""
    cpu = os.cpu_count() or 4
    if per_job_gb is None:
        per_job_gb = float(os.environ.get("KLAW_JOB_MEM_GB", "6"))
    try:
        with open("/proc/meminfo", encoding="ascii") as file:
            meminfo = dict(
                (line.split(":")[0], int(line.split()[1]))
                for line in file if line.split()[1:2] and line.split()[1].isdigit()
            )
        available_gb = meminfo["MemAvailable"] / (1024 * 1024)
    except (OSError, KeyError, ValueError, IndexError):
        return max(1, min(cpu, 4))
    if memory_cap_gb() > 0:
        available_gb = min(available_gb, memory_cap_gb())  # 빌드에 건 상한 안에서 나눈다
    return max(1, min(cpu, int(available_gb * 0.7 // max(per_job_gb, 0.5))))


def _meminfo_gb() -> dict[str, float]:
    """/proc/meminfo 를 GB 로. 읽지 못하면 빈 dict."""
    try:
        with open("/proc/meminfo", encoding="ascii") as file:
            rows = [line.split() for line in file]
    except OSError:
        return {}
    return {
        row[0].rstrip(":"): int(row[1]) / (1024 * 1024)
        for row in rows if len(row) >= 2 and row[1].isdigit()
    }


def memory_cap_gb() -> float:
    """코퍼스 빌드 전체(자식 프로세스와 lake build 포함)에 거는 메모리 상한(GB). 0 이면 상한 없음.
    기본은 24GB 와 전체 메모리의 절반 가운데 작은 것. 공용 서버가 OOM 으로 멈춘 적이 있어(2026-12-11)
    상한을 넘으면 빌드만 죽고 서버의 다른 작업은 남게 한다. KLAW_MEMORY_MAX_GB 로 바꾼다."""
    if os.environ.get("KLAW_MEMORY_MAX_GB"):
        return max(0.0, float(os.environ["KLAW_MEMORY_MAX_GB"]))
    total = _meminfo_gb().get("MemTotal", 0.0)
    return min(24.0, total / 2) if total else 24.0


def memory_capped(command: list[str], cap_gb: float) -> list[str]:
    """systemd-run --user --scope 로 메모리 상한을 건 명령. 스왑으로 넘치지 않게 스왑도 막는다.
    systemd 사용자 세션이 없으면 상한 없이 돌리지 않고 알린다(호출자가 고른다)."""
    if cap_gb <= 0:
        return command
    return [
        "systemd-run", "--user", "--scope", "--quiet",
        "-p", f"MemoryMax={cap_gb:g}G",
        "-p", "MemorySwapMax=0",
        "--",
        *command,
    ]


def can_cap_memory() -> bool:
    return bool(shutil.which("systemd-run")) and bool(os.environ.get("XDG_RUNTIME_DIR"))


def memory_available_for(cap_gb: float) -> tuple[bool, str]:
    """지금 남은 메모리가 상한만큼 있는지. 다른 사람의 큰 작업이 돌고 있으면 그 위에 얹지 않는다."""
    if cap_gb <= 0:
        return True, "상한 없음"
    available = _meminfo_gb().get("MemAvailable")
    if available is None:
        return True, "meminfo 없음"
    if available < cap_gb:
        return False, f"남은 메모리 {available:.1f}GB < 빌드 상한 {cap_gb:g}GB"
    return True, f"남은 메모리 {available:.1f}GB"


def corpus_command(
    snapshot: Path,
    output: Path,
    jobs: int,
    python: str,
) -> list[str]:
    command = [
        python,
        "ksem/kbuild.py",
        "full",
        "--snap",
        str(snapshot),
        "--out",
        str(output),
        "--jobs",
        str(jobs),
        "--lake",
    ]
    detc = snapshot / "detc"
    if detc.is_dir():
        command.append("--detc")
    return command


def corpus_python(configured: str | None) -> str:
    python = configured or os.environ.get("KLAW_PYTHON")
    if not python:
        venv_python = ROOT / ".venv" / "bin" / "python"
        if not venv_python.is_file():
            venv_python = ROOT / ".venv" / "Scripts" / "python.exe"
        python = str(venv_python) if venv_python.is_file() else sys.executable
    try:
        result = subprocess.run(
            [python, "-c", "import kiwipiepy"],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
    except OSError as exc:
        raise RuntimeError(f"Python 실행 파일을 시작할 수 없습니다: {python}: {exc}") from exc
    if result.returncode != 0:
        raise RuntimeError(
            f"전체 코퍼스 분석에는 requirements.txt의 의존성이 필요합니다. "
            f"`{python}`에서 kiwipiepy를 불러오지 못했습니다. "
            "--python 또는 KLAW_PYTHON으로 올바른 환경을 지정하세요."
        )
    return python


def corpus_output(args, snapshot: Path) -> Path:
    if args.corpus_out:
        return Path(args.corpus_out).expanduser().resolve()
    if os.environ.get("KLAW_CORPUS_OUT"):
        return Path(os.environ["KLAW_CORPUS_OUT"]).expanduser().resolve()
    return ROOT / "build" / f"corpus-{snapshot.name}"


def selected_build(
    args,
    changed: set[str],
    snapshot_dir: Path | None = None,
) -> tuple[list[str], Path | None]:
    """실행할 명령과, 코퍼스 빌드라면 그 입력 스냅샷. snapshot_dir 를 주면 그 스냅샷으로 코퍼스를 돌린다."""
    selected_mode = "corpus" if snapshot_dir is not None else args.mode
    if selected_mode == "auto" and mode_command("auto", changed) == ["__KLAW_CORPUS__"]:
        selected_mode = "corpus"
    if selected_mode == "corpus":
        if snapshot_dir is None:
            snapshot_dir = resolve_snapshot(args.snapshot, args.snap_root, settle=args.snapshot_settle)
        output = corpus_output(args, snapshot_dir)
        jobs = args.jobs or default_jobs()
        python = corpus_python(args.python)
        command = corpus_command(snapshot_dir, output, jobs, python)
        cap = memory_cap_gb()
        if cap > 0:
            if not can_cap_memory():
                raise MemoryCapError(
                    "systemd-run --user 를 쓸 수 없어 메모리 상한을 걸 수 없습니다. "
                    "KLAW_MEMORY_MAX_GB=0 으로 상한 없이 돌리려면 직접 정하세요."
                )
            ok, why = memory_available_for(cap)
            if not ok:
                raise MemoryCapError(f"지금은 코퍼스 빌드를 시작하지 않습니다: {why}")
            command = memory_capped(command, cap)
        return command, snapshot_dir
    return mode_command(selected_mode, changed), None


class MemoryCapError(RuntimeError):
    """메모리 상한을 지킬 수 없어 코퍼스 빌드를 미룬다."""


def pending_snapshot(args) -> Path | None:
    """받기가 끝났지만 아직 이 지문으로 코퍼스 빌드가 성공하지 않은 스냅샷. 없으면 None."""
    try:
        snapshot_dir = resolve_snapshot(args.snapshot, args.snap_root, settle=args.snapshot_settle)
    except FileNotFoundError:
        return None
    if (snapshot_dir / "status.json").is_file() and not snapshot_state(
        snapshot_dir, settle=args.snapshot_settle
    )[0]:
        return None  # --snapshot 으로 고른 스냅샷이 아직 받는 중
    if not snapshot_needs_build(snapshot_dir, corpus_output(args, snapshot_dir)):
        return None
    return snapshot_dir


def corpus_lock_path(snapshot_dir: Path) -> Path:
    """한 서버에서 코퍼스 빌드를 하나만 돌리기 위한 잠금 파일. 스냅샷을 담은 공용 디렉터리에 둔다.
    두 사람의 코퍼스 빌드가 겹쳐 공용 서버가 메모리 부족으로 멈춘 적이 있다(2026-12-11)."""
    if os.environ.get("KLAW_BUILD_LOCK"):
        return Path(os.environ["KLAW_BUILD_LOCK"]).expanduser()
    return snapshot_dir.parent / ".corpus-build.lock"


def acquire_corpus_lock(path: Path):
    """잡으면 열린 파일(쥐고 있는 동안 잠금 유지), 다른 빌드가 쥐고 있으면 None."""
    import fcntl

    try:
        handle = open(path, "a+", encoding="utf-8")
    except OSError as exc:
        print(f"== 코퍼스 빌드 잠금 파일을 열지 못함({exc}): 잠금 없이 진행", flush=True)
        return open(os.devnull, "w", encoding="utf-8")
    try:
        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        handle.close()
        return None
    return handle


def run_build(args, command: list[str], snapshot_dir: Path | None) -> int:
    """명령 하나를 돌리고, 실패 이슈와 README 보고, 코퍼스 입력 기록까지 한다."""
    status = run_command(command, ROOT)
    if status < 0:
        # 신호로 멈춘 실행(사람이 멈춤, 서버 재시작, OOM 상한)은 코드 결함이 아니므로 이슈를 만들지 않는다
        print(f"== 신호 {-status}로 멈춤: 실패 이슈는 남기지 않음", flush=True)
    elif status != 0 and hasattr(run_command, "last_log"):
        register_failure_issue(
            run_command.last_log,
            command,
            run_command.last_elapsed,
            args.issue,
        )
    if (
        not args.no_report
        and command == ["bash", "scripts/check.sh"]
        and hasattr(run_command, "last_log")
    ):
        if update_readme_build_report(
            ROOT / "README.md",
            run_command.last_log,
            run_command.last_elapsed,
        ):
            print("== README 최근 전체 빌드 결과 갱신", flush=True)
    if status == 0 and snapshot_dir is not None:
        output = corpus_output(args, snapshot_dir)
        record_build_input(snapshot_dir, output)
        if not args.no_report:
            # 빌드를 시작할 때 고른 스냅샷으로 보고한다. 빌드 중에 새 스냅샷이 끝나도 섞지 않는다
            if update_readme_corpus_report(
                ROOT / "README.md",
                snapshot_dir,
                output,
                build_log=run_command.last_log,
            ):
                print("== README 전체 코퍼스 통계 갱신", flush=True)
            else:
                print("== 전체 코퍼스 산출물에서 통계를 찾지 못함", flush=True)
    return status


def parser() -> argparse.ArgumentParser:
    arg_parser = argparse.ArgumentParser(
        description="소스 파일 변경 시 bash scripts/check.sh를 자동 실행합니다."
    )
    arg_parser.add_argument(
        "--interval",
        type=float,
        default=1.0,
        help="파일 상태를 확인하는 간격(초), 기본값 1.0",
    )
    arg_parser.add_argument(
        "--debounce",
        type=float,
        default=0.5,
        help="마지막 변경 이후 빌드를 시작하기 전 기다리는 시간(초), 기본값 0.5",
    )
    arg_parser.add_argument(
        "--once",
        action="store_true",
        help="감시하지 않고 빌드 한 번만 실행",
    )
    arg_parser.add_argument(
        "--no-report",
        action="store_true",
        help="전체 빌드 결과를 README에 반영하지 않음",
    )
    arg_parser.add_argument(
        "--mode",
        choices=("auto", "full", "corpus", "lean", "guide", "incremental"),
        default="full",
        help="빌드 범위: auto(변경 파일 판정), full(저장소 검사), corpus(전체 법령), lean, guide, incremental",
    )
    arg_parser.add_argument(
        "--snapshot",
        help="전체 코퍼스 입력 스냅샷 경로 (또는 KLAW_SNAPSHOT)",
    )
    arg_parser.add_argument(
        "--snap-root",
        help="날짜별 스냅샷(YYYY-MM-DD)을 담은 디렉터리 (또는 KLAW_SNAP_ROOT, 기본: raw/, snap/, ../snap/)",
    )
    arg_parser.add_argument(
        "--snapshot-settle",
        type=float,
        default=DEFAULT_SNAPSHOT_SETTLE,
        help="status.json 이 마지막으로 바뀐 뒤 받기 완료로 볼 때까지 기다리는 시간(초), 기본값 600",
    )
    arg_parser.add_argument(
        "--snapshot-interval",
        type=float,
        default=60.0,
        help="새 스냅샷을 확인하는 간격(초), 기본값 60",
    )
    arg_parser.add_argument(
        "--no-snapshot-watch",
        action="store_true",
        help="스냅샷 받기가 끝나도 코퍼스 빌드를 시작하지 않음",
    )
    arg_parser.add_argument(
        "--corpus-out",
        help="전체 코퍼스 빌드 출력 경로 (또는 KLAW_CORPUS_OUT)",
    )
    arg_parser.add_argument(
        "--jobs",
        type=int,
        default=0,
        help="코퍼스 빌드 병렬 작업 수 (기본: CPU 수와 남은 메모리로 정함, KLAW_JOB_MEM_GB 작업당 GB)",
    )
    arg_parser.add_argument(
        "--python",
        help="전체 코퍼스 분석에 사용할 Python (또는 KLAW_PYTHON)",
    )
    arg_parser.add_argument(
        "--issue",
        help="실패 로그를 댓글로 등록할 GitHub 이슈 번호",
    )
    arg_parser.add_argument(
        "command",
        nargs=argparse.REMAINDER,
        help="기본값 대신 실행할 명령",
    )
    return arg_parser


def main(argv: Iterable[str] | None = None) -> int:
    args = parser().parse_args(list(argv) if argv is not None else None)
    if args.interval <= 0:
        parser().error("--interval 은 0보다 커야 합니다")
    if args.debounce < 0:
        parser().error("--debounce 는 0 이상이어야 합니다")
    if args.jobs < 0:
        parser().error("--jobs 는 0 이상이어야 합니다")
    if args.snapshot_settle < 0 or args.snapshot_interval <= 0:
        parser().error("--snapshot-settle 은 0 이상, --snapshot-interval 은 0보다 커야 합니다")

    custom_command = bool(args.command)
    command = list(args.command)
    if command and command[0] == "--":
        command = command[1:]
    watch_snapshots = not custom_command and not args.no_snapshot_watch
    # 실패한 스냅샷 지문은 저장소가 바뀔 때까지 다시 돌리지 않는다(한 시간짜리 실패 빌드를 되풀이하지 않게)
    attempted: set[str] = set()

    def pending() -> Path | None:
        if not watch_snapshots:
            return None
        found = pending_snapshot(args)
        if found is None or snapshot_fingerprint(found) in attempted:
            return None
        return found

    def build_for(changed: set[str], snapshot_dir: Path | None) -> int:
        if custom_command:
            return run_build(args, command, None)
        try:
            build_command, build_snapshot = selected_build(args, changed, snapshot_dir)
        except MemoryCapError as exc:
            # 기록하지 않으므로 다음 스냅샷 확인 때 다시 시도한다
            print(f"== {exc}", flush=True)
            return 75
        except FileNotFoundError as exc:
            # 스냅샷이 없을 때 감시 루프가 죽지 않게 한다(#135)
            print(f"== 코퍼스 빌드를 시작하지 못함: {exc}", flush=True)
            return 1
        if build_snapshot is None:
            return run_build(args, build_command, None)
        lock = acquire_corpus_lock(corpus_lock_path(build_snapshot))
        if lock is None:
            # 기록하지 않으므로 다음 스냅샷 확인 때 다시 시도한다
            print(f"== 다른 코퍼스 빌드가 돌고 있어 미룹니다 ({corpus_lock_path(build_snapshot).name})", flush=True)
            return 75
        with lock:
            if snapshot_dir is not None:
                attempted.add(snapshot_fingerprint(snapshot_dir))
                print(f"== 새 스냅샷 {snapshot_dir.name}: 전체 코퍼스 빌드", flush=True)
            return run_build(args, build_command, build_snapshot)

    initial_status = build_for(set(), pending())
    if args.once:
        return initial_status

    watch_ignore = frozenset({"README.md"})
    previous = snapshot(ROOT, ignore=watch_ignore)
    roots = snapshot_roots(args.snap_root) if watch_snapshots else []
    print(
        f"== 변경 감시 중 ({args.interval:g}s 폴링, "
        f"{args.debounce:g}s 디바운스): Ctrl-C로 종료",
        flush=True,
    )
    poll_snapshots = watch_snapshots and bool(
        roots or args.snapshot or os.environ.get("KLAW_SNAPSHOT")
    )
    if poll_snapshots:
        print(
            f"== 스냅샷 감시: {', '.join(str(root) for root in roots) or args.snapshot or os.environ.get('KLAW_SNAPSHOT')} "
            f"({args.snapshot_interval:g}s마다, 받기 끝난 뒤 {args.snapshot_settle:g}s)",
            flush=True,
        )
    last_poll = [time.monotonic()]
    hit: list[Path | None] = [None]

    def snapshot_ready() -> bool:
        if time.monotonic() - last_poll[0] < args.snapshot_interval:
            return False
        last_poll[0] = time.monotonic()
        hit[0] = pending()
        return hit[0] is not None

    try:
        while True:
            before_change = previous
            hit[0] = None
            wait_options = {"external": snapshot_ready} if poll_snapshots else {}
            previous = wait_for_stable_snapshot(
                ROOT,
                previous,
                interval=args.interval,
                debounce=args.debounce,
                ignore=watch_ignore,
                **wait_options,
            )
            changed = changed_files(before_change, previous)
            if changed:
                attempted.clear()
                hit[0] = hit[0] or pending()
            before_build = snapshot(ROOT, ignore=watch_ignore)
            build_for(changed, hit[0])
            after_build = snapshot(ROOT, ignore=watch_ignore)
            if after_build != before_build:
                previous = before_build
                continue
            previous = after_build
    except KeyboardInterrupt:
        print("\n== 변경 감시 종료", flush=True)
        return 0


if __name__ == "__main__":
    sys.exit(main())

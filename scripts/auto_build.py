"""저장소 소스 변경을 감시하고 전체 빌드를 다시 실행한다."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import datetime
import json
from collections.abc import Iterable, Sequence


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


def snapshot(root: Path) -> dict[str, tuple[int, int, int]]:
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
            result[relative] = (stat.st_mtime_ns, stat.st_size, stat.st_mode)
    return result


def wait_for_stable_snapshot(
    root: Path,
    previous: dict[str, tuple[int, int, int]],
    *,
    interval: float,
    debounce: float,
) -> dict[str, tuple[int, int, int]]:
    """변경을 감지하고 디바운스 기간 동안 상태가 고정된 스냅샷을 돌려준다."""
    while True:
        time.sleep(interval)
        current = snapshot(root)
        if current == previous:
            continue
        stable_deadline = time.monotonic() + debounce
        stable = current
        while True:
            time.sleep(interval)
            candidate = snapshot(root)
            if candidate == stable:
                remaining = stable_deadline - time.monotonic()
                if remaining <= 0:
                    return candidate
                continue
            stable = candidate
            stable_deadline = time.monotonic() + debounce


def run_command(command: Sequence[str], cwd: Path) -> int:
    """빌드 명령을 실행하고 종료 코드를 돌려준다."""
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
        process = subprocess.Popen(
            command,
            cwd=cwd,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
            env=env,
        )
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
    return True


def format_failure_issue(log_path: Path, command: Sequence[str], elapsed: float) -> str:
    """실패 로그를 이슈 본문에 넣을 수 있는 크기로 제한한다."""
    text = log_path.read_text(encoding="utf-8", errors="replace")
    lines = text.splitlines()
    if len(lines) > 220:
        lines = ["... 앞부분 생략 ..."] + lines[-220:]
    excerpt = "\n".join(lines)
    if len(excerpt) > 60000:
        excerpt = excerpt[-60000:]
        excerpt = "... 앞부분 생략 ...\n" + excerpt
    branch = subprocess.run(
        ["git", "branch", "--show-current"],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    ).stdout.strip()
    timestamp = datetime.datetime.now(datetime.timezone.utc).isoformat()
    return (
        "## 자동 빌드 실패\n\n"
        f"- 브랜치: `{branch or 'unknown'}`\n"
        f"- 명령: `{' '.join(command)}`\n"
        f"- 시간: {elapsed:.1f}초\n"
        f"- UTC: `{timestamp}`\n\n"
        "### 실패 로그\n\n"
        "```text\n"
        f"{excerpt}\n"
        "```\n"
    )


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
            if listed.returncode == 0:
                try:
                    for issue in json.loads(listed.stdout):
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
                except json.JSONDecodeError:
                    pass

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
    finally:
        Path(body_file.name).unlink(missing_ok=True)


def changed_files(
    previous: dict[str, tuple[int, int, int]],
    current: dict[str, tuple[int, int, int]],
) -> set[str]:
    keys = set(previous) | set(current)
    return {key for key in keys if previous.get(key) != current.get(key)}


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
        parser_touched = bool(files) and any(
            name in {"ksem/ksem.py", "ksem/klawc.py", "ksem/ksemcheck.py"}
            or name.startswith("compiler/")
            for name in files
        )
        if parser_touched:
            return [
                "bash",
                "-c",
                "set -e; "
                "python3 ksem/klawc.py all --raw tests/samples/sample "
                "--out /tmp/klaw-auto-incremental --incremental; "
                "cd /tmp/klaw-auto-incremental/lean; lake build",
            ]
    return ["bash", "scripts/check.sh"]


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
        choices=("auto", "full", "lean", "guide", "incremental"),
        default="full",
        help="빌드 범위: auto(변경 파일 판정), full, lean, guide, incremental",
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

    custom_command = bool(args.command)
    command = list(args.command)
    if command and command[0] == "--":
        command = command[1:]
    if not command:
        command = mode_command(args.mode, set())

    initial_status = run_command(command, ROOT)
    if initial_status != 0 and hasattr(run_command, "last_log"):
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
        updated = update_readme_build_report(
            ROOT / "README.md",
            run_command.last_log,
            run_command.last_elapsed,
        )
        if updated:
            print("== README 최근 전체 빌드 결과 갱신", flush=True)
    if args.once:
        return initial_status

    previous = snapshot(ROOT)
    print(
        f"== 변경 감시 중 ({args.interval:g}s 폴링, "
        f"{args.debounce:g}s 디바운스): Ctrl-C로 종료",
        flush=True,
    )
    try:
        while True:
            before_change = previous
            previous = wait_for_stable_snapshot(
                ROOT,
                previous,
                interval=args.interval,
                debounce=args.debounce,
            )
            changed = changed_files(before_change, previous)
            before_build = snapshot(ROOT)
            before_build.pop("README.md", None)
            build_command = command if custom_command else mode_command(
                args.mode,
                changed,
            )
            status = run_command(build_command, ROOT)
            if status != 0 and hasattr(run_command, "last_log"):
                register_failure_issue(
                    run_command.last_log,
                    build_command,
                    run_command.last_elapsed,
                    args.issue,
                )
            if (
                not args.no_report
                and build_command == ["bash", "scripts/check.sh"]
                and hasattr(run_command, "last_log")
            ):
                update_readme_build_report(
                    ROOT / "README.md",
                    run_command.last_log,
                    run_command.last_elapsed,
                )
            after_build = snapshot(ROOT)
            after_build.pop("README.md", None)
            if after_build != before_build:
                previous = after_build
                continue
            previous = after_build
    except KeyboardInterrupt:
        print("\n== 변경 감시 종료", flush=True)
        return 0


if __name__ == "__main__":
    sys.exit(main())

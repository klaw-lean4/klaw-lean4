"""저장소 소스 변경을 감시하고 전체 빌드를 다시 실행한다."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import subprocess
import sys
import time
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
    try:
        result = subprocess.run(command, cwd=cwd)
    except KeyboardInterrupt:
        print("\n== 자동 빌드 중단", flush=True)
        raise
    elapsed = time.monotonic() - started
    if result.returncode == 0:
        print(f"== 자동 빌드 성공 ({elapsed:.1f}s)", flush=True)
    else:
        print(f"== 자동 빌드 실패: exit {result.returncode} ({elapsed:.1f}s)", flush=True)
    return result.returncode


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

    command = list(args.command) or ["bash", "scripts/check.sh"]
    if command and command[0] == "--":
        command = command[1:]
    if not command:
        command = ["bash", "scripts/check.sh"]

    initial_status = run_command(command, ROOT)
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
            previous = wait_for_stable_snapshot(
                ROOT,
                previous,
                interval=args.interval,
                debounce=args.debounce,
            )
            before_build = snapshot(ROOT)
            run_command(command, ROOT)
            after_build = snapshot(ROOT)
            if after_build != before_build:
                previous = after_build
                run_command(command, ROOT)
                previous = snapshot(ROOT)
                continue
            previous = after_build
    except KeyboardInterrupt:
        print("\n== 변경 감시 종료", flush=True)
        return 0


if __name__ == "__main__":
    sys.exit(main())

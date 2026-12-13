"""메모리 압력(PSI)을 보고 우리 작업을 먼저 줄이는 사용자 단위 감시기.

리눅스 PSI(`/proc/pressure/memory`)는 메모리가 모자라 태스크가 멈춘 시간의
비율을 준다. 이 감시기는 서버 설정을 바꾸지 않고, 우리 계정의 cgroup만
건드린다(#150 길 B1).

- warn: 알림을 보내고 `--freeze`로 받은 cgroup을 `cgroup.freeze`로 멈춘다.
- crit: 알림을 보내고 `--stop`으로 받은 사용자 유닛(예: Elasticsearch)을 내린다.
- ok로 돌아오면(되돌림 문턱 아래로 `--calm` 초 동안) 멈춘 cgroup을 풀고,
  내렸던 유닛을 다시 띄운다.
- 알림 명령에는 상태 JSON을 넘긴다. 등급이 바뀔 때와 `--status-every` 초마다
  부르므로, 받는 쪽은 메시지 하나를 고쳐 쓰는 상태판으로 만들 수 있다.

다른 사용자의 프로세스는 건드리지 못한다. 남의 폭주를 막지는 못하고 우리
쪽 피해만 줄인다.

    python3 ops/server/bin/psi_guard.py --once            # 지금 상태만 출력
    python3 ops/server/bin/psi_guard.py \\
        --freeze app.slice/<빌드 서비스>.service \\
        --stop <검색엔진 서비스>.service \\
        --notify-cmd '<알림 명령>'
"""

from __future__ import annotations

import argparse
import dataclasses
import json
import os
from pathlib import Path
import shlex
import signal
import subprocess
import sys
import time


LEVELS = ("ok", "warn", "crit")


@dataclasses.dataclass(frozen=True)
class Sample:
    some_avg10: float
    full_avg10: float
    available_mb: int


@dataclasses.dataclass(frozen=True)
class Thresholds:
    warn_some: float = 10.0
    warn_avail_mb: int = 6144
    crit_full: float = 5.0
    crit_avail_mb: int = 3072
    # 되돌림 문턱: 경보 문턱의 절반 아래, 가용은 경보 문턱 + 2GB 위
    calm_ratio: float = 0.5
    calm_avail_extra_mb: int = 2048
    # 가용 메모리가 이보다 많으면 PSI 만으로는 올리지 않고, 이미 올라간 경보의 회복(is_calm)도 막지 않는다.
    # 넉넉할 때의 PSI 는 페이지 캐시 회수·느린 디스크에서 잠깐 튀는 값이라 경보가 깜빡이거나 crit 에 고착된다
    # (2026-12-12: 가용 40GB 에서 full 7%로 crit). 급격한 메모리 하락은 짧은 표본 간격(--interval)에서
    # warn_avail_mb(6GB)/crit_avail_mb(3GB) 문턱으로 잡는다.
    psi_gate_avail_mb: int = 16384


def parse_pressure(text: str) -> tuple[float, float]:
    """`/proc/pressure/memory` 내용에서 (some avg10, full avg10)을 읽는다."""
    vals = {"some": 0.0, "full": 0.0}
    for line in text.splitlines():
        parts = line.split()
        if not parts or parts[0] not in vals:
            continue
        for kv in parts[1:]:
            key, _, val = kv.partition("=")
            if key == "avg10":
                vals[parts[0]] = float(val)
    return vals["some"], vals["full"]


def parse_meminfo(text: str) -> int:
    """`/proc/meminfo`에서 MemAvailable을 MB로 읽는다."""
    for line in text.splitlines():
        if line.startswith("MemAvailable:"):
            return int(line.split()[1]) // 1024
    raise ValueError("MemAvailable 없음")


def raw_level(s: Sample, t: Thresholds) -> str:
    psi = s.available_mb < t.psi_gate_avail_mb
    if (psi and s.full_avg10 > t.crit_full) or s.available_mb < t.crit_avail_mb:
        return "crit"
    if (psi and s.some_avg10 > t.warn_some) or s.available_mb < t.warn_avail_mb:
        return "warn"
    return "ok"


def is_calm(s: Sample, t: Thresholds) -> bool:
    psi = s.available_mb < t.psi_gate_avail_mb
    return (
        (not psi or s.some_avg10 < t.warn_some * t.calm_ratio)
        and (not psi or s.full_avg10 < t.crit_full * t.calm_ratio)
        and s.available_mb > t.warn_avail_mb + t.calm_avail_extra_mb
    )


def next_level(cur: str, s: Sample, t: Thresholds, calm_since: float | None,
               now: float, calm_secs: float) -> tuple[str, float | None]:
    """한 표본으로 다음 상태를 정한다. 올라갈 때는 바로, 내려갈 때는 calm_secs 뒤에."""
    r = raw_level(s, t)
    if LEVELS.index(r) > LEVELS.index(cur):
        return r, None
    if cur == "ok":
        return "ok", None
    if not is_calm(s, t):
        return cur, None
    if calm_since is None:
        return cur, now
    if now - calm_since >= calm_secs:
        return "ok", None
    return cur, calm_since


def user_cgroup_root() -> Path:
    # 시험에서는 가짜 cgroup 트리를 쓴다
    if os.environ.get("KLAW_PSI_CGROUP_ROOT"):
        return Path(os.environ["KLAW_PSI_CGROUP_ROOT"])
    uid = os.getuid()
    return Path(f"/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service")


def set_frozen(rel: str, frozen: bool, dry: bool, root: Path | None = None) -> tuple[bool, str]:
    """(성공 여부, 기록 문장). 대상 cgroup이 없으면(지금 도는 일이 없음) 할 일이 없으므로 건너뛴다."""
    path = (root or user_cgroup_root()) / rel / "cgroup.freeze"
    if dry:
        return True, f"(dry) {path} <- {int(frozen)}"
    if not path.parent.is_dir():
        return False, f"{rel} 없음(도는 일 없음), 건너뜀"
    try:
        path.write_text("1" if frozen else "0")
        return True, f"{rel} {'멈춤' if frozen else '풀림'}"
    except OSError as e:
        return False, f"{rel} {'멈춤' if frozen else '풀기'} 실패: {e}"


def release(freeze: list[str], stopped: list[str], dry: bool,
            root: Path | None = None) -> list[str]:
    """멈춘 것을 모두 풀고 내린 유닛을 올린다. 시작·끝·신호 때 부른다.

    `freeze`는 멈췄다고 기록된 것이 아니라 감시 대상 전체다. 이전 실행이
    죽으면서 남긴 멈춤도 풀어야 하기 때문이다. 이미 풀린 cgroup에 0을 쓰는
    것은 아무 일도 하지 않는다.
    """
    done = []
    for rel in freeze:
        path = (root or user_cgroup_root()) / rel / "cgroup.freeze"
        if dry or path.exists():
            done.append(set_frozen(rel, False, dry, root)[1])
    for unit in stopped:
        done.append(systemctl_user("start", unit, dry))
    return done


def systemctl_user(action: str, unit: str, dry: bool) -> str:
    cmd = ["systemctl", "--user", action, unit]
    if dry:
        return "(dry) " + " ".join(cmd)
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
    except (OSError, subprocess.TimeoutExpired) as e:
        return f"{unit} {action} 실패: {e}"
    return f"{unit} {action} rc={r.returncode}"


def status_payload(level: str, prev: str | None, s: Sample, actions: list[str],
                   frozen: list[str], stopped: list[str]) -> str:
    """알림 명령에 넘길 상태 한 덩어리(JSON). prev가 있으면 등급이 바뀐 것이다."""
    return json.dumps({
        "level": level, "prev": prev, **dataclasses.asdict(s),
        "actions": actions, "frozen": frozen, "stopped": stopped,
        "time": int(time.time()),
    }, ensure_ascii=False)


def notify(cmd: str | None, payload: str, dry: bool) -> None:
    print(payload, flush=True)
    if not cmd or dry:
        return
    try:
        subprocess.run(shlex.split(cmd) + [payload], timeout=20)
    except (OSError, subprocess.TimeoutExpired) as e:
        print(f"알림 실패: {e}", file=sys.stderr, flush=True)


def read_sample(pressure: Path, meminfo: Path) -> Sample:
    some, full = parse_pressure(pressure.read_text())
    return Sample(some, full, parse_meminfo(meminfo.read_text()))


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--interval", type=float, default=2.0)
    ap.add_argument("--calm", type=float, default=120.0, help="되돌리기 전 조용해야 하는 초")
    ap.add_argument("--freeze", action="append", default=[],
                    help="warn에서 멈출 cgroup (user@UID.service 기준 상대 경로)")
    ap.add_argument("--stop", action="append", default=[],
                    help="crit에서 내릴 사용자 유닛")
    ap.add_argument("--notify-cmd", default=os.environ.get("KLAW_PSI_NOTIFY_CMD"),
                    help="알림 명령. 마지막 인자로 상태 JSON을 붙여 부른다")
    ap.add_argument("--status-every", type=float, default=60.0,
                    help="등급이 그대로여도 이 초마다 상태를 보낸다(0이면 바뀔 때만)")
    ap.add_argument("--pressure", type=Path, default=Path("/proc/pressure/memory"))
    ap.add_argument("--meminfo", type=Path, default=Path("/proc/meminfo"))
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--once", action="store_true", help="지금 표본과 등급만 출력")
    ap.add_argument("--release", action="store_true",
                    help="--freeze 대상을 모두 풀고 끝낸다(유닛 ExecStopPost용, SIGKILL 뒤에도 풀리게)")
    a = ap.parse_args(argv)
    t = Thresholds()

    if a.once:
        s = read_sample(a.pressure, a.meminfo)
        print(json.dumps({**dataclasses.asdict(s), "level": raw_level(s, t)}))
        return 0

    if a.release:
        for line in release(a.freeze, [], a.dry_run):
            print(line, flush=True)
        return 0

    # 이전 실행이 죽으면서 남긴 멈춤을 먼저 푼다
    for line in release(a.freeze, [], a.dry_run):
        print(line, flush=True)

    def on_term(signum, frame):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, on_term)

    level, calm_since = "ok", None
    frozen: list[str] = []
    stopped: list[str] = []
    last_sent = None
    try:
        while True:
            try:
                s = read_sample(a.pressure, a.meminfo)
            except (OSError, ValueError) as e:
                print(f"표본 읽기 실패: {e}", file=sys.stderr, flush=True)
                time.sleep(a.interval)
                continue
            now = time.monotonic()
            new, calm_since = next_level(level, s, t, calm_since, now, a.calm)
            if new != level:
                done: list[str] = []
                if new in ("warn", "crit"):
                    for rel in a.freeze:
                        if rel not in frozen:
                            ok, line = set_frozen(rel, True, a.dry_run)
                            done.append(line)
                            if ok:
                                frozen.append(rel)
                if new == "crit":
                    for unit in a.stop:
                        if unit not in stopped:
                            done.append(systemctl_user("stop", unit, a.dry_run))
                            stopped.append(unit)
                if new == "ok":
                    # 빌드부터 풀고, 내렸던 유닛(ES 등)은 그 뒤에 올린다
                    done += release(frozen, stopped, a.dry_run)
                    frozen, stopped = [], []
                notify(a.notify_cmd, status_payload(new, level, s, done, frozen, stopped), a.dry_run)
                level, last_sent = new, now
            elif last_sent is None or (a.status_every > 0 and now - last_sent >= a.status_every):
                notify(a.notify_cmd, status_payload(level, None, s, [], frozen, stopped), a.dry_run)
                last_sent = now
            time.sleep(a.interval)
    finally:
        # 어떤 이유로 끝나든(예외, SIGTERM) 멈춘 빌드와 내린 유닛을 되돌린다
        done = release(a.freeze, stopped, a.dry_run)
        for line in done:
            print(line, flush=True)


if __name__ == "__main__":
    raise SystemExit(main())

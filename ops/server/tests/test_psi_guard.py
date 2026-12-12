"""PSI 감시기(scripts/psi_guard.py)의 판정 시험. 실제 cgroup은 건드리지 않는다."""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent  # ops/server
sys.path.insert(0, str(ROOT / "bin"))

import psi_guard as g


PRESSURE = """some avg10=12.50 avg60=3.00 avg300=1.00 total=22
full avg10=0.40 avg60=0.00 avg300=0.00 total=19
"""
assert g.parse_pressure(PRESSURE) == (12.5, 0.4)
assert g.parse_meminfo("MemTotal: 48000000 kB\nMemAvailable: 4194304 kB\n") == 4096

t = g.Thresholds()
calm = g.Sample(0.0, 0.0, 40000)
warn = g.Sample(12.0, 0.0, 40000)
low = g.Sample(0.0, 0.0, 5000)
crit = g.Sample(30.0, 8.0, 40000)
assert g.raw_level(calm, t) == "ok"
assert g.raw_level(warn, t) == "warn"
assert g.raw_level(low, t) == "warn"
assert g.raw_level(crit, t) == "crit"
assert g.raw_level(g.Sample(0, 0, 2000), t) == "crit"

# 올라갈 때는 바로
assert g.next_level("ok", crit, t, None, 0, 60) == ("crit", None)
# warn 문턱 바로 아래(되돌림 문턱 위)에서는 crit에 머문다
assert g.next_level("crit", g.Sample(8.0, 0.0, 40000), t, None, 0, 60) == ("crit", None)
# 조용해진 뒤 calm 초가 지나야 ok
lvl, since = g.next_level("crit", calm, t, None, 100, 60)
assert (lvl, since) == ("crit", 100)
assert g.next_level("crit", calm, t, since, 130, 60) == ("crit", 100)
assert g.next_level("crit", calm, t, since, 160, 60) == ("ok", None)
# 조용한 중에 다시 오르면 시계를 지운다
assert g.next_level("warn", warn, t, 100, 130, 60) == ("warn", None)

import json
p = json.loads(g.status_payload("warn", "ok", warn, ["x 멈춤"], ["x"], []))
assert p["level"] == "warn" and p["prev"] == "ok" and p["some_avg10"] == 12.0
assert p["actions"] == ["x 멈춤"] and p["frozen"] == ["x"]

# 감시기가 죽거나 멈춰도 멈춘 빌드가 남지 않는다 (PR #152 리뷰 차단 건)
import os
import signal
import subprocess
import tempfile
import time

SCRIPT = ROOT / "bin" / "psi_guard.py"
CRIT = "some avg10=50.00 avg60=0 avg300=0 total=1\nfull avg10=30.00 avg60=0 avg300=0 total=1\n"
MEM = "MemAvailable: 40000000 kB\n"


def wait_for(pred, secs=10.0):
    end = time.time() + secs
    while time.time() < end:
        if pred():
            return True
        time.sleep(0.05)
    return False


with tempfile.TemporaryDirectory() as td:
    td = Path(td)
    cg = td / "cg" / "b.service"
    cg.mkdir(parents=True)
    freeze = cg / "cgroup.freeze"
    pressure, meminfo = td / "pressure", td / "meminfo"
    pressure.write_text(CRIT)
    meminfo.write_text(MEM)
    env = dict(os.environ, KLAW_PSI_CGROUP_ROOT=str(td / "cg"))
    cmd = [sys.executable, "-I", str(SCRIPT), "--freeze", "b.service", "--interval", "0.1",
           "--pressure", str(pressure), "--meminfo", str(meminfo)]

    # --release: 앞선 실행이 남긴 멈춤을 푼다 (ExecStopPost, SIGKILL 뒤)
    freeze.write_text("1")
    subprocess.run(cmd + ["--release"], env=env, check=True, capture_output=True)
    assert freeze.read_text() == "0"

    # SIGTERM: crit에서 멈춘 뒤 끝나면 푼다
    proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    assert wait_for(lambda: freeze.read_text() == "1"), "crit에서 멈추지 않음"
    proc.send_signal(signal.SIGTERM)
    proc.wait(10)
    assert freeze.read_text() == "0", "SIGTERM 뒤 멈춘 채로 남음"

    # 압력 파일이 사라져도 죽지 않고, 끝날 때 푼다
    proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    assert wait_for(lambda: freeze.read_text() == "1")
    pressure.unlink()
    time.sleep(0.5)
    assert proc.poll() is None, "표본 읽기 실패로 감시기가 죽음"
    proc.send_signal(signal.SIGTERM)
    proc.wait(10)
    assert freeze.read_text() == "0"

    # 시작할 때 이전 실행이 남긴 멈춤을 먼저 푼다 (정상 압력)
    pressure.write_text("some avg10=0 avg60=0 avg300=0 total=0\nfull avg10=0 avg60=0 avg300=0 total=0\n")
    freeze.write_text("1")
    proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    assert wait_for(lambda: freeze.read_text() == "0"), "시작 때 풀지 않음"
    proc.send_signal(signal.SIGTERM)
    proc.wait(10)

    # 감시 대상 유닛이 안 돌고 있으면(cgroup 없음) 멈추기를 건너뛰고 실패를 기록하지 않는다
    pressure.write_text(CRIT)
    out = td / "payloads"
    note = td / "note.sh"
    note.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$1\" >> {out}\n")
    note.chmod(0o755)
    proc = subprocess.Popen(cmd[:4] + ["gone.service"] + cmd[5:] + ["--notify-cmd", f"/bin/sh {note}"], env=env,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    assert wait_for(lambda: out.exists() and '"prev": "ok"' in out.read_text()), "등급이 바뀐 알림이 없음"
    proc.send_signal(signal.SIGTERM)
    proc.wait(10)
    assert "실패" not in out.read_text(), "없는 cgroup 을 멈추려다 실패를 기록함"
    assert not (td / "cg" / "gone.service").exists()

print("ok")

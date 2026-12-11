"""PSI 감시기(scripts/psi_guard.py)의 판정 시험. 실제 cgroup은 건드리지 않는다."""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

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

print("ok")

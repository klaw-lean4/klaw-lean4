#!/usr/bin/env python3
"""빌드 줄 현황판 시험 (#254). Discord 와 줄 없이 돈다.  python3 -I ops/server/tests/test_klaw_queue_board.py"""
import importlib.machinery, importlib.util, sys, time, types, unittest
from pathlib import Path

sys.dont_write_bytecode = True
P = str(Path(__file__).resolve().parent.parent / "bin/klaw-queue-board")
spec = importlib.util.spec_from_loader("qb", importlib.machinery.SourceFileLoader("qb", P))
qb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(qb)
G = qb.G


def job(i, name, eta, **kw):
    return {"id": str(i), "name": name, "prio": 5, "eta": eta, "mem": 7 * G, "cpu": 2.0, "alone": False, **kw}


def snap(**kw):
    s = {"outsider": None, "paused": "", "done": [], "budget": 36 * G, "cap_cpu": 12, "cores": [0.5] * 12,
         "mem": {"total": 46 * G, "used": 23 * G, "swap": 8 * G, "swap_used": G},
         "running": [{"id": "r", "name": "check.sh #12", "start": 1000, "res_mem": 8 * G, "res_cpu": 2, "used": 4 * G, "cpu_used": 1.5}],
         "waiting": [job("a", "나중", 5000), job("b", "먼저", None)]}
    return {**s, **kw}


def body(parts):
    return "\n".join(d for _, _, d in parts)


class View(unittest.TestCase):
    def test_time_alone_does_not_change(self):
        self.assertEqual(qb.view(snap(), now=2000), qb.view(snap(), now=2300))

    def test_order_and_link(self):
        v = qb.view(snap(), "o/r", now=2000)
        self.assertIn("도는 중 1 · 기다리는 중 2 · 메모리 50% · CPU 50%", v[0][0])
        d = body(v)
        self.assertLess(d.index("먼저"), d.index("나중"))
        self.assertIn("[#12](https://github.com/o/r/issues/12)", d)

    def test_memory(self):
        d = body(qb.view(snap(), trend=[0, 23 * G, 46 * G]))
        self.assertIn("**23.0** / 46.0 GB · 여유 23.0 GB", d)
        self.assertIn("빌드 줄 사용 4.0 GB · 예약 8.0 / 36.0 GB · swap 1.0 / 8.0 GB", d)
        self.assertIn("`██████░░░░░░` 메모리 4.0 / 8.0 GB", d)
        self.assertIn("▁▅█", d)
        self.assertEqual(qb.bar(9 * G, 8 * G, 4), "`████`")      # 예약을 넘겨 써도 막대는 넘치지 않음

    def test_cpu(self):
        d = body(qb.view(snap(cores=[0, 0.25, 1.0, 0.5])))
        self.assertIn("**1.8** / 4 코어 사용", d)
        self.assertIn("빌드 줄 사용 1.5 · 할당 2.0 / 12 코어", d)
        self.assertIn(" 0 ░░░░   0%  1 █░░░  25%  2 ████ 100%\n 3 ██░░  50%", d)
        self.assertIn("CPU 1.5 / 2.0 코어", d)
        s = snap()
        s["running"][0]["cpu_used"] = None      # 막 시작했거나 읽지 못한 일
        self.assertIn("CPU – / 2.0 코어", body(qb.view(s)))

    def test_cpu_usage_is_a_difference(self):
        c = qb.Cpu()
        self.assertEqual(c.usage({0: (100, 1000), 1: (0, 1000)}), [0.0, 0.0])
        self.assertEqual(c.usage({0: (150, 1100), 1: (100, 1100)}), [0.5, 1.0])
        self.assertIsNone(c.job(7, 1_000_000, 10.0))
        self.assertAlmostEqual(c.job(7, 11_000_000, 15.0), 2.0)
        c.forget(set())
        self.assertIsNone(c.job(7, 12_000_000, 20.0))

    def test_no_markdown_or_mention(self):
        self.assertEqual(qb.text("@everyone **x** <@1> [a](b)", ""), r"\@everyone \*\*x\*\* \<\@1\> \[a\]\(b\)")

    def fits(self, v):
        self.assertLessEqual(len(v), 10)
        self.assertTrue(all(len(d) <= 4096 for _, _, d in v))
        self.assertLessEqual(sum(len(t) + len(d) for t, _, d in v), 5900)

    def test_shows_every_job(self):
        """일 60개(이름이 길어도)를 하나도 빠뜨리지 않고 Discord 상한 안에 담는다."""
        done = [{"rc": 0, "name": "#1 " + "나" * 90, "dur": 9, "anon": G, "at": 1}] * 6
        for n in (25, 60):
            v = qb.view(snap(waiting=[job(i, f"#{i} " + "가" * 200, 9000 + i) for i in range(n)], done=done), "owner/repository", 2000)
            self.fits(v)
            self.assertTrue(all(f"`{i:>2}` #{i - 1} " in v[1][2] or f"[#{i - 1}]" in v[1][2] for i in range(1, n + 1)), n)
            self.assertNotIn("외 ", v[1][2])

    def test_says_how_many_are_cut(self):
        v = qb.view(snap(waiting=[job(i, "가" * 99, 9000 + i) for i in range(300)]), now=2000)
        self.fits(v)
        self.assertRegex(v[1][2], r"외 \d+개")

    def test_empty_outsider_paused(self):
        self.assertIn("도는 중 0", qb.view(snap(running=[], waiting=[]))[0][0])
        self.assertIn("도는 중 1", qb.view(snap(running=[], outsider="옛 일"))[0][0])
        self.assertIn("받지 않는 중", body(qb.view(snap(paused="메모리 위험"))))

    def test_steady_eta(self):
        shown = {}
        qb.steady(snap(), shown)
        s = snap()
        s["waiting"][0]["eta"] = 5060
        self.assertEqual(qb.steady(s, shown)["waiting"][0]["eta"], 5000)
        s["waiting"][0]["eta"] = 5600
        self.assertEqual(qb.steady(s, shown)["waiting"][0]["eta"], 5600)


class Publish(unittest.TestCase):
    PARTS = [("t", 0, "a"), ("u", 0, "b")]

    def board(self, fail, age=0):
        calls = []

        def call(m, path, body=None):
            calls.append(m)
            if m == "PATCH" and fail:
                raise RuntimeError(f"discord: HTTP {fail}")
            return {"id": "9"}
        mid = str(int((time.time() - age) * 1000 - 1420070400000) << 22)
        b = object.__new__(qb.Board)
        b.d, b.conf, b.st = types.SimpleNamespace(call=call, GUILD="g"), {}, {"channel": "c", "mid": mid}
        b.channel, b.save = lambda: "c", lambda: None
        return b, calls

    def test_edits_in_place(self):
        b, calls = self.board(None)
        b.publish(self.PARTS)
        self.assertEqual(calls, ["PATCH"])

    def test_reposts_only_when_deleted(self):
        b, calls = self.board(404)
        b.publish(self.PARTS)
        self.assertEqual(calls, ["PATCH", "POST"])
        b, calls = self.board(500)
        with self.assertRaises(RuntimeError):
            b.publish(self.PARTS)
        self.assertEqual(calls, ["PATCH"])

    def test_rotates_before_an_hour(self):
        b, calls = self.board(None, age=56 * 60)
        b.publish(self.PARTS)
        self.assertEqual(calls, ["POST", "DELETE"])
        self.assertEqual(b.st["mid"], "9")


    def test_living_never_rotates(self):
        # LIVING=1: 카테고리 메시지 하나만 고치고, 오래된 메시지여도 새 메시지로 바꾸지 않는다
        b, calls = self.board(None, age=5 * 3600)
        ups = []
        b.d.upsert = lambda cat, embeds, detail=None, chan=None: ups.append((cat, chan, len(embeds)))
        b.conf = {"LIVING": "1", "CHANNEL": "builds"}
        b.publish(self.PARTS)
        self.assertEqual(calls, [])
        self.assertEqual(ups, [("빌드 줄 현황", "builds", len(self.PARTS))])


class Compact(unittest.TestCase):
    def test_three_lines_without_core_table(self):
        (title, _, d), = qb.compact(snap(done=[{"name": "lake build", "rc": 0, "dur": 90, "at": 1500}]), now=2000)
        self.assertEqual(title, "🏗️ 빌드 줄 · 도는 중 1 · 기다리는 중 2")
        self.assertEqual(len(d.splitlines()), 3)
        self.assertNotIn("코어", d)
        self.assertIn("먼저", d.splitlines()[1])

    def test_load_alone_does_not_change(self):
        busy = snap(cores=[1.0] * 12, mem={"total": 46 * G, "used": 40 * G, "swap": 8 * G, "swap_used": 0})
        self.assertEqual(qb.compact(snap(), now=2000), qb.compact(busy, now=2600))


class OsWideDashboard(unittest.TestCase):
    def test_psi_load_disk_slots_reclaimable_and_bypass(self):
        s = snap(
            load=[1.25, 2.50, 3.00],
            psi={"cpu_some10": 12.3, "mem_some10": 1.5, "mem_full10": 0.0, "io_full10": 4.2},
            disk={"mount": "/", "total": 500 * G, "used": 250 * G, "avail": 250 * G, "pct": 50.0},
            slots={"n": 6, "auto": True, "top": 12},
            reclaimable_mem=4 * G,
            running=[
                {"id": "bg", "name": "야간 정리", "start": 900, "lane": "background", "res_mem": 8 * G, "res_cpu": 2, "used": 2 * G, "cpu_used": 0.5, "frozen": True, "claim": 12 * G},
                {"id": "bp", "name": "긴급 패치", "start": 1100, "lane": "bypass", "res_mem": 4 * G, "res_cpu": 4, "used": 1 * G, "cpu_used": 2.0},
            ],
        )
        v = qb.view(s, now=2000)
        self.assertIn("⚡BYPASS", v[0][0])
        self.assertEqual(v[0][1], qb.PURPLE)
        d = body(v)
        self.assertIn("Load `1.25 / 2.50 / 3.00`", d)
        self.assertIn("슬롯 `6/12 (자동 AIMD)`", d)
        self.assertIn("회수가능 4.0 GB", d)
        self.assertIn("PSI(10s)", d)
        self.assertIn("디스크(`/`) `50%`", d)
        self.assertIn("🧊 일시선점", d)
        self.assertIn("(상한 12.0 GB)", d)
        # 바이패스 작업이 일반 작업보다 위에 배치된다
        self.assertLess(d.index("[BYPASS]"), d.index("야간 정리"))

    def test_pure_disk_io_is_not_red_pressure(self):
        s = snap(
            psi={"cpu_some10": 0.0, "mem_some10": 17.0, "mem_full10": 17.0, "io_full10": 94.1},
            mem={"total": 46 * G, "used": 5 * G, "available": 41 * G, "swap": 8 * G, "swap_used": G},
        )
        v = qb.view(s, now=2000)
        self.assertNotEqual(v[0][1], qb.RED)
        d = body(v)
        self.assertIn("🟢 쾌적 (디스크 IO)", d)
        self.assertIn("Mem `17.0%`(캐시)", d)

        # 실제 메모리 부족 시에는 빨간색 압력 경보
        s_low = snap(
            psi={"cpu_some10": 0.0, "mem_some10": 15.0, "mem_full10": 3.0, "io_full10": 60.0},
            mem={"total": 46 * G, "used": 36 * G, "available": 10 * G, "swap": 8 * G, "swap_used": G},
        )
        v_low = qb.view(s_low, now=2000)
        self.assertEqual(v_low[0][1], qb.RED)
        self.assertIn("🔴 압력", body(v_low))

if __name__ == "__main__":
    unittest.main()

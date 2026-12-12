#!/usr/bin/env python3
"""빌드 줄 현황판 시험 (#254). Discord 와 줄 없이 돈다.  python3 -I ops/server/tests/test_klaw_queue_board.py"""
import importlib.machinery, importlib.util, sys, types, unittest
from pathlib import Path

sys.dont_write_bytecode = True
P = str(Path(__file__).resolve().parent.parent / "bin/klaw-queue-board")
spec = importlib.util.spec_from_loader("qb", importlib.machinery.SourceFileLoader("qb", P))
qb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(qb)
G = qb.G


def snap(**kw):
    s = {"outsider": None, "paused": "", "done": [],
         "running": [{"id": "r", "name": "check.sh #12", "start": 1000, "res_mem": 8 * G, "res_cpu": 2, "used": 4 * G}],
         "waiting": [{"id": "a", "name": "나중", "prio": 5, "eta": 5000}, {"id": "b", "name": "먼저", "prio": 5, "eta": None}]}
    return {**s, **kw}


class View(unittest.TestCase):
    def test_time_alone_does_not_change(self):
        self.assertEqual(qb.view(snap(), now=2000), qb.view(snap(), now=2300))

    def test_order_and_link(self):
        t, _, d = qb.view(snap(), "o/r", now=2000)
        self.assertIn("도는 중 1 · 기다리는 중 2", t)
        self.assertLess(d.index("먼저"), d.index("나중"))
        self.assertIn("[#12](https://github.com/o/r/issues/12)", d)
        self.assertIn("메모리 4/8 GB", d)

    def test_no_markdown_or_mention(self):
        self.assertEqual(qb.text("@everyone **x** <@1> [a](b)", ""), r"\@everyone \*\*x\*\* \<\@1\> \[a\]\(b\)")

    def test_limit(self):
        w = [{"id": str(i), "name": f"#{i} " + "가" * 200, "prio": 5, "eta": 9000 + i} for i in range(60)]
        d = qb.view(snap(waiting=w), "owner/repository", now=2000)[2]
        self.assertLessEqual(len(d), 4096)

    def test_empty_outsider_paused(self):
        self.assertIn("도는 중 0", qb.view(snap(running=[], waiting=[]))[0])
        self.assertIn("도는 중 1", qb.view(snap(running=[], outsider="옛 일"))[0])
        self.assertIn("받지 않는 중", qb.view(snap(paused="메모리 위험"))[2])

    def test_steady_eta(self):
        shown = {}
        qb.steady(snap(), shown)
        s = snap()
        s["waiting"][0]["eta"] = 5060
        self.assertEqual(qb.steady(s, shown)["waiting"][0]["eta"], 5000)
        s["waiting"][0]["eta"] = 5600
        self.assertEqual(qb.steady(s, shown)["waiting"][0]["eta"], 5600)


class Publish(unittest.TestCase):
    def board(self, fail):
        calls = []

        def call(m, path, body=None):
            calls.append(m)
            if m == "PATCH" and fail:
                raise RuntimeError(f"discord: HTTP {fail}")
            return {"id": "9"}
        b = object.__new__(qb.Board)
        b.d, b.conf, b.st = types.SimpleNamespace(call=call, GUILD="g"), {}, {"channel": "c", "mid": "m"}
        b.channel, b.save = lambda: "c", lambda: None
        return b, calls

    def test_edits_in_place(self):
        b, calls = self.board(None)
        b.publish("t", 0, "d")
        self.assertEqual(calls, ["PATCH"])

    def test_reposts_only_when_deleted(self):
        b, calls = self.board(404)
        b.publish("t", 0, "d")
        self.assertEqual(calls, ["PATCH", "POST", "PUT"])
        b, calls = self.board(500)
        with self.assertRaises(RuntimeError):
            b.publish("t", 0, "d")
        self.assertEqual(calls, ["PATCH"])


if __name__ == "__main__":
    unittest.main()

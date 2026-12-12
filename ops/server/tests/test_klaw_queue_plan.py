#!/usr/bin/env python3
"""klaw-queue 배치 시험 (#241). 자원 한도와 겹침 금지를 지키는지, 작은 입력에서 최적과 얼마나 먼지 본다.
  python3 -I ops/server/tests/test_klaw_queue_plan.py [--report]"""
import importlib.machinery, importlib.util, itertools, random, sys, unittest
from pathlib import Path

sys.dont_write_bytecode = True
P = str(Path(__file__).resolve().parent.parent / "bin/klaw-queue")
spec = importlib.util.spec_from_loader("kq", importlib.machinery.SourceFileLoader("kq", P))
kq = importlib.util.module_from_spec(spec)
spec.loader.exec_module(kq)
G, J = kq.G, kq.Job
MEM, CPU = 36 * G, 12.0


def check(jobs, starts, running=()):
    iv = [(0.0, j.dur, j) for j in running] + [(starts[j.id], starts[j.id] + j.dur, j) for j in jobs]
    for x in {s for s, _, _ in iv}:
        on = [j for s, e, j in iv if s <= x < e]
        assert sum(min(j.mem, MEM) for j in on) <= MEM and sum(min(j.cpu, CPU) for j in on) <= CPU + 1e-6
        assert sum(j.heavy for j in on) <= 1
    return max(e for _, e, _ in iv)


def rand_jobs(r, n, tag="w"):
    return [J(f"{tag}{i}", r.choice([60, 140, 500, 900, 3000]), r.choice([4, 8, 12, 20, 44]) * G,
              r.choice([1, 2.3, 4, 12]), heavy=r.random() < 0.15, cls=r.choice([2, 5, 5, 5]), seq=i) for i in range(n)]


class Plan(unittest.TestCase):
    def test_capacity(self):
        r = random.Random(1)
        for _ in range(60):
            jobs = rand_jobs(r, r.randint(1, 12))
            first = [J("r0", 300, 20 * G, 2, heavy=r.random() < 0.5)]
            st = kq.plan(jobs, first, MEM, CPU, budget_s=0.02)
            self.assertEqual(set(st), {j.id for j in jobs})
            self.assertLessEqual(check(jobs, st, first), 300 + sum(j.dur for j in jobs))

    def test_someone_starts_when_idle(self):
        r = random.Random(2)
        for _ in range(60):
            for fixed in (False, True):
                self.assertIn(0, kq.plan(rand_jobs(r, 6), [], MEM, CPU, fixed, 0.01).values())

    def test_near_optimal(self):
        """같은 우선순위 6개: 끝 시각의 합(평균 대기)을 모든 순서를 다 놓아 본 것과 견준다."""
        r, worst = random.Random(3), 1.0
        for _ in range(12):
            jobs = rand_jobs(r, 6)
            for j in jobs:
                j.cls = 5
            best = min(kq.place(o, [], MEM, CPU)[1][0][0] for o in itertools.permutations(jobs))
            got = kq.plan(jobs, [], MEM, CPU, budget_s=5)
            check(jobs, got)
            worst = max(worst, sum(got[j.id] + j.dur for j in jobs) / best)
        self.assertLessEqual(worst, 1.02)

    def test_lower_class_never_delays_higher(self):
        r = random.Random(4)
        for _ in range(40):
            hi, lo = rand_jobs(r, 4, "h"), rand_jobs(r, 6, "l")
            for j in hi:
                j.cls = 1
            for j in lo:
                j.cls = 5
            st = kq.plan(hi + lo, [], MEM, CPU, budget_s=5)
            end = max(st[j.id] + j.dur for j in hi)
            alone = kq.plan(hi, [], MEM, CPU, budget_s=5)
            self.assertLessEqual(end, max(alone[j.id] + j.dur for j in hi) * 1.05)

    def test_legacy_head_blocks(self):
        """옛 klaw-queue 의 일이 맨 앞이면 새 일은 지금 시작하지 않는다(서로 앞지르다 멈추지 않게)."""
        old, new = J("old", 600, MEM, CPU, heavy=True), J("new", 60, 4 * G, 1)
        self.assertEqual(kq.plan([old, new], [], MEM, CPU, fixed=True), {"old": 0.0, "new": 600.0})
        # 돌고 있는 일이 끝나기 전에 끝나는 새 일은 사이에 낀다
        self.assertEqual(kq.plan([old, new], [J("r", 300, 8 * G, 2)], MEM, CPU, fixed=True), {"old": 300.0, "new": 0.0})


class Estimate(unittest.TestCase):
    def test_key(self):
        for n in ("check.sh #228 위임 한도", "actions check 0123abcdef12", "머지 뒤 develop + #234 check.sh"):
            self.assertEqual(kq.job_key(n), "check.sh")
        self.assertEqual(kq.job_key("#207 링커 전후 비교 2"), kq.job_key("#220 링커 전후 비교"))

    def test_memory(self):
        t = {"name": "check.sh", "mem": 44 * G, "heavy": False, "cpu": None}
        h = [{"rc": 0, "dur": 140, "cpu": 300, "anon": 4 * G}] * 3
        self.assertEqual(kq.estimate(t, h[:2])[1], 44 * G)                      # 기록이 모자라면 --mem 그대로
        self.assertEqual(kq.estimate(t, h)[1], 7 * G)
        self.assertEqual(kq.estimate(t, h + [{"rc": 1, "dur": 9, "cpu": 9, "anon": 10 * G}])[1], 16 * G)  # 실패도 메모리는 센다
        self.assertEqual(kq.estimate(dict(t, heavy=True), h)[1], 44 * G)        # 코퍼스 빌드는 늘 --mem
        self.assertEqual(kq.estimate(dict(t, mem=2 * G), h)[1], 2 * G)

    def test_default_duration(self):
        """기록이 없을 때: 코퍼스 빌드만 4시간, 측정은 heavy 라도 10분(SJF 순서를 부풀리지 않게)."""
        t = {"mem": 8 * G, "cpu": None, "heavy": True}
        self.assertEqual(kq.estimate(dict(t, name="릴리스 빌드 develop"), [])[0], kq.DEFAULT_HEAVY_DUR)
        self.assertEqual(kq.estimate(dict(t, name="#147 PG+ES 측정"), [])[0], kq.DEFAULT_DUR)
        self.assertEqual(kq.estimate(dict(t, name="x", build=True), [])[0], kq.DEFAULT_HEAVY_DUR)

    def test_size(self):
        self.assertEqual([kq.parse_size(x) for x in ("36G", "1.5G", "512M", "44GiB")], [36 * G, 3 * G // 2, G // 2, 44 * G])


def report():
    """2026-12-12 오전에 밀려 있던 줄(시간은 같은 종류의 실측, 모르는 것은 10분)."""
    c = lambda i: J(f"check{i}", 140, 7 * G, 2.3, seq=i)
    jobs = [c(i) for i in range(9)] + [J("link1", 510, 8 * G, 1), J("link2", 510, 8 * G, 1), J("dot", 510, 16 * G, 1),
            J("rust", 600, 4 * G, 3), J("pilot", 60, 6 * G, 4), J("audit", 600, 16 * G, 1, heavy=True)]
    def show(label, st):
        print(f"{label}: 전체 {check(jobs, st) / 60:.0f}분, 평균 끝 {sum(st[j.id] + j.dur for j in jobs) / len(jobs) / 60:.1f}분")
    t, fifo = 0.0, {}
    for j in jobs:
        fifo[j.id], t = t, t + j.dur
    show("한 번에 하나(도착 순)", fifo)
    show("겹쳐 돌리기 + 짧은 일 먼저", kq.plan(jobs, [], MEM, CPU))
    # 비교: 전체 끝 시각만 줄이는 목적(290e0a5)
    best = None
    for k in (lambda j: -j.dur, lambda j: -j.mem, lambda j: 0):
        o = sorted(jobs, key=lambda j: (k(j), j.seq))
        st = kq.place(o, [], MEM, CPU)[0]
        m = check(jobs, st)
        if best is None or m < best[0]:
            best = (m, st)
    show("겹쳐 돌리기 + 긴 일 먼저(전체 끝 최소)", best[1])


if __name__ == "__main__":
    report() if "--report" in sys.argv else unittest.main()

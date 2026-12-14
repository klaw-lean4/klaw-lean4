#!/usr/bin/env python3
"""klaw-queue 배치 시험 (#241). 자원 한도와 겹침 금지를 지키는지, 작은 입력에서 최적과 얼마나 먼지 본다.
  python3 -I ops/server/tests/test_klaw_queue_plan.py [--report]"""
import importlib.machinery, importlib.util, itertools, os, random, sys, unittest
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

    def test_serial_on_heavy(self):
        """--serial-on-heavy: 큐에 heavy 가 없으면 병렬, 실행 중·대기 중이면 순차(최대 1개) (#322)."""
        a = J("a", 120, 8 * G, 2, serial_on_heavy=True, cls=5, seq=1)
        b = J("b", 120, 8 * G, 2, serial_on_heavy=True, cls=5, seq=2)
        # heavy 가 없으면 자원이 남는 한 동시에 시작한다
        self.assertEqual(kq.plan([a, b], [], MEM, CPU), {"a": 0.0, "b": 0.0})
        # heavy 가 실행 중이면 serial_on_heavy 끼리는 겹치지 않고 1개씩 순차 배치된다
        heavy_run = J("c", 1000, 16 * G, 2, heavy=True)
        st = kq.plan([a, b], [heavy_run], MEM, CPU)
        self.assertEqual(sorted(st.values()), [0.0, 120.0])
        # heavy 가 대기 중일 때도 이미 도는 serial_on_heavy 와 새 serial_on_heavy 가 겹치지 않는다
        heavy_wait = J("cw", 1000, 16 * G, 2, heavy=True, cls=5, seq=0)
        st_wait = kq.plan([heavy_wait, b], [a], MEM, CPU)
        self.assertGreaterEqual(st_wait["b"], 120.0)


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


def el(i, res, used=0, low=16, cpu=12.0, res_cpu=12.0):
    return {"id": i, "min_mem": low * G, "mem": 44 * G, "cpu": cpu, "res_mem": res * G, "res_cpu": res_cpu, "used": int(used * G)}


def fx(i, res, cpu=2.0):
    return {"id": i, "res_mem": res * G, "res_cpu": cpu, "used": 0}


class Elastic(unittest.TestCase):
    """탄력 일의 몫 (#259)."""

    def test_share(self):
        me = el("e", 16)
        self.assertEqual(kq.share(me, [], [], MEM, CPU), (36 * G, 12))                                  # 비면 최대
        self.assertEqual(kq.share(me, [], [(8 * G, 2)], MEM, CPU), (28 * G, 10))                        # 기다리는 일 몫을 뺀다
        self.assertEqual(kq.share(me, [fx("a", 8)], [(8 * G, 3)], MEM, CPU), (20 * G, 7))
        self.assertEqual(kq.share(me, [fx("a", 8)] * 4, [], MEM, CPU), (16 * G, 4))                     # 최소 아래로는 안 간다
        self.assertEqual(kq.share(dict(me, mem=20 * G, cpu=3), [], [], MEM, CPU), (20 * G, 3))          # --mem, --cpu 가 최대
        self.assertEqual(kq.share(el("e", 16, 10), [], [], MEM, CPU, free=12 * G)[0], 20 * G)           # 줄 밖에서 쓰는 메모리
        self.assertEqual(kq.share(el("a", 8, low=8), [el("b", 8, low=8, res_cpu=1.0)], [], MEM, CPU), (18 * G, 6))  # 둘이면 나눈다

    def test_starts_only_after_release(self):
        # 몫은 줄었지만 아직 30G 를 쥐고 있으면 8G 일은 기다린다
        self.assertFalse(kq.fits_budget([el("e", 28, used=30, res_cpu=10)], 8 * G, 2, MEM, CPU))
        self.assertTrue(kq.fits_budget([el("e", 28, used=27, res_cpu=10)], 8 * G, 2, MEM, CPU))
        self.assertFalse(kq.fits_budget([el("e", 28, used=27, res_cpu=12)], 8 * G, 2, MEM, CPU))

    def grant(self, res, cpu):
        g = kq.Grant.__new__(kq.Grant)
        g.info, g.since, g.level, g.raise_sec = {"res_mem": res, "res_cpu": cpu}, None, None, 15
        return g

    def test_lower_now_raise_later(self):
        g = self.grant(30, 10)
        self.assertEqual(g.step(0, (20, 8)), (20, 8))
        g = self.grant(20, 8)
        self.assertIsNone(g.step(0, (36, 12)))
        self.assertIsNone(g.step(6, (28, 12)))
        self.assertEqual(g.step(15, (36, 12)), (28, 12))    # 이어진 동안의 가장 작은 여유까지만
        g = self.grant(20, 8)
        g.step(0, (36, 12))
        self.assertIsNone(g.step(9, (20, 8)))               # 여유가 끊기면 처음부터 다시 센다
        self.assertIsNone(g.step(16, (36, 12)))
        self.assertEqual(self.grant(20, 8).step(0, (30, 4)), (20, 4))   # 코어는 바로 줄이고 메모리는 기다린다

    def test_never_over_budget(self):
        """무작위로 일이 들고 나는 동안 쥔 메모리의 합이 예산을 넘지 않고, 기다리는 작은 일은 곧 시작하고, 비면 최대로 돌아간다.
        탄력 일의 사용량은 몫보다 늦게 따라간다고 본다(한 걸음에 3G)."""
        r = random.Random(7)
        e, g = el("e", 16), None
        g = self.grant(e["res_mem"], e["res_cpu"])
        g.info = e
        run, wait, longest = [], [], 0
        for t in range(0, 6000, 3):
            run = [x for x in run if x["end"] > t]
            if t < 5000 and r.random() < 0.05 and len(wait) < 3:
                wait.append(dict(fx(t, r.choice([3, 5, 8]), r.choice([1.0, 2.0])), at=t))
            small = [J(w["id"], 200, w["res_mem"], w["res_cpu"], seq=w["id"], cls=5) for w in wait]
            base = [J("e", 9999, e["min_mem"], kq.MIN_CPU, heavy=True)] + [J(x["id"], max(1, x["end"] - t), x["res_mem"], x["res_cpu"]) for x in run]
            st = kq.plan(small, base, MEM, CPU, budget_s=0.01)
            for w in list(wait):
                if st[w["id"]] == 0 and kq.fits_budget([e, *run], w["res_mem"], w["res_cpu"], MEM, CPU):
                    wait.remove(w)
                    run.append(dict(w, end=t + r.choice([30, 200, 400])))
                    longest = max(longest, t - w["at"])
                    break
            want = kq.share(e, run, [(w["res_mem"], w["res_cpu"]) for w in wait if st[w["id"]] == 0 ], MEM, CPU)
            new = g.step(t, want)
            if new:
                e["res_mem"], e["res_cpu"] = new
            e["used"] += max(-3 * G, min(3 * G, e["res_mem"] - e["used"]))
            self.assertLessEqual(kq.held(e) + sum(x["res_mem"] for x in run), MEM)
            self.assertLessEqual(e["res_cpu"] + sum(x["res_cpu"] for x in run), CPU + 1e-6)
        self.assertEqual((e["res_mem"], e["res_cpu"]), (MEM, CPU))
        self.assertLess(longest, 600)


def dy(i, res, claim, used=0, start=0, first=1, mem=None):
    return {"id": i, "claim": int(claim * G), "mem": int((mem or claim) * G), "res_mem": int(res * G), "used": int(used * G),
            "start": start, "start_mem": int(first * G), "res_cpu": 1.0}


class Lease(unittest.TestCase):
    """메모리 몫의 동적 배분 (#262)."""

    def test_safe_matches_brute_force(self):
        def brute(jobs, cap):
            for o in itertools.permutations(jobs):
                free = cap - sum(a for a, _ in jobs)
                for a, c in o:
                    if free < 0 or c - a > free:
                        break
                    free += a
                else:
                    return True
            return False
        r, seen = random.Random(11), set()
        for _ in range(3000):
            js = [(a, a + r.randint(0, 20)) for a in (r.randint(1, 14) for _ in range(r.randint(1, 5)))]
            got = kq.safe([dy(i, a, c, a) for i, (a, c) in enumerate(js)], 36 * G)
            self.assertEqual(got, brute(js, 36))
            seen.add(got)
        self.assertEqual(seen, {True, False})

    def test_lease(self):
        L = lambda me, others=(), contended=True: tuple(x // G for x in kq.lease(me, list(others), contended, MEM)[:2])
        self.assertEqual(L(dy(1, 4, 16, 1), contended=False), (16, 16))             # 혼자면 최대치까지
        self.assertEqual(L(dy(1, 16, 16, 1)), (3, 16))                              # 기다리는 일이 있으면 사용량 + 2G
        self.assertEqual(L(dy(1, 3, 16, 12)), (15, 16))                             # 자라면 늘린다(12 + 12/4)
        self.assertEqual(L(dy(1, 10, 30, 10, start=1), [dy(2, 22, 30, 22)]), (10, 30))   # 안전한 순서가 깨지면 그대로
        self.assertEqual(L(dy(1, 7, 7, 6.8, mem=16)), (8, 16))                      # 실측 최대치가 빗나가면 --mem 으로
        self.assertGreaterEqual(kq.lease(dy(1, 8, 30, 12), [dy(2, 30, 30, 30)], True, MEM)[0], 8 * G)

    def test_slots(self):
        S = kq.next_slots
        self.assertEqual(S(4, 4, 3, {}, 12), 5)                        # 다 찼고 기다리면 하나 늘린다
        self.assertEqual(S(4, 2, 3, {}, 12), 4)                        # 덜 찼으면 늘려도 소용없다
        self.assertEqual(S(4, 4, 0, {}, 12), 4)
        self.assertEqual(S(12, 12, 5, {}, 12), 12)
        self.assertEqual(S(8, 6, 5, {"memory": 25}, 12), 3)            # 압력이 높으면 도는 수의 절반
        self.assertEqual(S(1, 1, 5, {"io": 90, "memory": 5}, 12), 1)
        self.assertEqual(S(4, 4, 3, {"cpu": 95}, 12), 4)               # CPU 가 붐비면 늘리지 않는다
        # 가용 메모리가 넉넉하면(41G/46G) 순수 디스크 IO(94%)와 페이지 캐시 PSI(17%)만으로는 슬롯을 줄이지 않는다
        self.assertEqual(S(6, 6, 3, {"io": 94, "memory": 17}, 12, mem_avail=41 * G, mem_total=46 * G), 7)
        # 반면 가용 메모리가 부족할 때(10G/46G)의 메모리/스래싱 PSI는 절반으로 줄인다
        self.assertEqual(S(6, 6, 3, {"io": 94, "memory": 5}, 12, mem_avail=10 * G, mem_total=46 * G), 3)

    def test_cpu_lease(self):
        self.assertEqual(kq.cpu_lease(3, None, True), 3)
        self.assertEqual(kq.cpu_lease(3, 1.0, False), 3)
        self.assertAlmostEqual(kq.cpu_lease(3, 1.0, True), 1.2)
        self.assertEqual(kq.cpu_lease(3, 9, True), 3)
        self.assertEqual(kq.cpu_lease(3, 0, True), 0.5)

    def test_floor(self):
        job = {"start_mem": 4 * G}
        self.assertEqual([kq.floor_mem(job, t) for t in (10, 61)], [4 * G, 0])
        self.assertEqual(kq.floor_mem(dict(job, known=True), 999), 4 * G)      # 기록이 있으면 곧 쓸 몫을 지킨다
        me = dict(dy(1, 4, 16, 0.5, first=4), floor=0)
        self.assertEqual(kq.lease(me, [], True, MEM)[0], int(2.5 * G))          # 0.5G 를 쓰면 2.5G 까지 줄인다

    def test_start_mem(self):
        h = [{"rc": 0, "anon": 4 * G}] * 3
        self.assertEqual(kq.start_mem({}, [], 16 * G), 4 * G)
        self.assertEqual(kq.start_mem({}, [], 3 * G), 3 * G)
        self.assertAlmostEqual(kq.start_mem({}, h, 7 * G) / G, 4.9, places=2)
        self.assertEqual(kq.start_mem({"min_mem": 9 * G}, [], 9 * G), 9 * G)
        self.assertEqual(kq.start_mem({"exclusive": True}, [], MEM), MEM)

    def simulate(self, specs, dynamic):
        """(모두 끝난 시각, 쥔 메모리 합의 최고). specs: [(들어온 때, 걸리는 초, 최대치 G, 실제 최고 G, 자라는 꼴)].
        몫이 모자라면 그 일은 memory.high 에 걸린 것처럼 나아가지 못한다. 1초에 한 걸음."""
        wait, run, t, peak = [dict(dy(i, 0, s[2]), spec=s, done=0) for i, s in enumerate(specs)], [], 0, 0
        while wait or run:
            here = [w for w in wait if w["spec"][0] <= t]
            for w in here:
                first = min(w["claim"], 4 * G) if dynamic else w["claim"]
                new = dict(w, res_mem=first, start_mem=first, start=t)
                if len(run) < 12 and kq.fits_budget(run, first, 0, MEM, 99) and kq.safe([*run, new], MEM):
                    wait.remove(w)
                    run.append(new)
            for j in run:
                _, dur, _, top, shape = j["spec"]
                x = (j["done"] + 1) / dur
                want = int(top * G * {"일찍": min(1, x * 8), "고르게": x, "늦게": max(0.1, (x - 0.8) * 5)}[shape])
                j["used"] = min(want, j["res_mem"])     # 몫까지는 차오르고 거기서 느려진다
                j["done"] += want <= j["res_mem"]
                if dynamic:
                    j["res_mem"], j["claim"], _ = kq.lease(j, [o for o in run if o is not j], bool(wait), MEM)
                total = sum(map(kq.held, run))
                self.assertLessEqual(total, MEM)
                peak = max(peak, total)
            run = [j for j in run if j["done"] < j["spec"][1]]
            t += 1
            self.assertLess(t, 20000, f"멈춤: 기다림 {len(wait)}, 도는 일 " + str([(j["start"], *(round(j[k] / G, 2) for k in ("res_mem", "used", "claim")), j["spec"]) for j in run]))
        return t, peak

    def test_no_overflow_no_deadlock_and_faster(self):
        """무작위로 자라는 일들: 예산을 넘지 않고, 모두 끝나고, 시작할 때의 예약을 지키는 방식보다 빠르다."""
        r, ratio = random.Random(12), []
        for _ in range(40):
            specs = []
            for _ in range(r.randint(4, 14)):
                claim = r.choice([8, 16, 16, 24, 36])
                specs.append((r.randint(0, 200), r.choice([60, 150, 400, 900]), claim,
                              claim * r.choice([0.1, 0.3, 0.3, 0.6, 1.0]), r.choice(["일찍", "고르게", "늦게"])))
            ratio.append(self.simulate(specs, True)[0] / self.simulate(specs, False)[0])
        mean = sum(ratio) / len(ratio)
        if os.environ.get("REPORT"):
            print(f"전체 시간 비(동적/고정): 평균 {mean:.2f}, 최소 {min(ratio):.2f}, 최대 {max(ratio):.2f}")
        self.assertLess(mean, 0.8)


if __name__ == "__main__":
    report() if "--report" in sys.argv else unittest.main()

"""도는 동안 작업자 수가 바뀌는 프로세스 풀 (#259).

빌드 줄(ops/server/bin/klaw-queue --elastic)은 환경변수 KLAW_GRANT 가 가리키는 파일에 이 일이 지금 써도 되는 몫을
적어 두고 수시로 고친다: {"mem": 바이트, "cpu": 코어 수}. 작은 일이 기다리면 몫이 줄고, 줄이 비면 다시 커진다.
ElasticPool 은 작업 묶음 하나가 끝날 때마다 몫을 보고 작업자를 끝내거나 새로 띄운다.

- KLAW_GRANT 가 없으면 이 파일은 쓰이지 않는다. kmem.Pool 이 예전처럼 multiprocessing.Pool 을 쓴다.
- 작업자를 끝내야 메모리가 돌아온다. 쉬게만 하면 그 작업자의 고유 메모리는 그대로 남는다.
- 결과의 뜻은 multiprocessing.Pool 과 같다: map·imap 은 입력 순서, imap_unordered 는 끝난 순서.
- 작업자가 죽으면(메모리 상한 등) 바로 오류를 낸다. multiprocessing.Pool 은 이때 끝없이 기다린다.
"""
import gc
import itertools
import json
import multiprocessing
import os
import pickle
import signal
import time
import traceback
from multiprocessing.connection import wait

G = 2 ** 30
WORKER_MEM = 2 * G    # 작업자 하나의 고유 메모리 예상치(문장 단계 실측 최고 1.8G, #180). 더 쓰면 실측으로 올린다
CHECK_SEC = 1.0
GROW_STEP = 2         # 한 번 볼 때 새로 띄우는 수. 새 작업자의 메모리가 자라는 것을 보면서 늘린다


def grant():
    """지금 몫 (메모리 바이트, 코어 수). 줄 밖이거나 읽을 수 없으면 None."""
    p = os.environ.get("KLAW_GRANT")
    if not p:
        return None
    try:
        with open(p, encoding="utf-8") as f:
            g = json.load(f)
        return int(g["mem"]), float(g["cpu"])
    except (OSError, ValueError, KeyError, TypeError):
        return None


def worker_target(mem, cpu, base, per, limit):
    """몫 안에서 둘 수 있는 작업자 수(1 ~ limit). base: 작업자 밖에서 쓰는 메모리, per: 작업자 하나의 메모리."""
    return max(1, min(limit, int(cpu + 0.5), int((mem - base) // per)))


def _anon_self():
    """이 프로세스의 익명 메모리(바이트)."""
    try:
        with open("/proc/self/status", encoding="ascii") as f:
            for line in f:
                if line.startswith("RssAnon:"):
                    return int(line.split()[1]) * 1024
    except (OSError, ValueError, IndexError):
        pass
    return 0


def _used():
    """이 일(cgroup) 전체가 쓰는 메모리. 거둘 수 있는 페이지 캐시는 뺀다. 줄이 재는 법과 같다."""
    import kmem
    d = kmem.cgroup_dir()
    if not d:
        return 0
    try:
        with open(os.path.join(d, "memory.stat"), encoding="ascii") as f:
            st = dict(x.split() for x in f)
        return sum(int(st.get(k, 0)) for k in ("anon", "shmem", "kernel"))
    except (OSError, ValueError):
        return 0


def _work(conn, others, initializer, initargs):
    for c in others:      # 먼저 뜬 작업자들의 파이프. 쥐고 있으면 부모가 죽어도 그들이 끝을 보지 못한다
        c.close()
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    if initializer:
        initializer(*initargs)
    while True:
        try:
            item = conn.recv()
        except EOFError:
            return
        if item is None:
            return
        func, idx, args = item
        try:
            out = (idx, True, [func(a) for a in args])
        except Exception as e:
            tb = traceback.format_exc()
            try:
                pickle.loads(pickle.dumps(e))
            except Exception:
                e = RuntimeError(repr(e))
            out = (idx, False, (e, tb))
        conn.send(out)


class ElasticPool:
    """with ElasticPool(최대 작업자 수, ...) as p: p.map / p.imap / p.imap_unordered"""

    def __init__(self, processes, initializer=None, initargs=()):
        self.limit = max(1, processes)
        self.init = (initializer, initargs)
        self.ctx = multiprocessing.get_context("fork")
        self.procs = {}        # 부모 쪽 파이프 → Process
        self.idle = []
        self.other = max(0, _used() - _anon_self())   # 작업자가 없을 때 이 프로세스 밖에서 쓰던 양(감싼 프로세스 등)
        self.per = WORKER_MEM
        self.target, self.checked = 1, 0.0
        self.sizes = []        # 작업자 수가 바뀐 기록(시험과 로그용)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        for p in self.procs.values():
            p.terminate()
        for c, p in self.procs.items():
            p.join()
            c.close()
        self.procs, self.idle = {}, []
        return False

    # ---------- 작업자 수 ----------
    def _retarget(self):
        now = time.monotonic()
        if now - self.checked < CHECK_SEC:
            return
        self.checked = now
        g = grant()
        if g is None:
            return           # 잠깐 못 읽으면 지금 수를 지킨다
        me, used, n = _anon_self(), _used(), len(self.procs)
        if n and used:
            # 지금 작업자들의 평균. 갓 뜬 작업자가 평균을 낮추므로 예상치 아래로는 보지 않는다. 최댓값으로 굳히지는 않는다:
            # 주 프로세스가 고친 페이지의 옛 사본을 작업자들이 나눠 쥐어, 작업자가 적을 때 평균이 실제보다 크다
            self.per = max(WORKER_MEM, (used - me - self.other) // n)
        want = worker_target(g[0], g[1], me + self.other, self.per, self.limit)
        self.target = min(want, max(n, 1) + GROW_STEP)

    def _spawn(self):
        gc.freeze()          # 작업자의 GC 가 나눠 쓰는 페이지를 건드려 복사하지 않게 (#180). kmem.Pool 이 끝에 푼다
        mine, theirs = self.ctx.Pipe()
        p = self.ctx.Process(target=_work, args=(theirs, [mine, *self.procs], *self.init), daemon=True)
        p.start()
        theirs.close()
        self.procs[mine] = p
        self.idle.append(mine)

    def _retire(self, c):
        self.idle.remove(c)
        c.send(None)
        p = self.procs.pop(c)
        p.join()
        c.close()

    def _resize(self, more):
        """쉬는 작업자를 목표까지 줄이거나, 할 일이 남았으면 목표까지 늘린다."""
        self._retarget()
        n0 = len(self.procs)
        while self.idle and len(self.procs) > self.target:
            self._retire(self.idle[-1])
        while more and len(self.procs) < self.target:
            self._spawn()
        if len(self.procs) != n0:
            self.sizes.append(len(self.procs))

    # ---------- 일 나누기 ----------
    def _run(self, func, iterable, chunksize):
        """(묶음 번호, 결과 목록) 을 끝난 순서대로."""
        it = iter(iterable)
        chunks = enumerate(iter(lambda: list(itertools.islice(it, max(1, chunksize))), []))
        nxt, busy = next(chunks, None), set()
        while nxt is not None or busy:
            self._resize(nxt is not None)
            while nxt is not None and self.idle:
                c = self.idle.pop()
                try:
                    c.send((func, *nxt))
                except OSError:
                    self._dead(c)
                busy.add(c)
                nxt = next(chunks, None)
            for c in wait(list(busy), timeout=CHECK_SEC):
                try:
                    idx, ok, val = c.recv()
                except (EOFError, OSError):
                    self._dead(c)
                busy.discard(c)
                self.idle.append(c)
                if not ok:
                    raise val[0] from RuntimeError("작업자 안의 오류\n" + val[1])
                yield idx, val

    def _dead(self, c):
        p = self.procs[c]
        p.join(5)
        raise RuntimeError(f"작업자가 일을 마치지 못하고 끝남 (종료 코드 {p.exitcode}). -9 면 메모리 상한을 넘은 것일 수 있음")

    def imap_unordered(self, func, iterable, chunksize=1):
        for _, vals in self._run(func, iterable, chunksize):
            yield from vals

    def imap(self, func, iterable, chunksize=1):
        kept, at = {}, 0
        for idx, vals in self._run(func, iterable, chunksize):
            kept[idx] = vals
            while at in kept:
                yield from kept.pop(at)
                at += 1

    def map(self, func, iterable, chunksize=None):
        items = list(iterable)
        return list(self.imap(func, items, chunksize or max(1, len(items) // (self.limit * 4))))

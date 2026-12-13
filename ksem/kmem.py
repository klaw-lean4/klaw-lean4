"""빌드 메모리 도우미 (#180, #178).

- `Pool(...)`: multiprocessing.Pool 과 같지만, fork 하기 전에 gc.collect() + gc.freeze() 를 한다.
  주 프로세스가 쥔 큰 구조(법령 AST, 캐시)를 GC 가 작업자 안에서 훑으면 객체 머리를 건드려
  fork 로 나눠 가진 페이지가 작업자마다 복사된다. freeze 하면 그 객체들은 GC 대상에서 빠진다.
  결과에는 영향이 없다(순환 참조 수거가 Pool 이 닫힐 때까지 미뤄질 뿐이고, 닫힐 때 unfreeze 한다).
  빌드 줄이 몫을 줄 때(KLAW_GRANT)는 도는 동안 작업자 수를 바꾸는 kpool.ElasticPool 을 쓴다 (#259).
- `snapshot()`: 지금 메모리 상태(주 프로세스 현재·최고 RSS, 작업자 최고 RSS, cgroup current/peak)를
  바이트 단위 정수로 돌려준다. 읽을 수 없는 값은 None.

리눅스가 아니거나 /proc, cgroup v2 가 없으면 값이 None 이 될 뿐 오류를 내지 않는다.
"""
import gc
import multiprocessing
import os

import kpool

try:
    import resource
except ImportError:  # 윈도
    resource = None


class Pool:
    """with Pool(n, ...) as p: 로 쓴다. 들어갈 때 freeze, 나올 때 unfreeze."""

    def __init__(self, *args, **kwargs):
        gc.collect()
        gc.freeze()
        try:
            self._pool = (kpool.ElasticPool if kpool.grant() else multiprocessing.Pool)(*args, **kwargs)
        except BaseException:
            gc.unfreeze()
            raise

    def __enter__(self):
        return self._pool.__enter__()

    def __exit__(self, *exc):
        try:
            return self._pool.__exit__(*exc)
        finally:
            gc.unfreeze()


def _read_int(path):
    try:
        with open(path, encoding="ascii") as f:
            v = f.read().strip()
    except OSError:
        return None
    return int(v) if v.isdigit() else None


def cgroup_dir():
    """이 프로세스의 cgroup v2 디렉터리(/sys/fs/cgroup/…). 없으면 None."""
    try:
        with open("/proc/self/cgroup", encoding="utf-8") as f:
            for line in f:
                if line.startswith("0::"):
                    d = "/sys/fs/cgroup" + line[3:].strip()
                    return d if os.path.isdir(d) else None
    except OSError:
        pass
    return None


def cgroup_limit():
    """이 프로세스에 걸린 가장 작은 memory.max(바이트). 위쪽 cgroup 까지 본다. 상한이 없으면 None."""
    d = cgroup_dir()
    best = None
    while d and d.startswith("/sys/fs/cgroup") and len(d) > len("/sys/fs/cgroup"):
        v = _read_int(os.path.join(d, "memory.max"))  # "max" 는 None
        if v is not None and (best is None or v < best):
            best = v
        d = os.path.dirname(d)
    return best


def rss_now():
    try:
        with open("/proc/self/statm", encoding="ascii") as f:
            return int(f.read().split()[1]) * os.sysconf("SC_PAGE_SIZE")
    except (OSError, ValueError, IndexError):
        return None


def snapshot():
    out = {"rss": rss_now(), "maxrss": None, "children_maxrss": None, "cgroup_current": None, "cgroup_peak": None}
    if resource is not None:
        # 리눅스의 ru_maxrss 는 KB. children 은 이미 끝나 wait 된 자식 가운데 가장 큰 것
        out["maxrss"] = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * 1024
        out["children_maxrss"] = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss * 1024
    d = cgroup_dir()
    if d:
        out["cgroup_current"] = _read_int(os.path.join(d, "memory.current"))
        out["cgroup_peak"] = _read_int(os.path.join(d, "memory.peak"))
    return out


def _children(pid):
    """pid 의 직계 자식(모든 스레드의). 리눅스 /proc/<pid>/task/*/children."""
    out = []
    try:
        for t in os.listdir(f"/proc/{pid}/task"):
            try:
                with open(f"/proc/{pid}/task/{t}/children", encoding="ascii") as f:
                    out += [int(x) for x in f.read().split()]
            except OSError:
                pass
    except OSError:
        pass
    return out


def _rollup(pid):
    """(PSS, 고유 메모리 Private_Clean+Private_Dirty) 바이트. 읽을 수 없으면 None."""
    pss = priv = 0
    try:
        with open(f"/proc/{pid}/smaps_rollup", encoding="ascii") as f:
            for line in f:
                k, _, v = line.partition(":")
                if k == "Pss":
                    pss = int(v.split()[0]) * 1024
                elif k in ("Private_Clean", "Private_Dirty"):
                    priv += int(v.split()[0]) * 1024
    except (OSError, ValueError, IndexError):
        return None
    return pss, priv


class Sampler:
    """단계가 도는 동안 interval 초마다 주 프로세스와 그 자손(작업자)의 메모리를 읽어 최고치를 쥔다 (#180).

    작업자의 ru_maxrss 는 fork 로 부모와 나눠 쓰는 페이지까지 세므로 작업자가 실제로 더 쓰는 양을 알려 주지 않는다.
    여기서는 smaps_rollup 의 PSS(나눠 쓰는 페이지는 나눠 셈)와 Private(그 프로세스만 쓰는 페이지)를 본다.
    - pss_total_peak: 주 프로세스 + 자손 PSS 합의 최고치(이 빌드가 실제로 차지한 메모리에 가장 가깝다)
    - worker_private_peak: 작업자 하나의 Private 최고치
    - workers_peak: 같은 때 살아 있던 작업자 수의 최고치
    결과에는 영향이 없다(읽기만 한다). /proc 이 없으면 값은 None."""

    def __init__(self, interval=2.0):
        import threading
        self.interval = interval
        self.peak = {"pss_total_peak": None, "worker_private_peak": None, "workers_peak": None}
        self._stop = threading.Event()
        self._t = threading.Thread(target=self._run, daemon=True)

    def _sample(self):
        me = os.getpid()
        seen, stack = [], _children(me)
        while stack:
            p = stack.pop()
            seen.append(p)
            stack += _children(p)
        r0 = _rollup(me)
        if r0 is None:
            return
        tot, wmax, n = r0[0], 0, 0
        for p in seen:
            r = _rollup(p)
            if r is None:
                continue
            n += 1
            tot += r[0]
            wmax = max(wmax, r[1])
        pk = self.peak
        pk["pss_total_peak"] = max(pk["pss_total_peak"] or 0, tot)
        pk["worker_private_peak"] = max(pk["worker_private_peak"] or 0, wmax)
        pk["workers_peak"] = max(pk["workers_peak"] or 0, n)

    def _run(self):
        while True:
            self._sample()
            if self._stop.wait(self.interval):
                return

    def __enter__(self):
        if os.path.isdir("/proc/self"):
            self._t.start()
        return self

    def __exit__(self, *exc):
        if self._t.is_alive():
            self._stop.set()
            self._t.join()
            self._sample()
        return False

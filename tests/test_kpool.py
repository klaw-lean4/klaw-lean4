"""도는 동안 작업자 수가 바뀌는 풀(ksem/kpool.py, #259) 시험. 실행: python3 tests/test_kpool.py

- 몫이 줄면 작업자가 끝나고 늘면 새로 뜨며, 그동안에도 결과는 multiprocessing.Pool 과 같다.
- 작업자 안의 오류는 같은 형으로 올라오고, 작업자가 죽으면 멈추지 않고 오류를 낸다.
- KLAW_GRANT 가 없으면 예전 풀을 쓴다.
- 견본 법령 빌드: 작업자 수가 계속 바뀌는 실행과 작업자 1명 실행의 출력이 같다.
- lake 묶음 크기도 몫을 따른다.
"""
import contextlib, glob, io, json, multiprocessing.pool, os, shutil, signal, subprocess, sys, tempfile, threading, time
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ksem"))
sys.path.insert(0, os.path.join(HERE, "..", "scripts"))
import compare_build, kbuild, klawc, kmem, kpool

G = kpool.G
BASE = None


def init(x):
    global BASE
    BASE = x

def sq(x):
    time.sleep(0.004)
    return BASE + x * x, os.getpid()

def bad(x):
    if x == 5:
        raise KeyError(x)
    return x

def die(x):
    if x == 3:
        os.kill(os.getpid(), signal.SIGKILL)
    return x


# 작업자 수 계산: 메모리, 코어, 최대 수, 최소 1
T = kpool.worker_target
assert T(36 * G, 12, 12 * G, 2 * G, 12) == 12 and T(36 * G, 12, 20 * G, 2 * G, 12) == 8
assert T(16 * G, 12, 12 * G, 2 * G, 12) == 2 and T(16 * G, 12, 30 * G, 2 * G, 12) == 1
assert T(36 * G, 3, 0, 2 * G, 12) == 3 and T(36 * G, 12, 0, 2 * G, 4) == 4

os.environ.pop("KLAW_GRANT", None)
with kmem.Pool(2) as p:
    assert isinstance(p, multiprocessing.pool.Pool)

tmp = tempfile.mkdtemp(prefix="kpool-")
path = os.path.join(tmp, "grant")

def give(mem, cpu):
    with open(path + ".t", "w") as f:
        json.dump({"mem": mem, "cpu": cpu}, f)
    os.replace(path + ".t", path)

try:
    os.environ["KLAW_GRANT"] = path
    assert kpool.grant() is None                # 아직 파일이 없음
    give(10 ** 15, 6)
    kpool.CHECK_SEC = 0.02
    want = [7 + x * x for x in range(600)]
    with kmem.Pool(8, initializer=init, initargs=(7,)) as p:
        assert isinstance(p, kpool.ElasticPool)
        got, pids = [], []
        for i, (v, pid) in enumerate(p.imap(sq, range(600), chunksize=3)):
            got.append(v); pids.append(pid)
            if i == 200:
                give(10 ** 15, 1)
            if i == 400:
                give(10 ** 15, 5)
        assert got == want, "imap 은 입력 순서"
        assert max(p.sizes) == 6 and 1 in p.sizes[p.sizes.index(6):] and p.sizes[-1] == 5, p.sizes
        assert len(set(pids)) >= 10             # 줄었다 는 새 프로세스
        assert sorted(v for v, _ in p.imap_unordered(sq, iter(range(600)), chunksize=4)) == want
        assert [v for v, _ in p.map(sq, range(50), chunksize=4)] == want[:50] and p.map(sq, []) == []
        alive = list(p.procs.values())
    assert not any(x.is_alive() for x in alive)
    # 메모리 몫이 모자라면 1명으로도 끝난다
    give(1, 8)
    with kmem.Pool(8, initializer=init, initargs=(7,)) as p:
        assert [v for v, _ in p.map(sq, range(40))] == want[:40] and p.sizes == [1], p.sizes
    give(10 ** 15, 4)
    for fn, err in ((bad, KeyError), (die, RuntimeError)):
        try:
            with kmem.Pool(4) as p:
                p.map(fn, range(30), chunksize=1)
            raise AssertionError("오류가 올라오지 않음")
        except err as e:
            assert err is KeyError or "-9" in str(e), e

    # lake 묶음: 몫이 줄어 있으면 한 모듈씩, 크면 정한 수까지
    for mem, k in ((36, 3), (24, 2), (16, 1), (8, 1), (200, 3)):
        give(mem * G, 4)
        assert kbuild.lake_batch_now(3) == k, (mem, k)
    # kbuild.grant_jobs: 몫(mem, cpu)에 따라 병렬 작업자 수 제한 (#362)
    give(1, 12)
    assert kbuild.grant_jobs(12) == 1
    give(10 ** 15, 2)
    assert kbuild.grant_jobs(12) == 2

    # 견본 빌드: 작업자 수가 0.05초마다 바뀌어도 작업자 1명인 실행과 출력이 같다
    src = os.path.join(tmp, "src"); os.makedirs(src)
    n = 0
    for f in sorted(glob.glob(os.path.join(HERE, "samples", "*", "*.xml"))):
        if os.path.basename(os.path.dirname(f)) not in ("sample_detc", "amend"):
            shutil.copy(f, os.path.join(src, f"{n:03d}_{os.path.basename(f)}")); n += 1
    assert n >= 32, n                           # 해석 단계도 풀을 쓰는 크기

    def args(name, jobs):
        return ["all", "--raw", src, "--out", os.path.join(tmp, name), "--no-lean", "--jobs", str(jobs)]
    # 기준은 다른 프로세스에서 돌린다. 한 프로세스에서 이어 돌리면 앞 빌드의 명사구 캐시가 남아 조건이 달라진다
    # 파이썬 ElasticPool 의 작업자 수 변화를 검증하므로 KLAW_RUST="" 로 파이썬 풀을 밟는다
    env = {k: v for k, v in os.environ.items() if k != "KLAW_GRANT"}
    env["KLAW_RUST"] = ""
    iso = ["-I"] if sys.flags.isolated else []
    subprocess.run([sys.executable, *iso, klawc.__file__, *args("one", 1)], check=True, env=env, stdout=subprocess.DEVNULL)
    prev_rust = os.environ.get("KLAW_RUST")
    os.environ["KLAW_RUST"] = ""
    os.environ["KLAW_GRANT"] = path
    give(10 ** 15, 6)
    stop, sizes = threading.Event(), []
    def flap():
        k = 0
        while not stop.wait(0.02):
            k += 1
            give(10 ** 15, (6, 1, 4, 2)[k % 4])
    old_exit = kpool.ElasticPool.__exit__
    def spy(self, *e):
        sizes.append(list(self.sizes))
        return old_exit(self, *e)
    kpool.ElasticPool.__exit__ = spy
    th = threading.Thread(target=flap); th.start()
    try:
        with contextlib.redirect_stdout(io.StringIO()):
            klawc.run_build(klawc.Build(klawc.make_parser().parse_args(args("many", 8))))
    finally:
        stop.set(); th.join()
        if prev_rust is None:
            os.environ.pop("KLAW_RUST", None)
        else:
            os.environ["KLAW_RUST"] = prev_rust
    assert len(sizes) >= 2 and any(len(set(s)) > 1 for s in sizes), sizes   # 실제로 풀을 썼고 도중에 수가 바뀌었다
    print("견본 빌드의 작업자 수 기록:", sizes)
    assert compare_build.main(os.path.join(tmp, "one"), os.path.join(tmp, "many")) == 0, "출력이 다름"
    # Rust 구동기(klaw-build)도 KLAW_GRANT 몫(좁은 mem·cpu)에서 끝까지 돌고 --jobs 1 과 출력이 같다 (#362)
    drv = kbuild.rust_driver()
    if drv:
        r_no_grant = {k: v for k, v in os.environ.items() if k != "KLAW_GRANT"}
        subprocess.run([drv, *args("rust_one", 1), "--python", sys.executable], check=True, env=r_no_grant, stdout=subprocess.DEVNULL)
        give(1, 1)
        renv = {**os.environ, "KLAW_GRANT": path}
        subprocess.run([drv, *args("rust_grant", 8), "--python", sys.executable], check=True, env=renv, stdout=subprocess.DEVNULL)
        assert compare_build.main(os.path.join(tmp, "rust_one"), os.path.join(tmp, "rust_grant")) == 0, "Rust KLAW_GRANT 출력이 다름"
finally:
    shutil.rmtree(tmp, ignore_errors=True)
print("ok")

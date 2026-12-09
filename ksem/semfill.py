"""문장층 캐시만 채운다 (시간 예산 안에서). 서버가 자주 재시작되는 환경용: 여러 번 나눠 돌려도 캐시로 이어진다."""
import glob, json, os, sys, time
from multiprocessing import Pool
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import klawc, ksemcheck as K

def job(path):
    try:
        return _job(path)
    except Exception as e:
        print("ERR", path, e, file=sys.stderr); return 0

def _job(path):
    law = klawc.parse_law_xml(path)
    out = sys.argv[2]
    p = os.path.join(out, "sem", f"{law['id']}.jsonl")
    try:
        meta = json.loads(open(p, encoding="utf-8").readline())
        if meta.get("sha256") == law["sha256"] and meta.get("version") == K.VERSION:
            return 0
    except Exception:
        pass
    res = K.sem_law(law)
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        f.write(json.dumps({"_meta": True, "sha256": law["sha256"], "version": K.VERSION}) + "\n")
        for r in res:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")
    os.replace(p + ".tmp", p)
    return 1

if __name__ == "__main__":
    raw, out, budget = sys.argv[1], sys.argv[2], float(sys.argv[3])
    os.makedirs(os.path.join(out, "sem"), exist_ok=True)
    t0 = time.time(); done = 0
    files = sorted(glob.glob(os.path.join(raw, "*.xml")))
    with Pool(4) as pool:
        for r in pool.imap_unordered(job, files, chunksize=4):
            done += r
            if time.time() - t0 > budget:
                pool.terminate(); break
    print("new", done, "elapsed", int(time.time() - t0))

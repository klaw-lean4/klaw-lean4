"""두 빌드 출력 디렉터리가 같은지 견준다 (#82 리팩토링 골든 비교).

실행: python3 -I scripts/compare_build.py OLD_OUT NEW_OUT

- 보통 파일은 바이트 단위로 견준다.
- state.json 은 args_sig[0](파이프라인 판: 코드 해시)만 빼고 견준다. 코드를 고치면 이 값은 반드시 바뀐다.
- _parse_cache.pkl, sem/_rec_cache.pkl(옛 형식), sem/_rec_index.pkl, sem/_knp_cache.pkl(작업자 도착 순서로 쌓여 바이트가 실행마다 다를 수 있음) 은 판 번호를 빼고 담긴 내용을 견준다.
- sem/_rec/*.pkl(법령별 레코드 캐시, #180)은 첫 칸(판 번호)을 빼고 견준다.
- sem/*.jsonl(문장층 IR, run_checks 의 입력)은 첫 줄 _meta 의 판(version)만 빼고 줄마다 견준다 (#83 리뷰).
- build_stages.json(단계별 시간)만 견주지 않는다.
- 원문 파일 경로가 state.json 에 들어가므로 두 빌드는 같은 원문 경로로 돌린다.
끝 줄이 "SAME" 이면 같고, 아니면 다른 파일을 적고 1 로 끝난다.
"""
import filecmp, json, os, pickle, sys

SKIP_FILES = {"build_stages.json"}
SKIP_DIRS = {".lake", "build"}

def walk(root):
    out = set()
    for d, ds, fs in os.walk(root):
        ds[:] = [x for x in ds if x not in SKIP_DIRS]
        for f in fs:
            if f not in SKIP_FILES:
                out.add(os.path.relpath(os.path.join(d, f), root))
    return out

def same(p, q, rel):
    name = os.path.basename(rel)
    if name in ("_parse_cache.pkl", "_rec_cache.pkl", "_rec_index.pkl", "_knp_cache.pkl"):
        with open(p, "rb") as a, open(q, "rb") as b:
            return pickle.load(a)[1] == pickle.load(b)[1]
    if os.path.basename(os.path.dirname(rel)) == "_rec" and name.endswith(".pkl"):
        with open(p, "rb") as a, open(q, "rb") as b:
            return pickle.load(a)[1:] == pickle.load(b)[1:]
    if rel.split(os.sep)[0] == "sem" and name.endswith(".jsonl"):
        def rows(path):
            out = []
            with open(path, encoding="utf-8") as fh:
                for ln in fh:
                    r = json.loads(ln)
                    if r.get("_meta"):
                        r.pop("version", None)
                    out.append(r)
            return out
        return rows(p) == rows(q)
    if name == "state.json":
        with open(p, encoding="utf-8") as a, open(q, encoding="utf-8") as b:
            A, B = json.load(a), json.load(b)
        for s in (A, B):
            if s.get("args_sig"):
                s["args_sig"][0] = None
        return A == B
    return filecmp.cmp(p, q, shallow=False)

def main(old, new):
    fo, fn = walk(old), walk(new)
    bad = [f"only in old: {r}" for r in sorted(fo - fn)] + [f"only in new: {r}" for r in sorted(fn - fo)]
    bad += [f"differs: {r}" for r in sorted(fo & fn) if not same(os.path.join(old, r), os.path.join(new, r), r)]
    for b in bad:
        print(b)
    print(f"{len(fo & fn)} files compared, {len(bad)} differences")
    print("SAME" if not bad else "DIFFERENT")
    return 0 if not bad else 1

if __name__ == "__main__":
    sys.exit(main(sys.argv[1], sys.argv[2]))

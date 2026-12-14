#!/usr/bin/env python3
"""전체 빌드와 부분 빌드 (#78). 스냅샷 디렉터리 하나를 받아 klawc.py all 을 정해진 순서로 돌린다.

    # 전체: 법률·행정규칙 → 자치법규(법률을 문맥으로). 두 번째부터는 바뀐 법령만 다시 본다(--incremental)
    # 자치법규가 --ordin-shard-max(기본 45000)건보다 많으면 시·도 묶음 조각마다 따로 돌고, 다른 조각은 문맥으로 준다(#178).
    # 결과는 OUT/ordin/pNN/ 에 조각별로 남는다. 합치면 나누지 않은 실행과 같다(equiv.jsonl 은 조각마다 같은 줄이 반복).
    python3 ksem/kbuild.py full  --snap SNAP_DIR --out OUT [--jobs N] [--lake [--lake-batch N]]
    # 부분: 대상 법령과 그 위로 닫힌 묶음 up(대상)만 검사한다(#50). 전체 빌드 결과(OUT/law 또는 OUT/ordin)를 기준으로 쓴다
    python3 ksem/kbuild.py slice --base OUT/law --target "개인정보 보호법 시행령" --out OUT2 [--down] [--lake]
    # 무엇을 할지만 보기
    python3 ksem/kbuild.py slice --base OUT/law --target 정보공개법 --dry-run

up(대상) 의 정의:
  - 대상 문서(이름이나 법령ID, 쉼표로 여럿)에서 시작한다.
  - 인용 간선 src→dst 를 따라가되, dst 의 위계가 src 보다 낮지 않을 때만 간다(같은 위계·상위 위계). 위계는 ksemcheck.level_of.
  - 이름 부모를 더한다: 'X 시행규칙' → 'X 시행령', 'X'; 'X 시행령' → 'X'. 말뭉치에 있을 때만.
  - 헌법이 말뭉치에 있으면 늘 넣는다("헌법까지").
  - --down 이면 대상 문서를 인용하는 문서(한 단계)도 넣는다: 대상을 바꿨을 때 영향을 받는 아래쪽.
묶음 안의 문서는 검사 대상(--raw), 묶음 밖이지만 묶음이 인용하는 문서는 문맥(--context)으로만 쓴다.
결과는 klawc.py all 과 같은 파일이고, 실행 기록은 OUT/build_status.json 에 남는다.
같은 OUT 을 두 실행이 동시에 쓰지 않도록 OUT/.kbuild.lock 을 잡는다(다른 OUT 은 동시에 돌아도 된다).
"""
import argparse, glob, hashlib, itertools, shutil, json, os, pickle, re, subprocess, sys, tempfile, time
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
try:
    import fcntl
except ImportError:
    fcntl = None
    import msvcrt

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import kpool

CORPORA_LAW = ("law", "admrul")   # 법률·시행령·시행규칙, 행정규칙: 한 빌드로 함께 본다(위계 사이 검사)
CORPUS_ORDIN = "ordin"            # 자치법규: 법률 빌드를 문맥으로 따로 본다
CORPORA_CASES = ("prec", "expc", "decc")  # 판례·법령해석례·행정심판례: 법률 빌드의 인용 대조층 (#188)
CORPUS_TRTY = "trty"                      # 조약: 법률·자치법규 빌드의 코퍼스 밖 조약 인용을 조약 원문에 잇는다 (#188)
_SUFFIX_PARENTS = ((" 시행규칙", (" 시행령", "")), (" 시행령", ("",)))


def corpus_dir(snap, name):
    """스냅샷 안 말뭉치 디렉터리: <snap>/<name>/body 가 있으면 그것, 없으면 <snap>/<name>."""
    d = os.path.join(snap, name, "body")
    if os.path.isdir(d):
        return d
    d = os.path.join(snap, name)
    return d if os.path.isdir(d) else None


def snap_date(snap):
    m = re.search(r"(\d{4})-?(\d{2})-?(\d{2})", os.path.basename(os.path.normpath(snap)))
    return "".join(m.groups()) if m else ""


# ---------------------------------------------------------------- 묶음 계산 (순수 함수: 시험 대상)
def norm_name(s):
    return "".join((s or "").split())


def name_parents(name, by_name):
    """'X 시행규칙' → ['X 시행령', 'X'] 가운데 말뭉치에 있는 문서 ID."""
    out = []
    for suf, parents in _SUFFIX_PARENTS:
        if (name or "").endswith(suf):
            base = name[: -len(suf)]
            for p in parents:
                out += by_name.get(norm_name(base + p), [])
            break
    return out


def upward_slice(targets, edges, meta, down=False):
    """targets: 문서 ID 목록. edges: (src, dst) 목록. meta: {id: {"name", "level"}}.
    돌려주는 것: (묶음 ID 집합, 문맥 ID 집합). 같은 입력이면 늘 같은 결과."""
    out_e = defaultdict(set)
    in_e = defaultdict(set)
    for s, d in edges:
        if s != d:
            out_e[s].add(d)
            in_e[d].add(s)
    by_name = defaultdict(list)
    for i, m in meta.items():
        by_name[norm_name(m.get("name"))].append(i)
    lv = lambda i: meta.get(i, {}).get("level", 99)
    seen, stack = set(), sorted(set(targets))
    while stack:
        i = stack.pop()
        if i in seen:
            continue
        seen.add(i)
        nxt = [d for d in out_e[i] if d in meta and lv(d) <= lv(i)]
        nxt += name_parents(meta.get(i, {}).get("name"), by_name)
        stack += sorted(set(nxt) - seen)
    seen |= {i for i, m in meta.items() if m.get("level") == 0}  # 헌법
    if down:
        seen |= {s for t in targets for s in in_e[t] if s in meta}
    ctx = {d for i in seen for d in out_e[i] if d in meta} - seen
    return seen, ctx


def find_targets(spec, meta):
    """'이름' 또는 '법령ID'(쉼표로 여럿) → ID 목록. 이름은 공백을 무시하고 정확히 같은 것만. 없거나 여럿이면 오류."""
    ids = []
    by_name = defaultdict(list)
    for i, m in meta.items():
        by_name[norm_name(m.get("name"))].append(i)
    for t in [x.strip() for x in spec.split(",") if x.strip()]:
        if t in meta:
            ids.append(t)
            continue
        hit = sorted(by_name.get(norm_name(t), []))
        if not hit:
            raise SystemExit(f"대상을 찾지 못함: {t!r} (이름은 공백을 빼고 정확히 같아야 합니다. 법령ID 도 됩니다)")
        if len(hit) > 1:
            raise SystemExit(f"이름이 같은 문서가 {len(hit)}개: {t!r} → 법령ID 로 고르세요: {', '.join(hit)}")
        ids += hit
    return ids


# ---------------------------------------------------------------- 기준 빌드 읽기
def shard_bases(base):
    """자치법규 조각 빌드(#247)면 조각 폴더 모두, 아니면 [base]. 조각 하나(OUT/ordin/pNN)를 줘도 조각 모두로 넓힌다:
    조각은 자기 문서의 인용 간선만 가지므로, 하나만 읽으면 다른 조각을 거치는 묶음이 빠진다 (#261)."""
    base = os.path.abspath(base)
    top = os.path.dirname(base) if _SHARD_DIR_RX.match(os.path.basename(base)) and os.path.basename(os.path.dirname(base)) == CORPUS_ORDIN else base
    if os.path.exists(os.path.join(top, "state.json")):
        return [base]
    have = sorted(n for n in (os.listdir(top) if os.path.isdir(top) else ()) if _SHARD_DIR_RX.match(n))
    if not have:
        return [base]
    sp = os.path.join(os.path.dirname(top), "build_status.json")
    want = json.load(open(sp, encoding="utf-8")).get("ordin_shards", []) if os.path.exists(sp) else []
    lack = [n for n in sorted(set(have) | set(want)) if not os.path.exists(os.path.join(top, n, "state.json"))]
    if lack:
        raise SystemExit(f"{top} 의 조각 {', '.join(lack)} 이 끝나지 않았습니다. full 을 끝까지 돌리세요")
    if top != base:
        print(f"[kbuild] {os.path.basename(base)} 는 자치법규 조각 하나입니다. 조각 {len(have)}개를 모두 기준으로 씁니다", flush=True)
    return [os.path.join(top, n) for n in have]


def load_bases(base):
    """load_base 와 같되, 조각 빌드면 조각들을 합친다. 합친 간선·문서는 나누지 않은 빌드와 같다."""
    edges, meta, own, args = set(), {}, set(), None
    for b in shard_bases(base):
        e, m, o, g = load_base(b)
        if args is not None and g != args:
            raise SystemExit(f"{b} 의 기준일·헌재결정례 인자가 다른 조각과 다릅니다. full 을 다시 돌리세요")
        args = g
        edges.update(map(tuple, e))
        own |= o
        for i, x in m.items():
            if i in o or i not in meta:
                meta[i] = x
    return sorted(edges), meta, own, args


def _state_files_sha_ok(path):
    """state.json 의 files_sha256 이 쓸 만한가 (해석 실패·법령ID 중복이 있던 빌드는 비운다)."""
    try:
        with open(path, encoding="utf-8") as f:
            return bool(json.load(f).get("files_sha256"))
    except Exception:
        return False


def load_base(base):
    """전체 빌드 출력(state.json, _parse_cache.pkl)에서 간선, 문서 메타(파일 포함), 검사 대상이던 ID, 그 빌드의 인자를 읽는다.
    인자는 klawc args_sig: [판, raw, part, context, date, eff_date, detc, no_lean, no_sem, np_layer]."""
    import klawc, ksemcheck
    sp = os.path.join(base, "state.json")
    if not os.path.exists(sp):
        raise SystemExit(f"{sp} 이 없습니다. 먼저 full 로 전체 빌드를 돌리세요")
    with open(sp, encoding="utf-8") as fh:
        st = json.load(fh)
    sha_to_id = {h: i for i, h in st["sha256"].items()}
    sig = st.get("args_sig") or []
    fsha = st.get("files_sha256")
    if not fsha:
        # 해석 실패·법령ID 중복이 있던 빌드는 파일 해시를 남기지 않는다(서버 admrul 에 중복 495개).
        # 그 빌드의 원문 디렉터리(args_sig[1] raw, [3] context)를 klawc 와 같은 순서로 다시 훑어 해시로 짝짓는다.
        # klawc 는 같은 법령ID 가운데 먼저 읽은 파일을 쓰므로, 여기서도 먼저 나온 파일을 고른다.
        dirs = [d for k in (1, 3) if len(sig) > k for d in (sig[k] or "").split(",") if d]
        files = [f for d in dirs for f in sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True))]
        if not files:
            raise SystemExit(f"{sp} 에 files_sha256 이 없고 원문 디렉터리도 찾지 못했습니다 ({dirs})")
        print(f"[kbuild] 기준 빌드에 files_sha256 이 없어(해석 실패나 법령ID 중복) 원문 {len(files)}개의 해시를 다시 셉니다", flush=True)
        def _hash_one(path):
            with open(path, "rb") as fh:
                return hashlib.sha256(fh.read()).hexdigest()
        io_w = min(16, (os.cpu_count() or 4) * 2)
        if len(files) >= 32 and io_w > 1:
            with ThreadPoolExecutor(max_workers=io_w) as ex:
                fsha = dict(zip(files, ex.map(_hash_one, files)))
        else:
            fsha = {f: _hash_one(f) for f in files}
    id_file = {}
    for f, h in fsha.items():
        if h in sha_to_id and sha_to_id[h] not in id_file:
            id_file[sha_to_id[h]] = f
    meta = {}
    pc = os.path.join(base, "_parse_cache.pkl")
    if not os.path.exists(pc):  # 조각 빌드는 OUT/ordin/_parse_cache.pkl 하나를 함께 쓴다
        shared_pc = os.path.join(os.path.dirname(os.path.abspath(base)), "_parse_cache.pkl")
        if os.path.exists(shared_pc):
            pc = shared_pc
    pdata = {}
    if os.path.exists(pc):
        try:
            with open(pc, "rb") as fh:
                ver, pdata = pickle.load(fh)
            if ver != klawc._PARSE_CACHE_VER:
                pdata = {}
        except Exception:
            pdata = {}
    for i, f in id_file.items():
        h = fsha[f]
        if h in pdata:
            _, name, skel = pdata[h]
            kind = (skel or {}).get("kind", "")
        else:  # 캐시 판이 다르면 머리만 다시 읽는다
            l = klawc.parse_law_xml(f, is_ctx=True)
            name, kind = l["name"], l["kind"]
        meta[i] = {"name": name, "kind": kind, "level": ksemcheck.level_of(kind, name), "file": f}
    base_args = {"date": sig[4] if len(sig) > 4 else "", "detc": sig[6] if len(sig) > 6 else ""}
    # 문맥으로만 들어온 문서는 인용 간선이 없다 (#261)
    ctx_dirs = tuple(os.path.join(d, "") for d in (sig[3] if len(sig) > 3 else "").split(",") if d)
    own = {i for i, f in id_file.items() if not (ctx_dirs and f.startswith(ctx_dirs))}
    return st["edges"], meta, own, base_args


def _acquire_lock(lock_path):
    fh = open(lock_path, "a+b")
    try:
        if fcntl is not None:
            fcntl.flock(fh, fcntl.LOCK_EX | fcntl.LOCK_NB)
        else:
            fh.seek(0)
            msvcrt.locking(fh.fileno(), msvcrt.LK_NBLCK, 1)
    except (BlockingIOError, OSError):
        fh.close()
        raise SystemExit(f"{os.path.dirname(lock_path)} 에서 다른 빌드가 돌고 있습니다(.kbuild.lock). 다른 --out 을 쓰거나 끝나기를 기다리세요")
    return fh


def _release_lock(fh):
    if fh is None:
        return
    try:
        if fcntl is not None:
            fcntl.flock(fh, fcntl.LOCK_UN)
        else:
            fh.seek(0)
            msvcrt.locking(fh.fileno(), msvcrt.LK_UNLCK, 1)
    except OSError:
        pass
    finally:
        fh.close()


def _link_or_copy(src, dst):
    try:
        os.symlink(src, dst)
        return
    except OSError:
        pass
    try:
        os.link(src, dst)
        return
    except OSError:
        pass
    shutil.copy2(src, dst)


# ---------------------------------------------------------------- 실행
class Run:
    """한 OUT 에 대한 실행 기록과 잠금."""
    def __init__(self, out, mode, info):
        os.makedirs(out, exist_ok=True)
        self.out = out
        self.lock = _acquire_lock(os.path.join(out, ".kbuild.lock"))
        self.status = {"mode": mode, **info, "started": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "steps": [], "result": "running"}
        try:
            self.save()
        except BaseException:
            _release_lock(self.lock)
            self.lock = None
            raise

    def save(self):
        p = os.path.join(self.out, "build_status.json")
        tmp = p + ".tmp"
        with open(tmp, "w", encoding="utf-8", newline="\n") as fh:
            json.dump(self.status, fh, ensure_ascii=False, indent=1)
        os.replace(tmp, p)

    def step(self, name, cmd, cwd=None, before=()):
        """cmd 를 돌린다. before 의 명령들을 먼저 차례로 돌리고, 하나라도 실패하면 거기서 멈춘다(기록은 한 단계)."""
        t0 = time.time()
        print(f"[kbuild] {name}: {' '.join(cmd)}" + (" (나눠 돌린 뒤)" if before else ""), flush=True)
        ran = 0
        for c in itertools.chain(before, [cmd]):
            rc = subprocess.call(c, cwd=cwd)
            ran += 1
            if rc != 0:
                break
        rec = {"name": name, "cmd": c, "rc": rc, "seconds": round(time.time() - t0, 1)}
        if before:
            rec["batches"] = ran - (c is cmd)
        self.status["steps"].append(rec)
        self.save()
        if rc != 0:
            self.finish(f"failed: {name} (rc {rc})")
            raise SystemExit(rc)

    def steps_parallel(self, specs, max_workers=2):
        """독립된 단계 [(name, cmd, cwd), ...] 을 동시에 돌린다.
        build_status.json 의 steps 기록은 입력 순서대로 결정적으로 남긴다.
        max_workers <= 1 이거나 KLAW_DAG=0 이면 기존 순차 step 과 똑같이 돈다."""
        if max_workers <= 1 or len(specs) <= 1 or os.environ.get("KLAW_DAG", "").strip() == "0":
            for name, cmd, cwd in specs:
                self.step(name, cmd, cwd=cwd)
            return
        w = min(max_workers, len(specs))
        for name, cmd, _ in specs:
            print(f"[kbuild] {name} (병렬 {w}): {' '.join(cmd)}", flush=True)
        def _run_one(spec):
            name, cmd, cwd = spec
            t0 = time.time()
            rc = subprocess.call(cmd, cwd=cwd)
            return {"name": name, "cmd": cmd, "rc": rc, "seconds": round(time.time() - t0, 1)}
        with ThreadPoolExecutor(max_workers=w) as ex:
            recs = list(ex.map(_run_one, specs))
        failed = None
        for rec in recs:
            self.status["steps"].append(rec)
            if rec["rc"] != 0 and failed is None:
                failed = rec
        self.save()
        if failed is not None:
            self.finish(f"failed: {failed['name']} (rc {failed['rc']})")
            raise SystemExit(failed["rc"])

    def finish(self, result="ok"):
        try:
            self.status["result"] = result
            self.status["finished"] = time.strftime("%Y-%m-%dT%H:%M:%S%z")
            self.save()
            print(f"[kbuild] {result}", flush=True)
        finally:
            _release_lock(self.lock)
            self.lock = None


def _find_driver_bin():
    root = os.path.dirname(HERE)
    exe = "klaw-build.exe" if os.name == "nt" else "klaw-build"
    for cand in (
        os.path.join(root, "rust", "target", "release", exe),
        os.path.join(root, "rust", "klaw-build", "target", "release", exe),
    ):
        if os.path.isfile(cand) and (os.name == "nt" or os.access(cand, os.X_OK)):
            return cand
    return None


def rust_tree_sha256(root=None):
    """rust/ 워크스페이스 소스 트리 SHA-256 (#363). `rust/klaw-build/build.rs` 와 같은 파일 목록·형식으로 잰다."""
    root = root or os.path.dirname(HERE)
    rust_root = os.path.join(root, "rust")
    if not os.path.isdir(rust_root):
        return None
    files = []
    for top in ("Cargo.toml", "Cargo.lock"):
        p = os.path.join(rust_root, top)
        if os.path.isfile(p):
            files.append((top, p))
    for name in sorted(os.listdir(rust_root)):
        if name.startswith(".") or name in ("target", "ksem-fast-py"):
            continue
        d = os.path.join(rust_root, name)
        manifest = os.path.join(d, "Cargo.toml")
        if not (os.path.isdir(d) and os.path.isfile(manifest)):
            continue
        files.append((f"{name}/Cargo.toml", manifest))
        build_rs = os.path.join(d, "build.rs")
        if os.path.isfile(build_rs):
            files.append((f"{name}/build.rs", build_rs))
        src_dir = os.path.join(d, "src")
        if os.path.isdir(src_dir):
            for dirpath, dirnames, filenames in os.walk(src_dir):
                dirnames.sort()
                for fn in sorted(filenames):
                    if fn.endswith(".rs"):
                        fp = os.path.join(dirpath, fn)
                        rel = os.path.relpath(fp, rust_root).replace(os.sep, "/")
                        files.append((rel, fp))
    files.sort(key=lambda x: x[0].encode("utf-8"))
    h = hashlib.sha256()
    for rel, fp in files:
        with open(fp, "rb") as fh:
            data = fh.read()
        h.update(rel.encode("utf-8"))
        h.update(b"\0")
        h.update(data)
        h.update(b"\0")
    return h.hexdigest()


def git_head_commit(root=None):
    """현재 저장소의 HEAD 커밋 해시. git 이 없거나 저장소 밖이면 None."""
    root = root or os.path.dirname(HERE)
    try:
        r = subprocess.run(["git", "rev-parse", "HEAD"], cwd=root, capture_output=True, text=True, timeout=5)
        if r.returncode == 0 and r.stdout.strip():
            return r.stdout.strip()
    except (OSError, subprocess.SubprocessError):
        pass
    return None


def driver_build_info(drv):
    """klaw-build --build-info JSON 을 읽는다. 구버전 바이너리 등으로 실패하면 None (#363)."""
    if not drv:
        return None
    try:
        r = subprocess.run([drv, "--build-info"], capture_output=True, text=True, timeout=5)
        if r.returncode == 0 and r.stdout.strip():
            return json.loads(r.stdout.strip())
    except (OSError, subprocess.SubprocessError, ValueError):
        pass
    return None


def _check_driver_fresh(drv, force_rust=False):
    """Rust 실행 파일의 내장 소스 해시가 지금 rust/ 소스와 같은지 확인한다 (#363).
    다르면 KLAW_STALE_RUST 정책(기본 error: 중단, warn: 경고 후 진행, python: 파이썬 경로로 전환)을 따른다."""
    policy = os.environ.get("KLAW_STALE_RUST", "error").strip().lower() or "error"
    if policy not in ("error", "warn", "python"):
        raise SystemExit(f"KLAW_STALE_RUST={policy}: error, warn, python 가운데 하나여야 합니다")
    want = rust_tree_sha256()
    if not want:
        return drv
    info = driver_build_info(drv)
    got = (info or {}).get("rust_tree_sha256")
    if got == want:
        return drv
    got_s = got[:12] if isinstance(got, str) and got else "없음(구버전)"
    msg = (f"Rust 구동기(klaw-build)가 현재 rust/ 소스와 다릅니다 "
           f"(실행 파일={got_s}, 현재 소스={want[:12]}). "
           f"'cargo build --manifest-path rust/Cargo.toml --release' 로 다시 빌드하세요")
    if policy == "warn":
        print(f"[kbuild] 주의: {msg}", file=sys.stderr, flush=True)
        return drv
    if policy == "python" and not force_rust:
        print(f"[kbuild] 주의: {msg} → 파이썬 구동기로 전환합니다 (KLAW_STALE_RUST=python)", file=sys.stderr, flush=True)
        return None
    raise SystemExit(msg)


def driver_meta(drv):
    """build_status.json 에 남길 구동기·소스 판 정보 (#363)."""
    return {
        "driver": "rust" if drv else "python",
        "driver_bin": os.path.basename(drv) if drv else None,
        "driver_build": driver_build_info(drv) if drv else None,
        "head_commit": git_head_commit(),
    }


def rust_driver():
    """klawc.py all 대신 Rust 구동기(rust/klaw-build)를 쓸지 (#180). 쓰면 실행 파일 경로, 아니면 None.
    기본은 Rust 구동기가 빌드되어 있으면 쓴다. KLAW_DRIVER=rust 면 늘 쓰고(없으면 멈춤),
    KLAW_DRIVER=python 이거나 KLAW_RUST 가 명시적으로 꺼져 있으면(빈 값·0·none) 파이썬을 쓴다.
    실행 파일이 현재 rust/ 소스와 다르면 멈춘다(KLAW_STALE_RUST=warn|python 으로 완화 가능, #363)."""
    mode = os.environ.get("KLAW_DRIVER", "").strip()
    if mode not in ("", "rust", "python"):
        raise SystemExit(f"KLAW_DRIVER={mode}: rust 또는 python 이어야 합니다")
    if mode == "python":
        return None
    drv = _find_driver_bin()
    if mode == "rust":
        if not drv:
            raise SystemExit("KLAW_DRIVER=rust: 실행 파일이 없습니다. rust/ 에서 cargo build --release 를 먼저 하세요")
        return _check_driver_fresh(drv, force_rust=True)
    if "KLAW_RUST" in os.environ and os.environ.get("KLAW_RUST", "").strip().lower() in ("", "0", "none"):
        return None
    return _check_driver_fresh(drv, force_rust=False) if drv else None


def klawc_cmd(raw, out, a, context=(), extra=(), driver=None):
    head = [driver, "all", "--python", sys.executable] if driver else [sys.executable, os.path.join(HERE, "klawc.py"), "all"]
    cmd = head + ["--raw", ",".join(raw), "--out", out]
    if context:
        cmd += ["--context", ",".join(context)]
    if a.jobs:
        cmd += ["--jobs", str(a.jobs)]
    if a.no_lean:
        cmd += ["--no-lean"]
    if a.no_sem:
        cmd += ["--no-sem"]
    return cmd + list(extra)


LAKE_MODULE_MEM = 12 * 2 ** 30  # 모듈 하나에 잡아 두는 메모리. 36G 상한에서 3개씩이 끝까지 간 값이다 (#247)


def lake_exe():
    """lake 실행 파일 경로. PATH 에 없으면 elan 설치 위치로 돌린다 (#353).
    러너 systemd 유닛은 로그인 셸이 아니라 elan 이 PATH 에 없을 수 있다."""
    p = shutil.which("lake")
    if p:
        return p
    fb = os.path.expanduser("~/.elan/bin/lake")
    return fb if os.path.exists(fb) else "lake"


def lake_batch_now(n):
    """이번 묶음의 모듈 수. 빌드 줄의 몫(KLAW_GRANT)이 줄어 있으면 n 보다 적게, 최소 1 (#259)."""
    g = kpool.grant()
    return max(1, min(n, g[0] // LAKE_MODULE_MEM)) if g else n


def lake_batches(lean_dir, n):
    """생성 프로젝트의 모듈을 이름순으로 많아야 n 개씩 묶은 lake build 명령들. n <= 0 이면 없음.
    묶음 크기는 그 묶음을 돌리기 직전에 정한다(하나씩 내놓는다)."""
    if n <= 0:
        return
    mods = sorted(os.path.relpath(f, lean_dir)[:-len(".lean")].replace(os.sep, ".")
                  for f in glob.glob(os.path.join(lean_dir, "KLawC", "**", "*.lean"), recursive=True))
    i = 0
    while i < len(mods):
        k = lake_batch_now(n)
        yield [lake_exe(), "build"] + [f"+{m}" for m in mods[i:i + k]]
        i += k


def lake_step(run, lean_dir, batch=0):
    """lake build. batch 를 주면 모듈을 그 수만큼씩 먼저 빌드한 뒤 전체를 한 번 더 돌린다.
    lake 는 준비된 모듈을 코어 수만큼 한꺼번에 올려, 전체 코퍼스에서는 메모리 상한을 넘긴다 (#256)."""
    if os.path.isdir(lean_dir):
        run.step(f"lake build {os.path.basename(os.path.dirname(lean_dir))}", [lake_exe(), "build"], cwd=lean_dir,
                 before=lake_batches(lean_dir, batch) if batch > 0 else ())


_REGION_RX = re.compile(r"<지자체기관명>(?:<!\[CDATA\[)?\s*([^<\]]*)")
ORDIN_SHARD_MAX = 45000  # 자치법규 조각 하나의 최대 건수 (#178: 16만 건을 한 번에 올리면 38~40GB 상한을 넘는다)


def ordin_region(path):
    """자치법규 XML 의 지자체기관명 첫 낱말(시·도). 머리 4KB 에 없으면 파일 전체를 본다. 없으면 '?'."""
    with open(path, "rb") as f:
        head = f.read(4096).decode("utf-8", "replace")
    m = _REGION_RX.search(head)
    if not m:
        with open(path, encoding="utf-8", errors="replace") as f:
            m = _REGION_RX.search(f.read())
    words = m.group(1).split() if m else []
    return words[0] if words else "?"


def ordin_shards(files_by_region, limit):
    """{시·도: [파일...]} → [[파일...], ...]. 시·도 하나는 쪼개지 않는다(조례와 그 시행규칙, 광역과 기초가 함께).
    큰 시·도부터 들어갈 수 있는 첫 조각에 넣는다(first-fit decreasing). 같은 입력이면 늘 같은 결과."""
    shards = []  # [[건수, [파일...]]]
    for region in sorted(files_by_region, key=lambda r: (-len(files_by_region[r]), r)):
        files = sorted(files_by_region[region])
        for sh in shards:
            if sh[0] + len(files) <= limit:
                sh[0] += len(files)
                sh[1] += files
                break
        else:
            shards.append([len(files), list(files)])
    return [sorted(sh[1]) for sh in shards]


_SHARD_DIR_RX = re.compile(r"^p\d{2}$")

def clear_stale_ordin(ordin_out, shards):
    """자치법규 출력 폴더에서 이번 실행 방식과 맞지 않는 옛 산출물을 지운다 (#247 리뷰).
    조각으로 돌면 위에 남은 나누지 않은 실행의 파일(summary.json 등)을, 나누지 않으면 pNN 조각 폴더를 지운다.
    auto_build._corpus_metrics 는 ordin/summary.json 이 있으면 조각을 보지 않으므로 둘이 함께 남으면 옛 숫자를 읽는다."""
    if not os.path.isdir(ordin_out):
        return
    for name in os.listdir(ordin_out):
        p = os.path.join(ordin_out, name)
        if _SHARD_DIR_RX.match(name) and os.path.isdir(p):
            if name not in shards:
                shutil.rmtree(p)
        elif shards:
            if name == "_parse_cache.pkl":  # 조각들이 함께 쓰는 파스 캐시는 남긴다
                continue
            if os.path.isdir(p) and not os.path.islink(p):
                shutil.rmtree(p)
            else:
                os.remove(p)

def stage_ordin_shards(ordin, out, limit):
    """자치법규를 시·도 묶음 조각으로 나눠 OUT/ordin-stage/pNN 에 심볼릭 링크로 모은다. 조각이 하나면 [] (나누지 않음).
    같은 파일은 실행마다 같은 경로에 놓여 klawc --incremental 의 파일 해시 비교가 그대로 맞는다."""
    files = sorted(glob.glob(os.path.join(ordin, "**", "*.xml"), recursive=True))
    if limit <= 0 or len(files) <= limit:
        return []
    by_region = defaultdict(list)
    io_w = min(16, (os.cpu_count() or 4) * 2)
    if len(files) >= 64 and io_w > 1:
        with ThreadPoolExecutor(max_workers=io_w) as ex:
            regs = list(ex.map(ordin_region, files))
    else:
        regs = [ordin_region(f) for f in files]
    for f, reg in zip(files, regs):
        by_region[reg].append(f)
    parts = ordin_shards(by_region, limit)
    stage = os.path.join(out, "ordin-stage")
    shutil.rmtree(stage, ignore_errors=True)
    dirs = []
    for k, part in enumerate(parts):
        d = os.path.join(stage, f"p{k:02d}")
        os.makedirs(d)
        for f in part:
            os.symlink(os.path.abspath(f), os.path.join(d, os.path.relpath(f, ordin).replace(os.sep, "__")))
        dirs.append(d)
    return dirs


def _run_steps(run, specs, max_workers=2):
    fn = getattr(run, "steps_parallel", None)
    if fn is not None:
        fn(specs, max_workers=max_workers)
    else:
        for name, cmd, cwd in specs:
            run.step(name, cmd, cwd=cwd)


def doc_steps(run, a, snap, law_dirs, law_out, extra):
    """법령 아닌 원문(헌재·판례·해석례·심판례·조약·별표)을 같은 파이프라인으로 (#258). 법령을 문맥으로 주고 법령 빌드의 규범과 맞댄다.
    별표·서식의 본문은 법령 XML 안에 있으므로 licbyl 은 법령 원문을 읽는다. 문맥과 경로가 겹치지 않게 심볼릭 링크로 준다."""
    import kdocs
    specs, outs = [], []
    for kind in kdocs.KINDS:
        if kind == "licbyl":
            if not os.path.isdir(os.path.join(snap, kind)):
                continue
            raw = os.path.join(os.path.abspath(a.out), "licbyl-src")
            if os.path.islink(raw):
                os.remove(raw)
            os.makedirs(os.path.dirname(raw), exist_ok=True)
            os.symlink(law_dirs[0], raw)
        else:
            raw = corpus_dir(snap, kind)
        if not raw:
            continue
        o = os.path.join(a.out, kind)
        specs.append((f"doc {kind}", klawc_cmd([raw], o, a, context=law_dirs, extra=extra + ["--doc", kind, "--norms-from", law_out]), None))
        outs.append(o)
    if specs:
        jobs = a.jobs or os.cpu_count() or 1
        doc_w = 1 if a.jobs == 1 else min(len(specs), max(1, jobs // 2))
        _run_steps(run, specs, max_workers=doc_w)
    return outs


def cmd_full(a):
    snap = os.path.abspath(a.snap)
    law_dirs = [d for d in (corpus_dir(snap, c) for c in CORPORA_LAW) if d]
    if not law_dirs:
        raise SystemExit(f"{snap} 에 law/admrul 디렉터리가 없습니다")
    ordin = corpus_dir(snap, CORPUS_ORDIN)
    date = a.date or snap_date(snap)
    extra = ["--incremental"] + (["--date", date] if date else [])
    detc = corpus_dir(snap, "detc") if a.detc else None
    # 판례·법령해석례·행정심판례: 인용 대조층 (#188). 스냅샷에 있는 것만
    cases = [d for d in (corpus_dir(snap, c) for c in CORPORA_CASES) if d] if getattr(a, "cases", True) else []
    trty = corpus_dir(snap, CORPUS_TRTY) if getattr(a, "trty", True) else None
    source_types = sorted(
        name for name in os.listdir(snap)
        if os.path.isdir(os.path.join(snap, name))
        and (
            os.path.isfile(os.path.join(snap, name, "catalog.jsonl"))
            or os.path.isdir(os.path.join(snap, name, "body"))
            or os.path.isdir(os.path.join(snap, name, "list"))
        )
    )
    drv = rust_driver()
    plan = {
        "snap": snap,
        "date": date,
        "law": law_dirs,
        "ordin": ordin,
        "detc": detc,
        "cases": cases,
        "trty": trty,
        "source_types": source_types,
        **driver_meta(drv),
    }
    if a.dry_run:
        print(json.dumps(plan, ensure_ascii=False, indent=1))
        return
    run = Run(a.out, "full", plan)
    from klawc import rust_stages
    audit_bin = rust_stages().get("audit", {}).get("klaw-audit")  # KLAW_RUST 에 audit 가 있으면 Rust 판 (#180)
    audit_command = ([audit_bin, "--python", sys.executable, "--ksem", HERE] if audit_bin else [
        sys.executable,
        os.path.join(HERE, "source_audit.py")]) + [
        "--snap",
        snap,
        "--out",
        a.out,
        "--jobs",
        str(a.jobs or os.cpu_count() or 1),
        "--semantic-scope",
        "law+admrul",
    ]
    if ordin and not a.law_only:
        audit_command += ["--semantic-scope", "ordin"]
    if detc:
        audit_command += ["--semantic-scope", "detc"]
    for c in CORPORA_CASES:
        if cases and corpus_dir(snap, c):
            audit_command += ["--semantic-scope", c]
    if trty:
        audit_command += ["--semantic-scope", CORPUS_TRTY]
    textra = ["--trty", trty] if trty else []
    law_out = os.path.join(a.out, "law")
    law_extra = (extra + (["--detc", detc] if detc else [])
                 + (["--cases", ",".join(cases)] if cases else []) + textra
                 + (["--trty-norms"] if trty else []))  # 조약 형식화는 법률 빌드에서 한 번만
    # all-source-xml-audit 과 law+admrul 은 서로 다른 출력 파일을 쓰므로 독립 병렬 실행 가능
    top_w = 1 if a.jobs == 1 else 2
    _run_steps(run, [
        ("all-source-xml-audit", audit_command, None),
        ("law+admrul", klawc_cmd(law_dirs, law_out, a, extra=law_extra, driver=drv), None),
    ], max_workers=top_w)
    ordin_outs = []
    if ordin and not a.law_only:
        # 자치법규가 많으면 시·도 묶음 조각마다 따로 돈다. 다른 조각은 문맥(--context)으로 주어 조각 사이 인용도 풀린다.
        # 표본에서 조각 결과를 합치면 나누지 않은 실행과 줄 단위로 같았다(#178, equiv.jsonl 은 조각마다 같은 줄이 반복)
        shard_dirs = stage_ordin_shards(ordin, a.out, getattr(a, "ordin_shard_max", ORDIN_SHARD_MAX))
        if not getattr(a, "dry_run", False):
            clear_stale_ordin(os.path.join(a.out, "ordin"), [os.path.basename(d) for d in shard_dirs])
        ord_deleg_path = os.path.join(law_out, "ordinance_delegations.jsonl")
        ord_deleg_extra = ["--ordinance-delegations", ord_deleg_path] if os.path.exists(ord_deleg_path) else []
        if shard_dirs:
            run.status["ordin_shards"] = [os.path.basename(d) for d in shard_dirs]
            # 조각들은 같은 원문 집합을 서로 문맥으로 준다. 파스 캐시 하나를 함께 쓰고, 앞 조각이 방금 계산한
            # 원문 해시(state.json)를 다음 조각에 넘겨 문맥 법령을 다시 읽지도 않게 한다 (#328).
            shared_pcache = os.path.join(a.out, "ordin", "_parse_cache.pkl")
            os.makedirs(os.path.dirname(shared_pcache), exist_ok=True)
            prev_state = None
            for d in shard_dirs:
                o = os.path.join(a.out, "ordin", os.path.basename(d))
                ctx = law_dirs[:1] + [x for x in shard_dirs if x != d]
                shard_extra = extra + textra + ord_deleg_extra + ["--parse-cache", shared_pcache]
                if prev_state:
                    shard_extra += ["--files-sha", prev_state]
                run.step(f"ordin {os.path.basename(d)}", klawc_cmd([d], o, a, context=ctx, extra=shard_extra, driver=drv))
                ordin_outs.append(o)
                st = os.path.join(o, "state.json")
                if os.path.exists(st) and _state_files_sha_ok(st):
                    prev_state = st
        else:
            o = os.path.join(a.out, "ordin")
            run.step("ordin", klawc_cmd([ordin], o, a, context=law_dirs[:1], extra=extra + textra + ord_deleg_extra, driver=drv))
            ordin_outs.append(o)
    doc_outs = doc_steps(run, a, snap, law_dirs, law_out, extra) if getattr(a, "docs", True) else []
    if a.lake and not a.no_lean:
        batch = getattr(a, "lake_batch", 0)
        lake_step(run, os.path.join(law_out, "lean"), batch)
        for o in ordin_outs + doc_outs:
            lake_step(run, os.path.join(o, "lean"), batch)
    run.finish()


def cmd_slice(a):
    edges, meta, own, base_args = load_bases(a.base)
    # 기준일과 헌재결정례는 기준 빌드의 것을 이어받는다. 다르면 시행 전 조문 집합이 달라 기준과 견줄 수 없다 (#79 리뷰).
    # --date 를 주면 그 날짜로 덮어쓰되 기준과 다르다고 알린다
    date = a.date or base_args["date"]
    if a.date and base_args["date"] and a.date != base_args["date"]:
        print(f"[kbuild] 주의: --date {a.date} 가 기준 빌드의 기준일 {base_args['date']} 와 다릅니다. 결과를 기준과 그대로 견줄 수 없습니다", flush=True)
    detc = base_args["detc"]
    targets = find_targets(a.target, meta)
    only_ctx = [meta[t]["name"] for t in targets if t not in own]
    if only_ctx:
        raise SystemExit(f"기준 빌드에 문맥으로만 있는 대상: {', '.join(only_ctx)}. 인용 간선이 없어 묶음이 빠집니다. 이 문서를 검사한 빌드(법률·행정규칙은 OUT/law)를 --base 로 주세요")
    sl, ctx = upward_slice(targets, edges, meta, down=a.down)
    rows = sorted(sl, key=lambda i: (meta[i]["level"], meta[i]["name"], i))
    drv = None if a.dry_run else rust_driver()
    plan = {"base": os.path.abspath(a.base), "target": a.target, "target_ids": targets, "down": a.down,
            "slice": [{"id": i, "name": meta[i]["name"], "level": meta[i]["level"]} for i in rows],
            "context_count": len(ctx), "date": date, "detc": detc, **driver_meta(drv)}
    print(f"[kbuild] 대상 {', '.join(meta[t]['name'] for t in targets)} → 묶음 {len(sl)}개, 문맥 {len(ctx)}개")
    for r in plan["slice"]:
        print(f"         L{r['level']} {r['name']} ({r['id']})")
    if a.dry_run:
        return
    run = Run(a.out, "slice", plan)
    # klawc 는 디렉터리를 받으므로, 묶음과 문맥 파일을 심볼릭 링크로 모은 임시 디렉터리를 만든다(OUT 아래, 실행마다 새로)
    # 실행이 끝나면 지운다 (#79 리뷰: 반복 실행에 stage-* 가 쌓였다)
    stage = tempfile.mkdtemp(prefix="stage-", dir=a.out)
    try:
        raw_d, ctx_d = os.path.join(stage, "raw"), os.path.join(stage, "ctx")
        for d, ids in ((raw_d, sl), (ctx_d, ctx)):
            os.makedirs(d)
            for k, i in enumerate(sorted(ids)):
                f = os.path.abspath(meta[i]["file"])
                _link_or_copy(f, os.path.join(d, f"{k:06d}_{os.path.basename(f)}"))
        extra = (["--date", date] if date else []) + (["--detc", detc] if detc else [])
        run.step("slice", klawc_cmd([raw_d], os.path.join(a.out, "build"), a, context=[ctx_d] if ctx else (), extra=extra, driver=drv))
    finally:
        shutil.rmtree(stage, ignore_errors=True)
    if a.lake and not a.no_lean:
        lake_step(run, os.path.join(a.out, "build", "lean"), getattr(a, "lake_batch", 0))
    run.finish()


def main(argv=None):
    ap = argparse.ArgumentParser(description="전체·부분 빌드 (#78)")
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("full", "slice"):
        p = sub.add_parser(name)
        p.add_argument("--out", required=True)
        p.add_argument("--jobs", type=int, default=0)
        p.add_argument("--date", default="", help="기준일 YYYYMMDD (full 은 스냅샷 디렉터리 이름에서, slice 는 기준 빌드에서 읽음)")
        p.add_argument("--no-lean", action="store_true")
        p.add_argument("--no-sem", action="store_true")
        p.add_argument("--lake", action="store_true", help="생성한 Lean 프로젝트를 lake build 까지")
        p.add_argument("--lake-batch", type=int, default=0,
                       help="--lake 때 모듈을 이 수만큼씩 나눠 빌드해 메모리를 아낌, 0 이면 나누지 않음 (#256)")
        p.add_argument("--dry-run", action="store_true", help="계획만 출력")
        if name == "full":
            p.add_argument("--snap", required=True, help="스냅샷 디렉터리 (law/ admrul/ ordin/ … 아래 body/)")
            p.add_argument("--law-only", action="store_true", help="자치법규 빌드 생략")
            p.add_argument("--ordin-shard-max", type=int, default=ORDIN_SHARD_MAX,
                           help=f"자치법규 조각 하나의 최대 건수, 0 이면 나누지 않음 (기본 {ORDIN_SHARD_MAX}, #178)")
            p.add_argument(
                "--detc",
                action=argparse.BooleanOptionalAction,
                default=True,
                help="헌재결정례(detc)를 규범과 대조 (기본: 스냅샷에 있으면 실행)",
            )
            p.add_argument(
                "--docs",
                action=argparse.BooleanOptionalAction,
                default=True,
                help="헌재·판례·해석례·심판례·조약·별표도 문장층·충돌 검사·Lean 까지 (#258, 기본: 스냅샷에 있으면 실행)",
            )
            p.add_argument(
                "--trty",
                action=argparse.BooleanOptionalAction,
                default=True,
                help="조약 원문 대조 (#188, 기본: 스냅샷에 있으면 실행)",
            )
            p.add_argument(
                "--cases",
                action=argparse.BooleanOptionalAction,
                default=True,
                help="판례·법령해석례·행정심판례 인용 대조 (#188, 기본: 스냅샷에 있으면 실행)",
            )
        else:
            p.add_argument("--base", required=True, help="기준 전체 빌드 출력(OUT/law 또는 OUT/ordin)")
            p.add_argument("--target", required=True, help="법령 이름 또는 법령ID, 쉼표로 여럿")
            p.add_argument("--down", action="store_true", help="대상을 인용하는 문서(한 단계)도 넣음")
    a = ap.parse_args(argv)
    if a.cmd == "full":
        cmd_full(a)
    else:
        if not a.dry_run:
            os.makedirs(a.out, exist_ok=True)
        cmd_slice(a)


if __name__ == "__main__":
    main()

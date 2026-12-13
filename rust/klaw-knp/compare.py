#!/usr/bin/env python3
"""klaw-knp 대조기: knp.py(kiwipiepy) 와 klaw-knp(libkiwi C API) 를 같은 글에 돌려 견준다 (#180).

  python3 rust/klaw-knp/compare.py collect --work W [--every N] [--jobs 2] 경로...
      경로(XML 파일이나 디렉터리, --every N 이면 이름순 N 번째마다)로 파이썬 빌드(prepare·parse·resolve·sem)를 돌리며
      law_records 가 knp.analyze 를 부르는 글을 모아 W/texts.jsonl 에 더한다(이미 있으면 합침, 정렬).
      KLAW_RUST 를 주면 그 단계는 Rust 가 맡는다(예: parse,resolve,sem_front,sem_rec — 글은 같다).
  python3 rust/klaw-knp/compare.py compare --work W [--jobs 2]
      W/texts.jsonl 의 글마다
        1. 형태소: kiwi.tokenize(body + "에 관한 규정") 의 (form, tag, start, len) — knp._units_from_body 가 보는 것
        2. 표 줄: ksemcheck._knp_rows 의 json.dumps 바이트 (klaw-rec·klaw-sem 의 --knp 표)
        3. 템플릿: knp._analyze_body 의 열쇠와 결과 (_knp_cache.pkl 에 들어가는 것)
      를 파이썬과 klaw-knp 로 만들어 견준다. 불일치가 있으면 종료 코드 1.

  python3 rust/klaw-knp/compare.py cache --work W --pickle _knp_cache.pkl [--every N] [--jobs 2]
      빌드가 남긴 _knp_cache.pkl 의 템플릿 열쇠(body, n_refs[, pfx])마다 형태소와 knp._analyze_body 결과를 견준다
      (전체 코퍼스 빌드의 피클이면 실데이터의 거의 모든 주어 모양).

libkiwi 와 모델: KLAW_KIWI_LIB(없으면 시스템의 libkiwi.so), KLAW_KIWI_MODEL(없으면 kiwipiepy_model.get_model_path()).
"""
import argparse, glob, json, os, subprocess, sys, time
from multiprocessing import Pool

def _ws_bin(name, crate_dir=None):
    exe = name + (".exe" if os.name == "nt" else "")
    ws = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "target", "release", exe)
    if os.path.isfile(ws):
        return ws
    cd = crate_dir or os.path.dirname(os.path.abspath(__file__))
    cr = os.path.join(cd, "target", "release", exe)
    return cr if os.path.isfile(cr) else ws


HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "ksem"))
BIN = _ws_bin("klaw-knp")


def files_of(paths, every):
    out = []
    for p in paths:
        if os.path.isdir(p):
            fs = sorted(glob.glob(os.path.join(p, "*.xml")))
            out += fs[::every] if every > 1 else fs
        else:
            out.append(p)
    return out


def collect(a):
    import klawc, knp
    os.makedirs(a.work, exist_ok=True)
    cap = os.path.join(a.work, "cap")
    os.makedirs(cap, exist_ok=True)
    orig = knp.analyze

    def rec(text):
        with open(os.path.join(cap, f"{os.getpid()}.jsonl"), "a", encoding="utf-8") as f:
            f.write(json.dumps(text, ensure_ascii=False) + "\n")
        return orig(text)
    knp.analyze = rec
    files = files_of(a.paths, a.every)
    out = os.path.join(a.work, "out")
    args = ["all", "--raw", os.path.dirname(files[0]), "--out", out, "--no-lean", "--jobs", str(a.jobs)]
    b = klawc.Build(klawc.make_parser().parse_args(args), files=files)
    stages = [s for s in klawc.STAGES if s[0] in ("prepare", "parse", "resolve", "sem")]
    t0 = time.time()
    klawc.run_build(b, stages)
    knp.analyze = orig
    texts = set()
    tp = os.path.join(a.work, "texts.jsonl")
    if os.path.exists(tp):
        with open(tp, encoding="utf-8") as f:
            texts.update(json.loads(x) for x in f)
    n0 = len(texts)
    for p in glob.glob(os.path.join(cap, "*.jsonl")):
        with open(p, encoding="utf-8") as f:
            texts.update(json.loads(x) for x in f)
        os.remove(p)
    with open(tp, "w", encoding="utf-8") as f:
        for t in sorted(texts):
            f.write(json.dumps(t, ensure_ascii=False) + "\n")
    print(f"collect: files={len(files)} laws={len(b.laws)} texts {n0} -> {len(texts)} ({time.time() - t0:.0f}s)", file=sys.stderr)


def _py_chunk(texts):
    import knp, ksemcheck as S
    toks, rows, tpls = [], [], []
    for t in texts:
        body, refs, pfx = knp._template_of(t)
        toks.append([[x.form, x.tag, x.start, x.len] for x in knp.kiwi().tokenize(body + knp.CONTEXT)])
        r, _ = S._knp_rows([t])
        rows.append(json.dumps(r[0], ensure_ascii=False))
        key = (body, len(refs)) if pfx == "Qref" else (body, len(refs), pfx)
        tpls.append({"text": t, "key": list(key), "res": knp._TEMPLATE_CACHE[key]})
    return toks, rows, tpls


def _py_bodies(keys):
    import knp
    toks, res = [], []
    for k in keys:
        body, n = k[0], k[1]
        pfx = k[2] if len(k) > 2 else "Qref"
        toks.append([[x.form, x.tag, x.start, x.len] for x in knp.kiwi().tokenize(body + knp.CONTEXT)])
        res.append(knp._analyze_body(body, n, pfx))
    return toks, res


def cache(a):
    import pickle, knp
    env = dict(os.environ)
    if not env.get("KLAW_KIWI_MODEL"):
        import kiwipiepy_model
        env["KLAW_KIWI_MODEL"] = kiwipiepy_model.get_model_path()
    with open(a.pickle, "rb") as f:
        keys = list(pickle.load(f)[1])[:: a.every]
    os.makedirs(a.work, exist_ok=True)
    t0 = time.time()
    knp.kiwi()
    with Pool(a.jobs) as pool:
        outs = pool.map(_py_bodies, [keys[i: i + 256] for i in range(0, len(keys), 256)])
    py_toks = [x for o in outs for x in o[0]]
    py_res = [x for o in outs for x in o[1]]
    t_py = time.time() - t0
    kin, tin = os.path.join(a.work, "keys.jsonl"), os.path.join(a.work, "tok_in.jsonl")
    with open(kin, "w", encoding="utf-8") as f, open(tin, "w", encoding="utf-8") as g:
        for k in keys:
            f.write(json.dumps(list(k), ensure_ascii=False) + "\n")
            g.write(json.dumps(k[0] + knp.CONTEXT, ensure_ascii=False) + "\n")
    tok_out, res_out = os.path.join(a.work, "rs_tokens.jsonl"), os.path.join(a.work, "rs_bodies.jsonl")
    subprocess.run([BIN, "tokens", "--texts", tin, "--out", tok_out, "--jobs", str(a.jobs)], check=True, env=env)
    t0 = time.time()
    subprocess.run([BIN, "bodies", "--texts", kin, "--out", res_out, "--jobs", str(a.jobs)], check=True, env=env)
    t_rs = time.time() - t0
    with open(tok_out, encoding="utf-8") as f:
        rs_toks = [json.loads(x) for x in f]
    with open(res_out, encoding="utf-8") as f:
        rs_res = [json.loads(x) for x in f]
    bad = 0
    for name, P, R in (("tokens", py_toks, rs_toks), ("templates", py_res, rs_res)):
        mm, shown = 0, 0
        for i, (p, r) in enumerate(zip(P, R)):
            if not (p == r and json.dumps(p, ensure_ascii=False) == json.dumps(r, ensure_ascii=False)):
                mm += 1
                if shown < 5:
                    shown += 1
                    print(f"{name} #{i} {keys[i]!r}: {first_diff(p, r) or '차례만 다름'}")
        mm += abs(len(P) - len(R))
        print(f"{name}: cases={len(P)} mismatches={mm}")
        bad += mm
    print(f"time: python {t_py:.1f}s (jobs {a.jobs}, 형태소+명사구), klaw-knp bodies {t_rs:.1f}s")
    print(f"cases={len(keys)} mismatches={bad}")
    return 1 if bad else 0


def first_diff(a, b, path="$"):
    if type(a) is not type(b):
        return f"{path}: {a!r} != {b!r}"
    if isinstance(a, dict):
        for k in list(a) + [k for k in b if k not in a]:
            if k not in a or k not in b:
                return f"{path}.{k}: 한쪽에만 있음"
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        return None
    if isinstance(a, list):
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        return None if len(a) == len(b) else f"{path}: 길이 {len(a)} != {len(b)}"
    return None if a == b else f"{path}: {a!r} != {b!r}"


def compare(a):
    import knp
    env = dict(os.environ)
    if not env.get("KLAW_KIWI_MODEL"):
        import kiwipiepy_model
        env["KLAW_KIWI_MODEL"] = kiwipiepy_model.get_model_path()
    with open(os.path.join(a.work, "texts.jsonl"), encoding="utf-8") as f:
        texts = [json.loads(x) for x in f]
    # 파이썬
    t0 = time.time()
    chunks = [texts[i: i + 256] for i in range(0, len(texts), 256)]
    knp.kiwi()
    with Pool(a.jobs) as pool:
        outs = pool.map(_py_chunk, chunks)
    py_toks = [x for o in outs for x in o[0]]
    py_rows = [x for o in outs for x in o[1]]
    py_tpls = [x for o in outs for x in o[2]]
    t_py = time.time() - t0
    # Rust: 형태소는 knp 가 실제로 넘기는 글(body + CONTEXT)로
    tin = os.path.join(a.work, "tok_in.jsonl")
    with open(tin, "w", encoding="utf-8") as f:
        for t in texts:
            f.write(json.dumps(knp._template_of(t)[0] + knp.CONTEXT, ensure_ascii=False) + "\n")
    tok_out, tab_out, tpl_out = (os.path.join(a.work, n) for n in ("rs_tokens.jsonl", "rs_table.jsonl", "rs_templates.jsonl"))
    subprocess.run([BIN, "tokens", "--texts", tin, "--out", tok_out, "--jobs", str(a.jobs)], check=True, env=env)
    t0 = time.time()
    subprocess.run([BIN, "table", "--texts", os.path.join(a.work, "texts.jsonl"), "--out", tab_out, "--templates", tpl_out,
                    "--jobs", str(a.jobs)], check=True, env=env)
    t_rs = time.time() - t0
    with open(tok_out, encoding="utf-8") as f:
        rs_toks = [json.loads(x) for x in f]
    with open(tab_out, encoding="utf-8") as f:
        rs_rows = [x.rstrip("\n") for x in f]
    with open(tpl_out, encoding="utf-8") as f:
        rs_tpls = [json.loads(x) for x in f]
    bad = 0
    for name, P, R, byte in (("tokens", py_toks, rs_toks, False), ("table", py_rows, rs_rows, True), ("templates", py_tpls, rs_tpls, False)):
        mm, shown = 0, 0
        if len(P) != len(R):
            print(f"{name}: 줄 수 {len(P)} != {len(R)}")
            mm += 1
        for i, (p, r) in enumerate(zip(P, R)):
            if byte:
                ok = p == r and json.loads(p) == json.loads(r)
            else:
                ok = p == r and json.dumps(p, ensure_ascii=False) == json.dumps(r, ensure_ascii=False)
            if not ok:
                mm += 1
                if shown < 5:
                    shown += 1
                    d = first_diff(json.loads(p), json.loads(r)) if byte else first_diff(p, r)
                    print(f"{name} #{i} {texts[i]!r}: {d or '바이트만 다름'}")
                    if byte and not d:
                        print("  py:", p, "\n  rs:", r)
        print(f"{name}: cases={len(P)} mismatches={mm}")
        bad += mm
    print(f"time: python {t_py:.1f}s (jobs {a.jobs}), klaw-knp table {t_rs:.1f}s")
    print(f"cases={len(texts)} mismatches={bad}")
    return 1 if bad else 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["collect", "compare", "cache"])
    ap.add_argument("--pickle")
    ap.add_argument("--work", required=True)
    ap.add_argument("--every", type=int, default=1)
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("paths", nargs="*")
    a = ap.parse_intermixed_args()
    if a.cmd == "collect":
        collect(a)
        return 0
    if a.cmd == "cache":
        return cache(a)
    return compare(a)


if __name__ == "__main__":
    sys.exit(main())

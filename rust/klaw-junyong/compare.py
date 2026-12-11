#!/usr/bin/env python3
"""klaw-junyong 대조기: ksemcheck.delegation_chains + propagate_junyong 을 파이썬과 Rust 로 견준다 (#180).

  python rust/klaw-junyong/compare.py --self-test
  python rust/klaw-junyong/compare.py tests/samples/sample_ext
"""
import argparse, glob, json, os, shutil, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "ksem"))


def default_bin():
    exe = "klaw-junyong" + (".exe" if os.name == "nt" else "")
    for cand in (
        os.path.join(ROOT, "rust", "target", "release", exe),
        os.path.join(HERE, "target", "release", exe),
        os.path.join(ROOT, "rust", "target", "release", "klaw-junyong"),
        os.path.join(HERE, "target", "release", "klaw-junyong"),
    ):
        if os.path.exists(cand):
            return cand
    return os.path.join(ROOT, "rust", "target", "release", exe)


def first_diff(a, b, path="$"):
    if type(a) is not type(b):
        return f"{path}: type {type(a).__name__} != {type(b).__name__} ({a!r:.120} vs {b!r:.120})"
    if isinstance(a, dict):
        ka, kb = list(a), list(b)
        if ka != kb:
            return f"{path}: keys {ka} != {kb}"
        for k in ka:
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        return None
    if isinstance(a, list):
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        if len(a) != len(b):
            return f"{path}: len {len(a)} != {len(b)}"
        return None
    return None if a == b else f"{path}: {a!r:.200} != {b!r:.200}"


def record_knp(laws):
    import ksemcheck as S
    knp = S._knp
    seen = {}
    if knp.available():
        orig = knp.analyze
        def rec(text):
            r = orig(text)
            if text not in seen:
                ks = sorted({knp.np_key(x) for x in r["readings"]}) if r["ok"] else []
                seen[text] = {
                    "text": text, "ok": r["ok"], "truncated": r.get("truncated", False),
                    "heads": r.get("heads", []), "keys": ks,
                }
            return r
        return orig, rec, seen
    return None, None, seen


def compare_jsonl_outputs(py_bytes, rs_bytes, label, has_orjson, prefix=b"", show=10):
    if prefix:
        if not py_bytes.startswith(prefix) or not rs_bytes.startswith(prefix):
            print(f"{label}: existing prefix was overwritten")
            return 1
        py_tail = py_bytes[len(prefix):]
        rs_tail = rs_bytes[len(prefix):]
    else:
        py_tail, rs_tail = py_bytes, rs_bytes

    if has_orjson:
        if py_bytes == rs_bytes:
            return 0
        print(f"{label}: bytes differ (py={len(py_bytes)} rs={len(rs_bytes)})")
    py_lines = py_tail.splitlines()
    rs_lines = rs_tail.splitlines()
    if len(py_lines) != len(rs_lines):
        print(f"{label}: line count differs py={len(py_lines)} rs={len(rs_lines)}")
        return 1
    mism = 0
    for i, (pl, rl) in enumerate(zip(py_lines, rs_lines)):
        py_obj = json.loads(pl.decode("utf-8"))
        rs_obj = json.loads(rl.decode("utf-8"))
        d = first_diff(py_obj, rs_obj, f"${label}[{i}]")
        if d:
            mism += 1
            if mism <= show:
                print(d)
            continue
        compact_py = json.dumps(py_obj, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        if compact_py != rl:
            mism += 1
            if mism <= show:
                print(f"{label}[{i}]: compact json bytes differ")
                print("  py:", compact_py.decode("utf-8", "replace"))
                print("  rs:", rl.decode("utf-8", "replace"))
    return 1 if mism or (has_orjson and py_bytes != rs_bytes) else 0


def compare_case(laws, refs, junyong, sem_by_id, bin_path, existing_shards=None, show=10):
    import ksemcheck as S
    mism = 0

    with tempfile.TemporaryDirectory() as td:
        py_out = os.path.join(td, "py_out")
        rs_out = os.path.join(td, "rs_out")
        for d in (py_out, rs_out):
            os.makedirs(os.path.join(d, "sem"), exist_ok=True)
            os.makedirs(os.path.join(d, "shards"), exist_ok=True)
            for lid, recs in sem_by_id.items():
                with open(os.path.join(d, "sem", f"{lid}.jsonl"), "w", encoding="utf-8") as f:
                    f.write(json.dumps({"id": lid}) + "\n")
                    for r in recs:
                        f.write(json.dumps(r, ensure_ascii=False) + "\n")
            if existing_shards:
                for fn, raw in existing_shards.items():
                    open(os.path.join(d, "shards", fn), "wb").write(raw)

        laws_p = os.path.join(td, "laws.jsonl")
        refs_p = os.path.join(td, "refs.json")
        jun_p = os.path.join(td, "junyong.json")
        chains_p = os.path.join(td, "chains.json")
        knp_p = os.path.join(td, "knp.jsonl")
        open(laws_p, "w", encoding="utf-8").write("".join(json.dumps(l, ensure_ascii=False) + "\n" for l in laws))
        open(refs_p, "w", encoding="utf-8").write(json.dumps(refs, ensure_ascii=False))
        open(jun_p, "w", encoding="utf-8").write(json.dumps(junyong, ensure_ascii=False))

        # 1. delegation_chains 비교
        t0 = time.perf_counter()
        py_chains = S.delegation_chains(laws, refs)
        t_ch_py = time.perf_counter() - t0

        t1 = time.perf_counter()
        rc1 = subprocess.run([bin_path, "chains", "--laws", laws_p, "--refs", refs_p, "--out", chains_p],
                             capture_output=True, text=True, encoding="utf-8")
        t_ch_rs = time.perf_counter() - t1
        if rc1.stderr:
            sys.stderr.write(rc1.stderr)
        if rc1.returncode != 0:
            print(f"chains failed: {rc1.returncode}")
            return 1
        rs_chains = json.load(open(chains_p, encoding="utf-8"))
        # 집합(dominators RPO)은 동일하지만 이웃 정렬 여부에 따라 키 순서는 다를 수 있으므로 키 정렬 비교도 허용
        if sorted(py_chains) != sorted(rs_chains):
            print(f"chains keys differ: {sorted(py_chains)} != {sorted(rs_chains)}")
            mism += 1
        else:
            for k in sorted(py_chains):
                d = first_diff(py_chains[k], rs_chains[k], f"$chains[{k}]")
                if d:
                    print(d); mism += 1; break

        # 2. propagate_junyong 비교
        orig, rec, seen_knp = record_knp(laws)
        if orig is not None:
            S._knp.analyze = rec
        t2 = time.perf_counter()
        py_moved = S.propagate_junyong(laws, junyong, py_out, py_chains)
        t_pr_py = time.perf_counter() - t2
        if orig is not None:
            S._knp.analyze = orig
            with open(knp_p, "w", encoding="utf-8") as kf:
                for v in seen_knp.values():
                    kf.write(json.dumps(v, ensure_ascii=False) + "\n")

        cmd = [bin_path, "propagate", "--laws", laws_p, "--junyong", jun_p, "--out", rs_out, "--chains", chains_p]
        if orig is not None:
            cmd += ["--knp", knp_p]
        t3 = time.perf_counter()
        rc2 = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8")
        t_pr_rs = time.perf_counter() - t3
        if rc2.stderr:
            sys.stderr.write(rc2.stderr)
        if rc2.returncode != 0:
            print(f"propagate failed: {rc2.returncode}")
            return 1

        # 샤드 바이트 비교 (orjson 환경은 완전 바이트 일치, 미설치 환경은 키 순서 + 축약 JSON 바이트 일치 검증)
        has_orjson = getattr(S, "_orjson", None) is not None
        py_sh = sorted(os.listdir(os.path.join(py_out, "shards")))
        rs_sh = sorted(os.listdir(os.path.join(rs_out, "shards")))
        if py_sh != rs_sh:
            print(f"shard file sets differ: py={py_sh} rs={rs_sh}")
            mism += 1
        for fn in sorted(set(py_sh) & set(rs_sh)):
            pb = open(os.path.join(py_out, "shards", fn), "rb").read()
            rb = open(os.path.join(rs_out, "shards", fn), "rb").read()
            pref = (existing_shards or {}).get(fn, b"")
            mism += compare_jsonl_outputs(pb, rb, f"shard/{fn}", has_orjson, prefix=pref, show=show)

        # junyong_audit.jsonl 비교
        py_au_p = os.path.join(py_out, "junyong_audit.jsonl")
        rs_au_p = os.path.join(rs_out, "junyong_audit.jsonl")
        if os.path.exists(py_au_p) != os.path.exists(rs_au_p):
            print(f"audit exists differs: py={os.path.exists(py_au_p)} rs={os.path.exists(rs_au_p)}")
            mism += 1
        elif os.path.exists(py_au_p):
            pb = open(py_au_p, "rb").read()
            rb = open(rs_au_p, "rb").read()
            mism += compare_jsonl_outputs(pb, rb, "junyong_audit.jsonl", has_orjson, show=show)

    print(
        f"laws={len(laws)} junyong={len(junyong)} moved={py_moved} "
        f"chains({t_ch_py:.3f}s vs {t_ch_rs:.3f}s) propagate({t_pr_py:.3f}s vs {t_pr_rs:.3f}s) mismatches={mism}"
    )
    return 1 if mism else 0


def run_xml_paths(paths, bin_path, show):
    import klawc, ksemcheck as S
    files = []
    for p in paths:
        if os.path.isdir(p):
            files += sorted(glob.glob(os.path.join(p, "**", "*.xml"), recursive=True))
        else:
            files.append(p)
    laws = [klawc.parse_law_xml(f) for f in files]
    refs, _deleg, junyong = klawc.resolve(laws)
    sem_by_id = {l["id"]: S.sem_law(l) for l in laws if not l.get("context")}
    return compare_case(laws, refs, junyong, sem_by_id, bin_path, show=show)


def run_self_test(bin_path, show):
    import ksemcheck as S
    def L(i, name, arts, kind="법률", context=False):
        d = {"id": i, "name": name, "kind": kind, "articles": arts}
        if context:
            d["context"] = True
        return d
    def A(code, text, title="", paras=()):
        return {"code": code, "title": title, "text": text, "deleted": False, "paras": list(paras)}
    def P(no, text=""):
        return {"no": no, "text": text, "items": [], "deleted": False}

    # 합성 1: 연쇄 치환("갑"->"을"->"병"), 중복 키 덮어쓰기, 정규식 메타문자("A-B", "(갑)"), 복합명사 보호("보고"->"신고" vs "보고서"), 순환 SCC(2-cycle + self-loop) 건너뛰기, 항 매칭, 기존 norm-XX.jsonl append
    l10 = L("10", "원법", [A(1000, "제1조 갑은 A-B 및 보고서를 보고하여야 한다."), A(2000, "제2조", paras=[P(1, "① 을은 신청하여야 한다."), P(2, "② 정은 신고하여야 한다.")])])
    l11 = L("11", "준용법 시행령", [A(2000, "제2조 제1조를 준용한다."), A(3000, "제3조 「원법」 제2조제1항을 준용한다.")], kind="대통령령")
    l12 = L("12", "순환가법", [A(1000, "제1조")])
    l13 = L("13", "순환나법", [A(1000, "제1조")])
    l14 = L("14", "문맥법", [A(1000, "제1조")], context=True)
    l15 = L("15", "자기순환법", [A(1000, "제1조 갑은 신고하여야 한다.")])

    laws = [l10, l11, l12, l13, l14, l15]
    refs = [{"src": "11", "dst": "10"}, {"src": "14", "dst": "10"}]
    sem_by_id = {
        "10": S.sem_law(l10),
        "11": S.sem_law(l11),
        "12": S.sem_law(l12),
        "13": S.sem_law(l13),
        "15": S.sem_law(l15),
    }
    jun = [
        {"src": "11", "src_art": 2000, "src_para": 0, "dst": "10", "dst_art": 1000, "dst_para": 0,
         "subs": [["갑", "무"], ["갑", "을"], ["을", "병"], ["A-B", "C/D"], ["보고", "신고"], ["", "무시"]]},
        {"src": "11", "src_art": 3000, "src_para": 2, "dst": "10", "dst_art": 2000, "dst_para": 1,
         "subs": [["을", "병"], ["신청", "청구"]]},
        # 12 <-> 13 2-cycle (둘 중 하나가 subs 없어도 SCC 에 묶임)
        {"src": "12", "src_art": 1000, "src_para": 0, "dst": "13", "dst_art": 1000, "dst_para": 0, "subs": [["갑", "정"]]},
        {"src": "13", "src_art": 1000, "src_para": 0, "dst": "12", "dst_art": 1000, "dst_para": 0, "subs": []},
        # 15 self-loop
        {"src": "15", "src_art": 1000, "src_para": 0, "dst": "15", "dst_art": 1000, "dst_para": 0, "subs": [["갑", "을"]]},
    ]
    existing = {"norm-00.jsonl": b'{"existing":true}\n'}
    rc1 = compare_case(laws, refs, jun, sem_by_id, bin_path, existing_shards=existing, show=show)

    sample_dirs = [
        p for p in (
            os.path.join(ROOT, "tests", "samples", "sample_ext"),
            os.path.join(ROOT, "tests", "samples", "sample_checks"),
        ) if os.path.isdir(p)
    ]
    rc2 = run_xml_paths(sample_dirs, bin_path, show) if sample_dirs else 0
    return 1 if (rc1 or rc2) else 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="*")
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--bin", default=default_bin())
    ap.add_argument("--show", type=int, default=10)
    a = ap.parse_args()

    if a.self_test:
        sys.exit(run_self_test(a.bin, a.show))
    if not a.paths:
        ap.error("--self-test 또는 XML 경로를 지정하세요")
    sys.exit(run_xml_paths(a.paths, a.bin, a.show))


if __name__ == "__main__":
    main()

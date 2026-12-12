#!/usr/bin/env python3
"""klaw-penalty 대조기: klawc.penalty_targets + emit_penalty_targets 를 파이썬과 Rust 로 견준다 (#180).

  python rust/klaw-penalty/compare.py --work 작업폴더 [--bin PATH]
  python rust/klaw-penalty/compare.py --self-test
"""
import argparse, json, os, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "ksem"))


def default_bin():
    exe = "klaw-penalty" + (".exe" if os.name == "nt" else "")
    for cand in (
        os.path.join(ROOT, "rust", "target", "release", exe),
        os.path.join(HERE, "target", "release", exe),
        os.path.join(ROOT, "rust", "target", "release", "klaw-penalty"),
        os.path.join(HERE, "target", "release", "klaw-penalty"),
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


def compare_dataset(laws, sem_dir, bin_path, jobs=2, show=10):
    import klawc
    t0 = time.perf_counter()
    py_rows, py_stats = klawc.penalty_targets(sem_dir, laws)
    with tempfile.TemporaryDirectory() as td:
        py_lean_out = os.path.join(td, "py_out")
        rs_lean_out = os.path.join(td, "rs_out")
        os.makedirs(py_lean_out, exist_ok=True)
        os.makedirs(rs_lean_out, exist_ok=True)
        # stale .lean 삭제 테스트용
        stale = os.path.join(rs_lean_out, "lean", "KLawC", "PenaltyTargets.lean")
        os.makedirs(os.path.dirname(stale), exist_ok=True)
        open(stale, "w", encoding="utf-8").write("-- stale\n")

        klawc.emit_penalty_targets(py_rows, py_lean_out, klawc.write_if_changed)
        t_py = time.perf_counter() - t0

        laws_path = os.path.join(td, "laws.jsonl")
        out_path = os.path.join(td, "rs_penalty.jsonl")
        stats_path = os.path.join(td, "rs_stats.json")
        with open(laws_path, "w", encoding="utf-8") as fh:
            for l in laws:
                fh.write(json.dumps(l, ensure_ascii=False) + "\n")

        t1 = time.perf_counter()
        proc = subprocess.run(
            [
                bin_path,
                "run",
                "--laws",
                laws_path,
                "--sem-dir",
                sem_dir,
                "--out",
                out_path,
                "--lean-out",
                rs_lean_out,
                "--stats",
                stats_path,
                "--jobs",
                str(jobs),
            ],
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        t_rs = time.perf_counter() - t1
        if proc.stderr:
            sys.stderr.write(proc.stderr)
        if proc.returncode != 0:
            print(f"rust failed (code={proc.returncode})")
            return 1

        rs_rows = [json.loads(l) for l in open(out_path, encoding="utf-8") if l.strip()]
        rs_stats = json.load(open(stats_path, encoding="utf-8"))

        mism = 0
        if len(py_rows) != len(rs_rows):
            print(f"row count mismatch: py={len(py_rows)} rs={len(rs_rows)}")
            mism += 1
        for i, (e, g) in enumerate(zip(py_rows, rs_rows)):
            d = first_diff(e, g, f"$[{i}]")
            if d is None and json.dumps(e, ensure_ascii=False) != json.dumps(g, ensure_ascii=False):
                d = f"$[{i}]: json.dumps bytes differ"
            if d:
                mism += 1
                if mism <= show:
                    print(d)
        ds = first_diff(py_stats, rs_stats, "$stats")
        if ds:
            mism += 1
            print(ds)

        py_lp = os.path.join(py_lean_out, "lean", "KLawC", "PenaltyTargets.lean")
        rs_lp = os.path.join(rs_lean_out, "lean", "KLawC", "PenaltyTargets.lean")
        py_has = os.path.exists(py_lp)
        rs_has = os.path.exists(rs_lp)
        if py_has != rs_has:
            print(f"lean existence differs: py={py_has} rs={rs_has}")
            mism += 1
        elif py_has:
            py_txt = open(py_lp, encoding="utf-8").read()
            rs_txt = open(rs_lp, encoding="utf-8").read()
            if py_txt != rs_txt:
                print("PenaltyTargets.lean contents differ")
                mism += 1

    print(f"laws={len(laws)} rows={len(py_rows)} stats={py_stats} py={t_py:.3f}s rs={t_rs:.3f}s mismatches={mism}")
    return 1 if mism else 0


def run_self_test(bin_path, jobs):
    def _sem(law, art, para, mod, refs=(), subj=None, conds=(), ok=True, item=0, text=None):
        return {
            "law": law, "art": art, "para": para, "item": item, "ok": ok,
            "refs": list(refs), "text": text if text is not None else f"{art}",
            "ir": [{"mod": mod, "subj": subj, "conds": list(conds)}],
            **({"mod": mod} if mod != "DEF" else {}),
        }

    with tempfile.TemporaryDirectory() as td:
        sem_dir = os.path.join(td, "sem")
        os.makedirs(sem_dir, exist_ok=True)
        laws = [
            {"id": "92", "name": "벌칙/-시험법-/"},
            {"id": "93", "name": "문맥법령", "context": True},
            {"id": 94, "name": "빈결과법"},
            {"id": "95", "name": "캐시없음법"},
        ]
        r92 = [
            _sem("92", 1000, 0, "DEF"),
            _sem("92", 2000, 0, "OBL"),
            _sem("92", 3000, 1, "DELEG"),
            _sem("92", 3000, 2, "DECL"),
            _sem("92", 6000, 0, "DEF", ok=False),
            _sem("92", 4000, 0, "PENALTY", ["제1조"], "⟦R0⟧를 위반한 자", text="가" * 200),
            _sem("92", 4000, 1, "PENALTY", ["제2조"], "⟦R0⟧를 위반한 자"),
            _sem("92", 4000, 2, "PENALTY", ["제3조제1항"], "⟦R0⟧의 규정을 위반한 자"),
            _sem("92", 4000, 3, "PENALTY", ["제3조"], "⟦R0⟧를 위반한 자"),
            _sem("92", 4000, 4, "SANCTION", ["제6조"], "⟦R0⟧를 위반한 자"),
            _sem("92", 4000, 5, "PENALTY", ["「갑법」제2조"], "⟦R0⟧를 위반한 자"),
            _sem("92", 5000, 1, "ENUM"),
            _sem("92", 5000, 2, "PENALTY", ["제1항", "제99조", "제88조"], None, conds=[["⟦R0⟧을 위반", False], "⟦R1⟧를 위반", "⟦R9⟧를 위반"]),
        ]
        with open(os.path.join(sem_dir, "92.jsonl"), "w", encoding="utf-8") as fh:
            fh.write(json.dumps({"_meta": True}) + "\n" + "\n".join(json.dumps(r, ensure_ascii=False) for r in r92) + "\n")
        with open(os.path.join(sem_dir, "94.jsonl"), "w", encoding="utf-8") as fh:
            fh.write(json.dumps({"_meta": True}) + "\n" + json.dumps(_sem(94, 1000, 0, "OBL"), ensure_ascii=False) + "\n")

        rc1 = compare_dataset(laws, sem_dir, bin_path, jobs)
        # 후보 0개일 때 기존 stale PenaltyTargets.lean 삭제도 확인
        rc2 = compare_dataset([{"id": 94, "name": "빈결과법"}], sem_dir, bin_path, jobs)
        return 1 if (rc1 or rc2) else 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--laws", default="")
    ap.add_argument("--sem-dir", default="")
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--bin", default=default_bin())
    ap.add_argument("--show", type=int, default=10)
    a = ap.parse_args()

    if a.self_test:
        sys.exit(run_self_test(a.bin, a.jobs))
    if not (a.laws and a.sem_dir):
        ap.error("--self-test 또는 (--laws + --sem-dir) 를 지정하세요")
    laws = [json.loads(l) for l in open(a.laws, encoding="utf-8") if l.strip()]
    sys.exit(compare_dataset(laws, a.sem_dir, a.bin, a.jobs, a.show))


if __name__ == "__main__":
    main()

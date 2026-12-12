"""C판 `_ksem_fast`와 Rust판(`ksem-fast-py`)을 나란히 올려 parse_eval·parse_dag 결과를 대조한다.

쓰는 법: python3 -I rust/ksem-fast-py/compare_eval.py <법령 XML 파일이나 폴더...> [--limit N] [--ir]
--ir 이면 ksem._C_FAST 를 Rust판으로 바꿔 analyze_text 결과(IR) 전체도 비교한다.
"""
import argparse, importlib.util, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(ROOT / "ksem"))
sys.path.insert(0, str(ROOT / "rust/ksem-earley"))
import ksem  # noqa: E402
from compare import collect, texts  # noqa: E402

SO = HERE / "target/release/lib_ksem_fast.so"


def load_rust():
    spec = importlib.util.spec_from_file_location("_ksem_fast", SO)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    rules_int = [(ksem._SYM_ID[l], tuple(ksem._SYM_ID[x] for x in r)) for l, r, _ in ksem.GRAMMAR]
    mod.init_grammar(len(ksem._ALL_SYMS), ksem._NONTERM_MASK, ksem._NULLABLE_MASK, rules_int,
                     ksem._RULE_REQ_MASK, ksem._SYM_ID["Elems"], ksem._SYM_ID["Args"])
    ops_tags = [ksem._sem_op_and_tag(s) for _, _, s in ksem.GRAMMAR]
    mod.init_sem(ksem.K, ksem._RULE_COST_RI, [o for o, _ in ops_tags], [t for _, t in ops_tags], ksem._RULE_SEM_FN)
    return mod


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="+")
    ap.add_argument("--limit", type=int, default=50)
    ap.add_argument("--ir", action="store_true")
    a = ap.parse_args()
    c = ksem._C_FAST
    r = load_rust()
    calls = collect(a.paths, a.limit)
    bad = 0
    for fn in ("parse_eval", "parse_dag"):
        nb = 0
        for lat, start in calls:
            want = getattr(c, fn)(list(lat), start)
            got = getattr(r, fn)(list(lat), start)
            if want != got:
                nb += 1
                if nb <= 3:
                    print(f"{fn} 불일치 ({len(lat)}어절):\n  c:    {str(want)[:300]}\n  rust: {str(got)[:300]}", file=sys.stderr)
        print(f"{fn}: 입력 {len(calls)}개, 불일치 {nb}")
        bad += nb
    if a.ir:
        ts = list(texts(a.paths, a.limit))
        def run_all():
            out = []
            for t in ts:
                try:
                    out.append(repr(ksem.analyze_text(t, article=True)))
                except Exception as e:  # 예외도 결과로 비교
                    out.append("EXC " + type(e).__name__)
            return out
        want = run_all()
        ksem._C_FAST = r
        try:
            got = run_all()
        finally:
            ksem._C_FAST = c
        nb = sum(1 for x, y in zip(want, got) if x != y)
        print(f"IR(analyze_text): 조문 {len(ts)}개, 불일치 {nb}")
        bad += nb
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()

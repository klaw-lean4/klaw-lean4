#!/usr/bin/env python3
"""klaw-fine 대조기: ksem/kfine.py check_fines 와 Rust klaw-fine 출력을 견준다 (#180).

  python rust/klaw-fine/compare.py tests/samples/sample tests/samples/sample_ext
  python rust/klaw-fine/compare.py --laws laws.jsonl [--bin PATH]
  python rust/klaw-fine/compare.py --self-test
"""
import argparse, copy, glob, json, os, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "ksem"))


def default_bin():
    exe = "klaw-fine" + (".exe" if os.name == "nt" else "")
    for cand in (
        os.path.join(ROOT, "rust", "target", "release", exe),
        os.path.join(HERE, "target", "release", exe),
        os.path.join(ROOT, "rust", "target", "release", "klaw-fine"),
        os.path.join(HERE, "target", "release", "klaw-fine"),
    ):
        if os.path.exists(cand):
            return cand
    return os.path.join(ROOT, "rust", "target", "release", exe)


def collect_xmls(paths, every=1):
    files = []
    for p in paths:
        if os.path.isdir(p):
            fs = sorted(glob.glob(os.path.join(p, "**", "*.xml"), recursive=True))
            files += fs[::every] if every > 1 else fs
        else:
            files.append(p)
    return files


def first_diff(a, b, path="$"):
    if isinstance(a, tuple):
        a = list(a)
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


def load_laws_from_xml(paths, ctx_paths, every):
    import klawc
    seen = set()
    laws = []
    for is_ctx, plist in ((False, paths), (True, ctx_paths)):
        for f in collect_xmls(plist, every):
            try:
                l = klawc.parse_law_xml(f, is_ctx=is_ctx)
            except Exception:
                continue
            if l and l.get("id") and l["id"] not in seen:
                seen.add(l["id"])
                laws.append(l)
    return laws


def synthetic_laws():
    """회귀 시험 + 경계 사례 합성 법령(문맥 skeleton fine_text, 조례 면탈·공공시설, 별표 near-line·단위만원·큰 정수)."""
    import klawc
    def L(i, name, arts, kind="", annexes=()):
        d = {"id": i, "name": name, "kind": kind, "articles": arts}
        if annexes:
            d["annexes"] = list(annexes)
        return d
    def A(code, text, paras=(), title="", deleted=False):
        return {"code": code, "title": title, "text": text, "deleted": deleted, "paras": list(paras)}
    def P(no, text="", items=(), deleted=False):
        return {"no": no, "text": text, "items": list(items), "deleted": deleted}
    def I(no, text, subs=()):
        return {"no": no, "text": text, "subs": [{"no": j + 1, "text": s} for j, s in enumerate(subs)]}

    gap_full = L("100", "갑법", [
        A(3000, "제3조(의무) 누구든지 상품권을 불법 환전하여서는 아니 된다."),
        A(9000, "제9조(과태료)", [
            P(1, "① 다음 각 호의 어느 하나에 해당하는 자에게는 2천만원 이하의 과태료를 부과한다.", [I(1, "1. 제3조를 위반한 자")]),
            P(2, "② 제5조를 위반한 자에게는 500만원 이하의 과태료를 부과한다."),
        ], title="과태료"),
    ], kind="법률")
    gap_skel = klawc.skeleton(copy.deepcopy(gap_full))

    good = L("200", "갑시 상품권 조례", [
        A(1000, "제1조(목적) 이 조례는 「갑법」에서 위임된 사항을 정한다.", title="목적"),
        A(10000, "제10조(과태료)", [
            P(1, "① 다음 각 호의 어느 하나에 해당하는 자에게는 2천만원 이하의 과태료를 부과한다.", [I(1, "1. 「갑법」 제3조를 위반한 자")]),
        ], title="과태료"),
        A(11000, "제11조(공공시설) 공공시설을 부정사용한 자에게는 50만원 이하의 과태료를 부과한다.", title="과태료"),
        A(12000, "제12조(사용료) ① 징수를 면한 자에 대하여는 면한 금액의 5배 이내의 과태료를, 공공시설을 부정사용한 자에 대하여는 50만원 이하의 과태료를 부과한다.", title="과태료"),
    ], kind="C0001")

    alias = L("210", "을도 소비자 조례", [
        A(1000, "제1조(목적) 소비자의 권익을 증진한다.", title="목적"),
        A(2000, '제2조(정의) 「갑법」(이하 "법"이라 한다)에서 정한 용어를 쓴다.', title="정의"),
        A(45000, "제45조(과태료)", [
            P(1, "① 2천만원 이하의 과태료에 처한다.", [I(1, "1. 법 제3조를 위반한 사람")]),
        ], title="과태료"),
    ], kind="C0001")

    parent_law = L("300", "큰수시험법", [
        A(1000, "제1조 ① 9007199254740993원 이하의 과태료를 부과한다."),
        A(2000, "제2조", [
            P(1, "① 500만원 이하의 과태료를 부과한다."),
            P(2, "② 300만원 이하의 과태료를 부과한다."),
        ]),
        A(3000, "제3조 신고하여야 한다."),
    ], kind="법률")

    decree = L("310", "큰수시험법 시행령", [
        A(1000, "제1조 법 제1조에 따라 과태료 999999999999999999999원을 부과한다."),
        A(2000, "제2조 법 제2조에 따른 과태료의 부과기준은 별표 7과 같다.", paras=[
            P(1, "① 삭제", deleted=True, items=[I(1, "1. 과태료 100만원")]),
            P(2, "② 목 포함 조항", items=[I(1, "1. 과태료 200만원", ["법 제2조제2항에 따름"])]),
        ]),
        A(3000, "제3조 삭제", deleted=True),
    ], kind="대통령령", annexes=[
        {
            "kind": 1,
            "code": 7000,
            "title": "과태료의 부과기준",
            "text": (
                "(단위: 만원)\n"
                "┃가. 신고 위반 │법 제2조제3항 │400만원 ┃\n"
                "┠────┼────┼────┨\n"
                "┃ 법 제3조를 위반 │법 제2조제1항 │ ┃\n"
                "┃ │ │600만원 ┃\n"
                "┠────┼────┼────┨\n"
                "┃나. 보고 위반 │법 제2조제2항 │ 100 ┃\n"
                "┃다. 칸줄바꿈 │법 제2조제2항 │1000만  ┃\n\n"
                "┃ │ │원      ┃\n"
            ),
        }
    ])
    rule6 = L("320", "갑시 상품권 조례 시행규칙", [
        A(1000, "제1조(과태료) ① 공공시설을 부정사용한 자에게는 70만원 이하의 과태료를 부과한다. 과태료 별표 1과 같다."),
        A(2000, "제2조(일반) ② ٥٠٠만원 이하의 과태료를 부과한다."),
    ], kind="C0002", annexes=[
        {
            "kind": 1,
            "code": 1000,
            "title": "기준",
            "text": "1회 위반: 80만원",
        }
    ])
    return [gap_skel, good, alias, parent_law, decree, rule6]


def compare_laws(laws, bin_path, jobs, show=10):
    import kfine, klawc, ksemcheck
    t0 = time.perf_counter()
    py_rows = kfine.check_fines(laws, ksemcheck.level_of, klawc.units)
    t_py = time.perf_counter() - t0

    with tempfile.TemporaryDirectory() as td:
        laws_path = os.path.join(td, "laws.jsonl")
        out_path = os.path.join(td, "rs_fines.jsonl")
        with open(laws_path, "w", encoding="utf-8") as fh:
            for l in laws:
                fh.write(json.dumps(l, ensure_ascii=False) + "\n")
        t1 = time.perf_counter()
        proc = subprocess.run(
            [bin_path, "run", "--laws", laws_path, "--out", out_path, "--jobs", str(jobs)],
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
        rs_raw = open(out_path, encoding="utf-8").read().splitlines()

    rs_rows = [json.loads(line) for line in rs_raw]
    mism = 0
    if len(py_rows) != len(rs_rows):
        print(f"count mismatch: py={len(py_rows)} rs={len(rs_rows)}")
        mism += 1
    for idx, (e, g) in enumerate(zip(py_rows, rs_rows)):
        d = first_diff(e, g, f"$[{idx}]")
        if d is None and json.dumps(e, ensure_ascii=False) != json.dumps(g, ensure_ascii=False):
            d = f"$[{idx}]: json.dumps bytes differ"
        if d:
            mism += 1
            if mism <= show:
                print(d)
    print(f"laws={len(laws)} fines={len(py_rows)} py={t_py:.3f}s rs={t_rs:.3f}s mismatches={mism}")
    return 1 if mism else 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="*")
    ap.add_argument("--context", nargs="*", default=[])
    ap.add_argument("--laws", default="", help="laws.jsonl 직접 입력")
    ap.add_argument("--self-test", action="store_true", help="tests/samples 전체 + 합성 회귀 입력 대조")
    ap.add_argument("--every", type=int, default=1)
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--bin", default=default_bin())
    ap.add_argument("--show", type=int, default=10)
    a = ap.parse_args()

    if a.self_test:
        samples = [
            os.path.join(ROOT, "tests", "samples", name)
            for name in ("sample", "sample_ext", "sample_checks", "equiv", "sample_admrul", "sample_tax")
            if os.path.isdir(os.path.join(ROOT, "tests", "samples", name))
        ]
        rc1 = compare_laws(load_laws_from_xml(samples, [], 1), a.bin, a.jobs, a.show)
        rc2 = compare_laws(synthetic_laws(), a.bin, a.jobs, a.show)
        sys.exit(1 if (rc1 or rc2) else 0)

    if a.laws:
        laws = [json.loads(line) for line in open(a.laws, encoding="utf-8") if line.strip()]
    elif a.paths:
        laws = load_laws_from_xml(a.paths, a.context, a.every)
    else:
        ap.error("paths, --laws, 또는 --self-test 중 하나를 지정하세요")
    sys.exit(compare_laws(laws, a.bin, a.jobs, a.show))


if __name__ == "__main__":
    main()

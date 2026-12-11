#!/usr/bin/env python3
"""파이썬 ksem(analyze_text / analyze_item / clean)과 Rust ksem-front 를 문장 단위로 견준다.

python3 rust/ksem-front/compare.py [--sentences] [--every N] [--limit N] [--jobs N] [--bin PATH] [--keep DIR] 경로...
  --sentences : tests/sentences.txt 의 줄마다 analyze_text·analyze_item·clean 을 넣는다
  경로        : XML 파일이나 디렉터리(그 아래 *.xml 을 이름순으로, --every N 이면 N개마다 하나, --limit 이면 앞의 N개)
XML 은 klawc.parse_law_xml 로 읽고 ksemcheck.sem_law 와 같은 순서로 조·항·호·목 본문을 꺼낸다.
요청마다 디코드한 값과 json.dumps(ensure_ascii=False) 바이트(키 순서까지)를 모두 견준다.
불일치가 있으면 종료 코드 1. 첫 불일치 몇 개는 JSON 경로와 함께 보인다.
"""
import argparse, glob, json, os, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "ksem"))
import klawc  # noqa: E402
import ksem  # noqa: E402
import karith  # noqa: E402


def default_bin():
    exe = "ksem-front" + (".exe" if os.name == "nt" else "")
    for cand in (
        os.path.join(ROOT, "rust", "target", "release", exe),
        os.path.join(HERE, "target", "release", exe),
        os.path.join(ROOT, "rust", "target", "release", "ksem-front"),
        os.path.join(HERE, "target", "release", "ksem-front"),
    ):
        if os.path.exists(cand):
            return cand
    return os.path.join(ROOT, "rust", "target", "release", exe)


def first_diff(a, b, path="$"):
    if isinstance(a, tuple):
        a = list(a)
    if type(a) is not type(b):
        return path, f"type {type(a).__name__} != {type(b).__name__}: {a!r:.200} / {b!r:.200}"
    if isinstance(a, dict):
        ka, kb = list(a), list(b)
        for k in ka:
            if k not in b:
                return f"{path}.{k}", "missing in rust"
        for k in kb:
            if k not in a:
                return f"{path}.{k}", "extra in rust"
        for k in ka:
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        if ka != kb:
            return path, f"key order {ka} != {kb}"
        return None
    if isinstance(a, list):
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        if len(a) != len(b):
            return path, f"len {len(a)} != {len(b)}"
        return None
    if a != b:
        return path, f"{a!r:.300} != {b!r:.300}"
    return None


def units(law):
    """ksemcheck.sem_law 와 같은 순서·조건의 요청들."""
    for art in law["articles"]:
        if art.get("deleted") or art.get("future"):
            continue
        yield {"op": "clean", "text": art["text"], "article": True}
        if ksem.clean(art["text"], article=True):
            yield {"op": "text", "text": art["text"], "article": True}
            yield {"op": "karith", "text": ksem.clean(art["text"], article=True)}
        for para in art["paras"]:
            if para.get("deleted"):
                continue
            if para["text"]:
                yield {"op": "text", "text": para["text"], "article": False}
                yield {"op": "karith", "text": ksem.clean(para["text"])}
            for it in para["items"]:
                yield {"op": "clean", "text": it["text"], "article": False}
                t = ksem.clean(it["text"])
                if t and t != "삭제":
                    yield {"op": "item", "text": it["text"]}
                for sub in it.get("subs", []):
                    t = ksem.clean(sub["text"])
                    if t and t != "삭제":
                        yield {"op": "item", "text": sub["text"]}


# karith.py 의 자체 시험 글과 상자 계산식 (--sentences 와 함께 넣는다)
KARITH_CASES = [
    "(A － B + C) × D - E", "총급여액 - 3천 300만원", "사업연도 월수 ÷ 12", "5천760만원을 초과하는 초과배당금액 × 100분의 24",
    "1- 25 × 경과된 과세기간의 수", "A×B", "A + (B", "총급여 │ │ 7천만원 - 2천100만원", "A", "A × B × 1 12", "A B-C-D",
    "┌─┐ │세액 = A × B │ │ ───── │ │ C │ └─┘", "{[A-(A×B)-(A×C)]-D} × E", "[{A － (B ＋ C)} × 100분의 10]",
    "┌──┐\n│세액 = A × B │\n│A: 수량 │\n└──┘", "┌──┐ │세액 = A × B │ └──┘", "[(A + B - C) × D] - E",
    "제1조제2항제4호바목의 세액 - 같은 호 마│ │목의 세액", "이익 × 지배주주등의 │ │주식보유비율", "B ＋ C", "제1항은 제외한다",
    "2024. 1. 1.", "이하 \"법\"이라 한다",
    "┌────┐\n│한도금액 = (A － B + C) × D - E │\n│ │\n│A: 상속재산의 가액 │\n│B: 수유자가 받은 재산의 가액 │\n"
    "│C: 재산가액 │\n│D: 법정상속분(공동상속인 중 상속을 포기한 사람이 │\n│있는 경우를 말한다) │\n│E: 증여세 과세표준 │\n└────┘",
    "┌─┐ │세액 = A × B ÷ C │ │A: 대상세액 │ ├─┤ │비고: B는 다음 계산식에 따른다. │ │B = D × (E - F) │ │D: 소득 │ └─┘",
    "┌─┐ │A = B × C │ │ ┌─┐ │ │ │x│ └─┘", "┌──┬──┐\n│과세표준│세율│\n└──┴──┘",
    "그 대가로 받은 금액에 110분의 100을 곱한 금액을 공급가액으로 한다", "공제액을 합친 금액과 5억원 중 큰 금액으로 공제받을 수 있다",
    "순금융재산의 가액의 100분의 20 또는 2천만원 중 큰 금액", "제1호의 금액을 12로 나눈 금액에 근속연수를 곱한 금액",
    "발행주식총수의 100분의 10을 초과하여 보유", "A × 0분의 1", "금액에 0분의 1을 곱한 금액", "(A + B]", "[A + (B × C)]",
    "A에 2를 곱한 금액과 B에 3을 곱한 금액, 다시 A에 2를 곱한 금액",
    "┌──────┐\n│ X = A × B │\n│ Y = A + B │\n│ A: 갑 │\n└──────┘",
    "세액은 (과세표준 × 100분의 10 － 공제액)으로 한다.", "한도액은 (A + B) × 2로 하고, 그 금액은 (한도액(A + B) × C)로 한다.",
    "<p>제1조(목적)</p> 이 법은 <img src='a.png'></img>(이 상품은 예시) 에 따른다.", "<style>p{x:1}</style>본문은 <o:p></o:p>같다.",
    "<삭 제 2019. 1. 1.>", "[본조신설 2020. 1. 1.] 이 법은 공포한 날부터 시행한다.", "① 1. 가. 장관은 할 수 있다.",
    "과태료는 1천만원 이하로 하고, 3억2천5백만원을 넘을 수 없으며, 1억7,406만원 이상인 경우에는 100분의 50으로 한다.",
    "세율은 24퍼센트로 하고, 1,000분의 1.5를 곱한 금액으로 한다.",
]


def py_handle(req):
    op = req["op"]
    if op == "text":
        v = {"out": ksem.analyze_text(req["text"], article=req.get("article", False))}
    elif op == "item":
        ok, r = ksem.analyze_item(req["text"])
        v = {"ok": ok, "res": r}
    elif op == "karith":
        t = req["text"]
        v = {"is_arith": karith.is_arith(t), "parse_expr": list(karith.parse_expr(t)), "phrases": karith.phrases(t),
             "formulas": karith.formulas(t), "has_table": karith.has_table(t)}
    else:
        v = {"out": ksem.clean(req["text"], req.get("article", False))}
    return json.dumps(v, ensure_ascii=False)


def collect(paths, every, limit):
    files = []
    for p in paths:
        if os.path.isdir(p):
            fs = sorted(glob.glob(os.path.join(p, "**", "*.xml"), recursive=True))
            fs = fs[::every] if every > 1 else fs
            files += fs[:limit] if limit else fs
        else:
            files.append(p)
    return files


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="*")
    ap.add_argument("--sentences", action="store_true")
    ap.add_argument("--every", type=int, default=1)
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--jobs", type=int, default=1)
    ap.add_argument("--bin", default=default_bin())
    ap.add_argument("--keep", help="요청·기대값 JSONL 을 남길 디렉터리")
    ap.add_argument("--show", type=int, default=5)
    a = ap.parse_args()
    reqs, exp = [], []
    if a.sentences:
        for line in open(os.path.join(ROOT, "tests", "sentences.txt"), encoding="utf-8"):
            line = line.rstrip("\n")
            if not line:
                continue
            for r in ({"op": "text", "text": line, "article": False}, {"op": "item", "text": line},
                      {"op": "clean", "text": line, "article": True}):
                reqs.append(r)
    if a.sentences:
        for t in KARITH_CASES:
            for r in ({"op": "karith", "text": t}, {"op": "text", "text": t, "article": False}, {"op": "item", "text": t}):
                reqs.append(r)
    nfile = 0
    for f in collect(a.paths, a.every, a.limit):
        try:
            law = klawc.parse_law_xml(f)
        except Exception:
            continue
        if not law:
            continue
        nfile += 1
        reqs.extend(units(law))
    t0 = time.time()
    exp = [py_handle(r) for r in reqs]
    tpy = time.time() - t0
    d = a.keep or tempfile.mkdtemp(prefix="ksem-front-")
    os.makedirs(d, exist_ok=True)
    rin = os.path.join(d, "req.jsonl")
    with open(rin, "w", encoding="utf-8", newline="\n") as fh:
        for r in reqs:
            fh.write(json.dumps(r, ensure_ascii=False) + "\n")
    with open(os.path.join(d, "py.jsonl"), "w", encoding="utf-8", newline="\n") as fh:
        for e in exp:
            fh.write(e + "\n")
    t0 = time.time()
    with open(rin, "rb") as fi:
        out = subprocess.run([a.bin, "run", "--jobs", str(a.jobs)], stdin=fi, capture_output=True, check=True).stdout
    trs = time.time() - t0
    got = out.decode("utf-8").split("\n")[:-1]
    assert len(got) == len(reqs), (len(got), len(reqs))
    bad = 0
    by_op = {}
    for r, e, g in zip(reqs, exp, got):
        c = by_op.setdefault(r["op"], [0, 0])
        c[0] += 1
        if e == g:
            continue
        bad += 1
        c[1] += 1
        if bad <= a.show:
            ev, gv = json.loads(e), json.loads(g)
            dd = first_diff(ev, gv) or ("$", "bytes differ only (key order / formatting)")
            print(f"MISMATCH op={r['op']} {dd[0]}: {dd[1]}\n  text={r['text'][:200]!r}")
    print(f"files={nfile} " + " ".join(f"{k}={v[0]}/{v[1]}" for k, v in sorted(by_op.items())))
    print(f"python {tpy:.1f}s rust {trs:.1f}s (jobs {a.jobs})")
    print(f"cases={len(reqs)} mismatches={bad}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()

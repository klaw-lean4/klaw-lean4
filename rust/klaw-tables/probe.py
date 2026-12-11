#!/usr/bin/env python3
"""함수 단위 대조: 합성 문자열(함정 글자 섞음)과 실제 말뭉치 조각으로 ktax·kmirror·kequiv 함수를 Rust probe 와 견준다.

쓰임: python3 probe.py [--laws LAWS.jsonl] [--n 20000] [--seed 1]
cases=N mismatches=M 을 찍고, 어긋나면 1 로 끝난다.
"""
import argparse, json, os, random, re, subprocess, sys
from fractions import Fraction

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "..", "ksem"))
import klawc, ktax, kmirror, kequiv  # noqa: E402

def default_bin():
    exe = "klaw-tables" + (".exe" if os.name == "nt" else "")
    root = os.path.abspath(os.path.join(HERE, "..", ".."))
    for cand in (
        os.path.join(root, "rust", "target", "release", exe),
        os.path.join(HERE, "target", "release", exe),
        os.path.join(root, "rust", "target", "release", "klaw-tables"),
        os.path.join(HERE, "target", "release", "klaw-tables"),
    ):
        if os.path.exists(cand):
            return cand
    return os.path.join(root, "rust", "target", "release", exe)


BIN = default_bin()
VE = "ValueError"

TOK = ["1", "2", "0", "5", "12", "1,000", "60,000", "1.5", "0.5", "3.", ".5", "１", "٣", "²", "①", ",", ".", " ", "  ", "\x1c", "　",
       "\xa0", " ", "조", "억", "천", "백", "십", "만", "원", "원 ", "이하", "초과", "이상", "미만", "이 하", "초 과", "분의", "분 의", "퍼센트", "%",
       "％", "x", " x ", "×", "Ｘ", "÷", "/", " / ", "(", ")", "[", "]", "-", "+", "＋", "－", "a", "_", "금액", "과세표준", "초과배당금액", "을", "를",
       "초과하는", "초과액", "초과분", "의", "명", "년", "2024년", "한도", "상한", "기준", "요건", "초과할 수 없", "중 큰", "중 적은", "이내의 금액",
       "을 초과하는 경우에는 그 초과하는 금액은 없는 것으로", "「소득세법」 제59조의2제3항제1호", "「조세특례제한법」", "제12조", "가", "\n", "<개정>", "~",
       "∼", "100분의 10", "1천만원", "1억7,406만원", "5천만원을 초과하는 금액의 ", "＋6천만원 초과금액의 1,000분의 1.5", "(과세표준 - 1,400만원) × 15%"]


def rnd(r, k=None):
    return "".join(r.choice(TOK) for _ in range(k or r.randint(1, 12)))


def safe(f, *a):
    try:
        return f(*a)
    except ValueError:
        return VE


def py_one(f, a):
    if f == "krw":
        return safe(ktax.krw, a[0])
    if f == "norm_formula":
        return ktax.norm_formula(a[0])
    if f == "parse_range":
        return safe(ktax.parse_range, a[0])
    if f == "parse_formula":
        r = safe(ktax.parse_formula, a[0], a[1], a[2])
        return r if r == VE else (list(r[0]) if r[0] is not None else r[1])
    if f == "read_table":
        t = safe(ktax.read_table, a[0])
        if t in (None, VE):
            return t
        faults = [[x["kind"], x["row"], x["msg"]] for x in ktax.check(t)] if t["rows"] and not t["failed"] else []
        return {"header": t["header"], "rows": t["rows"], "failed": [[x["row"], x["reason"], x["text"]] for x in t["failed"]], "faults": faults}
    if f == "lead":
        return ktax.lead(a[0])
    if f == "boxes":
        return [b for _, b in ktax.boxes(a[0])]
    if f == "extract":
        r = safe(kmirror.extract_numbers, "L", 1, 0, 0, 0, a[0])
        return r if r == VE else [[x["unit"], [x["val"].numerator, x["val"].denominator], x["role"], x["text"], x["ordinal"], x["role_count"]] for x in r]
    if f == "title_key":
        return kmirror.title_key(a[0])
    if f == "context_key":
        return kmirror._context_key(a[0])
    if f == "fmt_tax":
        return ktax.fmt(Fraction(int(a[0]), int(a[1])))
    if f == "fmt_g":
        return kmirror.fmt("rate", Fraction(int(a[0]), int(a[1])))[:-1]
    if f == "normalize_form":
        return kequiv.normalize_form(a[0])
    raise KeyError(f)


def cases(r, n, laws):
    out = []
    for _ in range(n):
        t = rnd(r)
        out += [("krw", [t]), ("norm_formula", [t]), ("parse_range", [t]), ("parse_formula", [t, r.choice(["", t, "총연금액"]), r.choice([0, 7])]),
                ("extract", [rnd(r, 20)]), ("lead", [t]), ("title_key", [t]), ("context_key", [t]), ("normalize_form", [t])]
        rows = []
        for _ in range(r.randint(1, 6)):
            rows.append("│" + "│".join(rnd(r, r.randint(0, 4)) for _ in range(r.randint(1, 3))) + "│")
            if r.random() < 0.3:
                rows.append(r.choice(["├──┼──┤", "", "│ │ │"]))
        box = "┌──┬──┐\n" + "\n".join(rows) + "\n└──┴──┘"
        out += [("read_table", [box]), ("boxes", [rnd(r, 3) + box + rnd(r, 3) + "┌" + rnd(r, 2)])]
        d = r.choice([1, 2, 3, 7, 8, 10, 100, 1000, 3 ** 20, 10 ** 17 + 3])
        num = r.randint(0, 10 ** r.randint(1, 25))
        out += [("fmt_tax", [str(num), str(d)]), ("fmt_g", [str(num), str(d)]), ("fmt_g", [str(r.randint(1, 9)), str(10 ** r.randint(0, 12))])]
    # 실제 말뭉치 조각: 단위 본문 전체(숫자 IR), 상자 그림 표, 표 칸
    for l in laws:
        for art, para, item, text in klawc.units(l):
            if r.random() < 0.05 or "┌" in text:
                out.append(("extract", [text]))
            for _, b in ktax.boxes(text):
                out.append(("read_table", [b]))
                for line in b.split("\n"):
                    for c in line.strip().strip("│").split("│"):
                        c = c.strip()
                        if c and r.random() < 0.3:
                            out += [("parse_range", [c]), ("parse_formula", [c, "", 0]), ("norm_formula", [c])]
        for a in l["articles"]:
            out.append(("title_key", [a["title"] or ""]))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--laws")
    ap.add_argument("--n", type=int, default=20000)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--bin", default=BIN)
    a = ap.parse_args()
    laws = [json.loads(l) for l in open(a.laws, encoding="utf-8")] if a.laws else []
    laws = [l for l in laws if not l.get("context")]
    cs = cases(random.Random(a.seed), a.n, laws)
    inp = "".join(json.dumps({"f": f, "a": x}, ensure_ascii=False) + "\n" for f, x in cs)
    rs = subprocess.run([a.bin, "probe"], input=inp.encode(), stdout=subprocess.PIPE, check=True).stdout.decode().split("\n")
    mism, shown = 0, {}
    for (f, x), line in zip(cs, rs):
        want = json.dumps(py_one(f, x), ensure_ascii=False)
        if want != line:
            mism += 1
            shown[f] = shown.get(f, 0) + 1
            if shown[f] <= 3:
                print(f"  {f}{x!r:.300}\n    py {want:.300}\n    rs {line:.300}")
    print(f"cases={len(cs)} mismatches={mism}" + (f" {shown}" if shown else ""))
    sys.exit(1 if mism else 0)


if __name__ == "__main__":
    main()

"""누진 구간표 검사 (결정적, LLM 없음).

세율표·공제표·지급률표처럼 "과세표준 구간 → 기본액 + 초과분 × 비율" 로 된 상자 그림 표를 읽어
행마다 (하한, 상한, 기본액, 기준액, 비율) 을 뽑고, 두 가지를 Lean 커널로 확인한다.

  1. 이웃한 행의 구간이 이어진다: 앞 행의 상한 = 뒷 행의 하한 (끊기거나 겹치면 bracketGap)
  2. 경계에서 두 행이 같은 값을 준다: 앞 행 식(경계) = 뒷 행 식(경계) (어긋나면 bracketJump)

누진표의 기본액은 앞 구간까지의 누적액이라 정상이면 2 가 성립한다. 성립하지 않는 경계는
"구간 경계 X원에서 앞 행 식은 P원, 뒷 행 식은 Q원을 준다" 는 사실만 적는다.
식을 읽지 못한 행은 버리지 않고 형식화 실패(reason)로 센다.
"""
import json
import os
import re
from fractions import Fraction

BIG = (("조", 10**12), ("억", 10**8), ("만", 10**4))
SMALL = {"천": 1000, "백": 100, "십": 10}


def _small(t):
    v, num = Fraction(0), ""
    for ch in t:
        if ch.isdigit() or ch == ".":
            num += ch
        elif ch in SMALL:
            v += (Fraction(num) if num else 1) * SMALL[ch]
            num = ""
        else:
            raise ValueError(t)
    return v + (Fraction(num) if num else 0)


def krw(s):
    """한국어 금액 → 원(정수). '3억2천5백만' → 325000000, '1천 500만' → 15000000, '60,000' → 60000,
    '71만5천' → 715000, '1억7,406만' → 174060000."""
    s = re.sub(r"[\s,]", "", s)
    total = Fraction(0)
    for unit, mul in BIG:
        if unit in s:
            head, s = s.split(unit, 1)
            total += (_small(head) if head else 1) * mul
    if s:
        total += _small(s)
    if total.denominator != 1:
        raise ValueError(s)
    return int(total)


NUMK = r"\d[\d,.]*\s?(?:[조억천백십만]\s?(?:\d[\d,.]*\s?)?)*"
MONEY = re.compile(r"(?<![\d,.])(" + NUMK + r")원")
BOUND = re.compile(r"(?<![\d,.])(" + NUMK + r")원\s*(이하|초과|이상|미만)")
RATE = re.compile(r"(?<![\d,.])(\d[\d,]*\s*[천만]?)\s*분\s*의\s*(\d+(?:\.\d+)?)|(?<![\d,.])(\d+(?:\.\d+)?)\s*퍼센트")
THRESH = re.compile(r"(?<![\d,.])(" + NUMK + r")원\s*(?:을|를)?\s*초과\s*(?:하는\s*)?금액\s*의")
BASE = re.compile(r"^\s*\(?\s*(" + NUMK + r")원\s*\+")


def rate(m):
    """RATE 일치 → (분자, 분모) 정수. '1,000분의 1.5' → (15, 10000), '24퍼센트' → (24, 100)."""
    if m.group(3):
        r = Fraction(m.group(3)) / 100
    else:
        r = Fraction(m.group(2)) / krw(m.group(1))
    return r.numerator, r.denominator


def parse_range(cell):
    """'1,400만원 초과 5,000만원 이하' → {'lo','lo_kind','hi','hi_kind'} (없으면 None)."""
    bs = BOUND.findall(cell)
    if not bs or len(bs) > 2:
        return None
    out = {"lo": 0, "lo_kind": "", "hi": None, "hi_kind": ""}
    for amt, kind in bs:
        v = krw(amt)
        if kind in ("초과", "이상"):
            if out["lo_kind"]:
                return None
            out["lo"], out["lo_kind"] = v, kind
        else:
            if out["hi_kind"]:
                return None
            out["hi"], out["hi_kind"] = v, kind
    rest = BOUND.sub("", cell).strip()
    if rest and not re.fullmatch(r"[\s\-~∼～]*", rest):
        return None
    return out


def parse_formula(cell, header, lo):
    """세율 칸 → (base, thr, num, den) 또는 (None, 이유)."""
    t = cell.replace("＋", "+").replace("－", "-").replace("×", "x")
    t = re.sub(r"\s+", " ", t).strip()
    rates = list(RATE.finditer(t))
    if len(rates) > 1:
        return None, "rate>1"
    th = THRESH.search(t)
    bm = BASE.search(t)
    moneys = [m for m in MONEY.finditer(t)]
    if not rates and not th and len(moneys) == 1 and re.fullmatch(NUMK + r"원", t):
        return (krw(moneys[0].group(1)), lo, 0, 1), None  # 정액
    used = {m.span(1) for m in (th, bm) if m}
    if any(m.span(1) not in used for m in moneys):
        return None, "unusedAmount"
    if re.search(r"\b(?:x|÷|/)\b|중\s*(?:큰|적은)", t):
        return None, "operator"
    base = krw(bm.group(1)) if bm else 0
    if rates:
        num, den = rate(rates[0])
        if th:
            return (base, krw(th.group(1)), num, den), None
        if bm:
            return None, "baseWithoutThreshold"
        return (0, 0, num, den), None  # 금액 전체에 비율
    if th:
        return None, "thresholdWithoutRate"
    if header and re.sub(r"\s", "", t) == re.sub(r"\s", "", header):
        return (0, 0, 1, 1), None  # 금액 그대로 (예: 총연금액)
    return None, "noRate"


def boxes(text):
    """본문 안의 상자 그림 표 (┌ … ┘)."""
    for m in re.finditer(r"┌[^┘]*┘", text):
        yield m.start(), m.group(0)


def _closed(cell):
    return any(k in ("이하", "미만") for _, k in BOUND.findall(cell))


def _opens(cell):
    return any(k in ("초과", "이상") for _, k in BOUND.findall(cell))


def rows_of(box):
    """상자 → 칸 목록의 행들. ├ 줄과 빈 줄로 묶음을 나누고, 묶음 안에서는 구간 칸이 닫힌(이하·미만) 뒤
    구간 칸이 있는 줄, 또는 하한(초과·이상)이 두 번째로 나오는 줄에서 새 행을 시작한다.
    구간 칸이 빈 줄은 앞 행의 이어짐(긴 식이 줄바꿈된 것)이다."""
    groups, cur = [], []
    for l in box.split("\n"):
        s = l.strip()
        if s.startswith(("├", "└", "┌")):
            if cur:
                groups.append(cur)
            cur = []
            continue
        if not s.startswith("│"):
            continue
        cells = [c.strip() for c in s.strip("│").split("│")]
        if not any(cells):
            if cur:
                groups.append(cur)
            cur = []
            continue
        if cur and len(cells) >= 2 and cells[-2]:
            acc = " ".join(c[-2] for c in cur if len(c) >= 2)
            if _closed(acc) or (_opens(acc) and _opens(cells[-2])):
                groups.append(cur)
                cur = []
        cur.append(cells)
    if cur:
        groups.append(cur)
    out = []
    for g in groups:
        n = max(len(c) for c in g)
        out.append([re.sub(r"\s+", " ", " ".join(c[i] for c in g if i < len(c))).strip() for i in range(n)])
    return out


def read_table(box):
    """상자 하나 → 구간표 dict 또는 None (구간표가 아님). 행을 못 읽으면 failed 에 이유를 남긴다."""
    rs = rows_of(box)
    if not rs or min(len(r) for r in rs) < 2:
        return None
    head, data = [], []
    for r in rs:
        rg = parse_range(r[-2]) if r[-2] else None
        if rg is None and not data:
            head.append(r)
            continue
        data.append((r, rg))
    if len(data) < 2 or not any(THRESH.search(r[-1].replace("＋", "+")) for r, _ in data):
        return None
    header = " ".join(h[-2] for h in head).strip("<> ")
    rows, failed = [], []
    for k, (r, rg) in enumerate(data):
        if rg is None:
            failed.append({"row": k, "reason": "range", "text": r[-2]})
            continue
        f, why = parse_formula(r[-1], header, rg["lo"])
        if f is None:
            failed.append({"row": k, "reason": why, "text": r[-1]})
            continue
        base, thr, num, den = f
        rows.append({**rg, "base": base, "thr": thr, "num": num, "den": den, "range_text": r[-2], "formula_text": r[-1]})
    return {"header": header, "rows": rows, "failed": failed}


def scaled(r, x):
    return r["base"] * r["den"] + max(x - r["thr"], 0) * r["num"]


def value(r, x):
    return Fraction(scaled(r, x), r["den"])


def check(tab):
    """이웃한 행 쌍마다 이어짐·경계값 일치. 결과는 tab['faults'] (Lean 과 같은 판정식)."""
    faults = []
    rows = tab["rows"]
    for k in range(len(rows) - 1):
        a, c = rows[k], rows[k + 1]
        if a["hi"] != c["lo"]:
            faults.append({"kind": "bracketGap", "row": k,
                           "msg": f"{k + 1}행 상한 {a['hi']}원과 {k + 2}행 하한 {c['lo']}원이 다르다"})
            continue
        b = c["lo"]
        if scaled(a, b) * c["den"] != scaled(c, b) * a["den"]:
            faults.append({"kind": "bracketJump", "row": k, "at": b, "left": str(value(a, b)), "right": str(value(c, b)),
                           "msg": f"경계 {b:,}원에서 {k + 1}행 식은 {fmt(value(a, b))}원, {k + 2}행 식은 {fmt(value(c, b))}원을 준다"})
    wf = [k for k, r in enumerate(rows) if not (r["den"] > 0 and r["thr"] <= r["lo"] and (r["hi"] is None or r["lo"] < r["hi"]))]
    for k in wf:
        faults.append({"kind": "bracketRowShape", "row": k, "msg": f"{k + 1}행: 기준액 ≤ 하한 < 상한 이 아니다"})
    tab["faults"] = faults
    return faults


def fmt(q):
    return f"{int(q):,}" if q.denominator == 1 else f"{float(q):,.2f}"


GRADE = {"bracketGap": "A", "bracketJump": "M", "bracketRowShape": "M"}


def lead(text):
    """표가 든 단위의 첫 문장 앞부분 (문서 주석용)."""
    t = re.sub(r"<[^>]*>|┌.*", "", text, flags=re.S)
    t = re.sub(r"^\s*(?:[①-㊿]|\d+\.|[가-하]\.)\s*", "", re.sub(r"\s+", " ", t))
    return t[:90].strip()


def scan(laws):
    """법령들 → 구간표 목록. 문맥 전용 법령은 건너뛴다."""
    import klawc
    out = []
    for l in laws:
        if l.get("context"):
            continue
        for art, para, item, text in klawc.units(l):
            if "┌" not in text:
                continue
            for k, (pos, box) in enumerate(boxes(text)):
                tab = read_table(box)
                if tab is None:
                    continue
                tab.update({"law": l["id"], "law_name": l["name"], "art": art, "para": para, "item": item, "box": k,
                            "lead": lead(text)})
                if tab["rows"] and not tab["failed"]:
                    check(tab)
                    for f in tab["faults"]:
                        f["grade"] = GRADE[f["kind"]]
                else:
                    tab["faults"] = []
                out.append(tab)
    return out


def lean_row(r):
    hi = f"some {r['hi']}" if r["hi"] is not None else "none"
    return f"⟨{r['lo']}, {hi}, {r['base']}, {r['thr']}, {r['num']}, {r['den']}⟩"


def emit(tables, out, write_if_changed):
    """법령마다 KLawC/Brackets/L<id>.lean 하나. 표마다 정의 + (모두 맞으면) Table.ok 정리,
    어긋난 이웃 쌍마다 반례 정리. 돌려주는 값은 import 할 모듈 이름들."""
    import klawc
    by_law = {}
    for t in tables:
        if t["rows"] and not t["failed"]:
            by_law.setdefault(t["law"], []).append(t)
    mods = []
    for law, ts in sorted(by_law.items()):
        I = klawc.lean_ident(law)
        L = ["import KLawC.Core", "set_option maxRecDepth 100000", "",
             f"/-! 「{klawc.lean_doc(ts[0]['law_name'])}」의 누진 구간표. 생성됨: 손으로 고치지 말 것. -/",
             "namespace KLawC.Brackets", "open KLawC.Bracket", ""]
        for j, t in enumerate(ts):
            n = f"{I}_t{j}"
            where = klawc.artlabel(t["art"]) + (f" 제{t['para']}항" if t["para"] else "") + (f" 제{t['item'] // 1000}호" if t["item"] else "")
            L.append(f"/-- {where} 표 {t['box'] + 1}: {klawc.lean_doc(t['lead'])} -/")
            L.append(f"def {n} : List Row := [" + ", ".join(lean_row(r) for r in t["rows"]) + "]")
            if not t["faults"]:
                L.append(f"/-- 구간이 빈틈없이 이어지고 모든 경계에서 이웃한 두 행의 식이 같은 값을 준다. -/")
                L.append(f"theorem {n}_ok : Table.ok {n} = true := by decide +kernel\n")
                continue
            for f in t["faults"]:
                k = f["row"]
                a, c = f"({n}[{k}]!)", f"({n}[{k + 1}]!)"
                L.append(f"/-- [{f['kind']}] {klawc.lean_doc(f['msg'])} -/")
                if f["kind"] == "bracketGap":
                    L.append(f"theorem {n}_gap_{k} : adjacent {a} {c} = false := by decide +kernel\n")
                elif f["kind"] == "bracketJump":
                    L.append(f"theorem {n}_jump_{k} : adjacent {a} {c} = true ∧ agreeAt {a} {c} {c}.lo = false := by decide +kernel\n")
                else:
                    L.append(f"theorem {n}_shape_{k} : Row.wf ({n}[{k}]!) = false := by decide +kernel\n")
        L.append("end KLawC.Brackets\n")
        write_if_changed(os.path.join(out, "lean", "KLawC", "Brackets", f"{I}.lean"), "\n".join(L))
        mods.append(f"KLawC.Brackets.{I}")
    return mods


def run(laws, out, write_if_changed=None):
    tables = scan(laws)
    with open(os.path.join(out, "brackets.jsonl"), "w", encoding="utf-8") as fo:
        for t in tables:
            fo.write(json.dumps(t, ensure_ascii=False) + "\n")
    mods = emit(tables, out, write_if_changed) if write_if_changed else []
    st = {"tables": len(tables), "read": sum(1 for t in tables if t["rows"] and not t["failed"]),
          "rows": sum(len(t["rows"]) for t in tables), "row_failed": sum(len(t["failed"]) for t in tables),
          "faults": sum(len(t["faults"]) for t in tables)}
    return tables, mods, st


if __name__ == "__main__":
    for s, v in [("3억2천5백만", 325000000), ("1천 500만", 15000000), ("60,000", 60000), ("71만5천", 715000),
                 ("1억7,406만", 174060000), ("1조", 10**12), ("123,380만", 1233800000), ("1천332만", 13320000)]:
        assert krw(s) == v, (s, krw(s))
    assert parse_range("1,400만원 초과 5,000만원 이하") == {"lo": 14000000, "lo_kind": "초과", "hi": 50000000, "hi_kind": "이하"}
    assert parse_formula("84만원 + (1,400만원을 초과하는 금액의 15퍼센트)", "", 0)[0] == (840000, 14000000, 3, 20)
    assert parse_formula("60,000원＋6천만원 초과금액의 1,000분의 1.5", "", 0)[0] == (60000, 60000000, 3, 2000)
    assert parse_formula("과세표준의 100분의 10", "", 0)[0] == (0, 0, 1, 10)
    print("ktax ok")

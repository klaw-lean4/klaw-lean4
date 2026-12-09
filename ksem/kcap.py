"""위임 한도 검사 (결정적, LLM 없음).

법률이 "100분의 30의 범위에서 대통령령으로 정하는 비율", "50억원 이하의 범위에서 대통령령으로 정하는 금액"처럼
한도를 정해 위임하고, 시행령이 `법 제X조제Y항에서 "대통령령으로 정하는 비율"이란 100분의 10을 말한다`처럼
값 하나로 채운 경우만 짝짓는다. 시행령 값이 법률의 한도 안에 있는지를 Lean 커널로 확인한다.

짝짓기 조건 (모두 만족해야 검사):
  - 시행령 문장이 `법 제X조[제Y항][제Z호]…에서 "대통령령으로 정하는 W"(이)란 V을 말한다` 꼴이고 V 가 값 하나다
  - 법률 제X조(항·호가 있으면 그 단위)에 `한도 + 범위 문구 + … 대통령령으로 정하는 W` 가 정확히 한 번 있다
  - 한도와 V 가 같은 종류(비율끼리, 금액끼리)다
조건을 못 채운 정의는 버리지 않고 reason 별로 센다.
"""
import json
import os
import re
from fractions import Fraction

from ktax import krw, NUMK

RATE = r"\d[\d,]*\s*[천만]?\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*퍼센트"
VAL = f"(?:{RATE}|{NUMK}원)"
UPPER = (r"의\s*범위\s*(?:에서|안에서|내에서)|이내(?:의\s*범위)?에서|이하의\s*범위\s*(?:에서|안에서|내에서)|"
         r"[을를]\s*(?:넘지|초과하지)\s*(?:아니하는|않는)\s*범위\s*(?:에서|안에서|내에서)")
LOWER = r"이상의\s*범위\s*(?:에서|안에서|내에서)"
DEF = re.compile(r"법\s*(제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호)?)[^\"“”]{0,40}?[\"“]\s*대통령령으로\s*정하는\s*([^\"”]+?)\s*[\"”]\s*(?:이)?란\s*([^.]*?)\s*[을를]\s*말한다")
LOC = re.compile(r"제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?(?:\s*제(\d+)호)?")


def value(s):
    """'100분의 10' → ('rate', 1/10), '24퍼센트' → ('rate', 6/25), '30억원' → ('won', 3000000000). 값 하나가 아니면 None."""
    s = s.strip()
    m = re.fullmatch(r"(\d[\d,]*\s*[천만]?)\s*분\s*의\s*(\d+(?:\.\d+)?)", s)
    if m:
        return "rate", Fraction(m.group(2)) / krw(m.group(1))
    m = re.fullmatch(r"(\d+(?:\.\d+)?)\s*퍼센트", s)
    if m:
        return "rate", Fraction(m.group(1)) / 100
    m = re.fullmatch(f"({NUMK})원", s)
    if m:
        try:
            return "won", Fraction(krw(m.group(1)))
        except ValueError:
            return None
    return None


def caps_for(text, what):
    """법률 단위 본문에서 '… 대통령령으로 정하는 {what}' 앞의 한도들 → [(upper?, kind, value, 원문)]."""
    w = r"\s*".join(map(re.escape, re.sub(r"\s+", "", what)))
    rx = re.compile(f"({VAL})\\s*({UPPER}|{LOWER})[^.]{{0,40}}?대통령령으로\\s*정하는\\s*{w}")
    out = []
    for m in rx.finditer(text):
        # 한도와 대통령령 사이에 다른 '대통령령으로 정하는' 이 끼면 그 한도는 이 W 의 것이 아니다
        g = m.group(0)
        if "대통령령" in g[m.end(2) - m.start():g.rfind("대통령령")]:
            continue
        v = value(m.group(1))
        if v:
            pre = re.sub(r"\s+", "", text[max(0, m.start() - 40):m.start()])
            out.append((not re.match(LOWER, m.group(2)), v[0], v[1], m.group(0), pre))
    return out


RATE_OF = re.compile(r"(.+?)의\s*(" + RATE + r")(?:\s*(?:에\s*(?:해당|상당)하는|인)\s*[가-힣]+(?:\s*수)?)?")
EACH = re.compile(r"다음\s*각\s*호의\s*구분에\s*따른\s*[가-힣 ]+")


def values(s, law_pre, kids):
    """시행령 값 문구 → [(kind, 값, 원문)] 또는 (None, 이유).
    받는 꼴: 값 하나('연', '각각' 머리말 허용), '기준액의 100분의 N[에 해당하는 금액]'(법률 한도 바로 앞도
    같은 기준액일 때만), '다음 각 호의 구분에 따른 W'(모든 호가 '…: 값' 으로 끝날 때만, 호마다 한 값)."""
    s = re.sub(r"\s+", " ", s).strip()
    core = re.sub(r"^(?:연|각각)\s*", "", s)
    v = value(core)
    if v:
        return [(v[0], v[1], s)]
    m = RATE_OF.fullmatch(core)
    if m:
        base = re.sub(r"\s+", "", m.group(1))
        if not law_pre.endswith(base + "의") and not law_pre.endswith(base):
            return None, "baseMismatch"
        v = value(m.group(2))
        return [(v[0], v[1], s)]
    if EACH.fullmatch(s):
        if not kids:
            return None, "noItems"
        out = []
        for t in kids:
            t = re.sub(r"<[^>]*>", "", re.sub(r"\s+", " ", t)).strip()
            if ":" not in t:
                return None, "itemNotValue"
            r = values(t.rsplit(":", 1)[1], law_pre, [])
            if r[0] is None or len(r) != 1:
                return None, "itemNotValue"
            out.append((r[0][0], r[0][1], t))
        return out
    return None, "notSingleValue"


def loc(s):
    m = LOC.fullmatch(re.sub(r"\s+", "", s))
    art = int(m.group(1)) * 1000 + int(m.group(2) or 0)
    return art, int(m.group(3) or 0), int(m.group(4) or 0) * 1000


def scan(laws):
    """법령들 → (짝지은 한도 목록, 실패 사유 집계)."""
    import klawc
    from collections import Counter
    by_name = {l["name"]: l for l in laws}
    pairs, why = [], Counter()
    for dec in laws:
        if dec.get("context") or not dec["name"].endswith("시행령"):
            continue
        parent = by_name.get(dec["name"][: -len("시행령")].strip())
        if not parent:
            continue
        punits = list(klawc.units(parent))
        dunits = list(klawc.units(dec))
        for art, para, item, text in dunits:
            for m in DEF.finditer(text):
                what = m.group(2)
                la, lp, li = loc(m.group(1))
                scope = [u for u in punits if u[0] == la and (not lp or u[1] == lp) and (not li or u[2] == li)]
                cs = [c for u in scope for c in caps_for(u[3], what)]
                if not cs:
                    why["noCap"] += 1
                    continue
                if len(cs) > 1:
                    why["ambiguousCap"] += 1
                    continue
                upper, kind, cap, ctext, pre = cs[0]
                # 정의가 항(호 아님)에 있고 '다음 각 호' 를 쓰면 그 항의 호들이 값이다. 목까지 내려간 호는 값이 아니다.
                kids = [u[3] for u in dunits if u[0] == art and u[1] == para and u[2] and u[2] % 1000 == 0] if item == 0 else []
                if any(u[0] == art and u[1] == para and u[2] % 1000 for u in dunits) and item == 0:
                    kids = []
                vs = values(m.group(3), pre, kids)
                if vs[0] is None:
                    why[vs[1]] += 1
                    continue
                if any(v[0] != kind for v in vs):
                    why["kindMismatch"] += 1
                    continue
                for j, (_, v, vtext) in enumerate(vs):
                    pairs.append({"law": parent["id"], "law_name": parent["name"], "law_loc": m.group(1).replace(" ", ""),
                                  "dec": dec["id"], "dec_name": dec["name"], "art": art, "para": para, "item": item,
                                  "sub": j + 1 if len(vs) > 1 else 0,
                                  "what": what, "kind": kind, "upper": upper,
                                  "cap": [cap.numerator, cap.denominator], "val": [v.numerator, v.denominator],
                                  "cap_text": re.sub(r"\s+", " ", ctext), "val_text": vtext,
                                  "ok": (v <= cap) if upper else (v >= cap)})
    return pairs, why


def fmt(kind, q):
    if kind == "won":
        return f"{int(q):,}원"
    return f"{float(q * 100):g}%"


def emit(pairs, out, write_if_changed):
    """KLawC/Caps.lean 하나: 전체 목록 + 지키는 짝 전부에 대한 정리 하나 + 넘는 짝마다 반례."""
    import klawc
    if not pairs:
        return []
    L = ["import KLawC.Core", "", "/-! 법률이 한도를 정해 위임한 값을 시행령이 채운 짝. 생성됨: 손으로 고치지 말 것. -/",
         "namespace KLawC.Caps", "open KLawC.Cap", ""]
    rows = []
    for k, p in enumerate(pairs):
        rows.append(f"  /- {k}: {klawc.lean_doc(p['dec_name'])} {klawc.artlabel(p['art'])} → {klawc.lean_doc(p['law_name'])} {p['law_loc']} -/\n"
                    f"  ⟨{p['val'][0]}, {p['val'][1]}, {p['cap'][0]}, {p['cap'][1]}, {'true' if p['upper'] else 'false'}⟩")
    L.append("def all : List Item := [\n" + ",\n".join(rows) + "]\n")
    good = [k for k, p in enumerate(pairs) if p["ok"]]
    L.append("def kept : List Item := [" + ", ".join(f"all[{k}]!" for k in good) + "]")
    L.append("/-- 짝지은 위임 가운데 시행령이 법률의 한도를 지킨 것 전부. -/")
    L.append("theorem kept_ok : kept.all Item.ok = true := by decide +kernel\n")
    for k, p in enumerate(pairs):
        if p["ok"]:
            continue
        L.append(f"/-- [delegationCapExceeded] {klawc.lean_doc(p['dec_name'])} {klawc.artlabel(p['art'])}: "
                 f"\"대통령령으로 정하는 {klawc.lean_doc(p['what'])}\" = {fmt(p['kind'], Fraction(*p['val']))}, "
                 f"법률 {p['law_loc']} 한도 {'≤' if p['upper'] else '≥'} {fmt(p['kind'], Fraction(*p['cap']))} -/")
        L.append(f"theorem over_{k} : (all[{k}]!).ok = false := by decide +kernel\n")
    L.append("end KLawC.Caps\n")
    write_if_changed(os.path.join(out, "lean", "KLawC", "Caps.lean"), "\n".join(L))
    return ["KLawC.Caps"]


def run(laws, out, write_if_changed=None):
    pairs, why = scan(laws)
    with open(os.path.join(out, "caps.jsonl"), "w", encoding="utf-8") as fo:
        for p in pairs:
            fo.write(json.dumps(p, ensure_ascii=False) + "\n")
    mods = emit(pairs, out, write_if_changed) if write_if_changed else []
    return pairs, why, mods


if __name__ == "__main__":
    assert value("100분의 10") == ("rate", Fraction(1, 10))
    assert value("1,000분의 1.5") == ("rate", Fraction(3, 2000))
    assert value("50퍼센트") == ("rate", Fraction(1, 2))
    assert value("30억원") == ("won", 3 * 10**9)
    assert value("다음 각 호의 구분에 따른 비율") is None
    t = "자산의 100분의 30의 범위에서 대통령령으로 정하는 비율 이상을 보유하여야 한다."
    assert caps_for(t, "비율") == [(True, "rate", Fraction(3, 10), "100분의 30의 범위에서 대통령령으로 정하는 비율", "자산의")]
    assert values("연 100분의 20", "", []) == [("rate", Fraction(1, 5), "연 100분의 20")]
    assert values("자기자본의 100분의 25", "은행의자기자본의", [])[0][1] == Fraction(1, 4)
    assert values("자기자본의 100분의 25", "총자산의", []) == (None, "baseMismatch")
    assert [v[1] for v in values("다음 각 호의 구분에 따른 비율", "", ["1. 국가산업단지: 100분의 50 ", "2. 농공단지: 100분의 60"])] == [Fraction(1, 2), Fraction(3, 5)]
    assert values("다음 각 호의 구분에 따른 비율", "", ["1. 가: 100분의 50", "2. 나: 조례로 정하는 비율"]) == (None, "itemNotValue")
    assert caps_for("100분의 5 이상의 범위에서 대통령령으로 정하는 비율", "비율")[0][0] is False
    assert caps_for("100분의 30의 범위에서 대통령령으로 정하는 기준과 대통령령으로 정하는 비율", "비율") == []
    assert [c[:3] for c in caps_for("100분의 5 이상의 범위에서 대통령령으로 정하는 비율", "비율")] == [(False, "rate", Fraction(1, 20))]
    m = DEF.search('① 법 제12조제4항제1호에서 "대통령령으로 정하는 비율"이란 100분의 80을 말한다.')
    assert (m.group(1), m.group(2), m.group(3)) == ("제12조제4항제1호", "비율", "100분의 80")
    assert loc("제12조의2제4항제1호") == (12002, 4, 1000)
    print("kcap ok")

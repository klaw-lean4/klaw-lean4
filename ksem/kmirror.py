"""국세 ↔ 개인지방소득세 대응 검사 (결정적, LLM 없음).

지방세특례제한법의 개인지방소득세 공제·감면 조문은 같은 제목의 국세 조문(소득세법·조세특례제한법)을 옮겨 쓰고
세액을 10분의 1로 줄인다. 국세가 바뀌었는데 지방 조문이 따라가지 않으면 숫자가 어긋난다.
같은 법 제167조의2제1항이 한시적으로 "이 장의 개인지방소득세 공제·감면 내용에도 불구하고" 국세의 10분의 1을
적용하므로 지금 세액은 같지만, 그 기한이 끝나면 어긋난 숫자가 다시 적용된다.

짝짓기: 지방 조문과 제목(세목 낱말·조사를 뺀 것)이 같은 국세 조문. 없으면 지방 조문이 「소득세법」·「조세특례제한법」
제X조로 인용한 국세 조문들. 둘 다 없으면 검사하지 않고 센다.
대응 규칙 (Lean `KLawC.Mirror.corr`): 지방 값 a, 국세 값 b 에 대해 a = b 또는 10·a = b.
  - local: 지방 조문의 금액·비율마다 같은 종류의 국세 값 가운데 대응하는 것이 있어야 한다.
  - national: 국세 조문의 금액마다 지방 금액 가운데 대응하는 것이 있어야 한다 (지방 조문에 금액이 있을 때만).
  - share: "공제·감면(되는/받는) 금액의 100분의 N" 은 N = 10 이어야 한다 (국세 공제액 = 1 과 대응).
지방 비율 100분의 10 은 국세액의 10분의 1 이라는 뜻이므로 늘 대응으로 본다.
제3장(제92조 ~ 제167조) 조문만 본다. "YYYY년 12월 31일까지" 의 가장 늦은 해가 법 시행 연도보다 이른 조문은 일몰이 지나 검사하지 않고 센다.
"""
import json
import os
import re
from collections import Counter
from fractions import Fraction

import ktax

LOCAL = "지방세특례제한법"
NATIONAL = ("소득세법", "조세특례제한법")
TITLE_NOISE = re.compile(r"[\s·ㆍ등에대한의및]|개인지방소득세|지방소득세|양도소득분|양도소득세|소득세|법인세")
DATE = re.compile(r"\d{4}\s*년\s*\d{1,2}\s*월\s*\d{1,2}\s*일|<(?:개정|신설)[^>]*>|\[[^\]]*\]")
SUNSET = re.compile(r"(\d{4})\s*년\s*12\s*월\s*31\s*일\s*(?:까지|이\s*속하는\s*과세연도\s*까지|이전에\s*(?:양도|취득))")
# 제3장 지방소득세 특례: 제92조부터, 이 장을 덮어쓰는 제167조의2 앞까지
FIRST, LAST = 92000, 167002
CITE = re.compile(r"「(소득세법|조세특례제한법)」\s*제(\d+)조(?:의(\d+))?")
CITE_PATH = re.compile(
    r"「(소득세법|조세특례제한법)」\s*제(\d+)조(?:의(\d+))?"
    r"(?:\s*제(\d+)항)?(?:\s*제(\d+)호(?:의\d+)?)?")
SHARE = re.compile(r"(?:공제|감면)(?:되는|받는|하는|한)?\s*(?:금액|세액|액)\s*의\s*100\s*분의\s*(\d+(?:\.\d+)?)")
PERSON = re.compile(r"(?<![\d,.])(\d[\d,]*)\s*명")
YEAR = re.compile(r"(?<![\d,.])(\d{4})\s*년")

# 역할 판정은 실행 코드가 아니라 이 고정 단서어 표를 바꿔 확장한다. 앞 역할이 우선한다.
ROLE_HINTS = (
    ("cap", ("한도", "상한", "최대", "한정", "초과할 수 없")),
    ("threshold", ("기준", "이상", "이하", "초과", "미만", "요건")),
)
# 금액 바로 뒤에 오는 한도 표현. 일반적인 "이하/초과인 거주자"와 구별한다.
CAP_SUFFIXES = (
    re.compile(r"\s*(?:을|를)?\s*초과하는\s*경우에는\s*그\s*초과하는\s*금액은\s*없는\s*것으로"),
    re.compile(r"\s*이내의\s*금액"),
)


def lname(l):
    return re.sub(r"\s+", "", l["name"])


def title_key(t):
    return TITLE_NOISE.sub("", t or "")


def amounts(t):
    out = set()
    for m in ktax.MONEY.finditer(t):
        try:
            v = ktax.krw(m.group(1))
        except ValueError:
            continue
        if v >= 1000:
            out.add(Fraction(v))
    return out


def rates(t):
    out = set()
    for m in ktax.RATE.finditer(t):
        r = ktax.rate(m)
        if r:
            out.add(Fraction(*r))
    return out


def _citation(text):
    m = CITE_PATH.search(text)
    if not m:
        return None
    return {"law": m.group(1), "art": int(m.group(2)) * 1000 + int(m.group(3) or 0),
            "para": int(m.group(4) or 0), "item": int(m.group(5) or 0)}


def _role(text, start, end, unit):
    """숫자 둘레의 고정 단서어 중 가장 가까운 것으로 역할을 정한다."""
    if any(rx.match(text, end) for rx in CAP_SUFFIXES):
        return "cap"
    lo, hi = max(0, start - 14), min(len(text), end + 14)
    near = text[lo:hi]
    hits = []
    for priority, (role, hints) in enumerate(ROLE_HINTS):
        for hint in hints:
            at = near.find(hint)
            while at >= 0:
                abs_start, abs_end = lo + at, lo + at + len(hint)
                distance = max(start - abs_end, abs_start - end, 0)
                hits.append((distance, priority, role))
                at = near.find(hint, at + 1)
    if hits:
        return min(hits)[2]
    return "rate" if unit == "rate" else "amount" if unit == "won" else "other"


def extract_numbers(law_id, art, para, item, mok, text):
    """본문 한 위치의 금액·비율·인원·연도를 위치·역할 IR로 만든다."""
    found, occupied = [], []
    citation = _citation(text)

    def add(start, end, val, unit):
        if any(start < b and a < end for a, b in occupied):
            return
        occupied.append((start, end))
        found.append((start, {"law_id": law_id, "art": art, "para": para, "item": item, "mok": mok,
                              "val": Fraction(val), "unit": unit, "role": _role(text, start, end, unit),
                              "citation": citation, "text": text[start:end], "context": text}))

    for m in ktax.RATE.finditer(text):
        r = ktax.rate(m)
        if r:
            add(m.start(), m.end(), Fraction(*r), "rate")
    for m in ktax.MONEY.finditer(text):
        try:
            add(m.start(), m.end(), ktax.krw(m.group(1)), "won")
        except ValueError:
            pass
    for rx, unit in ((PERSON, "person"), (YEAR, "year")):
        for m in rx.finditer(text):
            add(m.start(), m.end(), int(m.group(1).replace(",", "")), unit)
    found.sort(key=lambda x: x[0])
    counts = Counter((row["unit"], row["role"]) for _, row in found)
    seen, out = Counter(), []
    for _, row in found:
        key = (row["unit"], row["role"])
        row["ordinal"] = seen[key]
        row["role_count"] = counts[key]
        seen[key] += 1
        out.append(row)
    return out


def law_numbers(law):
    """법령 AST의 조·항·호·목 위치를 보존해 숫자 IR을 열거한다."""
    out = []
    for a in law["articles"]:
        if a.get("deleted"):
            continue
        out += extract_numbers(law["id"], a["code"], 0, 0, 0, a["text"])
        for p in a["paras"]:
            if p.get("deleted"):
                continue
            out += extract_numbers(law["id"], a["code"], p["no"], 0, 0, p["text"])
            for it in p["items"]:
                out += extract_numbers(law["id"], a["code"], p["no"], it["no"], 0, it["text"])
                for sb in it.get("subs", []):
                    out += extract_numbers(law["id"], a["code"], p["no"], it["no"], sb["no"], sb["text"])
    return out


def pos(row):
    return {k: row[k] for k in ("law_id", "art", "para", "item", "mok")}


def corr(a, b):
    return a == b or 10 * a == b


def raw_text(units, code):
    return " ".join(t for c, _, _, t in units if c == code)


def article_text(units, code):
    return DATE.sub(" ", raw_text(units, code))


def cited(by, natunits, t):
    """제목이 같은 국세 조문이 없을 때: 조문이 「소득세법」·「조세특례제한법」 제X조로 인용한 국세 조문들."""
    out = []
    for m in CITE.finditer(t):
        code = int(m.group(2)) * 1000 + int(m.group(3) or 0)
        l = by[m.group(1)]
        if any(c == code for c, _, _, _ in natunits[m.group(1)]) and (l, code, natunits[m.group(1)]) not in out:
            out.append((l, code, natunits[m.group(1)]))
    return out


def _context_key(text):
    """항 이동 때 같은 호·목인지 확인할 결정적 문맥 표지(인용·숫자 제거 뒤 앞 12자)."""
    text = re.sub(r"「[^」]+」", "", text)
    text = re.sub(r"제\d+(?:조|항|호)(?:의\d+)?", "", text)
    return "".join(re.findall(r"[가-힣]", text))[:12]


def _matches_at_position(row, candidates, pair_how):
    """같은 항·호·목과 역할의 후보를 고른다.

    같은 항·호·목에서는 같은 역할의 값 묶음을 고른다. 개정으로 대응 항 번호만 이동한 경우에는
    같은 문맥 표지와 호·목 경로를 찾고, 양쪽 개수가 다르면 끝에서 맞춰 뒤쪽 예외 구간의 순서를 보존한다.
    위치 묶음은 있으나 대응 순번이 없으면 빈 목록(불일치), 위치 묶음 자체가 없으면
    None(집합 비교로 폴백)을 반환한다.
    """
    para, item, mok = row["para"], row["item"], row["mok"]
    paths = []
    cite = row.get("citation")
    if pair_how == "cite" and cite and (cite["para"] or cite["item"]):
        paths.append((cite["para"], cite["item"], 0))
    paths.append((para, item, mok))
    same_kind = [x for x in candidates if x["unit"] == row["unit"] and x["role"] == row["role"]]
    group = []
    for p, i, m in paths:
        group = [x for x in same_kind if (x["para"], x["item"], x["mok"]) == (p, i, m)]
        if group:
            return group
        key = _context_key(row.get("context", ""))
        if key:
            relaxed = [x for x in same_kind if (x["item"], x["mok"]) == (i, m)
                       and _context_key(x.get("context", "")) == key]
            if relaxed:
                nearest = min(abs(x["para"] - para) for x in relaxed)
                group = [x for x in relaxed if abs(x["para"] - para) == nearest]
                target = row["ordinal"] - max(0, row.get("role_count", 1) - len(group))
                return [x for x in group if x["ordinal"] == target] if target >= 0 else []
    return None


def comparison_candidates(row, candidates, pair_how):
    """비교 후보와 방식을 고른다. 같은 위치에 역할 짝이 없으면 집합 폴백을 하지 않는다."""
    cand = _matches_at_position(row, candidates, pair_how)
    if cand is not None:
        return cand, "position"
    paths = []
    cite = row.get("citation")
    if pair_how == "cite" and cite and (cite["para"] or cite["item"]):
        paths.append((cite["para"], cite["item"], 0))
    paths.append((row["para"], row["item"], row["mok"]))
    same_position = [x for x in candidates if x["unit"] == row["unit"]
                     and (x["para"], x["item"], x["mok"]) in paths]
    if same_position:
        return [], "no_role_peer"
    return [x for x in candidates if x["unit"] == row["unit"]], "set"


def scan(laws):
    """→ (items, stats). 숫자는 우선 위치·역할로, 위치 짝이 없을 때만 조문 값 집합으로 대조한다."""
    import klawc
    by = {lname(l): l for l in laws if not l.get("context")}
    st = Counter()
    if LOCAL not in by or not all(n in by for n in NATIONAL):
        st["lawMissing"] += 1
        return [], st
    J = by[LOCAL]
    year = int(str(J.get("effective") or "0")[:4] or 0)
    junits = list(klawc.units(J))
    numbers = {l["id"]: law_numbers(l) for l in by.values()}
    nat, natunits = {}, {}
    for n in NATIONAL:
        us = natunits[n] = list(klawc.units(by[n]))
        for a in by[n]["articles"]:
            if not a.get("deleted"):
                nat.setdefault(title_key(a["title"]), []).append((by[n], a["code"], us))
    items = []
    for a in J["articles"]:
        if a.get("deleted") or not FIRST <= a["code"] < LAST:
            continue
        t = article_text(junits, a["code"])
        st["articles"] += 1
        ys = [int(y) for y in SUNSET.findall(raw_text(junits, a["code"]))]
        if ys and max(ys) < year:
            st["sunsetPassed"] += 1
            continue
        base = {"art": a["code"], "label": klawc.artlabel(a["code"]), "title": a["title"]}
        local_rows = [x for x in numbers[J["id"]] if x["art"] == a["code"] and x["unit"] in ("won", "rate")]
        for m in SHARE.finditer(t):
            v = Fraction(m.group(1)) / 100
            src = next((x for x in local_rows if x["val"] == v and x["unit"] == "rate"), None)
            items.append({**base, "check": "share", "kind": "rate", "role": "rate", "val": v,
                          "xs": [Fraction(1)], "nat": [], "ok": corr(v, Fraction(1)), "how": "position",
                          "local_pos": pos(src) if src else {"law_id": J["id"], "art": a["code"], "para": 0, "item": 0, "mok": 0},
                          "national_pos": [], "text": m.group(0)})
        cs, pair_how = nat.get(title_key(a["title"])), "title"
        if not cs:
            cs, pair_how = cited(by, natunits, raw_text(junits, a["code"])), "cite"
        if not cs:
            st["noCounterpart"] += 1
            continue
        st["paired"] += 1
        st["paired_" + pair_how] += 1
        names = [f"{l['name']} {klawc.artlabel(c)}" for l, c, _ in cs]
        national_rows = [x for l, c, _ in cs for x in numbers[l["id"]]
                         if x["art"] == c and x["unit"] in ("won", "rate")]
        for row in local_rows:
            if row["unit"] == "rate" and row["val"] == Fraction(1, 10):
                continue
            cand, compare_how = comparison_candidates(row, national_rows, pair_how)
            xs = [x["val"] for x in cand]
            result = "no_role_peer" if compare_how == "no_role_peer" else (
                "matched" if any(corr(row["val"], x) for x in xs) else "mismatch")
            items.append({**base, "check": "local", "kind": row["unit"], "role": row["role"],
                          "val": row["val"], "xs": xs, "nat": names,
                          "ok": None if result == "no_role_peer" else result == "matched",
                          "result": result, "how": compare_how,
                          "local_pos": pos(row), "national_pos": [pos(x) for x in cand], "text": row["text"]})
        if any(x["unit"] == "won" for x in local_rows):
            for row in (x for x in national_rows if x["unit"] == "won"):
                cand, compare_how = comparison_candidates(row, local_rows, "title")
                xs = [x["val"] for x in cand]
                result = "no_role_peer" if compare_how == "no_role_peer" else (
                    "matched" if any(corr(x, row["val"]) for x in xs) else "mismatch")
                items.append({**base, "check": "national", "kind": "won", "role": row["role"],
                              "val": row["val"], "xs": xs, "nat": names,
                              "ok": None if result == "no_role_peer" else result == "matched",
                              "result": result, "how": compare_how,
                              "local_pos": pos(cand[0]) if cand else {"law_id": J["id"], "art": a["code"], "para": 0, "item": 0, "mok": 0},
                              "national_pos": [pos(row)], "text": row["text"]})
    st["items"] = len(items)
    st["unmatched"] = sum(i.get("result", "matched" if i["ok"] else "mismatch") == "mismatch" for i in items)
    st["noRolePeer"] = sum(i.get("result") == "no_role_peer" for i in items)
    st["articlesFlagged"] = len({i["art"] for i in items
                                 if i.get("result", "matched" if i["ok"] else "mismatch") == "mismatch"})
    st["position"] = sum(i["how"] == "position" for i in items)
    st["set"] = sum(i["how"] == "set" for i in items)
    return items, st


def fmt(kind, q):
    if kind == "won":
        return f"{int(q):,}원"
    return f"{float(q * 100):g}%"


def lean_pos(p):
    return f"⟨{p['art']}, {p['para']}, {p['item']}, {p['mok']}⟩"


def lean_item(i):
    xs = ", ".join(f"({x.numerator}, {x.denominator})" for x in i["xs"])
    npos = ", ".join(lean_pos(p) for p in i["national_pos"])
    side = "false" if i["check"] == "national" else "true"
    return (f"⟨{i['val'].numerator}, {i['val'].denominator}, [{xs}], .{i['role']}, "
            f"{lean_pos(i['local_pos'])}, [{npos}], {side}⟩")


def emit(items, out, write_if_changed):
    """KLawC/Mirrors.lean 하나: 항목마다 Item + 대응한 항목 전부에 대한 정리 하나 + 어긋난 항목마다 반례."""
    import klawc
    if not items:
        return []
    L = ["import KLawC.Core", "", "/-! 국세 ↔ 개인지방소득세 대응. 생성됨: 손으로 고치지 말 것. -/",
         "namespace KLawC.Mirrors", "open KLawC.Mirror", ""]
    proof_items = [i for i in items if i.get("result") != "no_role_peer"]
    for k, i in enumerate(proof_items):
        L.append(f"/-- 지방세특례제한법 {i['label']}({klawc.lean_doc(i['title'])}) {i['check']} "
                 f"{fmt(i['kind'], i['val'])} ↔ {klawc.lean_doc(', '.join(i['nat']) or '국세 공제·감면액')} -/")
        L.append(f"def m{k} : Item := {lean_item(i)}")
    good = [k for k, i in enumerate(proof_items) if i["ok"]]
    L.append("\ndef kept : List Item := [" + ", ".join(f"m{k}" for k in good) + "]")
    L.append("/-- 짝지은 값 가운데 국세와 대응하는 것 전부. -/")
    L.append("theorem kept_ok : kept.all Item.ok = true := by decide +kernel\n")
    for k, i in enumerate(proof_items):
        if i["ok"]:
            continue
        side = "지방" if i["check"] != "national" else "국세"
        L.append(f"/-- [nationalMirrorMismatch] 지방세특례제한법 {i['label']}: {side} 값 {fmt(i['kind'], i['val'])} 이 "
                 f"{klawc.lean_doc(', '.join(i['nat']) or '국세 공제·감면액')} 의 어느 값과도 같지 않고 10분의 1 도 아니다 -/")
        L.append(f"theorem unmatched_{k} : m{k}.wf = true ∧ m{k}.ok = false := by decide +kernel\n")
    L.append("end KLawC.Mirrors\n")
    write_if_changed(os.path.join(out, "lean", "KLawC", "Mirrors.lean"), "\n".join(L))
    return ["KLawC.Mirrors"]


def run(laws, out, write_if_changed=None):
    items, st = scan(laws)
    number_rows = [x for law in laws if not law.get("context") for x in law_numbers(law)]
    with open(os.path.join(out, "number_roles.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
        for row in number_rows:
            j = {k: v for k, v in row.items() if k not in ("context", "ordinal", "role_count")}
            j["val"] = [row["val"].numerator, row["val"].denominator]
            j["unit"] = {"rate": "율", "won": "원", "person": "명", "year": "년"}[row["unit"]]
            fo.write(json.dumps(j, ensure_ascii=False) + "\n")
    st["numberRoles"] = len(number_rows)
    with open(os.path.join(out, "mirrors.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
        for i in items:
            j = dict(i, val=[i["val"].numerator, i["val"].denominator], xs=[[x.numerator, x.denominator] for x in i["xs"]])
            fo.write(json.dumps(j, ensure_ascii=False) + "\n")
    mods = emit(items, out, write_if_changed) if write_if_changed else []
    return items, st, mods


if __name__ == "__main__":
    # 숫자 위치·역할 IR 회귀 시험: 구현보다 먼저 실패를 확인한다.
    probe = extract_numbers("L", 153000, 10, 2, 1,
                            "고용인원 기준 3명 이상이면 공제 한도는 3억2천5백만원이고 "
                            "71만5천원을 더하며 1,000분의 40과 100분의 12를 적용한다. "
                            "2028년까지 「조세특례제한법」 제121조의2제10항제2호를 따른다.")
    assert [(x["unit"], x["val"]) for x in probe] == [
        ("person", Fraction(3)), ("won", Fraction(325000000)),
        ("won", Fraction(715000)), ("rate", Fraction(1, 25)),
        ("rate", Fraction(3, 25)), ("year", Fraction(2028))]
    assert [x["role"] for x in probe] == ["threshold", "cap", "amount", "rate", "rate", "other"]
    local_97_3 = extract_numbers(
        "local", 97003, 1, 0, 0,
        "종합소득이 있는 거주자 또는 비거주자가 연금계좌에 납입한 금액 중 다음 각 호에 해당하는 금액을 "
        "제외한 금액의 1,000분의 12를 공제한다. 다만, 연금저축계좌에 납입한 금액이 연 400만원을 "
        "초과하는 경우에는 그 초과하는 금액은 없는 것으로 하고, 납입한 금액 중 400만원 이내의 금액과 "
        "퇴직연금계좌에 납입한 금액을 합한 금액이 연 700만원을 초과하는 경우에는 그 초과하는 금액은 "
        "없는 것으로 한다.")
    national_59_3 = extract_numbers(
        "national", 59003, 1, 0, 0,
        "종합소득금액이 4천 500만원 이하(근로소득만 있는 경우에는 총급여액 5천 500만원 이하)인 "
        "거주자에 대해서는 100분의 15를 공제한다. 다만, 연금저축계좌에 납입한 금액이 연 600만원을 "
        "초과하는 경우에는 그 초과하는 금액은 없는 것으로 하고, 납입한 금액 중 600만원 이내의 금액과 "
        "퇴직연금계좌에 납입한 금액을 합한 금액이 연 900만원을 초과하는 경우에는 그 초과하는 금액은 "
        "없는 것으로 한다.")
    assert [(x["val"], x["role"]) for x in local_97_3 if x["unit"] == "won"] == [
        (Fraction(4000000), "cap"), (Fraction(4000000), "cap"), (Fraction(7000000), "cap")]
    assert [(x["val"], x["role"]) for x in national_59_3 if x["unit"] == "won"] == [
        (Fraction(45000000), "threshold"), (Fraction(55000000), "threshold"),
        (Fraction(6000000), "cap"), (Fraction(6000000), "cap"), (Fraction(9000000), "cap")]
    same_position_other_role = [{"unit": "won", "role": "threshold", "para": 1, "item": 0, "mok": 0}]
    assert comparison_candidates({"unit": "won", "role": "cap", "para": 1, "item": 0, "mok": 0},
                                 same_position_other_role, "title") == ([], "no_role_peer")
    assert probe[0]["law_id"] == "L" and probe[0]["art"] == 153000
    assert probe[0]["para"] == 10 and probe[0]["item"] == 2 and probe[0]["mok"] == 1
    assert probe[-1]["citation"] == {"law": "조세특례제한법", "art": 121002, "para": 10, "item": 2}
    assert corr(Fraction(10000), Fraction(100000)) and corr(Fraction(3, 20), Fraction(3, 20))
    assert not corr(Fraction(50000), Fraction(200000))
    assert title_key("월세액에 대한 세액공제") == title_key("월세액에 대한 세액공제")
    assert title_key("농지대토에 대한 양도소득분 개인지방소득세 감면") == title_key("농지대토에 대한 양도소득세 감면")
    assert amounts("연 1만5천원, 7만1,500원, 100분의 55") == {Fraction(15000), Fraction(71500)}
    assert rates("1,000분의 12에 해당하는 금액, 100분의 15") == {Fraction(3, 250), Fraction(3, 20)}
    assert [m.group(1) for m in SHARE.finditer("그 공제금액의 100분의 12에 해당하는")] == ["12"]
    assert [m.group(1) for m in SHARE.finditer("감면받는 세액의 100분의 10")] == ["10"]
    assert [int(y) for y in SUNSET.findall("2019년 12월 31일까지 취득")] == [2019]
    assert [m.groups() for m in CITE.finditer("「조세특례제한법」 제121조의2제1항 및 「소득세법」 제57조")] == [("조세특례제한법", "121", "2"), ("소득세법", "57", None)]
    assert SUNSET.findall("2013년 12월 31일 이전에 지급한") == []
    assert SUNSET.findall("2017년 12월 31일이 속하는 과세연도까지 직전") == ["2017"]
    assert SUNSET.findall("2018년 12월 31일 이전에 양도함으로써") == ["2018"]
    i = {"val": Fraction(3, 25), "xs": [Fraction(1)], "check": "share", "role": "rate",
         "local_pos": {"art": 137002, "para": 1, "item": 0, "mok": 0}, "national_pos": []}
    assert lean_item(i) == "⟨3, 25, [(1, 1)], .rate, ⟨137002, 1, 0, 0⟩, [], true⟩"
    print("kmirror ok")

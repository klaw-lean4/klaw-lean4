"""국세·지방세 누진 세율표의 함수 동치 검사 (결정적, LLM 없음).

명시한 법 조문 근거의 표끼리만 짝짓는다. 승인된 각 짝의 정규화된 머리글·lead와
정확히 같을 때 R1 ``N(x) = 10·L(x)`` 또는 R2 ``N(10x) = 10·L(x)``를 검사한다.
문구가 목록과 다르거나 표를 하나로 고를 수 없으면 보류한다.
"""
import json
import os
import re
import unicodedata
from fractions import Fraction


# (국세 위치, 지방세 위치, 관계, 국세 (머리글, lead), 지방세 (머리글, lead)).
# 지방 조문이 국세 조문을 인용하거나 같은 구조를 옮긴 승인된 명시 목록이다.
PAIR_SPECS = (
    (("소득세법", 55000, 1, 0, 0), ("지방세법", 92000, 1, 0, 0), "R1",
     ("종합소득 과세표준", '거주자의 종합소득에 대한 소득세는 해당 연도의 종합소득과세표준에 다음의 세율을 적용하여 계산한 금액(이하 "종합소득산출세액"이라 한다)을 그 세액으로 한다.'),
     ("과세표준", "거주자의 종합소득에 대한 개인지방소득세의 표준세율은 다음 표와 같다.")),
    (("법인세법", 55000, 1, 1000, 0), ("지방세법", 103020, 1, 1000, 0), "R1",
     ("과세표준", "내국법인의 경우(제60조의2제1항제1호에 해당하는 내국법인의 경우는 제외한다)"),
     ("과세표준", "내국법인(「법인세법」 제60조의2제1항제1호에 해당하는 내국법인은 제외한다)의 경우")),
    (("법인세법", 55000, 1, 2000, 0), ("지방세법", 103020, 1, 2000, 0), "R1",
     ("과세표준", "제60조의2제1항제1호에 해당하는 내국법인의 경우"),
     ("과세표준", "「법인세법」 제60조의2제1항제1호에 해당하는 내국법인의 경우")),
    (("소득세법", 104000, 1, 8000, 0), ("지방세법", 103003, 1, 8000, 0), "R1",
     ("양도소득과세표준", "제104조의3에 따른 비사업용 토지"),
     ("과세표준", "「소득세법」 제104조의3에 따른 비사업용 토지(제5항제3호 단서에 해당하는 경우를 포함한다)")),
    (("소득세법", 104000, 1, 9000, 0), ("지방세법", 103003, 1, 9000, 0), "R1",
     ("양도소득과세표준", "제94조제1항제4호다목 및 라목에 따른 자산 중 제104조의3에 따른 비사업용 토지의 보유 현황을 고려하여 대통령령으로 정하는 자산"),
     ("과세표준", "「소득세법」 제94조제1항제4호다목 및 라목에 따른 자산 중 대통령령으로 정하는 자산")),
    (("소득세법", 104000, 1, 11000, 0), ("지방세법", 103003, 1, 11000, 0), "R1",
     ("양도소득과세표준", '제94조제1항제3호가목 및 나목에 따른 자산 가. 소유주식의 비율ㆍ시가총액 등을 고려하여 대통령령으로 정하는 대주주(이하 이 장에서 "대주주"라 한다)가 양도하는'),
     ("과세표준", '「소득세법」 제94조제1항제3호가목 및 나목에 따른 자산 가. 「소득세법」 제104조제1항제11호가목에 따른 대주주(이하 이 절에서 "대주주"라 한다)가 양도하는')),
    (("소득세법", 104000, 1, 14000, 0), ("지방세법", 103003, 1, 14000, 0), "R1",
     ("양도소득과세표준", "제94조제1항제6호에 따른 신탁 수익권"),
     ("과세표준", "「소득세법」 제94조제1항제6호에 따른 신탁 수익권")),
    (("소득세법", 118011, 1, 1000, 0), ("지방세법", 103003, 8, 0, 0), "R1",
     ("양도소득과세표준", "제94조제1항제3호가목 및 나목, 같은 항 제4호다목 및 라목에 따른 주식등"),
     ("과세표준", "「소득세법」 제118조의9에 따라 양도소득으로 보는 주식 등의 평가이익에 대한 세율은 다음 표와 같다.")),
    (("소득세법", 59000, 1, 0, 0), ("지방세특례제한법", 94000, 1, 0, 0), "R2",
     ("근로소득에 대한 종합소득 산출세액", "근로소득이 있는 거주자에 대해서는 그 근로소득에 대한 종합소득산출세액에서 다음의 금액을 공제한다."),
     ("근로소득에 대한 종합소득분 개인지방소득 산출세액", "근로소득이 있는 거주자 또는 비거주자에 대해서는 그 근로소득에 대한 종합소득분 개인지방소득 산출세액에서 다음의 금액을 공제한다.")),
)


def table_key(t):
    return (t["law_name"], t["art"], t["para"], t["item"], t["box"])


def normalize_form(text):
    """유니코드·연속 공백·괄호 주변 공백만 정리한다."""
    text = unicodedata.normalize("NFKC", text or "")
    text = " ".join(text.split())
    return re.sub(r"\s*([()])\s*", r"\1", text)


def _table_form(table):
    return tuple(normalize_form(table.get(field, "")) for field in ("header", "lead"))


def classify_relation(national, local, pair_specs=PAIR_SPECS):
    """승인된 짝과 정규화 문구가 정확히 일치할 때만 R1/R2를 고른다."""
    keys = (table_key(national), table_key(local))
    for nk, lk, relation, national_form, local_form in pair_specs:
        if keys == (nk, lk):
            expected = tuple(tuple(normalize_form(v) for v in form)
                             for form in (national_form, local_form))
            return relation if (_table_form(national), _table_form(local)) == expected else None
    return None


def row_contains(r, x):
    low = x >= r["lo"] if r["lo_in"] else x > r["lo"]
    if r["hi"] is None:
        high = True
    else:
        high = x <= r["hi"] if r["hi_in"] else x < r["hi"]
    return low and high


def table_value(t, x):
    """표 함수의 유리수 값. 어느 행에도 들지 않으면 None."""
    for r in t["rows"]:
        if row_contains(r, x):
            return Fraction(r["base"] * r["den"] + max(x - r["thr"], 0) * r["num"], r["den"])
    return None


def _scaled_option(v, k):
    return None if v is None else k * v


def _row_corresponds(n, l, relation):
    input_scale = 1 if relation == "R1" else 10
    return (
        n["lo"] == input_scale * l["lo"]
        and n["hi"] == _scaled_option(l["hi"], input_scale)
        and n["lo_in"] == l["lo_in"] and n["hi_in"] == l["hi_in"]
        and n["base"] == 10 * l["base"]
        and n["thr"] == input_scale * l["thr"]
        and input_scale * n["num"] * l["den"] == 10 * l["num"] * n["den"]
        and n["den"] > 0 and l["den"] > 0
    )


def _candidates(national, local, relation):
    input_scale = 1 if relation == "R1" else 10
    points = {0}
    for r in local["rows"]:
        points.add(r["lo"])
        if r["hi"] is not None:
            points.add(r["hi"])
    for r in national["rows"]:
        for v in (r["lo"], r["hi"]):
            if v is not None and v % input_scale == 0:
                points.add(v // input_scale)
    return sorted({max(0, x + d) for x in points for d in (-1, 0, 1)})


def _fraction_json(v):
    return None if v is None else [v.numerator, v.denominator]


def compare_tables(national, local, relation):
    """행 대응과 경계 ±1 반례를 검사한다."""
    if relation not in ("R1", "R2"):
        raise ValueError(relation)
    input_scale = 1 if relation == "R1" else 10
    structural = len(national["rows"]) == len(local["rows"]) and all(
        _row_corresponds(n, l, relation) for n, l in zip(national["rows"], local["rows"]))
    for x in _candidates(national, local, relation):
        nv, lv = table_value(national, input_scale * x), table_value(local, x)
        if (nv is None) != (lv is None) or (nv is not None and lv is not None and nv != 10 * lv):
            return {"status": "counterexample", "relation": relation, "rows": len(local["rows"]),
                    "row_correspondence": structural,
                    "counterexample": {"x": x, "national_x": input_scale * x,
                                       "national": _fraction_json(nv), "local": _fraction_json(lv)}}
    if structural:
        return {"status": "ok", "relation": relation, "rows": len(local["rows"]),
                "row_correspondence": True}
    return {"status": "hold", "relation": relation, "rows": len(local["rows"]),
            "row_correspondence": False, "reason": "rowMismatchWithoutBoundaryCounterexample"}


def _label(key):
    law, art, para, item, box = key
    return f"{law}:{art}:{para}:{item}:t{box}"


def scan(tables, pair_specs=PAIR_SPECS):
    """ktax 표 목록에서 명시 짝 9개를 꺼내 비교한다."""
    by = {}
    for t in tables:
        by.setdefault(table_key(t), []).append(t)
    out = []
    for pair_no, (nk, lk, expected_relation, national_form, local_form) in enumerate(pair_specs):
        base = {"pair": pair_no, "national": _label(nk), "local": _label(lk)}
        ns, ls = by.get(nk, []), by.get(lk, [])
        if len(ns) != 1 or len(ls) != 1:
            out.append({**base, "status": "hold", "reason": "tableMissing" if not ns or not ls else "tableAmbiguous"})
            continue
        n, l = ns[0], ls[0]
        if n.get("failed") or l.get("failed") or not n.get("rows") or not l.get("rows"):
            out.append({**base, "status": "hold", "reason": "tableUnreadable"})
            continue
        relation = classify_relation(
            n, l, ((nk, lk, expected_relation, national_form, local_form),))
        if relation is None:
            out.append({**base, "status": "hold", "reason": "relationUnclear"})
            continue
        out.append({**base, **compare_tables(n, l, relation)})
    return out


def run(tables, out, write_if_changed=None):
    results = scan(tables)
    with open(os.path.join(out, "equiv.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
        for result in results:
            fo.write(json.dumps(result, ensure_ascii=False) + "\n")
    mods = emit(results, tables, out, write_if_changed) if write_if_changed else []
    return results, mods


def emit(results, tables, out, write_if_changed):
    """짝마다 행 대응의 전칭 정리 또는 특정 입력 반례 정리를 생성한다."""
    import klawc
    import ktax
    by_key = {table_key(t): t for t in tables}
    mods = []
    for result in results:
        if result["status"] not in ("ok", "counterexample"):
            continue
        pair_no = result["pair"]
        nk, lk, _, _, _ = PAIR_SPECS[pair_no]
        national, local = by_key[nk], by_key[lk]
        relation = result["relation"]
        input_scale = 1 if relation == "R1" else 10
        stem = f"pair_{pair_no}"
        lines = ["import KLawC.Core", "", "/-! 국세·지방세 세율표 함수 동치. 생성됨: 손으로 고치지 말 것. -/",
                 "namespace KLawC.Equivs", "open KLawC.Bracket KLawC.Equiv", "",
                 f"/-- {klawc.lean_doc(result['national'])} -/",
                 f"def {stem}_national : List Row := [" + ", ".join(ktax.lean_row(r) for r in national["rows"]) + "]",
                 f"/-- {klawc.lean_doc(result['local'])} -/",
                 f"def {stem}_local : List Row := [" + ", ".join(ktax.lean_row(r) for r in local["rows"]) + "]", ""]
        if result["status"] == "ok":
            corr = f"Table.corresponds{relation}"
            sound = relation.lower() + "_sound"
            nx = "x" if input_scale == 1 else "10 * x"
            lines += [f"theorem {stem}_rows : {corr} {stem}_national {stem}_local = true := by decide +kernel",
                      f"/-- 모든 자연수 과세표준에서 {relation} 관계가 성립한다. -/",
                      f"theorem {stem}_all (x : Nat) : related 10 (Table.eval {stem}_national ({nx})) (Table.eval {stem}_local x) :=",
                      f"  {sound} {stem}_national {stem}_local {stem}_rows x"]
        else:
            x = result["counterexample"]["x"]
            lines += [f"theorem {stem}_counterexample : ¬ related 10 (Table.eval {stem}_national ({input_scale} * {x})) (Table.eval {stem}_local {x}) := by decide +kernel",
                      f"/-- x = {x}인 반례 때문에 모든 입력의 함수 동치는 성립하지 않는다. -/",
                      f"theorem {stem}_not_all : ¬ (∀ x, related 10 (Table.eval {stem}_national ({input_scale} * x)) (Table.eval {stem}_local x)) :=",
                      f"  counterexample_sound {stem}_national {stem}_local {input_scale} 10 {x} {stem}_counterexample"]
        lines.append("\nend KLawC.Equivs\n")
        mod = f"KLawC.Equivs.P{pair_no:02d}"
        write_if_changed(os.path.join(out, "lean", "KLawC", "Equivs", f"P{pair_no:02d}.lean"), "\n".join(lines))
        mods.append(mod)
    klawc._prune_stale_lean(os.path.join(out, "lean", "KLawC", "Equivs"),
                            {m.rsplit(".", 1)[1] + ".lean" for m in mods})
    return mods


if __name__ == "__main__":
    # 모듈 자체 시험은 독립 회귀 시험을 그대로 실행하기보다 핵심 산술만 작게 고정한다.
    r = {"lo": 10, "hi": None, "base": 3, "thr": 10, "num": 1, "den": 2,
         "lo_in": False, "hi_in": False}
    assert not row_contains(r, 10) and row_contains(r, 11)
    assert table_value({"rows": [r]}, 12) == Fraction(4)
    assert len(PAIR_SPECS) == 9
    print("kequiv ok")

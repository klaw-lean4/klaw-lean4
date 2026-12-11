#!/usr/bin/env python3
"""국세·지방세 세율표 함수 동치 회귀 시험."""
import os
import sys
from fractions import Fraction

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "ksem"))
import kequiv


def row(lo, hi, base, thr, num, den, lo_in=True, hi_in=True):
    return {"lo": lo, "hi": hi, "base": base, "thr": thr, "num": num, "den": den,
            "lo_in": lo_in, "hi_in": hi_in}


def table(law, art, rows, *, para=1, item=0, lead="", header="과세표준", box=0):
    return {"law_name": law, "law": law, "art": art, "para": para, "item": item, "box": box,
            "lead": lead, "header": header, "rows": rows, "failed": []}


# R1: 같은 과세표준에서 국세 함수가 지방세 함수의 10배다.
national_r1 = table("소득세법", 55000, [
    row(0, 100, 0, 0, 1, 10), row(100, None, 10, 100, 1, 5, False, False)],
    lead='거주자의 종합소득에 대한 소득세는 해당 연도의 종합소득과세표준에 다음의 세율을 적용하여 계산한 금액(이하 "종합소득산출세액"이라 한다)을 그 세액으로 한다.',
    header="종합소득 과세표준")
local_r1 = table("지방세법", 92000, [
    row(0, 100, 0, 0, 1, 100), row(100, None, 1, 100, 1, 50, False, False)],
    lead="거주자의 종합소득에 대한 개인지방소득세의 표준세율은 다음 표와 같다.")
assert kequiv.classify_relation(national_r1, local_r1) == "R1"
r1 = kequiv.compare_tables(national_r1, local_r1, "R1")
assert r1["status"] == "ok" and r1["rows"] == 2, r1
assert kequiv.table_value(national_r1, 101) == Fraction(51, 5)
assert kequiv.table_value(local_r1, 101) == Fraction(51, 50)

# R2: 지방 입력 x에 대응하는 국세 입력은 10x이고 출력도 10배다.
national_r2 = table("소득세법", 59000, [
    row(0, 1000, 0, 0, 1, 2), row(1000, None, 500, 1000, 1, 4, False, False)],
    lead="근로소득이 있는 거주자에 대해서는 그 근로소득에 대한 종합소득산출세액에서 다음의 금액을 공제한다.",
    header="근로소득에 대한 종합소득 산출세액")
local_r2 = table("지방세특례제한법", 94000, [
    row(0, 100, 0, 0, 1, 2), row(100, None, 50, 100, 1, 4, False, False)],
    lead="근로소득이 있는 거주자 또는 비거주자에 대해서는 그 근로소득에 대한 종합소득분 개인지방소득 산출세액에서 다음의 금액을 공제한다.",
    header="근로소득에 대한 종합소득분 개인지방소득 산출세액")
assert kequiv.classify_relation(national_r2, local_r2) == "R2"
r2 = kequiv.compare_tables(national_r2, local_r2, "R2")
assert r2["status"] == "ok" and r2["rows"] == 2, r2

# 결함은 경계 ±1 후보에서 실제 함수 반례를 찾아야 한다.
bad_local = {**local_r1, "rows": [dict(r) for r in local_r1["rows"]]}
bad_local["rows"][1]["base"] = 2
bad = kequiv.compare_tables(national_r1, bad_local, "R1")
assert bad["status"] == "counterexample" and bad["counterexample"]["x"] in (100, 101), bad

# 승인된 짝의 정규화된 머리/본문과 정확히 같은 경우만 관계를 고른다.
approved_forms = (
    (("소득세법", 55000, 1, 0, 0), "종합소득 과세표준", national_r1["lead"],
     ("지방세법", 92000, 1, 0, 0), "과세표준", local_r1["lead"], "R1"),
    (("법인세법", 55000, 1, 1000, 0), "과세표준", "내국법인의 경우(제60조의2제1항제1호에 해당하는 내국법인의 경우는 제외한다)",
     ("지방세법", 103020, 1, 1000, 0), "과세표준", "내국법인(「법인세법」 제60조의2제1항제1호에 해당하는 내국법인은 제외한다)의 경우", "R1"),
    (("법인세법", 55000, 1, 2000, 0), "과세표준", "제60조의2제1항제1호에 해당하는 내국법인의 경우",
     ("지방세법", 103020, 1, 2000, 0), "과세표준", "「법인세법」 제60조의2제1항제1호에 해당하는 내국법인의 경우", "R1"),
    (("소득세법", 104000, 1, 8000, 0), "양도소득과세표준", "제104조의3에 따른 비사업용 토지",
     ("지방세법", 103003, 1, 8000, 0), "과세표준", "「소득세법」 제104조의3에 따른 비사업용 토지(제5항제3호 단서에 해당하는 경우를 포함한다)", "R1"),
    (("소득세법", 104000, 1, 9000, 0), "양도소득과세표준", "제94조제1항제4호다목 및 라목에 따른 자산 중 제104조의3에 따른 비사업용 토지의 보유 현황을 고려하여 대통령령으로 정하는 자산",
     ("지방세법", 103003, 1, 9000, 0), "과세표준", "「소득세법」 제94조제1항제4호다목 및 라목에 따른 자산 중 대통령령으로 정하는 자산", "R1"),
    (("소득세법", 104000, 1, 11000, 0), "양도소득과세표준", '제94조제1항제3호가목 및 나목에 따른 자산 가. 소유주식의 비율ㆍ시가총액 등을 고려하여 대통령령으로 정하는 대주주(이하 이 장에서 "대주주"라 한다)가 양도하는',
     ("지방세법", 103003, 1, 11000, 0), "과세표준", '「소득세법」 제94조제1항제3호가목 및 나목에 따른 자산 가. 「소득세법」 제104조제1항제11호가목에 따른 대주주(이하 이 절에서 "대주주"라 한다)가 양도하는', "R1"),
    (("소득세법", 104000, 1, 14000, 0), "양도소득과세표준", "제94조제1항제6호에 따른 신탁 수익권",
     ("지방세법", 103003, 1, 14000, 0), "과세표준", "「소득세법」 제94조제1항제6호에 따른 신탁 수익권", "R1"),
    (("소득세법", 118011, 1, 1000, 0), "양도소득과세표준", "제94조제1항제3호가목 및 나목, 같은 항 제4호다목 및 라목에 따른 주식등",
     ("지방세법", 103003, 8, 0, 0), "과세표준", "「소득세법」 제118조의9에 따라 양도소득으로 보는 주식 등의 평가이익에 대한 세율은 다음 표와 같다.", "R1"),
    (("소득세법", 59000, 1, 0, 0), "근로소득에 대한 종합소득 산출세액", national_r2["lead"],
     ("지방세특례제한법", 94000, 1, 0, 0), "근로소득에 대한 종합소득분 개인지방소득 산출세액", local_r2["lead"], "R2"),
)
for nk, nh, nl, lk, lh, ll, relation in approved_forms:
    n = table(nk[0], nk[1], [row(0, None, 0, 0, 1, 1)], para=nk[2], item=nk[3], box=nk[4], header=nh, lead=nl)
    l = table(lk[0], lk[1], [row(0, None, 0, 0, 1, 1)], para=lk[2], item=lk[3], box=lk[4], header=lh, lead=ll)
    assert kequiv.classify_relation(n, l) == relation, (nk, lk)

# 부정·부분문자열 sibling, 한쪽 변경, 목록 밖 짝은 모두 보류한다.
negative_header = ({**national_r1, "header": "과세표준이 아닌 금액"},
                   {**local_r1, "header": "과세표준이 아닌 금액"})
assert kequiv.classify_relation(*negative_header) is None
substring_header = ({**national_r1, "header": "종합소득 과세표준 참고"}, local_r1)
assert kequiv.classify_relation(*substring_header) is None
one_side_changed = (national_r1, {**local_r1, "lead": local_r1["lead"] + " 다만 예외로 한다."})
assert kequiv.classify_relation(*one_side_changed) is None
unlisted = ({**national_r1, "art": 55001}, local_r1)
assert kequiv.classify_relation(*unlisted) is None

print("kequiv test ok")

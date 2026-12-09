"""코드 리뷰에서 나온 결함의 회귀 테스트. 실행: python3 -I tests/test_regressions.py"""
import os, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "ksem"))
import klawc, ksem, ksemcheck

def L(i, name, arts): return {"id": i, "name": name, "kind": "", "articles": arts}
def A(code, text, paras=()): return {"code": code, "text": text, "deleted": False, "paras": list(paras)}
def P(no, text="", items=()): return {"no": no, "text": text, "items": list(items), "deleted": False}

# 일반 명사 '품목'은 인용이 아니다
assert ksem.lex_refs("수입업자는 품목을 신고하여야 한다")[1] == []
assert ksem.lex_refs("제1호가목에 따른 자 및 나목의 자")[1] == ["제1호가목", "나목"]
# 산술 괄호는 지우지 않고 토큰으로 남긴다 (arith 를 줄 때). 주지 않으면 예전처럼 버린다
_ar = []
assert ksem.lex_refs("한도금액(A × B)을 계산한다", _ar)[0] == "한도금액⟦E0⟧을 계산한다" and _ar == ["A × B"]
assert ksem.lex_refs("한도금액(A × B)을 계산한다")[0] == "한도금액을 계산한다"
assert ksem.analyze_text("공급가액은 받은 금액에 110분의 100을 곱한 금액으로 한다.")[0]["calc"][0]["expr"][2] == ["num", 10, 11, "rate"]
# 앞 어절에 붙은 산술 괄호는 이름의 설명: 이름에서 토큰을 떼고 식은 paren_arith 에 (#14 리뷰)
_r = ksem.analyze_text("공제액은 한도금액(A + B)에 100분의 20을 곱한 금액으로 한다.")[0]
assert _r["calc"][0]["expr"][1] == ["var", "한도금액"] and _r["paren_arith"][0]["expr"] == ["add", ["var", "A"], ["var", "B"]], _r
# '나'는 '또는', '와'는 '및'
assert ksem.analyze_text("사업자나 근로자는 신고하여야 한다")[0]["ir"][0]["subj"] == "(사업자 또는 근로자)"
assert ksem.analyze_text("사업자와 근로자는 신고하여야 한다")[0]["ir"][0]["subj"] == "(사업자 및 근로자)"
# 들여쓴 행정규칙 본문도 항을 잃지 않는다
assert [(a["code"], len(a["paras"])) for a in klawc.articles_from_text("\n  제2조(보존) ① 가.\n② 나.")] == [(2000, 2)]
# 특칙 대조는 정확한 조 번호, 다른 법 인용 제외
assert not ksemcheck.ref_points_to(["제3조의2"], 3000)
assert not ksemcheck.ref_points_to(["「민법」 제3조"], 3000)
assert ksemcheck.ref_points_to(["제3조제1항"], 3000)
# 인용 해석: 같은 법 / 이 영 / 목록 이어짐 / 상대 항·호
law = L("1", "시험법", [A(2000, "제2조"), A(3000, "제3조", [P(1), P(2)])])
dec = L("2", "시험법 시행령", [A(1000, "제1조 법 제2조 및 같은 법 제9조에 따른다. 이 영 제9조에 따른다. 「민법」 제2조 및 제3조에 따른다."),
                              A(4000, "제4조", [P(1, "① 제5항에 따라 한다. 제1항제2호에 따른다.")])])
got = [(r["dst_name"], r["dst_art"], r["dst_para"], r["dst_item"]) for r in klawc.resolve([law, dec])[0]]
assert got == [("시험법", 2000, 0, 0), ("시험법", 9000, 0, 0), ("시험법시행령", 9000, 0, 0), ("민법", 2000, 0, 0),
               ("민법", 3000, 0, 0), ("시험법시행령", 4000, 5, 0), ("시험법시행령", 4000, 1, 2000)], got
# 중복 조문: 커널처럼 모든 사본을 본다 (삭제 사본 + 살아 있는 사본 → 삭제 결함 아님)
dup = L("3", "중복법", [{"code": 3000, "text": "제3조 삭제", "deleted": True, "paras": []},
                       A(3000, "제3조", [P(1)]), A(4000, "제4조 제3조제1항에 따른다")])
refs, dl, j = klawc.resolve([dup])
faults, ok = klawc.check([dup], refs, dl, j)
assert [f["kind"] for f in faults] == ["duplicateArticle"] and len(ok) == 1
# 제목 없는 조 머리말은 조문내용에서만 뗀다
assert ksem.clean("제3조 국민은 납세의 의무를 진다.", True) == "국민은 납세의 의무를 진다."
assert ksem.clean("제3조를 위반한 자") == "제3조를 위반한 자"
# Lean 식별자·주석
assert klawc.lean_ident("ab-1.x") == "Lab_1_x" and "/-" not in klawc.lean_doc("a /- b -/ c")
print("ok")

# ---- 남은 작업 추가분 ----
import ksemcheck as S
from fractions import Fraction as F
# 수치: 단위 환산, 구간, 비율
assert S.quantities("위원의 임기는 2년으로 한다") == {"month": (F(24), F(24))}
assert S.quantities("30일 이내에 신고하여야 한다") == {"day": (F(0), F(30))}
assert S.quantities("재적의원 3분의 2 이상의 찬성") == {"ratio": (F(2, 3), None)}
assert S.quantities("1천만원 이하의 벌금") == {"won": (F(0), F(10 ** 7))}
assert S.quantities("3천만원 이하") == {"won": (F(0), F(3 * 10 ** 7))}
# 조건 원자: 부정형과 긍정형이 같은 원자
assert S.cond_atom("청구인이 요청하는 경우")[0] == S.cond_atom("청구인이 요청하지 아니한 경우")[0]
assert S.cond_atom("청구인이 요청하지 아니한 경우")[1] is True
# 부칙 개정규정 인용
law = {"id": "9", "name": "부칙시험법", "kind": "", "articles": [{"code": 3000, "text": "제3조", "deleted": False, "paras": []}],
       "addendum": "이 법은 공포한 날부터 시행한다. 다만, 제3조의 개정규정은 2026년 1월 1일부터 시행하고, 제9조의 개정규정은 2026년 3월 1일부터 시행한다."}
f, _ = klawc.check([law], [], [], [])
assert [x["dst_art"] for x in f if x["kind"] == "addendumDangling"] == [9000]
print("ok2")

# --- 2026-12-09 원문 대조에서 나온 결함 ---
# '「X」 중 제N조' 는 X 를 가리킨다 (자기 법으로 잘못 연결하지 않음)
med = L("10", "의료법 시행령", [A(11000, "제11조")])
own = L("11", "유사업자 규칙", [A(17000, "제17조 「의료법 시행령」 중 제11조를 준용한다.")])
r = [x for x in klawc.resolve([med, own])[0] if x["src"] == "11"]
assert r and r[0]["dst"] == "10", r
# 준용 간선은 '~를 준용한다'의 목적어만: '에 따라 준용되는' 되짚기와 괄호 속 인용은 아니다
assert klawc.JUNYONG_OBJ.match("를 준용한다") and klawc.JUNYONG_OBJ.match("부터 제14조까지 및 제14조의2의 규정을 준용한다")
assert not klawc.JUNYONG_OBJ.match("제1항에 따라 준용되는 제15조")
a = L("20", "순환법", [A(50000, "제50조", [P(1, "① 제52조제1항을 준용한다.")]),
                      A(52000, "제52조", [P(1, "① 제50조제1항에 따라 준용되는 제3조를 위반한 때")])])
refs, dl, j = klawc.resolve([a])
assert not [f for f in klawc.check([a], refs, dl, j)[0] if f["kind"] == "junyongCycle"]
# 적합 요건 탐지 (Lean fit_resolves 로 해소되는 쌍)
assert ksemcheck.FIT_RX.search("그내용을검토하여이법에적합")
# 위헌결정 뒤 개정 표지가 있는 조는 '현행 원문에 남음'과 따로 센다 (#8, #33 리뷰)
import tempfile
_DETC_KINDS = {"unconstitutionalInForce", "unconstitutionalAmendedAfter"}
def _detc(xml, arts, snap="20261209"):
    with tempfile.TemporaryDirectory() as td:
        with open(os.path.join(td, "d.xml"), "w", encoding="utf-8") as f:
            f.write(xml)
        o, _ = klawc.detc_check([td], [L("50", "시험의료법", arts)], snap)
    assert {x["kind"] for x in o} <= _DETC_KINDS, o
    return {x["art"]: x for x in o}
def _wh(arts, date="<종국일자>20050331</종국일자>"):
    return ("<DetcService><사건번호>2003헌바71</사건번호>" + date +
            f"<심판대상조문>「시험의료법」 {arts}</심판대상조문><주문>「시험의료법」 {arts}는 헌법에 위반된다.</주문></DetcService>")
# 조 본문 표지: 늦은 개정은 따로, 표지 없음은 기존 종류
_o = _detc(_wh("제25조, 제27조"), [A(25000, "제25조 ① 신고하여야 한다. <개정 2008. 2. 29., 2019. 8. 27.>"), A(27000, "제27조 ① 의료행위를 할 수 없다.")])
assert (_o[25000]["kind"], _o[27000]["kind"]) == ("unconstitutionalAmendedAfter", "unconstitutionalInForce"), _o
assert "현행 원문에 아직 있다" in _o[25000]["msg"] and "20190827" in _o[25000]["msg"], _o[25000]["msg"]
assert "개정 표지 없음" in _o[27000]["msg"], _o[27000]["msg"]
# 경계: 결정보다 이른 개정, 결정일과 같은 날 개정은 '뒤'가 아니다
_o = _detc(_wh("제25조, 제27조"), [A(25000, "제25조 ① 신고하여야 한다. <개정 2003. 1. 1.>"), A(27000, "제27조 ① 할 수 없다. <개정 2005. 3. 31.>")])
assert _o[25000]["kind"] == _o[27000]["kind"] == "unconstitutionalInForce", _o
# 종국일자가 '2005. 3. 31.'처럼 0채움 없이 와도 같은 날짜로 읽는다
_o = _detc(_wh("제25조", "<종국일자>2005. 3. 31.</종국일자>"), [A(25000, "제25조 ① 신고하여야 한다. <개정 2019. 8. 27.>")])
assert _o[25000]["decided"] == "20050331" and _o[25000]["kind"] == "unconstitutionalAmendedAfter", _o
# 항·호·목에만 있는 표지, 여러 표지 형태([전문개정], [본조신설], [제목개정], 〔 〕, 【 】)
_arts = [A(25000, "제25조", [P(1, "① 신고하여야 한다. <개정 2019. 8. 27.>")]),
         A(27000, "제27조", [P(1, "① 다음 각 호", [{"no": 1, "text": "1. 진료", "subs": [{"no": 1, "text": "가. 처방 〔개정 2010. 1. 1.〕"}]}])]),
         A(28000, "제28조 할 수 없다. [전문개정 2011. 4. 7.]"), A(29000, "제29조 할 수 없다. [본조신설 2015. 1. 28.]"),
         A(30000, "제30조 할 수 없다. [제목개정 2012. 5. 1.]"), A(31000, "제31조 할 수 없다. 【개정 2013. 6. 1.】")]
_o = _detc(_wh("제25조, 제27조, 제28조, 제29조, 제30조, 제31조"), _arts)
assert {k: (v["kind"], v["amended"]) for k, v in _o.items()} == {
    25000: ("unconstitutionalAmendedAfter", "20190827"), 27000: ("unconstitutionalAmendedAfter", "20100101"),
    28000: ("unconstitutionalAmendedAfter", "20110407"), 29000: ("unconstitutionalAmendedAfter", "20150128"),
    30000: ("unconstitutionalAmendedAfter", "20120501"), 31000: ("unconstitutionalAmendedAfter", "20130601")}, _o
# 불합치는 시한 경과 문장을 유지하고 개정 표지를 덧붙인다
_o = _detc("<DetcService><사건번호>2003헌바71</사건번호><종국일자>20050331</종국일자>"
           "<심판대상조문>「시험의료법」 제25조</심판대상조문><주문>「시험의료법」 제25조는 헌법에 합치되지 아니한다. 2006. 12. 31.을 시한으로 개정될 때까지 계속 적용된다.</주문></DetcService>", _arts[:1])
assert _o[25000]["kind"] == "unconstitutionalAmendedAfter" and "시한 20061231 경과" in _o[25000]["msg"] and "20190827" in _o[25000]["msg"], _o
print("ok3")

# 문장 안의 예외("직접 진료하지 아니하고는")는 예외 원자다. 빠뜨리면 무조건 금지로 읽혀 B 등급 오탐이 난다 (산림보호법 제21조의12②)
_law = {"id": "9", "name": "시험법", "kind": "", "articles": []}
_res = [{"ok": True, "role": "main", "unit": "para", "art": 1000, "para": 2, "item": 0, "sent": 0, "text": "t", "refs": [],
         "readings": 1, "ir": [{"mod": "PROH", "subj": "나무의사", "obj": "처방전등", "verb": "발급", "conds": [],
                                "excs": ["자기가 직접 진료하지 아니하고는"], "args": []}]}]
_n = ksemcheck.law_records(_law, _res, {"fam": "f", "level": 1})[0][0]
assert _n["excs"] and "진료" in _n["excs"][0], _n["excs"]
# 한정어 비교: 금지의 한정어가 의무 쪽에 없으면 공존 (Restrict.coexist), 모두 있으면 피할 수 없음
assert not ksemcheck.covers([], ["화물창에"]) and ksemcheck.covers(["개체별로"], [])
print("ok4")

# 수치 추출: 날짜·주기·괄호 보충·목록은 범위가 아니다 (수치 불일치 오탐 원인)
_q = ksemcheck.quantities
assert _q("2025년 1월 1일을 기준으로 3년마다 그 타당성을 검토하여야 한다") == {}
assert _q("2011년 6월 30일까지 제출하여야 한다") == {}
assert _q("홍보를 담당하는 5명(4급 1명, 5급 3명), 그 밖의 정원 중 29명은 임기제공무원으로 임용할 수 있다") == {}
assert _q("30일 이내에 신고하여야 한다") == {"day": (0, 30)}
assert _q("1년 이상 5년 이하의 징역") == {"month": (12, 60)}
assert _q("매년 2월 말까지 결산보고서를 제출하여야 한다") == {}
assert _q("12월말까지 제출한다") == {}
assert _q("1주일에 80시간을 초과하여 근무하게 할 수 없다") == {}
assert _q("1년 6개월 이내") == {"month": (0, 18)}
# 인용 자리표시는 실제 인용문으로: 다른 조문을 가리키는 주어가 같아 보이면 안 된다
assert ksemcheck.unref("⟦R0⟧에 따른 위원", ["제3조 제1항"]) == "제3조제1항에 따른 위원"
assert ksemcheck.unref("⟦R1⟧", ["a"]) == "⟦R1⟧"
print("ok5")

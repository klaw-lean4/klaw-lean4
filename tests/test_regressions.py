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
# 자기 조 안의 준용은 순환이 아니다 (#5): 항이 자기 조 전체를 준용, 조가 자기 자신을 준용
def _cyc(l):
    refs, dl, j = klawc.resolve([l])
    return [f for f in klawc.check([l], refs, dl, j)[0] if f["kind"] == "junyongCycle"]
assert not _cyc(L("21", "자기조법", [A(6000, "제6조", [P(1, "① 위원을 둔다."), P(2, "② 위원의 임기는 제6조를 준용한다.")])]))
assert not _cyc(L("22", "자기조법2", [A(31000, "제31조 점검은 제31조를 준용한다.")]))
# 다른 조 사이의 상호 준용은 그대로 순환으로 보고한다
assert len(_cyc(L("23", "상호법", [A(25000, "제25조", [P(1, "① 제31조를 준용한다.")]),
                                  A(31000, "제31조", [P(1, "① 제25조제1항을 준용한다.")])]))) == 1
# 간접 순환은 잡는다: ①이 ②를, ②가 조 전체를 준용하면 ①→②→조→① (#29 리뷰)
assert len(_cyc(L("24", "간접법", [A(6000, "제6조", [P(1, "① 제6조제2항을 준용한다."), P(2, "② 제6조를 준용한다.")])]))) == 1
# 조 전체를 준용하는 항이 있어도 다른 항끼리의 상호 준용은 잡는다
assert len(_cyc(L("25", "항순환법", [A(6000, "제6조", [P(1, "① 제6조제3항을 준용한다."), P(2, "② 제6조를 준용한다."),
                                                      P(3, "③ 제6조제1항을 준용한다.")])]))) == 1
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
# 과태료 상한: '법 제99조 및 제100조' 의 뒤 조도 상한으로 본다 (#4)
import kfine
_pl = L("40", "건설시험법", [A(99000, "제99조 ① 500만원 이하의 과태료를 부과한다."), A(100000, "제100조 ① 1천500만원 이하의 과태료를 부과한다.")])
_pl["kind"] = "법률"
_dl = L("41", "건설시험법 시행령", [A(89000, "제89조 법 제99조 및 제100조에 따라 과태료 1천500만원을 부과한다.")])
_dl["kind"] = "대통령령"
_fs = kfine.check_fines([_pl, _dl], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert [(f["amount"], f["cap"]) for f in _fs] == [(15_000_000, 15_000_000)], _fs
# 정의어의 겹낫표 인용은 원문으로 되돌려 묶고, 다른 정의를 가리키기만 하는 재인용 정의는 비교에서 뺀다 (#3)
def _defunit(t, art, item):
    r = ksem.analyze_text(t)[0]; r.update({"unit": "item", "art": art, "para": 1, "item": item, "text": t}); return r
_defs = ksemcheck.law_records({"id": "9", "name": "시험지침", "kind": ""},
                              [_defunit("「관외 승진전출자」란 다른 기관으로 승진하여 전출하는 자를 말한다.", 2000, 1000),
                               _defunit("「관외 감찰전출자」란 감찰 결과에 따라 전출하는 자를 말한다.", 2000, 2000),
                               _defunit("\"항공기\"란 제6조제9호에 따른 항공기를 말한다.", 100000, 1000)], {"fam": "f", "level": 4})[2]
assert [d["term"] for d in _defs] == ["관외승진전출자", "관외감찰전출자"], _defs
# 수치 한정어는 구간으로 비교: '30일 이내' 의무는 '60일 이내' 금지를 피할 수 없고, '10일 이내' 금지는 11일째에 피한다
assert ksemcheck.covers(["30일이내에"], ["60일이내에"])
_c, _w = ksemcheck.covers_detail(["30일이내에"], ["10일이내에"])
assert not _c and _w["t"] == 11 and _w["wa"] == [0, 30] and _w["wb"] == [0, 10]
assert ksemcheck.covers_detail(["30일이내에"], ["화물창에"]) == (False, None)
# 특별법 우선: 요건이 더 구체적인 쪽이 특별, 해소 근거가 Lean 정리 이름을 단다
assert "Specialis" in ksemcheck.SPECIALIS_WHY
# Checks 모듈 접두어는 종류마다 달라야 한다 (과태료 P와 원문 표지 해소가 같은 P를 써서 P0.lean을 덮어쓴 적이 있다)
import re as _re
_fl = _re.findall(r'flush\("([A-Z]+)"', open(os.path.join(os.path.dirname(os.path.abspath(ksemcheck.__file__)), "ksemcheck.py"), encoding="utf-8").read())
assert len(_fl) == len(set(_fl)), _fl
# 별표 표 안의 구간 기준 금액은 과태료가 아니다: 비고의 'N원 이하', 칸이 줄바꿈된 '초과', 괄호 속 금액 (#4)
assert kfine.table_fines("비고\n   마. 조사권의 대상인 경우: 100억원 이하\n") == []
assert kfine.table_fines("│   │   │가. 수입금액이 1,000억원  │\n\n│   │   │초과인 경우: 2,000만원    │") == [20_000_000]
assert kfine.table_fines("┃ │ (20억원 초     │ (5억원 이하)   ┃\n┃ │과)             │                ┃") == []
assert kfine.table_fines("    가. 상시근로자 50명(10억원) 이상 100명(40억원) 미만: 100분의 90") == []
# 과태료 범위 끝값과 괄호 속 과태료 금액은 그대로 둔다 (#4 2차 대조: 도로교통법 '9만원(10만원)', 'N만원 이상 M만원 이하')
assert kfine.table_fines("│법 제47조 │10만원 이상 100만원 이하 │") == [1_000_000]
assert kfine.table_fines("│주차를 한 │9만원(10만원) │") == [90_000, 100_000]
assert kfine.table_fines("│ │과태료 금액 │\n│ │50만원 │") == [500_000]
# 칸 안에서 줄이 바뀐 과태료 범위와 'N원 이하' 만 적힌 금액 칸 (#4 3차 대조: 옥외광고물법·화물자동차법 시행령 별표)
assert kfine.table_fines("│ │50만원 이상 │\n│ │100만원 이하 │") == [1_000_000]
assert kfine.table_fines("│2) 준수사항을 위반한 경우 │ │500만원 이하 │") == [5_000_000]
assert kfine.table_fines("┃ │ (100억원 초과,   ┃\n┃ │ 1,000억원 이하 ) ┃") == []
# 별표 행의 근거 칸이 가리키는 조의 상한을 쓴다 (#28: 건설산업기본법 시행령 별표 7 타목, 근거 법 제98조의2)
_pl2 = L("42", "근거시험법", [A(98002, "제98조의2 ① 2천만원 이하의 과태료를 부과한다."), A(99000, "제99조 ① 500만원 이하의 과태료를 부과한다.")])
_pl2["kind"] = "법률"
_dl2 = L("43", "근거시험법 시행령", [A(89000, "제89조 법 제99조에 따른 과태료의 부과기준은 별표 7과 같다.")])
_dl2["kind"] = "대통령령"
_dl2["annexes"] = [{"kind": 1, "code": 7000, "title": "과태료의 부과기준", "text":
    "┠────┼────┼────┨\n┃타. 관리의무를 이행하지 않은 경우 │법 제98조의 │1500만원 ┃\n\n\n┃ │2제1호 │ ┃\n┠────┼────┼────┨\n┃하. 신고하지 않은 경우 │법 제99조 │300만원 ┃\n┠────┼────┼────┨"}]
_fs2 = kfine.check_fines([_pl2, _dl2], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert sorted((f["amount"], f["cap"], f["src"]) for f in _fs2) == [(3_000_000, 5_000_000, "annex-row"), (15_000_000, 20_000_000, "annex-row")], _fs2
# 가로줄도 칸 경계 줄도 없이 빈 줄로만 나눈 표: '가.' '나.' 항목 표지에서 새 행이 시작되어 행마다 자기 근거 상한을 쓴다 (#43 리뷰)
_dl3 = L("44", "근거시험법 시행령", [A(89000, "제89조 법 제99조에 따른 과태료의 부과기준은 별표 7과 같다.")])
_dl3["kind"] = "대통령령"
_dl3["annexes"] = [{"kind": 1, "code": 7000, "title": "과태료의 부과기준", "text":
    "┃가. 신고 위반 │법 제99조 │300만원 ┃\n\n┃나. 관리 위반 │법 제98조의2 │1500만원 ┃"}]
_fs3 = kfine.check_fines([_pl2, _dl3], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert sorted((f["amount"], f["cap"], f["src"], f["ambiguous"]) for f in _fs3) == [(3_000_000, 5_000_000, "annex-row", False), (15_000_000, 20_000_000, "annex-row", False)], _fs3
# 15번째 이후 목('하.' 다음 '거.')도 새 행으로 끊는다 (#43 리뷰)
_t3b = "┃하. 신고 위반 │법 제99조 │300만원 ┃\n┃거. 관리 위반 │법 제98조의2 │1500만원 ┃"
assert "제98조의2" not in kfine.row_text(_t3b, _t3b.index("300만원")) and "제99조" not in kfine.row_text(_t3b, _t3b.index("1500만원"))
# 한 행 안에 세로로 쌓인 1차·2차·3차 금액 줄은 표지가 없으므로 같은 행으로 잇는다 (#43 리뷰: 실데이터 표본)
_t4 = "┃가. 신고 위반 │법 제99조 │100만원 ┃\n┃ │ │200만원 ┃\n┃ │ │300만원 ┃\n┠────┼────┼────┨\n┃나. 관리 위반 │법 제98조의2 │1500만원 ┃"
assert "제99조" in kfine.row_text(_t4, _t4.index("300만원")) and "제98조의2" not in kfine.row_text(_t4, _t4.index("300만원"))
assert kfine.row_span(_t4, _t4.index("100만원")) == (0, 2)
# 근거 조 하나에 항마다 상한이 다르면 큰 값을 쓰고 ambiguous 로 둔다
_pl5 = L("45", "근거시험법", [A(99000, "제99조 ① 500만원 이하의 과태료를 부과한다. ② 300만원 이하의 과태료를 부과한다.")])
_pl5["kind"] = "법률"
_dl3["annexes"][0]["text"] = "┃가. 신고 위반 │법 제99조 │400만원 ┃"
_fs5 = kfine.check_fines([_pl5, _dl3], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert [(f["amount"], f["cap"], f["src"], f["ambiguous"]) for f in _fs5] == [(4_000_000, 5_000_000, "annex-row", True)], _fs5
# 표지 없이 빈 줄로만 나뉜 두 행: 금액 줄에 적힌 근거 조를 쓴다 (#43 리뷰 반례)
_pl7 = L("47", "근거시험법", [A(10000, "제10조 ① 50만원 이하의 과태료를 부과한다."), A(12000, "제12조 ① 300만원 이하의 과태료를 부과한다.")])
_pl7["kind"] = "법률"
_dl3["annexes"][0]["text"] = "┃ 신고 위반 │법 제10조제1항 │60만원 ┃\n\n┃ 관리 위반 │법 제12조제1항 │300만원 ┃"
_fs7 = kfine.check_fines([_pl7, _dl3], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert all(f["cap"] == max(f["row_caps"]) for f in _fs7 + _fs5 if f["src"] == "annex-row")
assert kfine._ROW_MARK_RX.match(" 거. 신고 ") and kfine._ROW_MARK_RX.match(" 허) 신고 ")  # 15번째 이후 목 (#43 리뷰)
assert not kfine._ROW_MARK_RX.match(" 및. 신고 ") and not kfine._ROW_MARK_RX.match(" 등) 신고 ")
assert sorted((f["amount"], f["cap"], f["ambiguous"]) for f in _fs7) == [(600_000, 500_000, False), (3_000_000, 3_000_000, False)], _fs7
# 금액이 근거 아랫줄에 쌓인 꼴: 가장 가까운 위 근거 줄을 쓰고 ambiguous (#43 리뷰)
_dl3["annexes"][0]["text"] = "┃ 신고 위반 │법 제10조제1항 │ ┃\n┃ │ │60만원 ┃\n\n┃ 관리 위반 │법 제12조제1항 │ ┃\n┃ │ │300만원 ┃"
_fs8 = kfine.check_fines([_pl7, _dl3], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert sorted((f["amount"], f["cap"], f["ambiguous"]) for f in _fs8) == [(600_000, 500_000, True), (3_000_000, 3_000_000, True)], _fs8
# 위반 칸이 의무 조('법 제11조를 위반하여')를 인용해도 근거 둘로 세지 않는다: 상한 있는 조만 센다 (#43 서버 대조)
_dl3["annexes"][0]["text"] = "┃ 법 제11조를 위반한 경우 │법 제10조제1항 │60만원 ┃\n┃ │ │ ┃"
_pl9 = L("49", "근거시험법", [A(10000, "제10조", [P(1, "① 50만원 이하의 과태료를 부과한다."), P(2, "② 100만원 이하의 과태료를 부과한다.")]), A(11000, "제11조 신고하여야 한다.")])
_pl9["kind"] = "법률"
_fs9 = kfine.check_fines([_pl9, _dl3], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert [(f["amount"], f["cap"], f["ambiguous"]) for f in _fs9] == [(600_000, 500_000, False)], _fs9
assert "┃" not in _fs9[0]["row"], _fs9  # 줄 단위 분기가 아니라 행 전체 경로를 탔다
# 의무 조의 항('법 제11조제1항을 위반')은 조 전체에도 상한이 없으니 para_fallback 이 아니다 (#43 서버 대조: 11,327건 부풀림)
_dl3["annexes"][0]["text"] = "┃ 법 제11조제1항을 위반한 경우 │법 제10조제1항 │60만원 ┃\n┃ │ │ ┃"
_fs9b = kfine.check_fines([_pl9, _dl3], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert [(f["cap"], f["para_fallback"]) for f in _fs9b] == [(500_000, False)], _fs9b
# 근거 칸이 항까지 적으면 그 항의 상한만 쓴다 (#39 3번: 수목원정원법 제24조② 10만원이 조 최댓값 100만원으로 잡히던 것)
_pl6 = L("46", "근거시험법", [A(99000, "제99조", [P(1, "① 500만원 이하의 과태료를 부과한다."), P(2, "② 300만원 이하의 과태료를 부과한다.")])])
_pl6["kind"] = "법률"
_dl3["annexes"][0]["text"] = "┃가. 신고 위반 │법 제99조제2항 │400만원 ┃\n┠────┼────┨\n┃나. 보고 위반 │법 제99조제1항 │400만원 ┃\n┠────┼────┨\n┃다. 관리 위반 │법 제99조제3항 │400만원 ┃"
_fs6 = kfine.check_fines([_pl6, _dl3], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert sorted((f["cap"], f["ambiguous"]) for f in _fs6) == [(3_000_000, False), (5_000_000, False), (5_000_000, True)], _fs6
# 사유 필드: 없는 항(제3항)은 조 전체로 돌아가 para_fallback, 상한이 갈려 caps-differ (#43 리뷰)
assert sorted((f["cap"], tuple(f["amb_reason"]), f["para_fallback"]) for f in _fs6) == [
    (3_000_000, (), False), (5_000_000, (), False), (5_000_000, ("caps-differ",), True)], _fs6
# 항의 구간은 펴지 않고 조 단위로, 가운뎃점은 나열로 (#43 리뷰)
assert kfine._paras_at("제1항 내지 제3항", 0) is None and kfine._paras_at("제1항부터 제3항까지", 0) is None
assert kfine._paras_at("제1항~제3항", 0) is None and kfine._paras_at("제1항·제3항", 0) == frozenset({1, 3})
assert kfine._paras_at("제1항ㆍ제3항", 0) == frozenset({1, 3})  # 한글 호환 가운뎃점(U+318D)
assert kfine._paras_at("제1항제2호ㆍ제3호 및 같은 조 제2항부터 제7항까지", 0) is None
# 근거 칸이 없는 별표는 예전처럼 본문 인용 상한을 쓴다
_dl3["annexes"][0]["text"] = "┃가. 신고 위반 │300만원 ┃"
_fs3 = kfine.check_fines([_pl2, _dl3], lambda k, n: 2 if k == "대통령령" else 1, lambda l: [(a["code"], 0, 0, a["text"]) for a in l["articles"]])
assert [(f["amount"], f["cap"], f["src"]) for f in _fs3] == [(3_000_000, 5_000_000, "annex-cited")], _fs3
# 가로줄 없이 글자 없는 칸 경계 줄로 행을 나눈 표: 그 줄을 넘어 다음 행과 잇지 않는다
_t3 = "┃가. 신고 위반 │법 제99조 │300만원 ┃\n┃ │ │ ┃\n┃나. 관리 위반 │법 제98조의2 │1500만원 ┃"
assert "제98조의2" not in kfine.row_text(_t3, _t3.index("300만원")) and "제99조" in kfine.row_text(_t3, _t3.index("300만원"))
assert "제99조" not in kfine.row_text(_t3, _t3.index("1500만원"))
# #37 리뷰: 줄바꿈된 '이상' 기준, 이름표 붙은 '과태료: N원 이하'
assert kfine.table_fines("│100억원 │\n│이상 200억원 미만: 10만원 │") == [100_000]
assert kfine.table_fines("│과태료: 100만원 이하│") == [1_000_000]
# 리뷰 사고 절차 문서와 Claude 스킬은 본문이 같다 (#47 리뷰: 한쪽만 고쳐져 어긋나지 않게)
_bd = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "docs", "BRAINSTORMING.md"), encoding="utf-8").read()
_sk = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".claude", "skills", "brainstorming", "SKILL.md"), encoding="utf-8").read()
_strip = lambda t: [ln for ln in t[t.index("# 발산 뒤 수렴"):].split("\n") if "같은 내용을" not in ln]
assert _strip(_bd) == _strip(_sk), "docs/BRAINSTORMING.md 와 .claude/skills/brainstorming/SKILL.md 본문이 다르다"
# 충돌 후보를 조문 쌍 단위로 묶는다 (#7: 방위산업기술 보호지침 제28조① vs ② 28건이 한 그룹)
def _n(law, art, para, item=0):
    return {"law": law, "law_name": "법" + law, "art": art, "para": para, "item": item}
def _c(a, b, grade="C", rd=False):
    return {"grade": grade, "kind": "의무-금지", "scope": "같은 위계", "a_full": a, "b_full": b,
            "a": {"art": S.ksem_label(a)}, "b": {"art": S.ksem_label(b)}, "reading_dependent": rd, "readings_truncated": False}
_cs = [_c(_n("1", 28000, 1, 1000), _n("1", 28000, 2)), _c(_n("1", 28000, 2), _n("1", 28000, 1, 2000), "B", True),
       _c(_n("1", 28000, 1), _n("1", 29000, 1)), _c(_n("2", 5000, 1), _n("1", 28000, 1))]
_gs = S.group_conflicts(_cs)
assert [(G["x"]["art"], G["y"]["art"], G["members"], G["grade"]) for G in _gs] == [
    ("제28조", "제28조", 2, "B"), ("제28조", "제29조", 1, "C"), ("제28조", "제5조", 1, "C")], _gs
assert _gs[0]["reading_dependent"] == 1 and _gs[0]["rep"]["a"]["art"] == "제28조 제2항" and len(_cs) == 4
assert [c["group"] for c in _cs][:2] == [0, 0] and len({c["group"] for c in _cs}) == 3
print("ok5")

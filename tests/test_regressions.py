"""코드 리뷰에서 나온 결함의 회귀 테스트. 실행: python3 -I tests/test_regressions.py"""
import os, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "ksem"))
import klawc, ksem, ksemcheck
import json
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "compiler"))
import lexer as _lx  # N-버전 동작 대조용 (#58)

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
# '…에도 또한 같다'의 '또한'은 부사다. 접속어로 읽으면 앞부분이 접속어로 끝나 늘 문법 실패였다 (#192). '또한'을 뺀 문장과 IR 이 같아야 한다
for _t in ("이를 변경하려는 경우에도 또한 같다.", "공증담당영사의 이동이 있을 때에도 또한 같다."):
    _a, _b = ksem.analyze_text(_t)[0], ksem.analyze_text(_t.replace(" 또한", ""))[0]
    assert _a["ok"] and _a["ir"] == _b["ir"] and _a["rule"] == "same_also", (_t, _a)
# '또한'이 문장 끝 '같다' 바로 앞이 아니면 그대로 접속어다: 이 규칙은 다른 문장을 바꾸지 않는다
assert ksem.lex_pred("갑은 또한 을과 같다")[0] == "same"
# 들여쓴 행정규칙 본문도 항을 잃지 않는다
assert [(a["code"], len(a["paras"])) for a in klawc.articles_from_text("\n  제2조(보존) ① 가.\n② 나.")] == [(2000, 2)]
# #318: 장·절 표제 행("제2장 조직" 등)은 조가 아니다. 줄 단위 제거를 하지 않으면 앞 조문 본문에 섞여 들어온다
assert [(a["code"], a["text"]) for a in klawc.articles_from_text("제1조(목적) 이 규정을 둔다.\n제2장 조직\n제2조(소장) ① 가.")] == [
    (1000, "제1조(목적) 이 규정을 둔다."), (2000, "제2조(소장)")]
#연속된 표제도 모두 제거: "제3장  운  영"·"제1절  도서관자료 수집" 뒤의 제3조가 온전히 살아남는다
assert [(a["code"], a["title"]) for a in klawc.articles_from_text("제3장  운  영\n제1절  도서관자료 수집\n제3조(자료의 수집) 가.")] == [(3000, "자료의 수집")]
# 중간 인용('제2장의 규정', '제2편제1장')은 표제가 아니다: 장·절 뒤에 공백이 없으면 제거하지 않는다
assert [(a["code"], a["text"]) for a in klawc.articles_from_text("제1조(준용) 제2장의 규정을 준용한다.")] == [
    (1000, "제1조(준용) 제2장의 규정을 준용한다.")]
# '제2장 내지 제5장' 인용 구간은 표제가 아닌 본문이다(측정: admrul 표제류 4만여 줄 중 본문 4줄)
_r318 = klawc.articles_from_text("제1조(목적) 가.\n제2장 내지 제5장의 규정은 준용한다.\n제2조(소장) ① 나.")
assert [a["code"] for a in _r318] == [1000, 2000] and "제2장 내지 제5장" in _r318[0]["text"]
# 「」 없이 쓴 행정규칙 이름('…운영지침 제6조')은 말뭉치의 이름과 완전히 같을 때 그 문서로 잇는다 (#53)
_ga = L("71", "공정인상 운영지침", [A(6000, "제6조", [P(2), P(7)])])
_gb = L("72", "시험 업무지침", [A(1000, "제1조 공정인상 운영지침 제6조제2항 및 제7항을 준용한다."),
                               A(2000, "제2조 철도차량기술기준(제11조제2항에 따른 것을 말한다)을 따른다."),
                               A(3000, "제3조 이 기준은 별지로 한다. 시험 기준 제1조에 따른다."), A(11000, "제11조", [P(2)])])
_gc = L("73", "철도차량기술기준", [A(1000, "제1조")])
_gr = [(r["src_art"], r["dst_name"], r["dst_art"], r["dst_para"]) for r in klawc.resolve([_ga, _gb, _gc])[0] if r["src"] == "72"]
# 제7항은 앞 인용의 문서를 잇는다. 괄호 안 조는 자기 문서. 말뭉치에 없는 '시험 기준'은 예전처럼 자기 문서
assert _gr == [(1000, "공정인상운영지침", 6000, 2), (1000, "공정인상운영지침", 6000, 7), (2000, "시험업무지침", 11000, 2),
               (3000, "시험업무지침", 1000, 0)], _gr
# 이름과 조문 사이에 가운뎃점만 있는 낱말이 끼면 이웃이 아니다. 고치기 전에는 빈 낱말이 마지막 낱말이 되어 이웃으로 보았다 (#89 리뷰)
_t = "공정인상 운영지침 ㆍ 제6조"
assert klawc.bare_law_before({"공정인상운영지침": 1}, _t, _t.index("제6조")) is None
_t = "공정인상 운영지침 제6조"
assert klawc.bare_law_before({"공정인상운영지침": 1}, _t, _t.index("제6조")) == "공정인상운영지침"
# 다른 끝말(고시·요령)도 같고, 끝말이 맞아도 말뭉치에 없는 이름은 자기 문서 (#59 리뷰)
_gd = L("74", "시험 표시 고시", [A(2000, "제2조")])
_ge = L("75", "검사 요령", [A(1000, "제1조 시험 표시 고시 제2조를 따른다. 없는 운영 요령 제1조를 따른다.")])
_gr2 = sorted((r["dst_name"], r["dst_art"]) for r in klawc.resolve([_gd, _ge])[0] if r["src"] == "75")
assert _gr2 == [("검사요령", 1000), ("시험표시고시", 2000)], _gr2
# 같은 이름의 문서가 둘이면 어느 쪽인지 모르므로 고르지 않는다(예전처럼 자기 문서). 「」로 쓴 인용은 그대로 (#59 리뷰)
_gf = L("76", "시험 표시 고시", [A(2000, "제2조")])
_gg = L("77", "검사 세칙", [A(1000, "제1조 시험 표시 고시 제2조를 따른다. 「시험 표시 고시」 제2조를 따른다.")])
_gr3 = [(r["dst_name"], r["dst_art"]) for r in klawc.resolve([_gd, _gf, _gg])[0] if r["src"] == "77"]
assert _gr3[0] == ("검사세칙", 2000) and _gr3[1][0] == "시험표시고시", _gr3
# '「X」(제10조, 제12조를 제외한다)': 괄호 안 조는 X 의 조, X 가 말뭉치에 없으면(서식 이름 등) 예전처럼 (#61)
_qa = L("81", "보호사무 운영지침", [A(10000, "제10조"), A(12000, "제12조")])
_qb = L("82", "신고사무 운영지침", [A(1000, "제1조 「보호사무 운영지침」(제10조, 제12조를 제외한다)을 준용한다."),
                                   A(2000, "제2조 「회의록(붙임16)」(제3조에 따라 작성한다)을 둔다."), A(3000, "제3조"),
                                   A(4000, "제4조 「보호사무 운영지침」 제10조를 따른다."),
                                   A(5000, "제5조 「보호사무 운영지침」（제12조를 따른다）을 준용한다.")])
_qr = [(r["src_art"], r["dst_name"], r["dst_art"]) for r in klawc.resolve([_qa, _qb])[0] if r["src"] == "82"]
assert _qr == [(1000, "보호사무운영지침", 10000), (1000, "보호사무운영지침", 12000), (2000, "신고사무운영지침", 3000),
               (4000, "보호사무운영지침", 10000), (5000, "보호사무운영지침", 12000)], _qr
# 괄호 안 둘째 조부터는 나열 경로가 첫 조의 대상을 잇고, '이 지침'이 붙은 조는 제 문서로 간다 (#63 리뷰)
_qm = [[(r["dst_name"], r["dst_art"]) for r in klawc.resolve([L("81", "보호사무 운영지침", [A(10000, "제10조"), A(3000, "제3조")]),
        L("82", "신고사무 운영지침", [A(1000, t), A(3000, "제3조")])])[0] if r["src"] == "82"]
       for t in ("제1조 「보호사무 운영지침」(제10조 및 이 지침 제3조를 따른다)을 준용한다.",
                 "제1조 「보호사무 운영지침」(제10조 및 제3조를 따른다)을 준용한다.")]
assert _qm == [[("보호사무운영지침", 10000), ("신고사무운영지침", 3000)],
               [("보호사무운영지침", 10000), ("보호사무운영지침", 3000)]], _qm  # 둘째: 알려진 한계, 바꾸면 의도한 변화인지 확인
# #74: 위 둘째 꼴의 제3조는 X 의 조인지 지금 문서의 조인지 가를 수 없어 지금 문서를 다른 읽기(alts)로 남긴다.
# 첫 조(괄호 경로)와 '이 지침'이 붙은 조에는 붙이지 않는다
def _q74(x_arts, own_arts, t="제1조 「보호사무 운영지침」(제10조 및 제3조를 따른다)을 준용한다."):
    laws = [L("81", "보호사무 운영지침", [A(c, f"제{c // 1000}조") for c in x_arts]),
            L("82", "신고사무 운영지침", [A(1000, t)] + [A(c, f"제{c // 1000}조") for c in own_arts])]
    refs, dl, j = klawc.resolve(laws)[:3]
    mine = [r for r in refs if r["src"] == "82"]
    faults = [f for f in klawc.check(laws, refs, dl, j)[0] if f["kind"] == "danglingArticle" and f["law"] == "82"]
    return mine, faults
_m, _f = _q74([10000, 3000], [3000])
assert [(r["dst_art"], r.get("alts"), r.get("amb")) for r in _m] == [(10000, None, None), (3000, ["신고사무운영지침"], "paren_list")], _m
# '같은 영'·'같은 규칙'은 마지막 명시 법(갑법)이 아니라 이 조에서 마지막으로 인용한 …령·…규칙이다. 괄호 경로(#65)와 일반 rel 경로 모두 (#119 리뷰)
_sv = [L("1", "갑법", [A(1000, "제1조"), A(3000, "제3조"), A(5000, "제5조")]),
       L("2", "갑법 시행령", [A(3000, "제3조"), A(5000, "제5조"), A(7000, "제7조")]), L("3", "갑법 시행규칙", [A(2000, "제2조")])]
_svr = [[(r["dst_name"], r["dst_art"]) for r in klawc.resolve(_sv + [L("9", "을지침", [A(1000, t)])])[0] if r["src"] == "9"]
        for t in ("제1조 「갑법 시행령」 제3조 및 같은 영 제5조를 따른다.",
                  "제1조 「갑법」 제1조, 같은 법 시행령 제7조 및 같은 영 제5조를 따른다.",
                  "제1조 「갑법」 제1조, 같은 법 시행령 제7조 및 같은 영(제3조는 제외한다)을 따른다.",
                  "제1조 「갑법」 제1조, 같은 법 시행규칙 제2조, 같은 법 제3조 및 같은 규칙 제2조를 따른다.",
                  "제1조 「갑법」 제1조 및 같은 영 제5조를 따른다.")]
assert _svr == [[("갑법시행령", 3000), ("갑법시행령", 5000)],
                [("갑법", 1000), ("갑법시행령", 7000), ("갑법시행령", 5000)],
                [("갑법", 1000), ("갑법시행령", 7000), ("갑법시행령", 3000)],
                [("갑법", 1000), ("갑법시행규칙", 2000), ("갑법", 3000), ("갑법시행규칙", 2000)],
                [("갑법", 1000), ("갑법", 5000)]], _svr  # 마지막: 인용한 영이 없으면 예전처럼 마지막 명시 법
assert _f == [] and _m[1]["dst_name"] == "보호사무운영지침"  # X 에 있으면 X 그대로
_m, _f = _q74([10000], [3000])
assert _f == [] and _m[1]["dst_name"] == "신고사무운영지침" and _m[1]["status_note"] == "ok_ambig", (_m, _f)  # X 에 없고 지금 문서에 있음
_m, _f = _q74([10000], [])
assert [f["dst_art"] for f in _f] == [3000], _f  # 두 읽기 모두에 없을 때만 결함
_m, _f = _q74([10000, 3000], [3000], "제1조 「보호사무 운영지침」(제10조 및 이 지침 제3조를 따른다)을 준용한다.")
assert all("amb" not in r for r in _m), _m  # 이 지침 제3조의 alts 는 예전부터 있던 own 폴백 것이다
# 「X」 뒤 건너뛴 괄호가 조문 목록이면 안의 조도 같은 법의 인용으로 덧붙인다 (#64). 목록 아닌 괄호(해설)는 그대로 둔다
_q64 = [[(r["dst_name"], r["dst_art"]) for r in klawc.resolve([L("90", "지방세기본법", [A(132000, "제132조"), A(133000, "제133조")]),
        L("82", "신고사무 운영지침", [A(1000, t)])])[0] if r["src"] == "82"]
       for t in ("제1조 「지방세기본법」 (제132조 및) 제133조를 따른다.",
                 "제2조 「지방세기본법」(제132조, 제133조) 제135조를 따른다.",
                 "제3조 「지방세기본법」 (제132조 기준) 제133조를 따른다.")]
assert _q64 == [[("지방세기본법", 132000), ("지방세기본법", 133000)],
                [("지방세기본법", 132000), ("지방세기본법", 133000), ("지방세기본법", 135000)],
                [("지방세기본법", 133000)]], _q64
# 괄호 안 둘째 조의 인용 끝 위치는 그 조 끝이다. quote 는 끝에서 30자까지라 끝이 밀리면 뒤 글자가 더 붙는다 (#86 리뷰)
_t64 = "제2조 「지방세기본법」(제132조, 제133조) 제135조를 따른다." + "나" * 60
_e64 = _t64.index("제133조") + len("제133조")
_r64 = [r for r in klawc.resolve([L("90", "지방세기본법", [A(132000, "제132조"), A(133000, "제133조"), A(135000, "제135조")]),
        L("82", "신고사무 운영지침", [A(2000, _t64)])])[0] if r["src"] == "82" and r["dst_art"] == 133000]
assert len(_r64) == 1 and _r64[0]["quote"].endswith(_t64[_e64 - len("제133조"): _e64 + 30]), [r["quote"] for r in _r64]
# 짧은 이름은 공백을 7자 넘게 받고, 이름 안과 괄호 앞의 줄바꿈도 공백으로 본다(지금 동작 고정, #63 리뷰)
_qn = [[(r["dst_name"], r["dst_art"]) for r in klawc.resolve([L("81", "보호사무 운영지침", [A(10000, "제10조")]), L("83", "갑법", [A(10000, "제10조")]),
        L("82", "신고사무 운영지침", [A(1000, t), A(10000, "제10조")])])[0] if r["src"] == "82"]
       for t in ("제1조 「보호사무\n운영지침」(제10조를 따른다)을 준용한다.", "제1조 「보호사무 운영지침」 \n (제10조를 따른다)을 준용한다.",
                 "제1조 「갑법」" + " " * 10 + "(제10조를 따른다)을 준용한다.")]
assert _qn == [[("보호사무운영지침", 10000)], [("보호사무운영지침", 10000)], [("갑법", 10000)]], _qn
# 「」 앞 낱말까지 붙이면 다른 법 이름(회계관리법)이 되는 경우에도 괄호 경로(「관리법」)가 이긴다
_qr2 = [(r["dst_name"], r["dst_art"]) for r in klawc.resolve([L("91", "관리법", [A(10000, "제10조")]),
        L("92", "회계관리법", [A(10000, "제10조")]), L("93", "갑법", [A(1000, "제1조 회계 「관리법」(제10조를 따른다)을 준용한다.")])])[0]
        if r["src"] == "93"]
assert _qr2 == [("관리법", 10000)], _qr2
# 같은 이름 문서가 둘이면 괄호 경로도 「X」 제N조 일반 경로와 같은 문서로 간다 (#63 리뷰)
_qd = [L("81", "보호사무 운영지침", [A(10000, "제10조")]), L("83", "보호사무 운영지침", [A(10000, "제10조")]),
       L("82", "갑지침", [A(1000, "제1조 「보호사무 운영지침」(제10조를 제외한다)을 준용한다."), A(2000, "제2조 「보호사무 운영지침」 제10조를 따른다.")])]
_qdr = {r["src_art"]: r["dst"] for r in klawc.resolve(_qd)[0] if r["src"] == "82"}
assert _qdr[1000] == _qdr[2000] in ("81", "83"), _qdr
# 창 경계: 이름 80자(상한)는 괄호 앞뒤 공백이 있어도 연결, 81자는 「」 이름이 아니다
# 이름 80자에 괄호 앞뒤 공백 합계 7자(창 90자에 꼭 맞음)는 연결, 8자는 연결하지 않는다 (#63 리뷰)
for _nm, _ws, _hit in (("가" * 77 + " 지침", (1, 1), True), ("가" * 78 + " 지침", (1, 1), False),
                       ("가" * 77 + " 지침", (3, 4), True), ("가" * 77 + " 지침", (4, 4), False)):
    _qw = [(r["dst_name"] != "갑지침") for r in klawc.resolve([L("81", _nm, [A(10000, "제10조")]),
           L("82", "갑지침", [A(1000, "제1조 「" + _nm + "」" + " " * _ws[0] + "(" + " " * _ws[1] + "제10조를 따른다)")])])[0] if r["src"] == "82"]
    assert _qw == [_hit], (len(_nm), _ws, _qw)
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
# 행정규칙 원문의 HTML 잔여 태그와 띄어 쓴 개정 표지 (#6)
assert ksem.clean("금액은 다음 산식에 따른다. </img>") == "금액은 다음 산식에 따른다. [수식]"
assert ksem.clean("금액은 <img src=\"a.jpg\" alt=\"\"></img> 로 한다.") == "금액은 [수식] 로 한다."
assert ksem.clean("① 기준은 다음과 같다.<삭 제 2019. 1. 1.>") == "기준은 다음과 같다."
assert ksem.clean("<개 정 2020.1.1.> 위원은 신고하여야 한다.") == "위원은 신고하여야 한다."
assert [x["ok"] for x in ksem.analyze_text("위원은 신고하여야 한다. <img src=\"a.jpg\"></img>")] == [True]
# 알려진 HTML 태그만 지운다: <br> 은 지우고 "<x>" 같은 기호 표기는 남긴다 (#30 리뷰)
assert ksem.clean("위원은<br/>신고하여야 한다.") == "위원은 신고하여야 한다."
assert "<x>" in ksem.clean("값이 <x> 미만이면 신고하여야 한다.")
# 새 개정 표지 선택지
assert ksem.clean("기준은 다음과 같다.<일부개정 2019. 1. 1.>") == "기준은 다음과 같다."
assert ksem.clean("기준은 다음과 같다.<타 법 개 정 2019. 1. 1.>") == "기준은 다음과 같다."
# 그림만 있는 조는 빈 결과(호출부는 빈 목록을 그대로 넘긴다), 문장 중간의 [수식]은 읽기를 막지 않는다
assert ksem.analyze_text("<img src=\"a.jpg\"></img>") == []
# 짝 없는 <img …> 단독, 전각 마침표 '。' 로 끝나는 그림 문장 (#30 리뷰)
assert ksem.clean("금액은 <img src=\"a.jpg\"> 로 한다.") == "금액은 [수식] 로 한다."
assert ksem.analyze_text("<img src=\"a.jpg\"></img>。") == []
# style·script 는 내용째, 목록 태그는 태그만 지운다. 개정 표지는 줄을 넘어 잇지 않는다 (#30 리뷰)
assert ksem.clean("위원은<style>p{color:red}</style> 신고하여야 한다.") == "위원은 신고하여야 한다."
assert ksem.clean("<ul><li>위원은 신고하여야 한다.</li></ul>") == "위원은 신고하여야 한다."
assert "개정" in ksem.clean("값이 a <\n개정 대상이면 b > c 이다.")
assert ksem.clean("기준은 다음과 같다. [일부개정 2019. 1. 1.]") == "기준은 다음과 같다."
assert ksem.analyze_text("<img src=\"a.jpg\"></img>,") == []
# 맨 앞 항 기호(①)는 clean 의 PARA_NO 단계가 떼므로 기대값에 없다
assert [x["ok"] for x in ksem.analyze_text("위원은 <img src=\"a.jpg\"></img> 에 따라 신고하여야 한다.")] == [True]
# 위헌결정 뒤 개정 표지가 있는 조는 '현행 원문에 남음'과 따로 센다 (#8, #33 리뷰)
import tempfile
# XML 조문 본문 안의 개정 지시문이 다른 조문 번호로 시작해도 현재 조문 본문을 자르지 않는다.
_xml_body = ('제1조(개정) 다음과 같이 개정한다.\n'
             '  제9조제3항 전단 중 "가"를 "나"로 한다.\n'
             '  제13조 중 "다"를 "라"로 한다.')
_xml = ('<법령><기본정보><법령ID>1</법령ID><법령명_한글>견본</법령명_한글></기본정보>'
        '<조문><조문단위><조문번호>1</조문번호><조문여부>조문</조문여부>'
        f'<조문내용>{_xml_body}</조문내용></조문단위></조문></법령>')
with tempfile.TemporaryDirectory() as _xml_dir:
    _xml_path = os.path.join(_xml_dir, "amendment.xml")
    with open(_xml_path, "w", encoding="utf-8") as _xml_file:
        _xml_file.write(_xml)
    _xml_law = klawc.parse_law_xml(_xml_path)
_xml_article = _xml_law["articles"][0]
assert len(_xml_law["articles"]) == 1 and _xml_article["code"] == 1000, _xml_law["articles"]
assert klawc.norm(_xml_article["text"]) == klawc.norm(_xml_body), _xml_article
assert _xml_law["roundtrip_checked"] == _xml_law["roundtrip_ok"] == 1, _xml_law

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
# 실데이터 꼴: <주문> 칸이 없고 전문 안 【주 문】~【이 유】만 판단이다. 결정요지·이유의 "헌법에 위반된다"는 판단이 아니다 (#208)
def _detc2(xml, laws, snap="20261209"):
    with tempfile.TemporaryDirectory() as td:
        with open(os.path.join(td, "d.xml"), "w", encoding="utf-8") as f:
            f.write(xml)
        st = {}
        o, _ = klawc.detc_check([td], laws, snap, stats=st)
    return {(x["law"], x["art"]): x for x in o}, st
def _dx(jumun, reason="1. 사건개요 청구인은 「시험법」 제5조가 헌법에 위반된다는 이유로 위헌제청신청을 하였다.",
        yoji="", date="20100101", sep=("【주    문】", "【이    유】")):
    return ("<DetcService><사건번호>2009헌가1</사건번호><종국일자>" + date + "</종국일자>"
            + (f"<결정요지>{yoji}</결정요지>" if yoji else "")
            + f"<전문>헌법재판소 결정\n사건 2009헌가1\n{sep[0]}\n{jumun}\n{sep[1]}\n{reason}</전문></DetcService>")
_laws = [L("70", "시험법", [A(3000, "제3조 할 수 없다."), A(5000, "제5조 하여야 한다."),
                         A(7000, "제7조 시험관은 ‘정당 가입 권유’를 하여서는 아니 된다."), A(9000, "제9조 처벌한다.")]),
         L("71", "다른시험법", [A(2000, "제2조 할 수 없다.")])]
# 좋은 견본: 「」 없는 법령명 + 판 괄호, 이유의 제5조는 대상이 아니다
_o, _st = _detc2(_dx("시험법(2008. 1. 1. 법률 제1호로 개정된 것) 제3조는 헌법에 위반된다."), _laws)
assert set(_o) == {("70", 3000)} and _o[("70", 3000)]["ruling"] == "위헌" and not _o[("70", 3000)]["old_version"], _o
assert _st["jumun"] == 1 and _st["sent_위헌"] == 1, _st
# 깨진 견본: 결정요지(반대의견)에 "위반된다", 주문은 합헌 → 신호 없음 (지금까지 2003헌바71·2018헌바149 를 위헌으로 읽던 꼴)
_o, _st = _detc2(_dx("시험법 제3조는 헌법에 위반되지 아니한다.", yoji="재판관 갑의 반대의견: 「시험법」 제3조는 헌법에 위반된다."), _laws)
assert _o == {} and _st["sent_합헌"] == 1, (_o, _st)
# 괄호 없는 머리("주 문" 줄, 전각 공백), 이유 머리 "이 유" 줄
_o, _ = _detc2(_dx("시험법 제3조는 헌법에 위반된다.", sep=("주　　문", "이　　유")), _laws)
assert set(_o) == {("70", 3000)}, _o
# 문장마다 판단: 합헌 문장의 조는 대상이 아니다. '중' 뒤 조, 인용부호 속 「」, 부칙 조도 대상이 아니다
_o, _ = _detc2(_dx("1. 시험법 제5조는 헌법에 위반되지 아니한다.\n2. 시험법 제9조 중 제3조에 관한 부분, "
                   "제7조 중 「다른시험법」 제2조에 관한 부분, 제3조 및 부칙 제5조는 헌법에 위반된다."), _laws)
assert set(_o) == {("70", 9000), ("70", 7000), ("70", 3000)}, _o
assert _o[("70", 9000)]["partial"] and _o[("70", 9000)]["phrases_present"] == [], _o
# 일부 위헌: 주문이 집은 문구가 현행 조에 없으면 신호를 내지 않고, 있으면 남긴다
_o, _st = _detc2(_dx("시험법 제7조 중 ‘정당 가입 권유’ 부분과 제3조 중 ‘사라진 문구’ 부분은 헌법에 위반된다."), _laws)
assert set(_o) == {("70", 7000)} and _o[("70", 7000)]["phrases_present"] == ["정당 가입 권유"] and _st["phrase_gone"] == 1, (_o, _st)
# 구판: "구", "(… 개정되기 전의 것)"이면 문구가 현행 조에 있을 때만
_o, _st = _detc2(_dx("구 시험법(2009. 1. 1. 법률 제2호로 개정되기 전의 것) 제3조는 헌법에 위반된다."), _laws)
assert _o == {} and _st["old_skip"] == 1, (_o, _st)
_o, _st = _detc2(_dx("시험법(2009. 1. 1. 법률 제2호로 개정되기 전의 것) 제7조 중 ‘정당 가입 권유’ 부분은 헌법에 위반된다."), _laws)
assert set(_o) == {("70", 7000)} and _o[("70", 7000)]["old_version"], _o
# 불합치: 다음 문장의 시한을 앞 불합치 문장의 대상에 붙인다. 시한 전이면 신호 없음
_o, _ = _detc2(_dx("시험법 제3조는 헌법에 합치되지 아니한다. 위 법률조항은 2011. 12. 31.을 시한으로 입법자가 개정할 때까지 계속 적용된다."), _laws)
assert _o[("70", 3000)]["deadline"] == "20111231" and _o[("70", 3000)]["interim"] == "계속적용" and "시한 20111231 경과" in _o[("70", 3000)]["msg"], _o
_o, _st = _detc2(_dx("시험법 제3조는 헌법에 합치되지 아니한다. 위 법률조항은 2030. 12. 31.을 시한으로 개정될 때까지 계속 적용된다."), _laws)
assert _o == {} and _st["deadline_open"] == 1, (_o, _st)
# 한 문장 안 판단 이음("위반되고,"), 위헌 정족수 미달("위반된다고 선언할 수 없다"), 부작위 위헌확인은 조 대상이 아님
_o, _st = _detc2(_dx("시험법 제3조는 헌법에 위반되고, 제5조는 헌법에 위반된다고 선언할 수 없다."), _laws)
assert set(_o) == {("70", 3000)} and _st["sent_위헌선언불가"] == 1, (_o, _st)
_o, _ = _detc2(_dx("피청구인이 시험법 제9조의 위임에 따라 고시하지 아니하는 부작위는 위헌임을 확인한다."), _laws)
assert _o == {}, _o
# 이유 첫 문장이 주문 끝에 붙어도 "위반된다고 주장하면서"는 판단이 아니다
_o, _ = _detc2(_dx("이 사건 심판청구를 각하한다. 청구인은 시험법 제3조가 헌법에 위반된다고 주장하면서 청구하였다."), _laws)
assert _o == {}, _o
# '중 …'이 '및' 너머 '부분'까지 이어진다. 한 단위의 대상은 첫 조뿐이다
_o, _ = _detc2(_dx("시험법 제9조 중 제3조 및 제5조의 죄에 관한 부분, 제7조가 같은 법 제5조를 준용하지 아니한 것은 헌법에 위반된다."), _laws)
assert set(_o) == {("70", 9000), ("70", 7000)}, _o
# 결정 뒤 전부개정(가장 이른 부칙 공포일)이면 지금 조는 결정 당시 번호 체계가 아니다
_lb = [dict(_laws[0], base_date="20150101"), _laws[1]]
_o, _ = _detc2(_dx("시험법 제3조는 헌법에 위반된다."), _lb)
assert _o[("70", 3000)]["kind"] == "unconstitutionalAmendedAfter" and "전부개정·제정 20150101" in _o[("70", 3000)]["msg"], _o
# 주문이 집은 항·호가 삭제됐으면 신호가 없다. 법제처 헌재 주석이 있으면 annotated 로 표시한다
_ls = [L("72", "항시험법", [A(4000, "제4조", [P(1, "① 할 수 없다."), dict(P(2, "② 삭제 <2015. 1. 1.>"), deleted=True),
                                           P(3, "③ 다음 각 호", [{"no": 1000, "text": "1. 갑", "subs": []}, {"no": 2000, "text": "2. 삭제 <2016. 1. 1.>", "subs": []}])])])]
_ls[0]["articles"][0]["note_detc"] = [("위헌", ("2009헌가1",), "20100101")]
_o, _st = _detc2(_dx("항시험법 제4조 제2항, 제4조 제3항 제2호 및 제4조 제1항은 헌법에 위반된다."), _ls)
assert set(_o) == {("72", 4000)} and _o[("72", 4000)]["annotated"] and _st["gone"] == 2 and _st["annotations"] == 1, (_o, _st)
assert klawc.note_detc("[단순위헌, 2018헌마1162, 2022.1.27, 국회법 제54조의2 제1항 본문은 헌법에 위반된다.]") == [("위헌", ("2018헌마1162",), "20220127")]
assert klawc.note_date("[전문개정 2018.4.17]\n[단순위헌, 2018헌마1162, 2022.1.27, 국회법(2018.4.17 법률 제15620호로 개정된 것) 제54조의2]") == "20180417"
# 「」 법령명, 같은 문장에 두 법령
_o, _ = _detc2(_dx("「시험법」 제3조 및 다른시험법 제2조는 헌법에 위반된다."), _laws)
assert set(_o) == {("70", 3000), ("71", 2000)}, _o
# <조문참고자료> 의 조 단위 표지를 개정 날짜로 읽는다. 다른 법령 개정규정의 유효기간 참고는 표지가 아니다 (#209)
assert klawc.note_date("[전문개정 2008.3.28]") == "20080328"
assert klawc.note_date("[제12조에서 이동, 종전 제18조는 제24조로 이동 <2018.3.22>]") == "20180322"
assert klawc.note_date("[대통령령 제28476호(2017.12.19) 제4조의 개정규정은 같은 법 부칙 제2조의 규정에 의하여 2020년 12월 31일까지 유효함]") == ""
_nx = ('<법령><기본정보><법령ID>1</법령ID><법령명_한글>견본</법령명_한글></기본정보><조문>'
       '<조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문내용>제1조(목적) 이 법은 목적이 있다.</조문내용>'
       '<조문참고자료>[전문개정 2008.3.28]</조문참고자료></조문단위>'
       '<조문단위><조문번호>2</조문번호><조문여부>조문</조문여부><조문내용>제2조(정의)</조문내용>'
       '<항><항번호>①</항번호><항내용>① 정의는 다음과 같다.</항내용></항><조문참고자료>[제5조에서 이동 &lt;2019.1.1&gt;]</조문참고자료></조문단위>'
       '</조문></법령>')
with tempfile.TemporaryDirectory() as _nd:
    with open(os.path.join(_nd, "n.xml"), "w", encoding="utf-8") as _nf:
        _nf.write(_nx)
    _nl = klawc.parse_law_xml(os.path.join(_nd, "n.xml"))
assert [klawc.last_amend_date(a) for a in _nl["articles"]] == ["20080328", "20190101"], _nl["articles"]
assert all("전문개정" not in a["text"] for a in _nl["articles"]), _nl["articles"]  # 본문은 그대로
# 그림 바로 뒤 괄호 설명, Office 네임스페이스 태그 (#57: 한국산 쌀의 중국 수출검역요령 ③, 헌법재판소 내규 o:p)
_r57 = ksem.analyze_text("매 포장마다 중국어로 <img src=\"a.jpg\"></img>(이 상품은 중국 수출용임)이 표기되어야 한다.")
assert [x["ok"] for x in _r57] == [True] and [(i["mod"], i["verb"]) for i in _r57[0]["ir"]] == [("OBL", "표기되")], _r57
# 괄호 설명은 어느 읽기의 IR 에도 들어가지 않는다 (#58 리뷰)
assert "수출용임" not in repr([_r57[0]["ir"], _r57[0]["alt"]]), _r57
assert ksem.clean("위원은<o:p></o:p> 신고하여야 한다.<v:stroke joinstyle=\"miter\"/>") == "위원은 신고하여야 한다."
assert "<x:y>" in ksem.clean("값이 <x:y> 이면")
# 그림과 괄호 사이에 네임스페이스 태그가 끼어도 붙인다 (#58 리뷰)
assert "[수식](이 상품은 중국 수출용임)" in ksem.clean("중국어로 <img src=\"a.jpg\"></img><o:p></o:p>(이 상품은 중국 수출용임)이 표기되어야 한다.")
# N-버전 동작 대조: 태그가 끼지 않은 입력에서는 compiler lexer 와 ksem 이 같은 자리에서 붙인다 (#58 리뷰)
for _t in ("중국어로 <img src=a></img>(설명)이", "중국어로 <img src=a></img>\n  (설명)이", "값 <img src=a>  (단위: 원)",
           "식은 <img src=a>\n(1) 대상행위", "식은 <img src=a> (가) 대상", "식은 <img src=a> (ⅰ) 먼저"):
    _lt, _kt = _lx.normalize(_t), " ".join(ksem.clean(_t).split())
    # 붙였는지와 붙인 뒤 이어지는 글(20자)이 같은지까지 본다 (#58 리뷰)
    _tail = lambda u: u.split("[수식]", 1)[1][:20] if "[수식]" in u else None
    assert ("[수식](" in _lt) == ("[수식](" in _kt) and _tail(_lt) == _tail(_kt), (_t, _lt, _kt)
# 두 구현이 같게 동작해야 하는 경계 입력: </img> 끼임, 태그 사이 줄바꿈, 속성 값 안의 '>', HTML 주석 안 괄호 (#72)
# 뒤의 둘은 지금 두 구현 모두 태그 조각·주석을 남긴다. 같은 결과인지만 고정하고, 남는 조각은 #72 에서 센다
for _t in ("식은 <img src=a></img>(설명)이", "식은 <img src=a>\n</img>\n(설명)이",
           '식은 <img alt="a>b" src=c>(설명)이', "식은 <img src=a><!-- (주석) -->(설명)이"):
    assert " ".join(ksem.clean(_t).split()) == _lx.normalize(_t), (_t, ksem.clean(_t), _lx.normalize(_t))
assert "[수식](설명)" in _lx.normalize("식은 <img src=a>\n</img>\n(설명)이")
# 의도한 차이: 사이에 <o:p> 가 끼면 ksem 은 붙이고 lexer 는 붙이지 않는다. '<' 없는 원문 글자 '[수식] (' 은 둘 다 그대로
_t = "중국어로 <img src=a></img><o:p></o:p>(설명)이"
assert "[수식](설명)" in ksem.clean(_t) and "[수식](설명)" not in _lx.normalize(_t)
assert "[수식] (설명)" in ksem.clean("값은 [수식] (설명)이다") and "[수식] (설명)" in _lx.normalize("값은 [수식] (설명)이다")
assert "[수식](설명)" in ksem.clean("값 <br> [수식] (설명)") and "[수식](설명)" in _lx.normalize("값 <br> [수식] (설명)")
# 두 구현의 결합 패턴은 같은 문자열이다(의도한 차이는 태그 제거 단계뿐). 한쪽만 고치면 여기서 걸린다 (#58 리뷰)
assert _lx.FORMULA_PAREN.pattern == ksem.FORMULA_PAREN.pattern
# 그림 뒤 다음 항목 번호는 붙이지 않는다, 스마트태그 st1: 는 지운다 (#58 서버 집계)
assert "[수식](1)" not in ksem.clean("식은 <img src=a>\n(1) 대상행위") and "[수식](가)" not in ksem.clean("식은 <img src=a> (가) 대상")
assert "[수식](ⅰ)" not in ksem.clean("식은 <img src=a> (ⅰ) 먼저") and "[수식](Ⅳ)" not in ksem.clean("식은 <img src=a> (Ⅳ) 다음")
# 한 글자 음절 전체(가~힣)와 세 자리 번호까지 제외한다. 두 글자 이상은 설명이라 붙인다 (#58 리뷰)
assert "[수식](한)" not in ksem.clean("식은 <img src=a> (한) 대상") and "[수식](123)" not in ksem.clean("식은 <img src=a> (123) 대상")
assert "[수식](한도)" in ksem.clean("식은 <img src=a> (한도)") and "[수식](1234)" in ksem.clean("식은 <img src=a> (1234)")
assert ksem.clean("<st1:time Hour=\"9\">9시</st1:time>까지") == "9시 까지"  # 다른 태그처럼 공백 한 칸으로 바뀜
# #105: N-버전 두 구현의 위계 표는 맥 컴파일러가 아는 종류에서 같다. 고치기 전에는 헌법기관 규칙이 맥 컴파일러에서 2였다.
import backend as _be
for _k in list(_be.LEVEL) + ["산업통상부령", "국토교통부령"]:
    assert _be.level_of(_k) == ksemcheck.level_of(_k, "x"), (_k, _be.level_of(_k), ksemcheck.level_of(_k, "x"))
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
# 위임 범위: "대통령령으로 정하는 범위안에서 할 수 있다"와 그 시행령의 금지는 fit_resolves 로 해소 (#44, 방송법 제74조① / 시행령 제60조②)
_dr = lambda mod, args, refs=(): [{"ok": True, "role": "main", "unit": "para", "art": 74000, "para": 1, "item": 0, "sent": 0, "text": "t", "refs": list(refs),
                          "readings": 1, "ir": [{"mod": mod, "subj": "방송사업자", "obj": "협찬고지", "verb": "", "conds": [], "excs": [], "args": args}]}]
_pa = ksemcheck.law_records({"id": "1", "name": "방송법", "kind": "", "articles": []}, _dr("PERM", ["DAT:대통령령으로 정하는 범위안"]), {"fam": "방송", "level": 1})[0][0]
_pb = ksemcheck.law_records({"id": "2", "name": "방송법 시행령", "kind": "", "articles": []}, _dr("PROH", [], ["법 제74조제1항"]), {"fam": "방송", "level": 2})[0][0]
assert _pa["deleg"] == ["위임:대통령령"] and not _pa["conds"], (_pa["deleg"], _pa["conds"])
assert ksemcheck.resolved(_pa, _pb) == ksemcheck.DELEG_WHY
# 위계가 거꾸로이거나(시행령의 위임 허용 vs 법률 금지) 가족이 다르면 해소하지 않는다
assert ksemcheck.resolved({**_pa, "level": 2}, {**_pb, "level": 1}) is None
assert ksemcheck.resolved(_pa, {**_pb, "fam": "다른"}) is None
# 금지 쪽 위임 한정어는 조건으로 올리지 않는다
_pc = ksemcheck.law_records({"id": "1", "name": "방송법", "kind": "", "articles": []}, _dr("PROH", ["대통령령으로 정하는 바에 따라"]), {"fam": "방송", "level": 1})[0][0]
assert not _pc["conds"] and not _pc["deleg"], _pc
# 위임 원자는 같은 위계의 묵시적 특별규정 비교에 끼지 않는다 (산림문화휴양법 제11조의4 ①'지정할 수 있다' / ⑤'지정하지 못한다')
assert ksemcheck.resolved(_pa, {**_pb, "level": 1, "law": "1"}) is None
assert ksemcheck.with_deleg(_pa)["conds"] == [("위임:대통령령", False)]
# 위임받는 법령 종류가 상대 위계와 맞을 때만: 대통령령 위임은 시행규칙(위계 3) 금지와 해소하지 않는다 (#45 리뷰)
assert ksemcheck.resolved(_pa, {**_pb, "level": 3}) is None
# 금지 쪽 조가 위임한 조를 근거로 인용할 때만: 인용이 없거나 다른 조를 인용하면 남긴다 (#45 리뷰)
assert ksemcheck.resolved(_pa, {**_pb, "para_refs": [], "art_refs": []}) is None
assert ksemcheck.resolved(_pa, {**_pb, "para_refs": [], "art_refs": ["법 제75조"]}) is None
assert ksemcheck.resolved(_pa, {**_pb, "para_refs": [], "art_refs": ["「방송법」 제74조제1항"]}) == ksemcheck.DELEG_WHY
assert ksemcheck.resolved(_pa, {**_pb, "para_refs": [], "art_refs": ["「다른법」 제74조"]}) is None
# 항 단위 근거 (#45 리뷰 2): 같은 조의 다른 항만 제74조를 인용하고, 그 조가 다른 모법 조도 인용하면 해소하지 않는다
_pm = {**_pb, "para_refs": [], "art_refs": ["법 제74조제1항", "법 제80조"]}
assert ksemcheck.resolved(_pa, _pm) is None
# 항 자신이 제74조를 인용하면 해소, 항이 다른 조(제80조)를 인용하면 조 안에 제74조 인용이 있어도 남긴다
assert ksemcheck.resolved(_pa, {**_pm, "para_refs": ["법 제74조"]}) == ksemcheck.DELEG_WHY
assert ksemcheck.resolved(_pa, {**_pm, "para_refs": ["법 제80조"]}) is None
# 항에 인용이 없어도 조 전체가 제74조 하나만 인용하면 조 단위로 받는다 (①이 근거를 밝히고 ②가 이어받는 꼴)
assert ksemcheck.resolved(_pa, {**_pb, "para_refs": [], "art_refs": ["법 제74조제1항"]}) == ksemcheck.DELEG_WHY
assert _pb["para_refs"] == ["법 제74조제1항"], _pb["para_refs"]
assert ksemcheck.deleg_atoms(["산업통상자원부령으로 정하는 기준에 따라"]) == ["위임:부령"]
assert ksemcheck.deleg_atoms(["각 부령으로 정하는 범위"]) == ["위임:부령"]
assert ksemcheck.deleg_atoms(["대통령령으로 정하는 절차에 따라"]) == []
assert ksemcheck.deleg_atoms(["대통령령으로 정하는 범위에서 총리령으로 정하는 기준에 따라"]) == ["위임:대통령령", "위임:총리령"]
# 생성 Lean 에 위임 원자를 쓴 fit_resolves 정리가 나온다
import tempfile as _tf
with _tf.TemporaryDirectory() as _od:
    _rp = {"a": ksemcheck.brief(_pa), "b": ksemcheck.brief(_pb), "why": ksemcheck.DELEG_WHY, "pairs": 1,
           "a_full": ksemcheck.with_deleg(_pa), "b_full": _pb, "act": _pa["act"]}
    _w = {}
    ksemcheck.emit_checks([], [], [], [], _od, lambda p, t: _w.__setitem__(p, t), res_pairs=[_rp])
    _ft = "".join(t for p, t in _w.items() if "/Checks/F" in p.replace(os.sep, "/"))  # Windows 경로 구분자 (#45 리뷰)
    assert "위임 범위 요건" in _ft and "fit_resolves" in _ft and "fitClause" in _ft, sorted(_w)[:5]
# 책임 사유 조건은 당사자별 리터럴로 나눈다. 민법 제537조(쌍방 책임 없음)와 제538조①(채권자 책임 있음)은 배타 (#40)
_rr = lambda t, mod: {"ok": True, "role": "main", "unit": "para", "art": 537000, "para": 0, "item": 0, "sent": 0, "text": t, "refs": [],
                      "readings": 1, "ir": [{"mod": mod, "subj": "채무자", "obj": "이행", "verb": "청구", "args": [], "excs": [],
                                             "conds": [t.split(" 때")[0] + " 때"]}]}
_n537 = ksemcheck.law_records(_law, [_rr("쌍무계약의 당사자 일방의 채무가 당사자쌍방의 책임없는 사유로 이행할 수 없게 된 때 청구하지 못한다", "PROH")], {"fam": "f", "level": 1})[0][0]
_n538 = ksemcheck.law_records(_law, [_rr("쌍무계약의 당사자일방의 채무가 채권자의 책임있는 사유로 이행할 수 없게 된 때 청구할 수 있다", "PERM")], {"fam": "f", "level": 1})[0][0]
assert ("책임:채권자", True) in [tuple(c) for c in _n537["conds"]] and ("책임:채권자", False) in [tuple(c) for c in _n538["conds"]], (_n537["conds"], _n538["conds"])
assert not ksemcheck.compatible_sig(ksemcheck.sig(_n538), ksemcheck.sig(_n537))
# "쌍방의 책임있는"은 둘 다인지 어느 한쪽인지 갈리므로 펼치지 않는다. 다른 당사자 이름도 그대로 둔다
assert len(ksemcheck.cond_lits("당사자쌍방의 책임있는 사유로 해제된 경우")) == 1
assert len(ksemcheck.cond_lits("수급인의 책임있는 사유로 지연된 경우")) == 1
# 합성어 당사자 이름 안의 '채무자'는 계약 당사자 채무자가 아니다 (#42 리뷰)
for _s in ("연대채무자의 책임없는 사유로 이행할 수 없게 된 때", "제3채무자의 책임있는 사유로 지연된 경우", "보증채무자의 책임 없는 사유로",
           "연대 채무자의 책임없는 사유로 이행할 수 없게 된 때", "채권자 또는 채무자의 책임없는 사유로 이행할 수 없게 된 때"):
    assert not any(c.startswith("책임:") for c, _ in ksemcheck.cond_lits(_s)), (_s, ksemcheck.cond_lits(_s))
# #71: 'A 또는 이와 유사한 B'의 '이와'는 지시어 하나다. 고치기 전에는 '((A 또는 이) 및 유사한 B)' 읽기가 첫째였다
_r71 = ksem.analyze_text("한국자유총연맹 또는 이와 유사한 명칭을 사용하여서는 아니 된다.")[0]["ir"]
assert [x["obj"] for x in _r71] == ["(한국자유총연맹 또는 이와 유사한 명칭)"], [x["obj"] for x in _r71]
assert ksem.tags("이와") == {("N", "이와")}
# #191: 받침 있는 동사 어간 + '은', 받침 없는 음절 뒤 '은', '-려는'은 관형형
_a191 = lambda s: ksem.analyze_text(s)[0]["ir"][0]
assert _a191("공증인은 인증문에 적은 방법으로 인증하여야 한다.")["args"] == ["INS:인증문에 적은 방법"]
assert _a191("신고인은 자필로 적은 신고서에 서명하여야 한다.")["args"] == ["DAT:자필로 적은 신고서"]
assert _a191("등록을 하려는 재외국민은 출장소에 등록하여야 한다.")["subj"] == "등록을 하려는 재외국민"
assert ksem.tags("찾은") == {("ADNW", "찾은")} and ksem.tags("적은") == {("ADNW", "적은")}
assert ksem.tags("지은") == {("ADNW", "지은")} and ksem.tags("모은") == {("ADNW", "모은")} and ksem.tags("1은") == {("TOP", "1")}
for _w, _s in (("목적은", "목적"), ("수입은", "수입"), ("관심은", "관심"), ("고려는", "고려"), ("우려는", "우려")):
    assert ksem.tags(_w) == {("TOP", _s)}, (_w, ksem.tags(_w))
# #199: 관형절 + '것이어야 한다'는 의존명사 '것'을 앞 명사구 핵으로 남겨 파싱한다
_r199a = ksem.analyze_text("위원증 및 직원증과 발급대장에 첨부한 사진은 동일한 것으로서 발급일전 6월 이내에 찍은 것이어야 한다.")[0]
assert _r199a["ok"] and _r199a["mod"] == "OBL" and all("SUBJ:찍" not in x["args"] for x in _r199a["ir"]), _r199a
_r199b = ksem.analyze_text("분전반은 배선하는데 충분한 공간을 가진 금속제상자 또는 난연처리를 한 상자에 넣은 것이어야 한다.")[0]
assert _r199b["ok"] and _r199b["mod"] == "OBL" and all("SUBJ:넣" not in x["args"] for x in _r199b["ir"]), _r199b
# #304: 닫는 따옴표·인용 뒤 '이라는·라는'은 주어가 아니라 관형형이다
_r304 = ksem.analyze_text('구명조끼에는 "어린이용"이라는 표시를 해야 한다.')[0]["ir"][0]
assert _r304["subj"] is None and '"어린이용"이라는 표시' in _r304["obj"], _r304
_r304b = ksem.analyze_text("표지판에는 「위험」이라는 문구를 기재하여야 한다.")[0]["ir"][0]
assert _r304b["subj"] is None and "⟦R0⟧이라는 문구" in _r304b["obj"], _r304b
assert ksem.tags('"어린이용"이라는') == {("ADNW", '"어린이용"이라는')}
assert ksem.tags("⟦R0⟧이라는") == {("ADNW", "⟦R0⟧이라는")}
assert ksem.tags("신라는") == {("TOP", "신라")}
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
# #39 1번: 칸 안에서 줄이 나뉜 금액 ('1000만' / 빈 줄 / '원', 건설산업기본법 시행령 별표 7 타목 꼴)
_t39 = ("┃타. 관리 의무 위반 │법 제98조의 │500만원 │1000만  │1500만원 ┃\n\n"
        "┃경우              │2제1호      │        │원      │         ┃")
assert sorted(kfine.table_fines(_t39)) == [5_000_000, 10_000_000, 15_000_000]
assert [_t39[p:p + 5] for v, p in kfine.table_fine_hits(_t39) if v == 10_000_000] == ["1000만"]  # 위치는 금액 칸
# 단위에서 갈린 꼴 ('1,000' / '만원', 산업안전보건법 시행령 별표 35 꼴)
assert kfine.table_fines("│위반 │1,000   │\n│ │만원    │") == [10_000_000]
# '원장'·'원칙' 같은 낱말, 기준 금액('원 이상'), 금액 아닌 칸은 잇지 않는다
assert kfine.table_fines("│ │1000만 │\n│ │원장 │") == []
assert kfine.table_fines("│ │1000만 │\n│ │원 이상 │") == []
assert kfine.table_fines("│ │매출액 50억 │\n│ │원 │") == []
assert kfine.table_fines("│ │제98조의 │\n│ │2제1호 │") == []
# #39 2번: '(단위: 만원)' 표의 맨 끝 칸이 '┃'로 끝나도 읽는다. 맨 앞 '┃' 칸(항목 번호)은 그대로 읽지 않는다
assert kfine.table_fines("(단위: 만원)\n│위반행위 │300 │400 │500 ┃\n") == [3_000_000, 4_000_000, 5_000_000]
assert kfine.table_fines("(단위: 만원)\n┃1 │위반행위 │300 ┃\n") == [3_000_000]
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
assert [(G["pair_group"], G["x"]["art"], G["y"]["art"], G["members"], G["grade"], G["grades"]) for G in _gs] == [
    (0, "제28조", "제28조", 2, "B", {"C": 1, "B": 1}), (1, "제28조", "제29조", 1, "C", {"C": 1}), (2, "제28조", "제5조", 1, "C", {"C": 1})], _gs
assert _gs[0]["reading_dependent_count"] == 1 and _gs[0]["rep"]["a"]["art"] == "제28조 제2항" and len(_cs) == 4
assert [c["pair_group"] for c in _cs] == [0, 0, 1, 2]
assert _gs[0]["para_pairs"] == [[1, 2]] and _gs[1]["para_pairs"] == [[1, 1]], [G["para_pairs"] for G in _gs]
# 번호는 출력 순서를 따른다: 처음 나온 그룹이 C 이고 뒤에 B 가 오면 B 그룹이 0번 (#51 리뷰)
_cs2 = [_c(_n("1", 29000, 1), _n("1", 30000, 1)), _c(_n("1", 28000, 1), _n("1", 28000, 2), "B")]
assert [G["grade"] for G in S.group_conflicts(_cs2)] == ["B", "C"] and [c["pair_group"] for c in _cs2] == [1, 0]
# 같은 등급이면 읽기 의존이 없는 후보가 대표
_cs3 = [_c(_n("1", 28000, 1), _n("1", 28000, 2), "C", True), _c(_n("1", 28000, 3), _n("1", 28000, 2), "C", False)]
assert S.group_conflicts(_cs3)[0]["rep"]["a"]["art"] == "제28조 제3항"
# 모르는 등급은 조용히 넘기지 않는다
try:
    S.group_conflicts([_c(_n("1", 1000, 1), _n("1", 2000, 1), "Z")]); assert False
except ValueError as e:
    assert str(e).startswith("후보 0 ("), e  # 어느 후보인지 알린다 (#55 리뷰)
# 잘못된 등급이 여럿이면 건수와 앞 5건을 한 번에 알리고, conflicts 는 그대로다 (#55 리뷰)
_bad = [_c(_n("1", 1000 * k, 1), _n("1", 1000 * k + 500, 1), "Z") for k in range(1, 8)]
try:
    S.group_conflicts(_bad); assert False
except ValueError as e:
    assert "7건" in str(e) and "후보 4 (" in str(e) and "후보 5 (" not in str(e) and "법1(ID 1)" in str(e), e
assert not any("pair_group" in c for c in _bad)
# 이름이 같아도 법령 ID 가 다르면 다른 법령이다: 그룹 키와 표시가 같은 기준(law_id)을 쓴다 (#55 리뷰)
_cs4 = [_c(_n("1", 28000, 1), {**_n("9", 29000, 1), "law_name": "법1"})]
_g4 = S.group_conflicts(_cs4)[0]
assert (_g4["x"]["law"], _g4["y"]["law"], _g4["x"]["law_id"], _g4["y"]["law_id"]) == ("법1", "법1", "1", "9"), _g4
# 한 그룹에 서로 다른 항 쌍이 섞이고, 항 정보 없는(0) 참조도 섞인 경우 (#55 리뷰)
_cs5 = [_c(_n("1", 28000, 1), _n("1", 29000, 3)), _c(_n("1", 29000, 2), _n("1", 28000, 1)), _c(_n("1", 28000, 0), _n("1", 29000, 3))]
_g5 = S.group_conflicts(_cs5)
assert _g5[0]["para_pairs"] == [[0, 3], [1, 2], [1, 3]] and len(_g5) == 1
# 표시: 같은 조면 조 한 번, 같은 법령 두 조, 다른 법령, 항 쌍 (#55 리뷰)
assert S.pair_label(_gs[0]) == "법1 제28조 2건 [제1항-제2항]", S.pair_label(_gs[0])
assert S.pair_label(_g5[0], 2) == "법1 제28조·제29조 3건 [조-제3항, 제1항-제2항 …]", S.pair_label(_g5[0], 2)
assert S.pair_label(_g4) == "법1(ID 1) 제28조·법1(ID 9) 제29조 1건 [제1항-제1항]", S.pair_label(_g4)
# 항 정보가 모두 없으면(0-0) 항 쌍 꼬리표를 붙이지 않는다; 대표의 항 쌍과 대표가 그룹 전체인지 (#55 리뷰)
_g0 = S.group_conflicts([_c(_n("1", 28000, 0), _n("1", 29000, 0))])[0]
assert S.pair_label(_g5[0], 0) == "법1 제28조·제29조 3건" and _g5[0]["schema"] == S.GROUP_SCHEMA
assert S.pair_label(_g0) == "법1 제28조·제29조 1건" and _g0["rep_covers_all"] and _g0["rep"]["para_pair"] == [0, 0], _g0
assert not _g5[0]["rep_covers_all"] and _g5[0]["rep"]["para_pair"] in _g5[0]["para_pairs"], _g5
# 절단 건수, 등급 키 누락, 직렬화(내부 '_' 키 없음) (#55 리뷰)
_cs6 = [{**_c(_n("1", 28000, 1), _n("1", 28000, 2)), "readings_truncated": True}]
assert S.group_conflicts(_cs6)[0]["readings_truncated_count"] == 1
try:
    S.group_conflicts([{k: v for k, v in _c(_n("1", 1000, 1), _n("1", 2000, 1)).items() if k != "grade"}]); assert False
except ValueError as e:
    assert str(e).startswith("후보 0 ("), e
assert not any(k.startswith("_") for G in _gs + _g5 for k in G) and json.dumps(_gs + _g5, ensure_ascii=False)
# 파일에 쓴 뒤 n번째 줄이 pair_group n 이고, 후보의 pair_group 이 그 줄의 그룹을 가리킨다 (#55 리뷰)
import tempfile
_cs7 = _cs2 + _cs5
_g7 = S.group_conflicts(_cs7)
with tempfile.TemporaryDirectory() as _d:
    klawc.dump_jsonl(os.path.join(_d, "g.jsonl"), _g7)
    _rows = [json.loads(l) for l in open(os.path.join(_d, "g.jsonl"), encoding="utf-8")]
assert [r["pair_group"] for r in _rows] == list(range(len(_g7))) and _rows == json.loads(json.dumps(_g7, ensure_ascii=False))
assert all(_rows[c["pair_group"]]["kind"] == c["kind"] for c in _cs7)
print("ok5")

# #62: 왕복 생성기는 cond 묶음 괄호를 걷고, BARE 같은 표지를 글자로 남기지 않는다.
import roundtrip as _rt
_g = _rt.generate({"subj": "시장", "obj": "그 결과", "verb": "통지하", "mod": "OBL",
                   "conds": ["(상속인 또는 가족)이 신청한 경우"], "args": ["DAT:신청인", "BARE:3년간"]})
assert "(" not in _g and "BARE" not in _g, _g
# 엄격 판정은 인자 칸이 다르면 같다고 보지 않는다. 느슨한 판정은 인자 칸을 보지 않는다.
_ia = {"subj": "시장", "obj": "결과", "verb": "통지하", "mod": "OBL", "conds": [], "args": ["DAT:신청인"]}
_ib = dict(_ia, args=["DAT:신청인 및 그 가족"])
assert _rt.key(_ia) != _rt.key(_ib) and _rt.key(_ia, False) == _rt.key(_ib, False)
assert _rt.key(dict(_ia, args=["SUBJ:갑"])) == _rt.key(dict(_ia, args=["NOM:갑"]))
# 조사 없는 표지(BARE)는 무표지 인자와 같은 칸, 모르는 표지는 결함으로 센다 (#68 리뷰)
assert _rt.key(dict(_ia, args=["BARE:3년간"])) == _rt.key(dict(_ia, args=["3년간"]))
assert "unknown_tag" in _rt.ir_defects(dict(_ia, args=["XYZ:갑"])) and "unknown_tag" not in _rt.ir_defects(dict(_ia, args=["BARE:갑"]))
# 모르는 표지가 든 IR 은 엄격 판정에서 ok 가 아니다 (#68 리뷰: 역할 정보가 빠진 문장이 ok 로 집계되던 것)
# 고치기 전에는 이 IR 이 ok 였다 (표지 XYZ 가 무표지 칸으로 맞춰져서)
_iu = {"subj": "시장", "obj": "결과", "verb": "통지하", "mod": "OBL", "conds": [], "args": ["XYZ:지체 없이"]}
assert _rt.roundtrip(_iu)[0] != "ok", _rt.roundtrip(_iu)
print("ok6")
# #94: 종류 이름이 다른 종류 이름을 품어도 긴 쪽으로 분류한다. 고치기 전에는 헌법재판소규칙이 0(헌법)이었다.
assert ksemcheck.level_of("헌법재판소규칙", "헌법재판소 심판 규칙") == 3
assert ksemcheck.level_of("헌법", "대한민국헌법") == 0
assert ksemcheck.level_of("대법원규칙", "법원조직법 시행규칙") == 3
assert ksemcheck.level_of("중앙선거관리위원회규칙", "x") == 3
assert ksemcheck.level_of("국무총리훈령", "x") == 4

# #65: 관계어 마커 바로 뒤 괄호 속 제N조 — 괄호 안 조는 관계어 마커의 대상 것이다.
# '같은 법 시행규칙(제7조제3항은 생략한다)': 제7조는 own 이 아니라 마지막 명시 법 + 접미사(같은 법 = 「갑법」).
_g65a = L("61", "갑법", [A(2000, "제2조"), A(7000, "제7조"), A(8000, "제8조")])
_g65b = L("62", "갑법 시행규칙", [A(7000, "제7조")])
_g65c = L("63", "갑령", [A(1000, "제1조 「갑법」 제8조 및 같은 법 시행규칙(제7조제3항은 생략한다)과 같은 법 제2조를 준용한다.")])
_g65 = [(r["dst_name"], r["dst_art"]) for r in klawc.resolve([_g65a, _g65b, _g65c])[0] if r["src"] == "63"]
# 괄호 경로가 last_explicit 을 갱신하면 둘째 '같은 법' 이 시행규칙으로 흐르므로 여기서 잡는다
assert _g65 == [("갑법", 8000), ("갑법시행규칙", 7000), ("갑법", 2000)], _g65
# '이 법(제8조는 제외한다)': 제8조는 이 법(자기 문서)의 조 — rel 갈래 '이 법 제8조'와 같이 defaulted/alts 가 아니다.
_g65d = L("64", "을법", [A(8000, "제8조"), A(1000, "제1조 이 법(제8조는 제외한다)을 위반하여 처분한다.")])
_g65r = [r for r in klawc.resolve([_g65d])[0] if r["src"] == "64" and r["dst_art"] == 8000]
assert len(_g65r) == 1 and _g65r[0]["dst_name"] == "을법" and "alts" not in _g65r[0], _g65r
# '이 영(제9조는 생략한다)' 도 같은 갈래: 제9조는 자기 문서(시행령)의 조.
_g65e = L("65", "병법 시행령", [A(9000, "제9조"), A(1000, "제1조 이 영(제9조는 생략한다)을 준용한다.")])
_g65er = [r for r in klawc.resolve([_g65e])[0] if r["src"] == "65" and r["dst_art"] == 9000]
assert len(_g65er) == 1 and _g65er[0]["dst_name"] == "병법시행령" and "alts" not in _g65er[0], _g65er
print("ok7")

# #159: 에이전트 스킬 저장소 검사(구조, 목록 표, 출처·라이선스, 실행 파일, 위험 지시 패턴). 규칙은 scripts/skill_check.py.
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "scripts"))
import skill_check as _skc
_skerr = _skc.check()
assert not _skerr, _skerr
print("ok8")
# #138: 같은 입력이면 같은 결과. (1) --detc 기준일은 실행한 날이 아니라 --raw 경로의 날짜 폴더
assert klawc.path_date("snap/2026-12-09/law/body") == "20261209"
assert klawc.path_date("/x/snap/20261209/ordin/body,/y/other") == "20261209"
assert klawc.path_date("tests/samples/sample") == ""
assert klawc.path_date("tests/samples/sample,snap/2026-12-09/admrul/body") == "20261209"  # 첫 경로에 날짜가 없으면 다음 경로
import kbuild as _kb  # 스냅샷 폴더 이름 규칙은 kbuild.snap_date 와 같다 (PR #156 리뷰)
for _snap in ("snap/2026-12-09", "snap/20261209", "snap/snap-2026-12-09", "snap/2026-12-09_full"):
    assert klawc.path_date(_snap + "/law/body") == _kb.snap_date(_snap) == "20261209", _snap
# (2) 구조 결함 정리 이름은 내용 해시: 앞에 결함이 하나 끼어도 나머지 이름은 그대로, 같은 내용은 _2
_k1 = {"kind": "danglingArticle", "art": 1000, "dst": "71", "dst_art": 9000}
_k2 = {"kind": "deletedArticle", "art": 1000, "dst": "71", "dst_art": 3000}
_s = __import__("collections").defaultdict(int); _n1 = [klawc.fault_key(f, _s) for f in (_k1, _k2)]
_s = __import__("collections").defaultdict(int); _n2 = [klawc.fault_key(f, _s) for f in ({**_k1, "dst_art": 8000}, _k1, _k2, _k2)]
assert _n2[1:3] == _n1 and _n2[3] == _n1[1] + "_2" and len(set(_n2)) == 4, (_n1, _n2)
print("ok9")
# 조례 과태료 근거 상한 (#170): 근거 법률(제1조·약칭 '법')의 과태료 조, 구절별 상한, 면탈 구절의 배수, 과태료가 아닌 금액
import copy as _copy
def _A(code, text, paras=(), title=""): return {**A(code, text, paras), "title": title}
def _I(no, text): return {"no": no, "text": text, "subs": []}
_gap = L("100", "갑법", [_A(3000, "제3조(의무) 누구든지 상품권을 불법 환전하여서는 아니 된다."),
                         _A(9000, "제9조(과태료)", [P(1, "① 다음 각 호의 어느 하나에 해당하는 자에게는 2천만원 이하의 과태료를 부과한다.", [_I(1, "1. 제3조를 위반한 자")]),
                                                   P(2, "② 제5조를 위반한 자에게는 500만원 이하의 과태료를 부과한다.")], title="과태료")])
_gap["kind"] = "법률"
_gap = klawc.skeleton(_copy.deepcopy(_gap))  # 조례 빌드처럼 문맥 법률로: 본문은 비고 과태료 조만 fine_text 에 남는다
assert _gap["articles"][1]["text"] == "" and "2천만원" in _gap["articles"][1]["fine_text"]["all"]
assert "fine_text" not in _gap["articles"][0]
_good = L("200", "갑시 상품권 조례", [
    _A(1000, "제1조(목적) 이 조례는 「갑법」에서 위임된 사항을 정한다.", title="목적"),
    _A(10000, "제10조(과태료)", [P(1, "① 다음 각 호의 어느 하나에 해당하는 자에게는 2천만원 이하의 과태료를 부과한다.", [_I(1, "1. 「갑법」 제3조를 위반한 자")])], title="과태료"),
    _A(11000, "제11조(공공시설) 공공시설을 부정사용한 자에게는 50만원 이하의 과태료를 부과한다.", title="과태료"),
    _A(12000, "제12조(사용료) ① 사기나 그 밖의 부정한 방법으로 사용료의 징수를 면한 자에 대하여는 1천만원의 범위내에서 그 징수를 면한 금액의 5배 이내의 과태료를, 공공시설을 부정사용한 자에 대하여는 50만원 이하의 과태료를 부과한다.", title="과태료")])
_alias = L("210", "을도 소비자 조례", [
    _A(1000, "제1조(목적) 이 조례는 소비자의 권익을 증진한다.", title="목적"),
    _A(2000, "제2조(정의) 이 조례에서 「갑법」(이하 \"법\"이라 한다)에서 정한 용어를 쓴다.", title="정의"),
    _A(45000, "제45조(과태료)", [P(1, "① 다음 각 호의 어느 하나에 해당하는 경우 2천만원 이하의 과태료에 처한다.", [_I(1, "1. 법 제3조를 위반한 사람")])], title="과태료")])
_bad = L("300", "병시 질서 조례", [_A(5000, "제5조(과태료) 제3조를 위반한 자에게는 1천5백만원 이하의 과태료를 부과한다.", title="과태료")])
_nonfine = L("400", "정구 사회복지기금 조례", [
    _A(3000, "제3조(기금의 재원)", [P(1, "① 기금은 다음 각 호의 재원으로 조성한다.", [_I(6, "6. 장애인전용주차구역 위반 과태료 : 3억원")])], title="기금의 재원"),
    _A(5000, "제5조(기금의 운용) ⑤ 장애인주차위반 과태료 재원의 2억원 이내에서 운용할 수 있다.", title="기금의 운용"),
    _A(7000, "제7조(포상금) 과태료를 부과한 경우 신고자에게 1건당 5,000원의 포상금을 지급할 수 있다.", title="포상금")])
for _l in (_good, _alias, _bad, _nonfine):
    _l["kind"] = "C0001"
_lf = kfine.check_fines([_gap, _good, _alias, _bad, _nonfine], ksemcheck.level_of, klawc.units)
_got = [(f["law"], f["art"], f["amount"], f["auths"], f["src"], f.get("unit", "원")) for f in _lf]
assert kfine.local_fines("사용료의 징수를 면한 사람에 대하여는 그 징수를 면한 금액의 5배 이내의 과태료와 공공시설물을 부정사용한 사람에 대하여는 50만원 이하의 과태료를 부과한다.") \
    == [(5, "evasion"), (500_000, "facility")]
assert _got == [
    ("200", 10000, 20_000_000, [5_000_000, 10_000_000, 20_000_000], "basis-law", "원"),  # 갑법 제9조(제3조 위반)가 덮는다
    ("200", 11000, 500_000, [500_000], "local-facility", "원"),  # 공공시설은 제156조제2항만
    ("200", 12000, 5, [5], "local-evasion", "배"),  # 면탈 구절: '1천만원의 범위내에서'가 아니라 5배 ≤ 5배
    ("200", 12000, 500_000, [500_000], "local-facility", "원"),  # 같은 문장의 공공시설 구절은 50만원
    ("210", 45000, 20_000_000, [5_000_000, 10_000_000, 20_000_000], "basis-law", "원"),  # 약칭 '법 제3조'
    ("300", 5000, 15_000_000, [10_000_000], "local-ordinance", "원"),  # 근거 법률 없음: 제34조제1항만, 초과
], _got  # 기금 재원·포상금 금액은 세지 않는다
# 생성 Lean 은 근거 상한 목록을 적고, 지방자치법 상한은 KLawC.Local 상수로 쓴다 (Examples/LocalFine.lean 과 같은 꼴)
import tempfile as _tf
with _tf.TemporaryDirectory() as _td:
    _w = {}
    ksemcheck.emit_checks([], [], [], [], _td, lambda p_, t_: _w.__setitem__(os.path.basename(p_), t_), fines=_lf)
    _pl_ = "".join(t_ for n_, t_ in _w.items() if n_.startswith("P"))
    _wl_ = "".join(t_ for n_, t_ in _w.items() if n_.startswith("W"))
    assert "⟨15000000, [Local.ordinanceCap], 0⟩" in _pl_ and "FineA.over" in _pl_, _pl_
    assert "[5000000, Local.ordinanceCap, 20000000]" in _wl_ and "[Local.evasionTimes]" in _wl_ and "[Local.facilityCap]" in _wl_, _wl_
print("ok10")


# --- #142: 문언 신호(M) ---
_ts = lambda t: [(k, i) for k, i, _ in klawc.text_signals(t)]
assert _ts("시장은 제9항제3항에 따른 신고를 받는다") == [("citeOrder", {"cite": "제9항제3항"})]
assert _ts("「의료법」 제2호제2항제5호에 따른 사람") == [("citeOrder", {"cite": "제2호제2항제5호"})]
assert _ts("제3조제1항제2호가목에 따른 사람") == []                        # 바른 순서
assert _ts("별표 2 가목제8호 중 다음을 고친다") == []                      # 별표 안 구조
assert _ts("군정법령제120호제2조는 폐지한다") == []                         # 문서 번호
assert _ts("2008년 6월 31일까지 수립하여야 한다") == [("invalidDate", {"date": [2008, 6, 31], "text": "2008년 6월 31일"})]
assert _ts("2023. 2. 29. 부터 시행한다")[0][1]["date"] == [2023, 2, 29] and _ts("2024. 2. 29. 부터 시행한다") == []
assert _ts("2015년 6월 00일까지") == [] and _ts("8529. 90. 96.30 품목") == []   # 자리 표시자, 품목번호
assert _ts("다만, 이 이 규칙 시행일부터") == [("repeatedWord", {"word": "이"})] and _ts("청장 및 및 관계자") == [("repeatedWord", {"word": "및"})]
assert _ts("가능한 한 한 곳에 둔다") == [] and _ts("각 각 실시한다") == []      # 바른 문장, 띄어쓰기 판단
assert _ts("「갑법」이 이 법에 어긋나면") == [] and _ts('"및" 및 "또는"') == []     # 인용부호 안
# Python days_in 은 Lean Calendar.daysIn 과 같은 정의: 그레고리력과 대조
import calendar as _cal
assert all(klawc.days_in(y, m) == _cal.monthrange(y, m)[1] for y in range(1900, 2101) for m in range(1, 13))
_sg = L("91", "신호법", [A(3000, "제3조", [P(1, "① 가."), P(2, "② 나."), P(4, "④ 다.")]),
                        A(4000, "제4조", [P(0, "", [{"no": 1000, "text": "1.", "subs": []}, {"no": 2000, "text": "2.", "subs": []},
                                                     {"no": 2002, "text": "2의2.", "subs": []}, {"no": 4000, "text": "4.", "subs": []}])]),
                        A(5000, "제5조 ① 첫째 항", [P(2, "② 나."), P(3, "③ 다.")])])  # ①이 조문내용에 있음: 건너뜀 아님
_sg["add_signals"] = [("20080101", k, i, q) for k, i, q in klawc.text_signals("2008년 6월 31일까지")]
_sf = {(f["kind"], f["art"]): f for f in klawc.signal_faults([_sg])}
assert _sf[("paraJump", 3000)]["msg"].endswith("② 다음 ④로 이어진다") and ("paraJump", 5000) not in _sf
assert _sf[("itemJump", 4000)]["numbers"] == [1, 2, 4] and "제2호 다음 제4호" in _sf[("itemJump", 4000)]["msg"]   # 가지번호 2의2 는 건너뜀 아님
assert _sf[("invalidDate", 0)]["addendum_date"] == "20080101" and all(f["grade"] == "M" for f in _sf.values())
print("ok13")

# --- #141: 벌칙이 인용한 조·항에 의무·금지 양상이 없는 경우(M) ---
import tempfile as _tf2
def _sem(law, art, para, mod, refs=(), subj=None, ok=True, item=0):
    return {"law": law, "art": art, "para": para, "item": item, "ok": ok, "refs": list(refs), "text": f"{art}",
            "ir": [{"mod": mod, "subj": subj, "conds": []}], **({"mod": mod} if mod != "DEF" else {})}
with _tf2.TemporaryDirectory() as _td:
    rows = [_sem("92", 1000, 0, "DEF"), _sem("92", 2000, 0, "OBL"), _sem("92", 3000, 1, "DELEG"), _sem("92", 3000, 2, "DECL"),
            _sem("92", 6000, 0, "DEF", ok=False),
            _sem("92", 4000, 0, "PENALTY", ["제1조"], "⟦R0⟧를 위반한 자"), _sem("92", 4000, 1, "PENALTY", ["제2조"], "⟦R0⟧를 위반한 자"),
            _sem("92", 4000, 2, "PENALTY", ["제3조제1항"], "⟦R0⟧의 규정을 위반한 자"), _sem("92", 4000, 3, "PENALTY", ["제3조"], "⟦R0⟧를 위반한 자"),
            _sem("92", 4000, 4, "SANCTION", ["제6조"], "⟦R0⟧를 위반한 자"), _sem("92", 4000, 5, "PENALTY", ["「갑법」제2조"], "⟦R0⟧를 위반한 자")]
    with open(os.path.join(_td, "92.jsonl"), "w", encoding="utf-8") as fh:
        fh.write(json.dumps({"_meta": True}) + "\n" + "\n".join(json.dumps(r, ensure_ascii=False) for r in rows) + "\n")
    _pt, _pst = klawc.penalty_targets(_td, [{"id": "92", "name": "벌칙시험법"}])
# 정의만(제1조)·위임만(제3조제1항) → 후보. 의무(제2조), 서술형이 섞인 조 전체(제3조) → 아님. 형식화 실패(제6조) → 보류. 다른 법령 → 범위 밖
assert sorted((r["target_art"], r["target_para"]) for r in _pt) == [(1000, 0), (3000, 1)], _pt
assert _pst == {"penalty_refs": 6, "candidates": 2, "has_duty_or_other": 2, "held_failed": 1, "out_of_scope": 1}, _pst
with _tf2.TemporaryDirectory() as _td:
    klawc.emit_penalty_targets(_pt, _td, klawc.write_if_changed)
    _pl = open(os.path.join(_td, "lean", "KLawC", "PenaltyTargets.lean"), encoding="utf-8").read()
assert _pl.count("theorem target_") == 2 and "noDuty ([none] : List (Option Mod)) = true := by decide" in _pl
print("ok14")

# #193: '「을법」 제10조제1항부터 제3항까지, 같은 조 제7항, 제26조제1항' 의 제26조는 을법의 조다.
# '같은 조' 가 나열 사이에 오면 앞 인용의 법령을 잇는다(예전에는 자기 법으로 가서 danglingArticle)
_c193 = [L("1", "갑법", [A(1000, "제1조(특례) 「을법」 제10조제1항부터 제3항까지, 같은 조 제7항, 제26조제1항 및 제29조의3에 따른 권한은 도지사의 권한으로 한다."),
                       A(2000, "제2조 제1조제1항, 같은 조 제2항 및 제3조에 따른다."), A(3000, "제3조 x")]),
         L("2", "을법", [A(10000, "x"), A(26000, "x"), A(29003, "x")])]
_r193 = klawc.resolve(_c193, 1)[0]
assert {(r["src_art"], r["dst"], r["dst_art"]) for r in _r193 if r["src_art"] == 1000} == {(1000, "2", 10000), (1000, "2", 26000), (1000, "2", 29003)}, _r193
assert {(r["dst"], r["dst_art"]) for r in _r193 if r["src_art"] == 2000} == {("1", 1000), ("1", 3000)}   # 자기 법 나열은 그대로
print("ok17")  # ok11~16 은 #139·#187·#189 브랜치
# --- #179: 가운뎃점 글자(· ㆍ ・ ‧)만 다른 법령 이름을 잇는다. 정확한 이름이 먼저, 겹치는 이름은 잇지 않는다 ---
_dl = [L("900", "초ㆍ중등교육법", [A(2000, "제2조")]),
       L("901", "가·나규정", [A(1000, "제1조")]), L("902", "가ㆍ나규정", [A(1000, "제1조")]),
       L("903", "갑조례", [A(3000, "제3조 「초·중등교육법」 제2조에 따른 학교와 「초・중등교육법」 제2조, 「가・나규정」 제1조, 「가·나규정」 제1조")])]
_dr = [(r["dst_name"], r["dst"]) for r in klawc.resolve(_dl)[0] if r["src"] == "903"]
assert _dr == [("초·중등교육법", "900"), ("초・중등교육법", "900"), ("가・나규정", None), ("가·나규정", "901")], _dr
assert klawc.name_key("초 · 중등교육법") == klawc.name_key("초ㆍ중등교육법") == klawc.name_key("초‧중등교육법")
# 맥 판(compiler/resolve.py)도 같은 규칙 (N-버전)
import resolve as _rs
_lk = _rs.Linker({"900": {"이름": "초ㆍ중등교육법", "약칭": ""}, "901": {"이름": "가·나규정", "약칭": ""},
                  "902": {"이름": "가ㆍ나규정", "약칭": ""}}, {}, {})
assert [_lk.law_id(n) for n in ("초·중등교육법", "초・중등교육법", "가・나규정", "가·나규정", "없는법")] == ["900", "900", None, "901", None]
print("ok15")

# --- #205: 위임 근거 대조. 괄호 속을 빼고 옮긴 문구는 일치, 삭제된 호는 대조하지 않음, 흔한 문구는 증인이 아님,
#     같은 조 안의 한 위치는 증인, 시행일이 기준일 뒤면 A 가 아니라 M ---
import kdeleg as _kd
# 호 번호를 ×1000 으로 쓰는 도우미. 위의 _I(번호 그대로)와 이름을 나눈다: 다른 PR 의 시험이 _I 를 쓴다
def _Ik(no, text): return {"no": no * 1000, "text": text, "subs": []}
_pl = L("950", "위임대조법", [
    A(1000, "제1조(정의)", [P(1, "① 대통령령으로 정하는 사업자(이하 \"사업자\"라 한다)로서 등록한 자는 신고하여야 한다.")]),
    A(2000, "제2조(사항)", [P(1, "① 다음 각 호의 사항을 정한다.", [_Ik(1, "1. 장부"), _Ik(2, "2. 삭제 <2025.1.1>"), _Ik(3, "3. 그 밖에 대통령령으로 정하는 사항")])]),
    A(3000, "제3조(보고) 매년 보고한다."),
    A(4000, "제4조(기준) ① 대통령령으로 정하는 기준에 따른다."),
    A(5000, "제5조(기준) ① 대통령령으로 정하는 기준을 갖춘다."),
    A(6000, "제6조(시험) 시험을 본다.")])
_pl["articles"][5]["effective"] = "20270101"
_dl = L("951", "위임대조법 시행령", [
    A(1000, "제1조(사업자) 법 제1조제1항에서 \"대통령령으로 정하는 사업자로서 등록한 자\"란 법인을 말한다."),
    A(2000, "제2조(사항) ① 법 제2조제1항제2호에서 \"대통령령으로 정하는 사항\"이란 점검을 말한다.", ),
    A(3000, "제3조(사항) 법 제2조제1항제1호에서 \"대통령령으로 정하는 사항\"이란 점검을 말한다."),
    A(4000, "제4조(기준) 법 제3조에서 \"대통령령으로 정하는 기준\"이란 별표를 말한다."),
    A(5000, "제5조(기간) 법 제6조에서 \"대통령령으로 정하는 기간\"이란 30일을 말한다.")])
_rs, _wy = _kd.scan([_pl, _dl], "20261209")
assert [(r["loc"], r["verdict"], r["grade"], r["wit_loc"]) for r in _rs] == [
    ("제1조제1항", "exact", "", ""),
    ("제2조제1항제1호", "misplaced", "M", "제2조제1항제3호"),
    ("제3조", "noDeleg", "A", ""),
    ("제6조", "noDeleg", "M", "")], _rs
assert _wy == {"targetDeleted": 1}, _wy
assert _rs[0]["cited"] == ""  # 일치는 원문을 싣지 않는다
assert _kd.verdict(0, _rs[0]["phrase"], _kd.ns(_pl["articles"][0]["paras"][0]["text"]), "") == "drift"  # 괄호를 지우지 않으면 문언 차이
# --- #221: 부칙 시행일 조항과 유효기간을 민법 제157조·제159조·제160조로 계산 (Lean Core/Period.lean 과 같은 정의) ---
import datetime as _dt, calendar as _cal2, xml.etree.ElementTree as _ET
_D = lambda t: _dt.date(*t)
_T = lambda d: (d.year, d.month, d.day)
for _y in (1999, 2000, 2023, 2024):   # 다음 날·전날은 그레고리력과 같다
    _x = _dt.date(_y, 1, 1)
    while _x.year == _y:
        assert klawc.p_succ(_T(_x)) == _T(_x + _dt.timedelta(days=1)) and klawc.p_pred(_T(_x)) == _T(_x - _dt.timedelta(days=1))
        _x += _dt.timedelta(days=1)
def _ref_elapsed(p, n, unit):
    """독립 참조: 기산일(다음 날)의 n개월 뒤 해당일, 그 달에 없으면 그 달 말일 다음 날. 일은 n+1일 뒤."""
    if unit == "days":
        return _T(_D(p) + _dt.timedelta(days=n + 1))
    s = _D(p) + _dt.timedelta(days=1)
    k = n * (12 if unit == "years" else 1)
    y, m = divmod(s.month - 1 + k, 12); y += s.year; m += 1
    last = _cal2.monthrange(y, m)[1]
    return _T(_dt.date(y, m, s.day)) if s.day <= last else _T(_dt.date(y, m, last) + _dt.timedelta(days=1))
for _p in [(2020, 1, 1), (2023, 8, 30), (2023, 8, 31), (2024, 1, 30), (2024, 2, 28), (2023, 12, 31), (2025, 1, 31)]:
    for _n, _u in [(1, "days"), (30, "days"), (90, "days"), (1, "months"), (3, "months"), (6, "months"), (18, "months"), (1, "years"), (2, "years")]:
        assert klawc.p_elapsed_day(_p, _n, _u) == _ref_elapsed(_p, _n, _u), (_p, _n, _u)
assert klawc.p_elapsed_day((2023, 8, 30), 6, "months") == (2024, 3, 1)   # 제160조③: 2월 31일 없음 → 2월 말일 만료
assert klawc.p_last_day((2020, 3, 1), 2, "years", False) == (2022, 3, 1) and klawc.p_last_day((2020, 3, 1), 2, "years", True) == (2022, 2, 28)
def _xml(info_tag, info, adds):
    return _ET.fromstring(f"<R><{info_tag}>{info}</{info_tag}>{adds}</R>")
def _clause(info_tag, info, adds, eff):
    r = _xml(info_tag, info, adds)
    return klawc.own_eff_clause(r, r.find(info_tag), eff)
_law = "<공포일자>20250101</공포일자><공포번호>00100</공포번호>"
_u = lambda d, n, body: f"<부칙단위><부칙공포일자>{d}</부칙공포일자><부칙공포번호>{n}</부칙공포번호><부칙내용>{body}</부칙내용></부칙단위>"
_c = _clause("기본정보", _law, _u("20200301", "50", "부칙 &lt;제50호&gt; 이 법은 공포한 날부터 시행한다.") +
             _u("20250101", "100", "부칙 &lt;제100호,2025.1.1&gt;\n제1조(시행일) 이 법은 공포 후 6개월이 경과한 날부터 시행한다. 다만, 제3조는 공포한 날부터 시행한다."), "20250702")
assert (_c["form"], _c["n"], _c["unit"], _c["proviso"]) == ("elapsed", 6, "months", True), _c   # 이 판본의 부칙만, 단서 표시
assert _clause("기본정보", _law, _u("20250101", "100", "부칙(정부조직법) &lt;제100호,2025.1.1&gt;\n이 법은 공포한 날부터 시행한다."), "20250101") is None  # 타법개정
assert _clause("기본정보", _law, _u("20250101", "99", "부칙 이 법은 공포한 날부터 시행한다."), "20250101") is None   # 번호가 다른 부칙
assert _clause("기본정보", _law, _u("20250101", "100", "부칙 이 고시는 2015년 00월 00일부터 시행한다."), "20151014") is None   # 자리 표시자 날짜
_oc = _clause("자치법규기본정보", "<공포일자>20081201</공포일자><공포번호>749</공포번호>",
              "<부칙><부칙공포일자>20081201</부칙공포일자><부칙공포번호>749</부칙공포번호><부칙내용>부    칙  이 조례는 공포 후 20일이 경과한 날부터 시행한다.\n"
              "부칙 &lt;개정 2008.12.1 조례제0749호&gt; 이 조례는 공포한 날부터 시행한다.</부칙내용></부칙>", "20081201")
assert _oc["form"] == "prom", _oc   # 자치법규: 이어 붙은 부칙의 마지막 조각
_vc = _clause("기본정보", "<공포일자>20200301</공포일자><공포번호>7</공포번호>",
              _u("20200301", "7", "부칙 &lt;제7호&gt; 제1조(시행일) 이 규칙은 공포한 날부터 시행한다. 제2조(유효기간) 이 규칙은 공포한 날부터 2년간 효력을 가진다."), "20200301")
assert _vc["valid"]["n"] == 2 and _vc["valid"]["unit"] == "years"
_pl = [dict(L("94", "시행일시험법", []), eff_clause=_c, context=False),
       dict(L("95", "어긋남시험법", []), eff_clause={**_c, "eff": [2025, 7, 1]}, context=False),
       dict(L("96", "유효기간시험규칙", []), eff_clause=_vc, context=False)]
_pf = {f["law"]: f for f in klawc.period_faults(_pl, "20261209")}
assert set(_pf) == {"95", "96"} and _pf["95"]["kind"] == "effectiveDate" and _pf["95"]["expect"] == [2025, 7, 2], _pf
assert _pf["95"]["meta_is_prom"] is False and _pf["95"]["first_day_counted"] is True and "초일을 산입" in _pf["95"]["msg"]   # 2025.1.1.+6개월, 초일 산입 → 7.1.
assert _clause("기본정보", _law, _u("20250101", "100", "부칙 이 법은 공포한 날부터 시행한다."), "99991231") is None   # 모름 표시
assert _pf["96"]["kind"] == "validityExpired" and _pf["96"]["ends"] == [[2022, 3, 1], [2022, 2, 28]] and all(f["grade"] == "M" for f in _pf.values())
assert {f["law"] for f in klawc.period_faults(_pl, "20220228")} == {"95"}   # 산입 읽기의 말일 당일: 두 읽기 모두 끝나지 않음
print("ok20")
# --- #225 리뷰: 각 호 꼴 구간표가 괄호 속 덧말의 '…미만인 경우에는' 을 호 조건으로 읽어 거짓 bracketGap(A) ---
# 국민내일배움카드 운영규정 제46조제3항: 호는 훈련과정 종류로 나뉘고 금액 구간표가 아니다
import ktax as _kt
_bl = L("930", "훈련카드규정", [A(46000, "제46조", [P(3, "③ 다음 각 호의 경우에는 계좌잔액에서 다음 금액을 사용한 것으로 본다.", [
    _I(1, "1. 일반훈련과정: 계좌잔액에서 200만원(훈련비 지원액이 200만원 미만인 경우에는 해당 지원액)을 사용한 것으로 본다"),
    _I(2, "2. 특화훈련과정: 계좌잔액에서 300만원(훈련비 지원액이 300만원 미만인 경우에는 해당 지원액)을 사용한 것으로 본다")])])])
assert _kt.scan([_bl]) == [], _kt.scan([_bl])
# 누적 문턱('50만원을 초과하는 경우' / '100만원을 초과하는 경우')은 구간표로 세지 않는다(형식화 실패 cumulativeThreshold, 결함 없음)
_bl = L("931", "자산관리규정", [A(41000, "제41조", [P(4, "④ 사용료는 다음 각 호에 따라 나누어 낼 수 있다.", [
    _I(1, "1. 연 사용료가 50만원을 초과하는 경우에는 연 6회 이내"), _I(2, "2. 연 사용료가 100만원을 초과하는 경우에는 연 12회 이내")])])])
_bt = _kt.scan([_bl])
assert [f["reason"] for t in _bt for f in t["failed"]] == ["cumulativeThreshold"] and not any(t["faults"] for t in _bt), _bt
print("ok16")

# --- #188: 판례·법령해석례·행정심판례 인용 대조층 ---
import kcase, tempfile as _tf3
_eb = lambda t: [(n, o, c) for n, o, c, _q, _r in kcase.extract_bare(t)]
# 괄호 안의 조('… 부칙 제2조로 폐지', '현행 … 참조')는 인용이 아니고, 앞 이름은 괄호 뒤 조로 잇지 않는다 (판례 참조조문 표본)
assert _eb("헌법 제23조 제1항, 제37조 제2항, 구 회사정리법(2005. 3. 31. 법률 제7428호 채무자 회생 및 파산에 관한 법률 부칙 제2조로 폐지) "
           "제234조 제1항(현행 채무자 회생 및 파산에 관한 법률 제244조 제1항 참조)") == [
    ("헌법", False, 23000), ("헌법", False, 37000), ("회사정리법", True, 234000)]
assert _eb("갑법 제1조, 을과 병 제2조") == [("갑법", False, 1000)]          # 읽지 못한 낱말 뒤로는 잇지 않는다
assert _eb("갑법 제1조, 같은 법 부칙 제2조, 제3조") == [("갑법", False, 1000), ("갑법", False, 3000)]
assert [r for *_x, r in kcase.extract_bare("갑법 제1조, 제2조")] == [False, True]
assert _eb("[1] 형법 제314조 제1항 / [2] 형법 제31조 제1항, 제314조 제1항<br/>") == [("형법", False, 314000), ("형법", False, 31000), ("형법", False, 314000)]
assert _eb("구 근로기준법(1997. 3. 13. 법률 제5305호로 폐지되기 전의 것) 제27조, 근로기준법 시행령 제5조의2") == [
    ("근로기준법", True, 27000), ("근로기준법 시행령", False, 5002)]     # '구 …(…전의 것)' 은 옛 판, 괄호 속 '제5305호' 는 조가 아님
assert _eb("민사소송법 제202조, 같은 법 시행규칙 제3조, 제4조") == [("민사소송법", False, 202000), ("민사소송법 시행규칙", False, 3000), ("민사소송법 시행규칙", False, 4000)]
assert _eb("부동산등기법 제14조 제1항 제2호, 동법 제15조") == [("부동산등기법", False, 14000), ("부동산등기법", False, 15000)]
_eq = lambda t: [(n, o, c) for n, o, c, _, _r in kcase.extract_quoted(t)]
# 띄어 쓴 긴 법령명('… 관한 법률')과 쉼표 뒤 새 이름, 단기 날짜, '같은 법' 표시 (실데이터 표본 대조에서 찾음)
assert _eb("민사집행법 제280조, 채무자 회생 및 파산에 관한 법률 제355조 제1항, 제359조") == [
    ("민사집행법", False, 280000), ("채무자 회생 및 파산에 관한 법률", False, 355000), ("채무자 회생 및 파산에 관한 법률", False, 359000)]
assert kcase.doc_date("42880617") == "19550617" and kcase.doc_date("20210301") == "20210301"
assert [r for *_x, r in kcase.extract_quoted("「갑법」 제1조, 같은 법 제2조")] == [False, True]
assert _eq("「갑법」 제48조제1항 및 「을법」 제3조, 같은 법 제53조, 이 법 제2조") == [("갑법", False, 48000), ("을법", False, 3000), ("을법", False, 53000)]
assert _eq("구 「갑법」(2010. 12. 27. 법률 제10408호로 개정되기 전의 것) 제94조") == [("갑법", True, 94000)]
assert kcase.name_key("초ㆍ중등교육법") == kcase.name_key("초·중등 교육법")   # 가운뎃점 글자와 공백 (#179)
_X = {"prec": '<PrecService><판례정보일련번호>{id}</판례정보일련번호><사건번호>{no}</사건번호><선고일자>{d}</선고일자><참조조문>{c}</참조조문></PrecService>',
      "expc": '<ExpcService><법령해석례일련번호>{id}</법령해석례일련번호><안건번호>{no}</안건번호><해석일자>{d}</해석일자><안건명>{c}</안건명></ExpcService>',
      "decc": '<PrecService><행정심판례일련번호>{id}</행정심판례일련번호><사건번호>{no}</사건번호><의결일자>{d}</의결일자><재결요지>{c}</재결요지></PrecService>'}
_cl = [dict(L("71", "대조시험법", [A(1000, "제1조"), dict(A(2000, "제2조 삭제"), deleted=True)]), effective="20200101"),
       dict(L("70", "대한민국헌법", [A(1000, "제1조")]), effective="19880225"),
       dict(L("72", "대조시험법 시행령", [A(1000, "제1조")]), effective="20200101")]
with _tf3.TemporaryDirectory() as _td:
    docs = [("prec", "1", "가1", "20210301", "대조시험법 제1조, 제2조, 제9조"),          # 살아 있음, 삭제, 없음(시행 뒤) → 신호 2
            ("prec", "2", "가2", "20190301", "대조시험법 제9조"),                          # 현행 판보다 앞: 판 모름
            ("prec", "3", "가3", "20210301", "구 대조시험법(2019. 1. 1. 법률 제1호로 개정되기 전의 것) 제9조"),  # 옛 판
            ("expc", "4", "21-1", "20210301", "「대조시험법 시행령」 제1조 및 「없는법」 제3조"),   # 이음 1, 코퍼스 밖 1
            ("decc", "5", "2021-1", "20210301", "「대조시험법」 제7조에 따른 처분, 같은 법 제8조"),  # 신호 1, '같은 법' 은 신호 없음
            ("prec", "6", "가6", "20210301", "헌법 제1조")]                                    # 헌법 → 대한민국헌법
    for k, i, no, d, c in docs:
        os.makedirs(os.path.join(_td, k), exist_ok=True)
        open(os.path.join(_td, k, f"{i}.xml"), "w", encoding="utf-8").write(_X[k].format(id=i, no=no, d=d, c=c))
    _rows, _cf, _cst = kcase.case_check([os.path.join(_td, k) for k in ("prec", "expc", "decc")], _cl)
assert sorted((f["source"], f["art"]) for f in _cf) == [("decc", 7000), ("prec", 2000), ("prec", 9000)], _cf
assert all(f["grade"] == "M" and f["kind"] == "caseCiteMissing" for f in _cf)
assert "삭제돼 있다" in next(f["msg"] for f in _cf if f["art"] == 2000) and "(시행 20200101)" in _cf[0]["msg"]
assert _cst["prec"]["missing_version_unknown"] == 1 and _cst["prec"]["missing_old_version"] == 1 and _cst["prec"]["linked_live"] == 2
assert _cst["decc"]["missing_via_same_law"] == 1
assert _cst["expc"]["unlinked"] == 1 and _cst["expc"]["linked_live"] == 1
assert {r["link"] for r in _rows} == {"live", "deleted", "absent", "unlinked"}
print("ok18")  # ok11·12 는 #139, ok17 은 #193 브랜치

# --- #188 단계 2: 조약 원문 대조 ---
import ktrty
_TX = ('<BothTrtyService><조약일련번호>{id}</조약일련번호><조약명_한글>{name}</조약명_한글><조약번호>{no}</조약번호>'
       '<발효일자>20000101</발효일자><조약내용><조약내용><![CDATA[{body}]]></조약내용></조약내용></BothTrtyService>')
with _tf3.TemporaryDirectory() as _td:
    _bodies = {
        # [본문] 안의 조. 줄 첫머리의 본문 속 인용('제2조 내지 …', '제3조의 규정은')은 머리가 아니고, 부속서의 제1조에서 자른다
        "1": ("갑 협정", "1", "[공고문]\n공포한다 제9조\n[/공고문]\n[본문]\n제1조\n목적\n제2조(정의)\n정의\n제3조 체약당사자는 협력한다.\n"
              "제2조 내지 제3조의 규정은 적용한다.\n제3조의 규정은 준용한다.\n제4조\n끝\n부속서\n제1조\n부속서 조\n[/본문]"),
        # [본문] 표시 없음: 공고문·조약번호 덩어리를 뺀 전체
        "2": ("을 협약", "2", "[조약번호]\n⊙조약 제2호 제7조\n[/조약번호]\n제1조\n가\n제2조\n나\n제3조\n다"),
        # 조 구조가 없는 조약(본문이 첨부파일에만)
        "3": ("병 약정", "3", "[공고문]\n공포한다.\n[/공고문]"),
        # 같은 이름의 조약이 둘
        "4": ("정 약정", "4", "제1조\n가\n제2조\n나\n제3조\n다"), "5": ("정 약정", "5", "제1조\n가\n제2조\n나\n제3조\n다"),
    }
    for i, (nm, no, body) in _bodies.items():
        open(os.path.join(_td, f"{i}.xml"), "w", encoding="utf-8").write(_TX.format(id=i, name=nm, no=no, body=body))
    _ts = ktrty.load_treaties([_td])
_t1 = next(t for t in _ts if t["id"] == "1")
assert sorted(_t1["arts"]) == [1000, 2000, 3000, 4000] and _t1["contiguous"] and _t1["n"] == 4, _t1
assert "제2조 내지 제3조의 규정은" in _t1["arts"][3000]
_t2 = next(t for t in _ts if t["id"] == "2")
assert sorted(_t2["arts"]) == [1000, 2000, 3000] and _t2["contiguous"]
assert not next(t for t in _ts if t["id"] == "3")["contiguous"]
_R = lambda nm, art: {"dst": None, "dst_name": nm, "dst_art": art, "src": "81", "src_name": "조약시험법", "src_art": 5000, "quote": ""}
_trows, _tfs, _tst = ktrty.treaty_check(_ts, [_R("갑협정", 2000), _R("갑 협정", 9000), _R("을협약", 3000), _R("병약정", 1000),
                                            _R("정약정", 1000), _R("무협정", 1000), _R("갑법", 1000),
                                            dict(_R("갑협정", 1000), dst="71")], [])
assert [r["link"] for r in _trows] == ["live", "absent", "live", "unverifiable", "ambiguous", "unlinked"], _trows
assert len(_tfs) == 1 and _tfs[0]["kind"] == "treatyCiteMissing" and _tfs[0]["grade"] == "M"
assert "「갑 협정」 제9조가 조약 원문(조약 1) 본문에 없다 (본문의 조는 제1조~제4조)" in _tfs[0]["msg"], _tfs[0]["msg"]
assert _tst["cites"] == 6       # 조약 꼴이 아닌 이름('갑법')과 이미 이어진 인용은 보지 않는다
# 조약 조문의 '1.'·'가.'·'(1)' 은 항·호·목으로, '가.' 만 있는 조는 항 하나로 (#190)
_al = ktrty.as_law({"id": "9", "name": "무 협약", "arts": {
    1000: "(정의)\n이 협약의 목적상,\n가. \"갑\"이란 을을 말한다.\n나. \"병\"이란 정을 말한다.",
    2000: "1. 체약국은 협력한다.\n2. 체약국은 다음을 한다.\n가. 통보\n나. 협의\n(1) 서면\n(2) 구두",
    3000: "체약당사자는 서로 협력한다.\n3. 셋째"}})
_a1, _a2, _a3 = _al["articles"]
assert _a1["text"] == "" and _a1["paras"][0]["no"] == 1 and [i["no"] for i in _a1["paras"][0]["items"]] == ["가", "나"]
assert [p["no"] for p in _a2["paras"]] == [1, 2] and [x["no"] for x in _a2["paras"][1]["items"][1]["subs"]] == ["1", "2"]
assert _a3["paras"] == [] and "3. 셋째" in _a3["text"]        # 1 부터 차례가 아닌 번호로는 나누지 않는다
_nrows, _nst = ktrty.treaty_norms([dict(_t1, arts={1000: "체약당사자는 서로 협력하여야 한다."}, contiguous=True)])
assert _nst["treaties"] == 1 and _nst["units"] == 1 and _nst["parsed"] == 1 and _nrows[0]["mod"] == "OBL", (_nst, _nrows)
print("ok19")
# --- #212: 자치법규 법률유보 (지방자치법 제28조제1항 단서, 제29조). 받는 쪽 어휘 표와 위임 근거, Lean KLawC.LocalReserve ---
assert [ksemcheck.local_addr(x) for x in ("누구든지", "흡연자", "구민", "당직근무자", "위원및사무보조자", "수탁자", "지원받고자하는부모또는보호자",
                                          "기본계획", "관리자", "건축물관리자", "전결권자", "민원인", "방문객")] == \
    ["resident", "resident", "resident", "official", "official", "benef", "benef", "thing", "other", "resident", "official", "other", "other"]
# 조례(5)의 근거는 법령만: 다른 조례 인용은 근거가 아니다. 규칙(6)은 조례 인용도 근거다.
assert ksemcheck.local_basis(["「주차장법」 제12조"], 5) and ksemcheck.local_basis(["법 제12조"], 5)
assert not ksemcheck.local_basis(["「갑시 주차장 조례」 제5조"], 5) and not ksemcheck.local_basis(["제3조"], 5)
assert ksemcheck.local_basis(["「갑시 주차장 조례」 제5조"], 6) and ksemcheck.local_basis(["조례 제5조"], 6)
# 국가 부령은 법령이다: 「…규칙」이라도 이 자치법규의 지자체 이름으로 시작하지 않으면 근거 (PR #248 리뷰). '도시 …'·'군 …' 법령도.
for _r in ("「주차장법 시행규칙」 제6조", "「도로와 다른 시설의 연결에 관한 규칙」 제3조", "「도시 공업지역의 관리 및 활성화에 관한 특별법 시행규칙」 제2조"):
    assert ksemcheck.local_basis([_r], 5, "경기도 가평군"), _r
assert not ksemcheck.local_basis(["「가평군사무인계인수규칙」 제2조"], 5, "경기도 가평군")
assert not ksemcheck.local_basis(["「경기도 공유재산 관리 규칙」 제3조"], 5, "경기도 가평군")
# 사물 판정은 주어 꼬리만: 사물을 목적어로 품은 사람 주어는 사람이다. 불이익 처분 상대방은 수익 상대방이 아니다. '누구도'는 주민 (PR #248 재리뷰)
assert [ksemcheck.local_addr(x) for x in ("사용료를체납한자", "수수료를납부하여야하는자", "사업계획을제출한자", "사용료", "시정명령을받은자", "누구도")] == \
    ["resident", "resident", "resident", "thing", "resident", "resident"]
def _lr(art, mod, subj, text, refs=()):
    return {"ok": True, "role": "main", "unit": "article", "art": art, "para": 0, "item": 0, "sent": 0, "text": text, "refs": list(refs),
            "readings": 1, "ir": [{"mod": mod, "subj": subj, "obj": "행위", "verb": "하", "conds": [], "excs": [], "args": []}]}
_ord = {"id": "500", "name": "갑시 질서 조례", "kind": "C0001", "articles": []}
_ord_res = [_lr(1000, "DECL", "이 조례", "이 조례는 갑시의 질서에 필요한 사항을 정함을 목적으로 한다"),
            _lr(3000, "PROH", "누구든지", "누구든지 공원에서 야영하여서는 아니 된다"),                                # 결함: 모든 읽기
            _lr(4000, "OBL", "흡연자", "흡연자는 「국민건강증진법」 제9조에 따라 금연구역을 지켜야 한다", ["「국민건강증진법」 제9조"]),  # 근거 있음
            _lr(5000, "OBL", "당직근무자", "당직근무자는 근무일지를 써야 한다"),                                      # 행정 내부
            _lr(6000, "OBL", "수탁자", "수탁자는 시설을 관리하여야 한다"),                                         # 수익 상대방: 어떤 읽기
            _lr(7000, "OBL", "시민", "시민은 질서 유지에 적극 협조하여야 한다"),                                     # 훈시: 어떤 읽기
            _lr(8000, "PROH", "누구든지", "누구든지 「갑시 공원 조례」 제2조의 시설을 훼손하여서는 아니 된다", ["「갑시 공원 조례」 제2조"]),  # 조례 인용은 근거 아님
            _lr(9000, "PROH", "민원인", "민원인은 청사에서 소란을 피워서는 아니 된다"),                              # 모르는 사람 주어: 어떤 읽기 (PR #248 리뷰)
            _lr(10000, "OBL", "기본계획", "기본계획은 5년마다 세워야 한다")]                                        # 사물 주어: 후보 아님
_cnt = __import__("collections").Counter()
_ty = ksemcheck.law_records(_ord, _ord_res, {"fam": "갑시질서조례@갑시", "level": 5}, _cnt)[3]
_got = [(t["art"], t["local"]["addr"], t["local"]["all_readings"], t["local"]["hortatory"]) for t in _ty]
assert _got == [(3000, "resident", True, False), (6000, "benef", False, False), (7000, "resident", False, True), (8000, "resident", True, False),
                (9000, "other", False, False)], _got
assert _cnt == {"resident|none": 3, "resident|basis": 1, "official|none": 1, "benef|none": 1, "other|none": 1, "thing|none": 1}, _cnt
# 제1조가 「법」의 위임을 말하면 제3조도 '어떤 읽기'로 내려간다 (제1조 선언을 근거로 보는 읽기)
_ord_res2 = [_lr(1000, "DECL", "이 조례", "이 조례는 「갑법」에서 위임된 사항을 정함을 목적으로 한다", ["「갑법」"])] + _ord_res[1:2]
_ty2 = ksemcheck.law_records(_ord, _ord_res2, {"fam": "갑시질서조례@갑시", "level": 5})[3]
assert [(t["art"], t["local"]["purpose_basis"], t["local"]["all_readings"]) for t in _ty2] == [(3000, True, False)], _ty2
# 법률 아래 위계(시행령 등)는 예전 판정 그대로
_ty3 = ksemcheck.law_records({"id": "501", "name": "갑법 시행령", "kind": "대통령령", "articles": []}, _ord_res[1:2], {"fam": "갑법", "level": 2})[3]
assert len(_ty3) == 1 and "local" not in _ty3[0]
# 생성 Lean: 모든 읽기는 all_unreserved, 어떤 읽기는 엄한 읽기에서 어긋남 + 어떤 읽기에서 지킴 (Theories/LocalReserve.lean)
with _tf.TemporaryDirectory() as _td:
    _w = {}
    ksemcheck.emit_checks([], [], [], _ty, _td, lambda p_, t_: _w.__setitem__(os.path.basename(p_), t_))
    _tl = "".join(t_ for n_, t_ in _w.items() if n_.startswith("T"))
assert _tl.count("LocalReserve.all_unreserved") == 2 and _tl.count("reserved KLawC.LocalReserve.strict") == 3, _tl
assert "⟨.proh, .other, false, false, false, false⟩" in _tl
assert "⟨.proh, .resident, false, false, false, false⟩" in _tl and "⟨.obl, .benef, false, false, false, false⟩" in _tl

# --- #249: 조례 법률유보 — 법률의 '조례로 정한다' 위임 조 표 추출 및 대조 ---
_law_gap = {"id": "1001", "name": "갑법", "kind": "법률", "articles": [
    {"code": 7000, "title": "공원", "text": "공원의 이용에 필요한 사항은 조례로 정한다.", "paras": []},
    {"code": 8000, "title": "삭제", "deleted": True, "text": "조례로 정한다.", "paras": []},
]}
_law_eul = {"id": "1002", "name": "을법", "kind": "법률", "articles": [
    {"code": 3000, "title": "규정", "text": "필요한 사항은 대통령령으로 정한다.", "paras": []},
]}
_drows = ksemcheck.extract_ordinance_delegations([_law_gap, _law_eul])
assert [(r["law"], r["law_name"], r["art"], r["para"]) for r in _drows] == [("1001", "갑법", 7000, 0)], _drows
with _tf.TemporaryDirectory() as _td249:
    _dp = os.path.join(_td249, "ordinance_delegations.jsonl")
    ksemcheck.write_ordinance_delegations([_law_gap, _law_eul], _dp)
    _od_names = ksemcheck.load_ordinance_delegation_names([_dp])
assert _od_names == frozenset({"갑법"}), _od_names
# 갑법을 제1조에 둔 조례는 위임 근거가 있어 후보에서 빠진다 (btag = law_deleg)
_cnt_gap = __import__("collections").Counter()
_ty_gap = ksemcheck.law_records(_ord, _ord_res2, {"fam": "갑시질서조례@갑시", "level": 5, "ord_deleg": _od_names}, _cnt_gap)[3]
assert _ty_gap == [] and _cnt_gap == {"resident|law_deleg": 1}, (_ty_gap, _cnt_gap)
# 위임 조가 없는 을법을 제1조에 둔 조례는 그대로 후보로 남는다
_ord_res_eul = [_lr(1000, "DECL", "이 조례", "이 조례는 「을법」에서 위임된 사항을 정함을 목적으로 한다", ["「을법」"])] + _ord_res[1:2]
_ty_eul = ksemcheck.law_records(_ord, _ord_res_eul, {"fam": "갑시질서조례@갑시", "level": 5, "ord_deleg": _od_names})[3]
assert len(_ty_eul) == 1 and _ty_eul[0]["local"]["law_delegates"] is False, _ty_eul

# 읽기 잘림 표시는 최소 비용 읽기가 바뀔 수 있을 때만 켠다 (#245). 더 비싼 대안만 버린 문장은 잘림이 아니고,
# C 확장(parse_eval)·파이썬 DAG·파이썬 차트 세 평가기가 같은 표시를 낸다.
import ksem as _K245
for _s in ["② 굴착기계등의 운전자는 유도자의 유도에 따라야 한다", "③제1항의 신청인은 구조의 사유를 소명하여야 한다"]:
    _ok, _r = _K245.analyze_clause(_s, {})
    assert _ok and _r["mod"] == "OBL" and _r["readings_truncated"] is False, (_s, _r)
    _w = _K245.lex_pred(_K245.lex_refs(_s, [])[0])[2].split()
    _ch, _n = _K245.earley([_K245._tags_cached(x)[0] for x in _w], "S")
    assert _K245.evaluate_ex(_ch, "S", _n)[1] is False
    if _K245._C_FAST is not None:
        _ids = [_K245._tags_cached(x)[1] for x in _w]
        assert not _K245._C_FAST.parse_eval(_ids, _K245._SYM_ID["S"])[2]
        _okd, _k, _sn, _in = _K245._C_FAST.parse_dag(_ids, _K245._SYM_ID["S"])
        assert _K245._evaluate_dag(_sn, _in)[1] is False
# 루트 최소 비용 m 이하로 이어질 수 있는 버린 값은 잘림이다 (바깥 비용 + 버린 비용 <= m)
assert _K245._best_truncated(("s", 0), [(1, "v")], {("i", 1): 0}, [(("s", 0), ("i", 1), 1)], [], {("i", 1): 0}) is True
assert _K245._best_truncated(("s", 0), [(1, "v")], {("i", 1): 1}, [(("s", 0), ("i", 1), 1)], [], {("i", 1): 0}) is False
# '…하려는 자는' 의 주어는 '하려'가 아니라 '하려는 자' ('하는 자'와 같게)
for _s, _subj in [("영업을 하려는 자는 시장에게 신고하여야 한다.", "영업을 하려는 자"),
                  ("허가를 받으려는 자는 시장에게 신청하여서는 아니 된다.", "허가를 받으려는 자")]:
    _ok, _r = _K245.analyze_clause(_s, {})
    assert _ok and _r["ir"][0]["subj"] == _subj, (_s, _r["ir"])
assert _K245.analyze_clause("고려는 시장이 하여야 한다.", {})[1]["ir"][0]["subj"] == "고려"   # '려는'으로 끝나는 명사는 그대로

# --- #202: covers_detail 증인의 결정성 (PYTHONHASHSEED 무관) ---
_c_ok, _c_wit = ksemcheck.covers_detail(["30일이내에", "60일이내에"], ["10일이내에"])
assert not _c_ok and _c_wit["pos"] == "30일이내에" and _c_wit["neg"] == "10일이내에", _c_wit
_c_ok2, _c_wit2 = ksemcheck.covers_detail(["60일이내에", "30일이내에"], ["10일이내에"])
assert not _c_ok2 and _c_wit2["pos"] == "60일이내에" and _c_wit2["neg"] == "10일이내에", _c_wit2

# --- #206: junyongCycle 결함의 대표 조문과 순환 순서 결정성 (실제 준용 방향, 간선 순서 무관) ---
_junyong_test = [
    {"src": "L1", "src_art": 2000, "src_para": 0, "dst": "L1", "dst_art": 3000, "dst_para": 0},
    {"src": "L1", "src_art": 3000, "src_para": 0, "dst": "L1", "dst_art": 1000, "dst_para": 0},
    {"src": "L1", "src_art": 1000, "src_para": 0, "dst": "L1", "dst_art": 2000, "dst_para": 0},
]
_laws_test = [{"id": "L1", "name": "순환시험법", "articles": [
    {"code": 1000, "text": "", "paras": []}, {"code": 2000, "text": "", "paras": []}, {"code": 3000, "text": "", "paras": []}
]}]
_f_res, _ = klawc.check(_laws_test, [], [], _junyong_test)
_jc = [f for f in _f_res if f["kind"] == "junyongCycle"]
assert len(_jc) == 1 and _jc[0]["art"] == 1000, _jc  # 최소 조문(1000)이 일관되게 대표가 됨
assert "순환시험법 제1조 → 순환시험법 제2조 → 순환시험법 제3조" in _jc[0]["msg"], _jc[0]["msg"]
# 겹친 두 순환(1↔2, 1↔3)에서도 간선 입력 순서와 무관하게 같은 메시지
_j_a = [{"src": "L1", "src_art": a, "src_para": 0, "dst": "L1", "dst_art": b, "dst_para": 0}
        for a, b in [(1000, 2000), (2000, 1000), (1000, 3000), (3000, 1000)]]
_j_b = [{"src": "L1", "src_art": a, "src_para": 0, "dst": "L1", "dst_art": b, "dst_para": 0}
        for a, b in [(1000, 3000), (3000, 1000), (1000, 2000), (2000, 1000)]]
_ma = [f["msg"] for f in klawc.check(_laws_test, [], [], _j_a)[0] if f["kind"] == "junyongCycle"]
_mb = [f["msg"] for f in klawc.check(_laws_test, [], [], _j_b)[0] if f["kind"] == "junyongCycle"]
assert _ma == _mb == ["준용 순환: 순환시험법 제1조 → 순환시험법 제2조 → 순환시험법 제3조"], (_ma, _mb)

# --- #235: source_audit 다중 바이트·미지원 인코딩 선언 XML 예외 처리 ---
import source_audit as _sa, tempfile as _tf_sa, pathlib as _pl_sa
with _tf_sa.TemporaryDirectory() as _td_sa:
    _bad_xml = _pl_sa.Path(_td_sa) / "euckr.xml"
    _bad_xml.write_bytes(b'<?xml version="1.0" encoding="euc-kr"?>\n<root/>\n')
    _rt, _el, _tc, _err = _sa._scan_xml(str(_bad_xml))
    assert _err != "" and "multi-byte" in _err.lower(), (_rt, _el, _tc, _err)
    _unk_xml = _pl_sa.Path(_td_sa) / "unknown.xml"
    _unk_xml.write_bytes(b'<?xml version="1.0" encoding="foo-bar"?>\n<root/>\n')
    _rt2, _el2, _tc2, _err2 = _sa._scan_xml(str(_unk_xml))
    assert _err2 != "", (_rt2, _el2, _tc2, _err2)

print("ok22")
print("ok21")

# 어미 '-거나' 는 앞말이 하·되·이 가 아니어도 연결 어미다 (#303). '거치거 또는 근로자대표' 같은 명사구가 생기지 않는다
def _ir303(s):
    ok, r = _K245.analyze_item(s)
    assert ok, s
    return __import__("json").dumps(r["ir"], ensure_ascii=False)
for _s in ["사업주는 위원회의 의결을 거치거나 근로자대표의 동의를 받아야 한다", "허가를 받거나 신고를 한 자", "이의가 있거나 새로운 증거를 발견한 경우",
           "서류를 잃어버렸거나 서류가 훼손된 경우", "물건을 주거나 이익을 제공한 자", "사업을 계속할 수 없거나 공익을 해칠 우려가 있는 경우", "시설을 부수거나 자재를 훔친 자"]:
    assert "거 또는" not in _ir303(_s) and "거나" in _ir303(_s), (_s, _ir303(_s))
assert _K245.analyze_clause("사업주는 위원회의 의결을 거치거나 근로자대표의 동의를 받아야 한다", {})[1]["ir"][0]["obj"] == "근로자대표의 동의"
# 명사 + '나' 는 그대로 나열이다
for _s, _n in [("시설물의 철거나 이전을 명할 수 있다", "철거"), ("새로운 근거나 자료를 제출하여야 한다", "근거"), ("자전거나 손수레의 통행", "자전거"), ("선거나 투표의 관리", "선거")]:
    assert f"{_n} 또는" in _ir303(_s), (_s, _ir303(_s))

# '주거나' 는 '주다' 의 활용이지만, 앞말이 관형격 '의'·관형사이거나 용언이 아닌 말에 이어진 '또는' 이면 명사 '주거' + '나' 다 (#343)
for _s in ["송달영수인은 송달에 관하여 본인으로 보고 그 주거나 사무소는 본인의 주거나 사무소로 본다",   # 군사법원법 제98조제2항
           "감정인은 다른 사람의 주거나 관리자가 있는 가옥에 들어갈 수 있다",   # 군사법원법 제215조
           "타인의 주거나 타인이 간수하는 가옥",   # 형사소송법 제216조제1항제1호
           "피고인의 신체, 물건 또는 주거나 그 밖의 장소를 수색할 수 있다"]:   # 군사법원법 제149조제1항
    assert "주거 또는" in _ir303(_s) and "주거나" not in _ir303(_s), (_s, _ir303(_s))
assert _K245.analyze_clause("본인의 주거나 사무소로 본다", {})[1]["ir"][0]["args"] == ["INS:(본인의 주거 또는 사무소)"]
for _s in ["공무원은 특정인에게 특혜를 주거나 특정인을 차별하여서는 아니 된다", "누구든지 다른 사람에게 주거나 제시하여서는 아니 된다",
           "조서는 진술자에게 읽어 주거나 열람하게 하여야 한다", "독촉장의 송달은 직접 주거나 등기우편으로 하여야 한다",
           "주거나 받은 실적"]:
    assert "주거나" in _ir303(_s) and "주거 또는" not in _ir303(_s), (_s, _ir303(_s))
assert not _K245._is_jugeo_noun("뇌물을 받거나 또는 주거나 약속한".split(), 3)   # 용언끼리 이은 '또는' 은 '주다' 로 둔다

# --- #214: 부칙이 정한 조항별 효력 기한("제3조제2항의 개정규정은 2020년 12월 31일까지 효력을 가진다") ---
_XL = klawc.expiry_list
assert _XL("제53조제3항 및 제6항") == [((53000, 3, 0), None), ((53000, 6, 0), None)]   # 생략된 조는 앞 인용에서 잇는다 (근로기준법 부칙 제15513호 제2조)
assert _XL("제3조의2제1항제2호ㆍ제3호, 제5조") == [((3002, 1, 2000), None), ((3002, 1, 3000), None), ((5000, 0, 0), None)]
assert _XL("제3조부터 제5조까지 및 제7조제1항부터 제3항까지") == [((3000, 0, 0), (5000, 0, 0)), ((7000, 1, 0), (7000, 3, 0))]
# 단서·각 호·별표만 가리키거나 생략된 단위를 정할 수 없으면 읽지 않는다
for _s in ("제3조제1항 단서", "제3조제1항 각 호 외의 부분", "제3조 및 별표 2", "제3조 및 제2항", "제3조제1항 및 제2호", "제5조부터 제3조까지", "제3조제1호가목"):
    assert _XL(_s) is None, _s
def _exp(adds, arts, info="<공포일자>20210105</공포일자><공포번호>20</공포번호>", tag="기본정보"):
    r = _xml(tag, info, adds)
    return klawc.expiry_clauses(r, r.find(tag), arts)
def _xa(text3="", text1="", art="제3조(보고)", items=()):
    return [A(3000, art, [P(1, "① 가. " + text1), P(2, "② 나. " + text3, items)])]
_why = lambda x: [k["why"] for k in x["skipped"]]
_tg = lambda x: [(t["art"], t["para"], t["item"], t["expires"]) for t in x["targets"]]
_E = "의 개정규정은 2020년 12월 31일까지 효력을 가진다."
_a1 = lambda body, d="20180320": _u(d, "10", "부칙 &lt;제10호,2018.3.20&gt;\n제1조(시행일) 이 법은 공포한 날부터 시행한다.\n" + body)
_e1 = _exp(_a1("제2조(유효기간) 제3조제2항" + _E), _xa())   # 이슈 #214 재현 입력: 개정 표지가 없는 항
assert _tg(_e1) == [(3000, 2, 0, [2020, 12, 31])] and _e1["targets"][0]["mark"] is None and _why(_e1) == [], _e1
for _body in ("제2조(유효기간) ① 이 법의 제3조제2항" + _E, "다만, 제3조제2항의 개정규정은 2020년 12월 31일까지 유효하다.",
              "제2조(유효기간 등) 이 법 제3조제2항의 개정규정은 2020년 12월 31일까지 그 효력을 가진다."):
    assert _tg(_exp(_a1(_body), _xa("&lt;신설 2018. 3. 20.&gt;"))) == [(3000, 2, 0, [2020, 12, 31])], _body
# 잇지 않는 것과 그 이유
assert _why(_exp(_a1("제2조(유효기간) 「다른법」 제3조제2항" + _E), _xa())) == ["otherLaw"]
assert _why(_exp(_u("20180320", "10", "부칙(정부조직법) &lt;제10호,2018.3.20&gt;\n제2조(유효기간) 제3조제2항" + _E), _xa())) == ["otherLaw"]   # 타법개정 부칙의 조는 그 법률의 조
assert _why(_exp(_a1("제2조(유효기간) 법률 제9호 시험법 일부개정법률 제3조제2항" + _E), _xa())) == ["unread"]
assert _why(_exp(_a1("제2조(유효기간) 제3조제2항 단서" + _E), _xa())) == ["unread"]
assert _why(_exp(_a1("제2조(유효기간) 제3조제2항" + _E + " 다만, 이미 신고한 자는 2022년 12월 31일까지로 한다."), _xa())) == ["proviso"]
assert _why(_exp(_a1("제2조(유효기간) 제9조" + _E), _xa())) == ["noTarget"]
assert _why(_exp(_a1("제2조(유효기간) 제3조제2항의 개정규정은 2020년 12월 32일까지 효력을 가진다."), _xa())) == ["noDate"]
assert _why(_exp(_a1("제2조(유효기간) 제3조제2항" + _E, ""), _xa())) == ["noDate"]
assert _why(_exp(_a1("제2조(유효기간) 제3조제2항" + _E), _xa(), "<공포일자>20210105</공포일자><공포번호>20</공포번호><제개정구분>전부개정</제개정구분>")) == ["rewritten"]
# 다시 고친 조항: 그 항의 표지로 본다. 같은 조의 다른 항만 고친 것(근로기준법 제53조제7항 <신설 2021. 1. 5.>)과 제목개정은 아니다
_b2 = _a1("제2조(유효기간) 제3조제2항" + _E)
assert _why(_exp(_b2, _xa("<신설 2018. 3. 20., 개정 2021. 1. 5.>"))) == ["reamended"]
assert _why(_exp(_b2, _xa("<신설 2018. 3. 20.> [전문개정 2021. 1. 5.]"))) == ["reamended"]
assert _why(_exp(_b2, _xa("<신설 2018. 3. 20.>", items=[{"no": 1000, "text": "1. 다 <개정 2021. 1. 5.>", "subs": []}]))) == ["reamended"]
assert _why(_exp(_b2, _xa("<신설 2018. 3. 20.> [종전 제3조는 제4조로 이동 <2021. 1. 5.>]"))) == ["moved"]
for _t3, _t1 in (("<신설 2018. 3. 20.>", "<신설 2021. 1. 5.>"), ("<신설 2018. 3. 20.> [제목개정 2021. 1. 5.]", "")):
    _x = _exp(_b2, _xa(_t3, _t1))
    assert _tg(_x) == [(3000, 2, 0, [2020, 12, 31])] and _x["targets"][0]["mark"] == [2018, 3, 20], _x
assert _why(_exp(_a1("제2조(유효기간) 제3조" + _E), _xa("", "<신설 2021. 1. 5.>"))) == ["reamended"]   # 조 전체를 가리키면 조 안의 모든 표지
# 같은 조항에 기한이 둘이면 늦은 것
assert _tg(_exp(_b2 + _u("20190101", "11", "부칙 &lt;제11호&gt; 제3조제2항의 개정규정은 2030년 12월 31일까지 효력을 가진다."), _xa())) == [(3000, 2, 0, [2030, 12, 31])]
# 자치법규: 한 칸에 이어 붙은 부칙은 조각 머리의 날짜로 가른다. 머리에 날짜가 없으면 잇지 않는다
_oa = lambda h: ("<부칙><부칙공포일자>20210105</부칙공포일자><부칙공포번호>20</부칙공포번호><부칙내용>" + h + " 제3조제2항" + _E +
                 "\n부칙 &lt;개정 2021.1.5 조례제20호&gt; 이 조례는 공포한 날부터 시행한다.</부칙내용></부칙>")
assert _exp(_oa("부칙 &lt;개정 2018.3.20 조례제10호&gt;"), _xa(), tag="자치법규기본정보")["targets"][0]["prom"] == [2018, 3, 20]
assert _why(_exp(_oa("부칙"), _xa(), tag="자치법규기본정보")) == ["noDate"]
# 덮는 기한: 조 전체 < 항. 항의 기한이 남아 있으면 그 항은 지난 것이 아니다
_rows = ((3000, 0, 0, (2020, 12, 31), True), (3000, 2, 0, (2030, 12, 31), False), (5000, 1, 2000, (2020, 12, 31), True))
assert [ksemcheck.expiry_of(_rows, *x) for x in ((3000, 1, 0), (3000, 2, 0), (5000, 1, 0), (5000, 1, 2000), (5000, 2, 2000), (4000, 1, 0))] == \
    [[2020, 12, 31], None, None, [2020, 12, 31], None, None]
# 견본을 끝까지: 기준일만 바꿔 같은 OUT 에 이어 돌려도(문장·레코드 캐시 재사용) 처음부터 돌린 것과 같다
import contextlib as _cl, io as _io
_SX = os.path.join(os.path.dirname(os.path.abspath(__file__)), "samples", "sample_expiry")
def _run_x(out, date):
    with _cl.redirect_stdout(_io.StringIO()), _cl.redirect_stderr(_io.StringIO()):
        klawc.run_build(klawc.Build(klawc.make_parser().parse_args(["all", "--raw", _SX, "--out", out, "--no-lean", "--jobs", "1"] + (["--date", date] if date else []))))
    rd = lambda n: [json.loads(l) for l in open(os.path.join(out, n), encoding="utf-8")]
    return ([(f["art"], f["para"], f["expires"], f["grade"]) for f in rd("faults.jsonl") if f["kind"] == "provisionExpired"],
            sorted(c["b"]["art"] for c in rd("conflicts.jsonl")), len(rd("quantity_conflicts.jsonl")),
            [(c["a"]["art"], c["b"]["art"], c["a_expires"], c["b_expires"]) for c in rd("resolved.jsonl") if c["why"] == ksemcheck.EXPIRED_WHY],
            json.load(open(os.path.join(out, "summary.json"), encoding="utf-8"))["expiry"])
_xs = {"targets": 2, "unmarked": 0, "skipped": {"otherLaw": 1, "reamended": 1}}
_live = ([], ["제3조 제2항", "제4조 제2항", "제5조 제2항"], 1, [], _xs)
_gone = ([(3000, 2, [2020, 12, 31], "M"), (6000, 2, [2020, 12, 31], "M")], ["제4조 제2항", "제5조 제2항"], 0,
         [("제3조 제1항", "제3조 제2항", None, [2020, 12, 31])], _xs)
with _tf.TemporaryDirectory() as _td:
    # 기한 당일(2020-12-31)까지는 효력이 있다. 기준일을 주지 않으면 예전처럼 아무것도 빼지 않는다
    for _d, _want in (("20190101", _live), ("20261209", _gone), ("20201231", _live), ("20210101", _gone), ("", _live)):
        _got = _run_x(_td, _d)
        assert _got == _want, (_d, _got)
# 기한이 지난 조항을 준용해 옮긴 규범도 짝에서 뺀다
with _tf.TemporaryDirectory() as _td:
    os.makedirs(os.path.join(_td, "sem")); os.makedirs(os.path.join(_td, "shards"))
    _jr = {"ok": True, "role": "main", "unit": "para", "art": 3000, "para": 2, "item": 0, "sent": 0, "text": "갑은 장부를 보관하여야 한다", "refs": [],
           "readings": 1, "ir": [{"mod": "OBL", "subj": "갑", "obj": "장부", "verb": "보관하", "conds": [], "excs": [], "args": []}]}
    with open(os.path.join(_td, "sem", "J2.jsonl"), "w", encoding="utf-8") as _fh:
        _fh.write('{"_meta": true}\n' + json.dumps(_jr, ensure_ascii=False) + "\n")
    _jl = [L("J1", "준용하는법", [A(9000, "제9조")]), {**L("J2", "준용받는법", [A(3000, "제3조", [P(2)])]), "expired": ((3000, 2, 0, (2020, 12, 31), True),)}]
    assert ksemcheck.propagate_junyong(_jl, [{"src": "J1", "src_art": 9000, "src_para": 0, "dst": "J2", "dst_art": 3000, "dst_para": 2, "subs": [["갑", "을"]]}], _td) == 1
    _jn = [json.loads(l) for f in os.listdir(os.path.join(_td, "shards")) for l in open(os.path.join(_td, "shards", f), encoding="utf-8")]
    assert [(n["subj"], n["art"], n["expired"]) for n in _jn] == [("을", 9000, [2020, 12, 31])], _jn
print("ok22")

# 서술 명사가 또는·및으로 이어진 술어 (#308). 하나의 술어로 두고 둘로 나누지 않는다
for _s, _v, _o in [("시장은 허가를 취소 또는 정지할 수 있다", "취소 또는 정지", "허가"), ("결재권자는 비밀분류사항을 검토 및 조정하여야 한다", "검토 및 조정하", "비밀분류사항"),
                   ("위원은 개인정보를 제공 또는 누설하여서는 아니 된다", "제공 또는 누설하", "개인정보"), ("본부장은 정보망을 구축, 운영 및 관리하여야 한다", "구축, 운영 및 관리하", "정보망"),
                   ("회사는 자금을 투자 또는 출자할 수 있다", "투자 또는 출자", "자금"), ("국가는 비용을 보조·융자 또는 지원할 수 있다", "보조·융자 또는 지원", "비용")]:
    _ok, _r = _K245.analyze_clause(_s, {})
    assert _ok and (_r["ir"][0]["verb"], _r["ir"][0]["obj"]) == (_v, _o), (_s, _r)
# 부사어·조건절의 접속과, 명사가 관형어에 걸린 것·인칭 명사('제출자·기증자')는 술어로 묶지 않는다
for _s in ["시장은 직권으로 또는 정지할 수 있다", "신고한 경우 또는 정지하여야 한다", "허가의 취소 또는 정지할 수 있다",
           "신고서 제출자 또는 정지할 수 있다", "장기등기증자 또는 정지할 수 있다"]:
    assert not _K245.analyze_clause(_s, {})[0], _s
assert _K245.analyze_clause("국가 또는 지방자치단체는 비용을 지원하여야 한다", {})[1]["ir"][0]["verb"] == "지원하"
print("ok23")

# --- #207: '제X조제1항 본문ㆍ제3항' 의 제3항이 앞 조를 이어받는다 (조각어 건너뛰기 + 단위 가드) ---
_l207 = L("207", "조각연결법", [
    A(5000, "제5조", [P(1, "① 기준"), P(2, "② 기준"), P(3, "③ 기준")]),
    A(10000, "제10조", [
        P(1, "① 제5조제1항 본문ㆍ제3항 및 제5조제2항 단서ㆍ제3항에 따른다. 또한 제5조제1항(갑의 경우에 한정한다)ㆍ제3항과 제5조제1항 각 호 외의 부분ㆍ제2항도 따른다."),
        P(2, "② 제5조제1항 본문 제1호에 따른다.", [_Ik(1, "1. 항목")]),  # 단위 불일치(p vs i): 자기 항으로
    ]),
])
_r207 = [(r["src_para"], r["dst_art"], r["dst_para"], r["dst_item"]) for r in klawc.resolve([_l207])[0]]
assert _r207 == [
    (1, 5000, 1, 0), (1, 5000, 2, 0), (1, 5000, 1, 0), (1, 5000, 1, 0),
    (1, 5000, 3, 0), (1, 5000, 3, 0), (1, 5000, 3, 0), (1, 5000, 2, 0),
    (2, 5000, 1, 0), (2, 10000, 2, 1000),
], _r207
assert klawc.check([_l207], *klawc.resolve([_l207]))[0] == []

# --- #239: 이름이 같은 다른 지자체 자치법규는 같은 org로만 풀고, 입력 순서와 무관하다 ---
_g1 = {**L("G1", "고성군 수도급수 조례", [A(1000, "제1조"), A(2000, "제2조")]), "org": "강원특별자치도 고성군"}
_g2 = {**L("G2", "고성군 수도급수 조례", [A(1000, "제1조")]), "org": "경상남도 고성군"}
_gr1 = {**L("GR1", "고성군 수도급수 조례 시행규칙", [A(3000, "제3조 조례 제2조에 따른다.")]), "org": "강원특별자치도 고성군"}
_gr2 = {**L("GR2", "고성군 수도급수 조례 시행규칙", [A(3000, "제3조 「고성군 수도급수 조례」 제1조에 따른다.")]), "org": "경상남도 고성군"}
_g_other = {**L("G3", "타군 조례", [A(1000, "제1조 「고성군 수도급수 조례」 제1조를 따른다.")]), "org": "서울특별시 종로구"}
_r239_a = {(r["src"], r["dst"]) for r in klawc.resolve([_g1, _g2, _gr1, _gr2, _g_other])[0]}
_r239_b = {(r["src"], r["dst"]) for r in klawc.resolve([_g2, _g1, _gr2, _gr1, _g_other])[0]}
assert _r239_a == _r239_b == {("GR1", "G1"), ("GR2", "G2"), ("G3", None)}, (_r239_a, _r239_b)

# --- #265: 「」 없는 이름 뒤 '(이하 …)', 가운뎃점 차이, 학칙·강령·의정서·지침 외부 문서가 자기 법으로 빠지지 않음 ---
_l265_a = L("265A", "낙농진흥법", [A(12000, "제12조")])
_l265_b = L("265B", "철도차량 형식승인ㆍ제작자승인ㆍ완성검사 시행지침", [A(44000, "제44조")])
_l265_s = L("265S", "시험규정", [A(1000, "제1조", [
    P(1, '① 낙농진흥법(이하 "법"이라 한다) 제12조 및 철도차량 형식승인·제작자승인·완성검사 시행지침 제44조에 따른다.'),
    P(2, '② 마드리드의정서 제2조, 학칙 제18조, 강령 제2조 및 없는지침 제9조를 준수하며, 이 규정 제1조를 따른다.'),
])])
_r265 = [(r["dst"], r["dst_name"], r["dst_art"]) for r in klawc.resolve([_l265_a, _l265_b, _l265_s])[0]]
assert _r265 == [("265A", "낙농진흥법", 12000), ("265B", "철도차량형식승인·제작자승인·완성검사시행지침", 44000), ("265S", "시험규정", 1000)], _r265
assert klawc.check([_l265_a, _l265_b, _l265_s], *klawc.resolve([_l265_a, _l265_b, _l265_s]))[0] == []
print("ok24")

# --- #190: 조약 국회비준동의여부 추출 및 조약 문장 문법·규범 레코드 검사 ---
import ktrty as _ktrty, kdocs as _kdocs
_TRTY_XML = """<?xml version="1.0" encoding="UTF-8"?>
<TrtyService>
  <조약일련번호>99001</조약일련번호>
  <조약명_한글>갑을 협력 협정</조약명_한글>
  <조약번호>9999</조약번호>
  <발효일자>20250101</발효일자>
  <국회비준동의여부>{rat}</국회비준동의여부>
  <조약내용>[본문]
제1조
(목적)
체약당사자는 정보를 교환하여야 한다.
제2조
1. 체약당사자는 다음 각 호의 사항을 준수하여야 한다.
가. 비밀을 누설하여서는 아니 된다.
나. 자료를 보관하여야 한다.
제3조
체약당사자는 정보를 교환하여서는 아니 된다.
[/본문]</조약내용>
</TrtyService>"""
with _tf.TemporaryDirectory() as _td190:
    _p_y = os.path.join(_td190, "t_y.xml")
    _p_n = os.path.join(_td190, "t_n.xml")
    _p_u = os.path.join(_td190, "t_u.xml")
    for _p, _rat in ((_p_y, "Y"), (_p_n, "N"), (_p_u, "")):
        with open(_p, "w", encoding="utf-8") as _f:
            _f.write(_TRTY_XML.format(rat=_rat))
    _ty_y, _ty_n, _ty_u = _ktrty.parse_treaty(_p_y), _ktrty.parse_treaty(_p_n), _ktrty.parse_treaty(_p_u)
    assert (_ty_y["ratified"], _ty_n["ratified"], _ty_u["ratified"]) == ("Y", "N", "")
    assert _ty_y["contiguous"] and len(_ty_y["arts"]) == 3
    _doc_y = _kdocs.parse_trty(_p_y, "sha_y")
    assert _doc_y["ratified"] == "Y" and _doc_y["doc_stats"].get("ratified:Y") == 1
    _doc_u = _kdocs.parse_trty(_p_u, "sha_u")
    assert _doc_u["ratified"] == "" and _doc_u["doc_stats"].get("ratified:unknown") == 1
    _t_res = ksemcheck.sem_law(_doc_y)
    _t_norms = ksemcheck.law_records(_doc_y, _t_res, ksemcheck.law_ctx(_doc_y))[0]
    _t_mods = sorted({(n["art"], n["mod"]) for n in _t_norms})
    assert (1000, "OBL") in _t_mods and (3000, "PROH") in _t_mods, _t_mods
print("ok25")

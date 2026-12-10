"""회귀 테스트 (표준 라이브러리 unittest). 실행: python3 compiler/tests.py"""
import os, sys, unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lexer import lex
from parser import parse_unit
import resolve


def kinds(text):
    return [(t.kind, t.text) for t in lex(text)]


def mini(units_spec, law_name="갑법", lid="L1", kind="법률"):
    """작은 가상 법령으로 Linker 실행."""
    laws = {lid: {"법령ID": lid, "이름": law_name, "약칭": "", "법종": kind}}
    units = [dict(id=i, law=lid, level=lv, text=t, deleted=False) for i, lv, t in units_spec]
    irs = [parse_unit(u) for u in units]
    lk = resolve.Linker(laws, units, irs)
    diags = lk.run()
    return lk, diags, irs


class Lexer(unittest.TestCase):
    def test_안전조치_is_not_전조(self):
        self.assertNotIn("SAME", [k for k, _ in kinds("사업주는 안전조치를 하여야 한다.")])

    def test_기본항목_is_not_본항(self):
        self.assertNotIn("SAME", [k for k, _ in kinds("기본항목을 정한다.")])

    def test_다목적_is_not_ref(self):
        self.assertNotIn("REF", [k for k, _ in kinds("다목적댐을 건설한다.")])

    def test_real_전조_and_목(self):
        k = kinds("전조제2항 및 같은 호 가목부터 다목까지")
        self.assertEqual([x for x, _ in k][:2], ["SAME", "REF"])
        self.assertEqual(sum(1 for x, _ in k if x == "REF"), 3)

    def test_각목_is_part_not_목(self):
        t = lex("제1항제1호 각 목의 정보")[0]
        self.assertEqual(t.kind, "REF"); self.assertNotIn("목", t.v)

    def test_form_and_lawno(self):
        ks = [k for k, _ in kinds("별지 제22호서식 및 법률 제6253호")]
        self.assertIn("FORM", ks); self.assertIn("LAWNO", ks); self.assertNotIn("REF", ks)

    def test_stray_img_close_tag(self):  # #6
        from lexer import normalize
        self.assertEqual(" ".join(normalize("다음 산식에 따른다. </img>").split()), "다음 산식에 따른다. [수식]")
        self.assertEqual(" ".join(normalize("다음 산식 <IMG src='a.jpg'></IMG> 에 따른다.").split()), "다음 산식 [수식] 에 따른다.")
        # <img …>와 </img> 사이 본문은 남긴다(ksem.IMG_TAG 와 같은 뜻), 기호 표기 <x> 도 남긴다 (#30 리뷰)
        self.assertEqual(" ".join(normalize("<img src=a>금액은 100원</img>").split()), "[수식] 금액은 100원 [수식]")
        self.assertIn("<x>", normalize("값이 <x> 미만이면"))
        # 그림 바로 뒤 괄호 설명은 붙인다. 공백 여러 칸·줄바꿈도 (#57, #58 리뷰)
        self.assertEqual(normalize("중국어로 <img src=a></img>(설명)이"), "중국어로 [수식](설명)이")
        self.assertEqual(normalize("중국어로 <img src=a></img>\n  (설명)이"), "중국어로 [수식](설명)이")
        # 차이를 고정: lexer 는 다른 HTML 태그(<o:p> 등)를 지우지 않으므로, 그 태그가 사이에 끼면 붙이지 않는다.
        # ksem.clean 은 태그를 지운 뒤 붙인다. 두 구현의 동작 차이로 남긴다 (#58 리뷰)
        self.assertNotIn("[수식](설명)", normalize("중국어로 <img src=a></img><o:p></o:p>(설명)이"))

    def test_subitem_not_paren(self):
        r = parse_unit({"id": "L:1:1:1:가", "law": "L", "level": "목", "text": "사항 1) 지붕 2) 외벽"})
        self.assertEqual(r["status"], "ok")


class Parser(unittest.TestCase):
    def test_proviso_after_period(self):
        r = parse_unit({"id": "L:1:1", "law": "L", "level": "항",
                        "text": "임기는 2년으로 한다. 다만, 공무원인 위원의 임기는 그 재임기간으로 한다."})
        self.assertEqual(r["status"], "ok")
        self.assertEqual(len(r["sentences"]), 1); self.assertEqual(len(r["sentences"][0]["provisos"]), 1)

    def test_modalities(self):
        cases = {"하여야 한다": "OBLIGE", "하여서는 아니 된다": "PROHIBIT", "할 수 있다": "PERMIT",
                 "대통령령으로 정한다": "DELEGATE", "준용한다": "APPLY_MUTATIS"}
        for end, mod in cases.items():
            r = parse_unit({"id": "L:1", "law": "L", "level": "조", "text": "장관은 그 사항을 " + end + "."})
            self.assertEqual(r["sentences"][0]["main"]["modality"], mod, end)


class Linker(unittest.TestCase):
    def test_전조_targets_previous_article(self):
        lk, diags, _ = mini([("L1:4", "조", ""), ("L1:4:1", "항", "장관은 신고하여야 한다."),
                             ("L1:4:2", "항", "장관은 보고하여야 한다."),
                             ("L1:5", "조", "전조제2항에 따른 보고는 서면으로 한다.")])
        self.assertEqual(lk.ref_results["OK"], 1)
        self.assertFalse([d for d in diags if d["code"].startswith("LINK")])

    def test_전조_missing_paragraph_dangles(self):
        lk, diags, _ = mini([("L1:4", "조", "장관은 신고하여야 한다."),
                             ("L1:5", "조", ""), ("L1:5:1", "항", "장관은 한다."), ("L1:5:2", "항", "장관은 한다."),
                             ("L1:5:3", "항", "전조제2항에 따른 보고는 서면으로 한다.")])
        self.assertEqual(lk.ref_results["DANGLING"], 1)

    def test_bare_목_checks_existence(self):
        lk, diags, _ = mini([("L1:2", "조", "다음 각 호와 같다."), ("L1:2:0:1", "호", "다음 각 목의 것"),
                             ("L1:2:0:1:가", "목", "갑"), ("L1:2:0:1:나", "목", "라목에 따른 것")])
        self.assertEqual(lk.ref_results["DANGLING"], 1)

    def test_list_inheritance(self):
        lk, diags, _ = mini([("L1:3", "조", ""), ("L1:3:1", "항", "다음 각 호와 같다."),
                             ("L1:3:1:2", "호", "갑"), ("L1:3:1:3", "호", "을"),
                             ("L1:4", "조", "제3조제1항제2호 및 제3호에 따른다.")])
        self.assertEqual(lk.ref_results["OK"], 2)

    def test_law_wide_definition_conflict_detected(self):
        lk, diags, _ = mini([("L1:2", "조", '이 법에서 "갑"이란 을을 말한다.'),
                             ("L1:3", "조", '이 법에서 "갑"이란 병을 말한다.')])
        self.assertEqual([d["code"] for d in diags].count("DEF_CONFLICT"), 1)

    def test_provision_scoped_definitions_no_conflict(self):
        lk, diags, _ = mini([("L1:2", "조", '법 제3조에서 "대통령령으로 정하는 사항"이란 을을 말한다.'),
                             ("L1:3", "조", '법 제4조에서 "대통령령으로 정하는 사항"이란 병을 말한다.')])
        self.assertNotIn("DEF_CONFLICT", [d["code"] for d in diags])

    def test_paren_context_does_not_leak(self):
        # 괄호 안 '같은 표'가 괄호 밖 참조를 별표 참조로 만들면 안 됨
        lk, diags, _ = mini([("L1:2", "조", "장관은 한다."),
                             ("L1:3", "조", "물건(별표 1 및 같은 표 제2호의 것)은 제2조에 따른다.")])
        self.assertEqual(lk.ref_results["OK"], 1)


if __name__ == "__main__":
    unittest.main(verbosity=1)

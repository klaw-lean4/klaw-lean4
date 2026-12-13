"""법령 아닌 원문의 변환과 전 단계 시험 (#258). 실행: python3 -I tests/test_kdocs.py

원문은 모두 손으로 쓴 가짜다. 확인하는 것:
- 읽는 칸과 읽지 않는 칸, 주문 떼기, 높임말 종결, 별표의 줄 잇기
- 유형마다 klawc 한 번으로 충돌 검사와 Lean 생성까지 가고, 판례 ↔ 법령의 반대 양상을 실제로 찾는다(양성 대조)
- 판례류의 충돌은 B 가 되지 않는다. 옛 판·모르는 법의 인용은 결함이 아니다
- 법령 빌드가 효력 기한이 지났다고 표시한 규범은 이 빌드들의 짝에서도 빠지고, 문서 자신의 규범에는 그 표지가 붙지 않는다 (#214)
"""
import contextlib, io, json, os, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ksem"))
import kdocs, klawc, ksemcheck

# --- 글 다루기
assert kdocs.plain_style("신고할 수 없습니다. 대리할 수는 있습니다. 받아야 합니다. 대상이 아닙니다. 것입니다. 해당하지 않습니다.") == \
    "신고할 수 없다. 대리할 수 있다. 받아야 한다. 대상이 아니다. 것이다. 해당하지 않는다."
assert kdocs.plain_style("언니다 본다") == "언니다 본다"          # 받침 ㅂ 이 아니면 높임 어미가 아니다
assert kdocs.jumun("【주    문】\n상고를 기각한다.\n【이 유】\n원고는 주장한다.") == "상고를 기각한다."
assert kdocs.jumun("주      문\n심판청구를 각하한다.\n\n이      유\n1. 사건") == "심판청구를 각하한다."
assert kdocs.jumun("【주문】\n상고를 기각한다. 상고인은 주장한다.") == ""     # 이유 머리가 없으면 끝을 모른다
assert kdocs.blocks("[1] 갑은 을을 할 수 있다.\n[2] 세율은\n1.5배로 한다.") == ["갑은 을을 할 수 있다.", "세율은 1.5배로 한다."]
assert kdocs.section_label(6 * kdocs.SEC + 1002) == "별표 1의2" and kdocs.section_label(2 * kdocs.SEC) == "판결요지"
_v = kdocs.vocabulary(["신고한 과태료 금액을 정한다"])
_b, _st = kdocs.annex_blocks("1. 일반기준\n\n 가. 시장은 과태료 금\n\n액을 줄일 수\n있다.\n┌──┐\n│ 표 │\n", _v)
assert _b == ["시장은 과태료 금액을 줄일 수 있다."] and _st == {"notSentence": 1, "tableLines": 2}, (_b, _st)

# 별표 인용을 단정하지 않는 꼴 (원문 표본 대조에서 나온 오탐)
def _doubt(t, cite, rel=False):
    i = t.index(cite)
    return kdocs.annex_doubt(t, i, i + len(cite), rel)
assert _doubt("종전의 법 제32조(법률 제20328호로 개정되기 전의 것을 말합니다)에 따라", "법 제32조", True) == "oldVersion"
assert _doubt("「갑법」 제80조제4항(2013. 2. 15. 대통령령 제1호로 개정되기 전의 것)", "「갑법」 제80조제4항") == "oldVersion"
assert _doubt("같은 법 시행령 제11조의2항(제11조제6항)", "같은 법 시행령 제11조의2", True) == "garbled"
assert _doubt("「갑법」 제1조(「을법」 제17조에서 준용하는 경우를 포함합니다), 같은 법 시행령 제3조", "같은 법 시행령 제3조", True) == "sameLaw"
assert _doubt("「갑법」 제1조 및 같은 법 시행령 제3조(신고)에 따라", "같은 법 시행령 제3조", True) == ""
assert _doubt("「갑법」 제1조의2에 따라", "「갑법」 제1조의2") == ""

# --- 유형별 전 단계
LAW = """<법령><기본정보><법령ID>{id}</법령ID><법령명_한글>{name}</법령명_한글><법종구분>{kind}</법종구분><시행일자>{eff}</시행일자></기본정보>
<조문>{arts}</조문><별표>{annex}</별표></법령>"""
ART = "<조문단위><조문번호>{n}</조문번호><조문여부>조문</조문여부><조문내용>{t}</조문내용></조문단위>"
ANX = "<별표단위><별표번호>{n}</별표번호><별표가지번호>00</별표가지번호><별표구분>{k}</별표구분><별표제목>{title}</별표제목><별표내용>{t}</별표내용></별표단위>"
laws = {
    "1": LAW.format(id="000001", name="시험법", kind="법률", eff="20200101", annex="",
                    arts=ART.format(n=1, t="제1조(대리) 행정사는 공제급여의 청구를 대리할 수 있다.") + ART.format(n=2, t="제2조 삭제 &lt;2019.1.1&gt;")),
    "2": LAW.format(id="000002", name="시험법 시행령", kind="대통령령", eff="20200101",
                    arts=ART.format(n=1, t="제1조(신고) 사업자는 변경신고서를 제출하여야 한다.") + ART.format(n=2, t="제2조(표) 기준은 별표 1과 같다."),
                    annex=ANX.format(n="0001", k="별표", title="신고 기준(제1조 관련)", t="1. 사업자는 변경신고서를 제출하여서는 아니 된다.\n2. 법 제2조에 따른 자는 제외한다.\n3. 제9조에 따른 신고를 한다.\n4. 법 제7조에 따른 신고를 한다.\n5. 법 제1조의\n 2에 따른 신고를 한다.\n6. 원형 표면의 경사도는 8분의 1로 한다. 다만, 국토교통부장관은 그 헬기장의 입지조건을 고려하여 특히 필요하다고 인정하는 경우에는 20분의 1 이상 8분의 1 미만의 범위에서 그 경사도를 따로 정할 수 있다.\n7. 전이 표면의 경사도는 2분의 1로 한다. 다만, 국토교통부장관은 그 헬기장의 입지조건을 고려하여 특히 필요하다고 인정하는 경우에는 4분의 1 이상 2분의 1 미만의 범위에서 그 경사도를 따로 정할 수 있다.")),
    "3": LAW.format(id="000003", name="시험 위원회 규칙", kind="선거관리위원회규칙", eff="20200101",
                    arts=ART.format(n=1, t="제1조(기준) 기준은 별표 1과 같다."),
                    annex=ANX.format(n="0001", k="별표", title="보고 기준(제1조 관련)", t="1. 주민은 보고서를 제출하여야 한다.")),
}
docs = {
    "prec": {"1": "<PrecService><판례정보일련번호>1</판례정보일련번호><사건번호>2021다1</사건번호><선고일자>20210301</선고일자>"
                  "<판결요지>[1] 행정사는 공제급여의 청구를 대리할 수 없다. [2] 시험법 제2조에 따른다. 시험법 제7조에 따른다. 제3조에 따른다.</판결요지>"
                  "<참조조문>시험법 제1조</참조조문><판례내용>【주 문】\n피고는 문서를 공개하여야 한다.\n【이 유】\n원고는 세금을 납부하여야 한다고 주장한다.</판례내용></PrecService>",
             "2": "<PrecService><판례정보일련번호>2</판례정보일련번호><사건번호>2010다2</사건번호><선고일자>20100301</선고일자>"
                  "<판결요지>시험법 제7조에 따른다.</판결요지><판례내용>【주 문】\n피고는 문서를 공개하여서는 아니 된다.\n【이 유】 생략</판례내용></PrecService>"},
    "expc": {"3": "<ExpcService><법령해석례일련번호>3</법령해석례일련번호><안건번호>21-1</안건번호><해석일자>20210301</해석일자>"
                  "<안건명>「시험법」 제1조 관련</안건명><회답>행정사는 공제급여의 청구를 대리할 수 없습니다.</회답><이유>생략</이유></ExpcService>"},
    "decc": {"4": "<PrecService><행정심판례일련번호>4</행정심판례일련번호><사건번호>2021-4</사건번호><의결일자>20210301</의결일자>"
                  "<재결요지>행정사는 공제급여의 청구를 대리할 수 없다. 이는 「시험법」 제1조에 따른다.</재결요지><주문>처분을 취소한다.</주문></PrecService>"},
    "detc": {"5": "<DetcService><헌재결정례일련번호>5</헌재결정례일련번호><사건번호>2021헌마5</사건번호><종국일자>20210301</종국일자>"
                  "<결정요지>행정사는 공제급여의 청구를 대리할 수 없다.</결정요지><참조조문>시험법 제1조</참조조문><전문>[주 문]\n청구를 기각한다.\n[이 유] 생략</전문></DetcService>"},
    "trty": {"6": "<BothTrtyService><조약일련번호>6</조약일련번호><조약명_한글>갑 협정</조약명_한글><조약번호>6</조약번호><발효일자>20000101</발효일자>"
                  "<조약내용><조약내용>[본문]\n제1조\n당사국은 자료를 공개하여야 한다.\n제2조\n당사국은 자료를 공개하여서는 아니 된다.\n제3조\n이 협정 제8조에 따른다. 제9조에 따른다. 이 협약 제90조에 따른다.\n"
                  "부속서\n제1조\n위원회는 회의를 개최하여야 한다.\n[/본문]</조약내용></조약내용></BothTrtyService>"},
}


def load(p):
    return [json.loads(x) for x in open(p, encoding="utf-8")]


def build(*args):
    b = klawc.Build(klawc.make_parser().parse_args(["all", "--jobs", "1", "--date", "20211209", *args]))
    with contextlib.redirect_stdout(io.StringIO()) as s:
        klawc.run_build(b)
    return s.getvalue()


with tempfile.TemporaryDirectory() as td:
    law = os.path.join(td, "law"); os.makedirs(law)
    for k, x in laws.items():
        open(os.path.join(law, k + ".xml"), "w", encoding="utf-8").write(x)
    lo = os.path.join(td, "out-law")
    build("--raw", law, "--out", lo)
    assert load(os.path.join(lo, "conflicts.jsonl")) == []
    res = {}
    for kind in kdocs.KINDS:
        raw = os.path.join(td, kind)
        if kind == "licbyl":
            os.symlink(law, raw)
        else:
            os.makedirs(raw)
            for k, x in docs[kind].items():
                open(os.path.join(raw, k + ".xml"), "w", encoding="utf-8").write(x)
        o = os.path.join(td, "out-" + kind)
        args = ("--raw", raw, "--out", o, "--context", law, "--doc", kind, "--norms-from", lo, "--incremental")
        build(*args)
        assert "변경 없음" in build(*args), kind              # 증분: 같은 입력이면 멈춘다
        assert os.path.exists(os.path.join(o, "lean", "KLawC.lean")), kind
        assert load(os.path.join(o, "typing.jsonl")) == [], kind  # 판례류·별표는 법률유보(typing) 경로에 들어가지 않는다
        res[kind] = (load(os.path.join(o, "conflicts.jsonl")), load(os.path.join(o, "faults.jsonl")),
                     json.load(open(os.path.join(o, "summary.json"), encoding="utf-8")), o)

    # 판례류 ↔ 법령: 같은 주체·행위의 반대 양상을 찾는다. 사안 원자 때문에 C(증인)이고, 법령 빌드가 이미 본 쌍은 다시 나오지 않는다
    for kind in ("prec", "expc", "decc", "detc"):
        cs = res[kind][0]
        assert len(cs) == 1 and cs[0]["scope"] == "문서와 법령" and cs[0]["grade"] == "C" and cs[0]["lean"], (kind, cs)
        neg = cs[0]["b"]
        assert neg["mod"] == "NOPOWER" and any(c.startswith("사안: ") for c in neg["conds"]), neg
    # 주문은 문서 안에서만: 판례 1 의 '공개하여야 한다' 와 판례 2 의 '공개하여서는 아니 된다' 는 맞대지 않는다(위에서 1건뿐)
    # 이유의 '원고는 … 주장한다' 는 읽지 않는다
    texts = [json.loads(x).get("text", "") for x in open(os.path.join(res["prec"][3], "sem", "PREC1.jsonl"), encoding="utf-8")]
    assert not any("세금" in t for t in texts) and any("문서를 공개" in t for t in texts), texts
    # 인용: 날짜가 현행 판 뒤인 문서의 없는 조만 신호(M)이고 커널 정리가 붙는다. '제3조' 는 어느 법인지 모른다. 옛 문서는 판 모름
    pf = res["prec"][1]
    assert sorted((f["law"], f["kind"], f["dst_art"], f["grade"]) for f in pf) == [
        ("PREC1", "danglingArticle", 7000, "M"), ("PREC1", "deletedArticle", 2000, "M")], pf
    assert res["prec"][2]["doc_stats"]["ref:versionUnknown"] == 1
    lean = "".join(open(os.path.join(r, f), encoding="utf-8").read() for r, _, fs in os.walk(os.path.join(res["prec"][3], "lean", "KLawC", "Refs")) for f in fs)
    assert "LPREC1_fault_" in lean and "L000001.has 7000 = false" in lean

    # 조약: 조약 안의 충돌은 사안 조건이 없어 B 까지 간다. 부속서의 글은 본칙 마지막 조에 섞이지 않는다
    cs, fs, _s, o = res["trty"]
    assert len(cs) == 1 and cs[0]["grade"] == "B" and cs[0]["scope"] == "같은 위계", cs
    assert [(f["dst_art"], f["grade"]) for f in fs if f["kind"] == "danglingArticle"] == [(8000, "M")], fs   # '제9조' 는 다른 협약의 조일 수 있다
    assert "위원회" not in open(os.path.join(o, "sem", "TRTY6.jsonl"), encoding="utf-8").read()

    # 별표: 딸린 법령의 본문 규범과 맞댄다. '법 제2조' 는 모법의 조다. 이름 없는 '제9조' 는 단정하지 않는다
    cs, fs, _s, o = res["licbyl"]
    assert len(cs) == 1 and cs[0]["scope"] == "같은 위계" and {cs[0]["a"]["law"], cs[0]["b"]["law"]} == {"시험법 시행령", "시험법 시행령 별표·서식"}, cs
    assert cs[0]["b"]["art"] == "별표 1 문단 1", cs
    assert sorted((f["kind"], f["dst_name"], f["dst_art"], f["grade"]) for f in fs) == [
        ("danglingArticle", "시험법", 1002, "A"), ("danglingArticle", "시험법", 7000, "A"), ("deletedArticle", "시험법", 2000, "A")], fs
    assert load(os.path.join(o, "quantity_conflicts.jsonl")) == []   # 문단마다 '그 경사도' 는 다른 표면의 것이다
    assert _s["doc_stats"]["ref:bareArticle"] == 1, _s["doc_stats"]   # '제9조' 는 별표 안 계약서의 조일 수 있다

    # --raw 와 --context 가 겹치면 별표 빌드가 원문을 문맥으로 잘못 읽는다: 멈춘다
    try:
        build("--raw", law, "--out", os.path.join(td, "x"), "--context", law, "--doc", "licbyl")
        raise AssertionError("겹치는 경로를 받아들였다")
    except SystemExit:
        pass
    if "--keep" in sys.argv:  # lake build 를 손으로 돌려 볼 때
        import shutil
        shutil.copytree(td, sys.argv[sys.argv.index("--keep") + 1], symlinks=True)

# --- 부칙이 정한 효력 기한이 지난 조항 (#214): 표지는 법령 빌드에서 들여온 규범에만 있다.
# 문서마다 의무(문단 1)와 금지(문단 2)를 두어, 기한이 지난 제3조 제2항(금지)과의 짝만 빠지고 제3조 제1항(의무)과의 짝은 남는지 본다.
# 문서에 적힌 '제3조제2항의 개정규정은 …까지 효력을 가진다' 는 그 문서의 부칙이 아니다.
_xsrc = open(os.path.join(HERE, "samples", "sample_expiry", "law_T.xml"), encoding="utf-8").read()
_two = "1. 사업자는 보고서를 제출하여야 한다.\n2. 사업자는 보고서를 제출하여서는 아니 된다.\n"
_says = _two + "3. 제3조제2항의 개정규정은 2020년 12월 31일까지 효력을 가진다."
_xlaw = _xsrc.replace("</법령>", "<별표>" + ANX.format(n="0001", k="별표", title="보고 기준(제3조 관련)", t=_two + "3. 시험심의위원회 위원의 임기는 5년으로 한다.") + "</별표></법령>") \
    .replace("③ 「다른시험법」", "③ 별표 1의 개정규정은 2020년 12월 31일까지 효력을 가진다.\n④ 「다른시험법」")
assert _xlaw.count("별표 1의 개정규정") == 1
_cite = "효력기한시험법 제3조"
xdocs = {
    "prec": f"<PrecService><판례정보일련번호>1</판례정보일련번호><사건번호>2021다1</사건번호><선고일자>20210301</선고일자><판결요지>{_says}</판결요지><참조조문>{_cite}</참조조문></PrecService>",
    "expc": f"<ExpcService><법령해석례일련번호>1</법령해석례일련번호><안건번호>21-1</안건번호><해석일자>20210301</해석일자><안건명>「효력기한시험법」 제3조 관련</안건명><회답>{_says}</회답></ExpcService>",
    "decc": f"<PrecService><행정심판례일련번호>1</행정심판례일련번호><사건번호>2021-1</사건번호><의결일자>20210301</의결일자><재결요지>{_says} 이는 「효력기한시험법」 제3조에 따른다.</재결요지><주문>처분을 취소한다.</주문></PrecService>",
    "detc": f"<DetcService><헌재결정례일련번호>1</헌재결정례일련번호><사건번호>2021헌마1</사건번호><종국일자>20210301</종국일자><결정요지>{_says}</결정요지><참조조문>{_cite}</참조조문></DetcService>",
    "trty": "<BothTrtyService><조약일련번호>1</조약일련번호><조약명_한글>갑 협정</조약명_한글><조약번호>1</조약번호><발효일자>20000101</발효일자><조약내용><조약내용>[본문]\n제1조\n사업자는 보고서를 제출하여야 한다.\n"
            "제2조\n사업자는 보고서를 제출하여서는 아니 된다.\n제3조\n제2조의 개정규정은 2020년 12월 31일까지 효력을 가진다.\n[/본문]</조약내용></조약내용></BothTrtyService>",
}
with tempfile.TemporaryDirectory() as td:
    law, lo = os.path.join(td, "law"), os.path.join(td, "out-law")
    os.makedirs(law)
    open(os.path.join(law, "1.xml"), "w", encoding="utf-8").write(_xlaw)
    # 같은 OUT 에 기준일만 바꿔 이어 돌린다(--incremental): 앞 기준일의 표지가 남지 않는다. 기한 당일(20201231)은 아직 효력이 있다
    for date, gone in (("20190101", False), ("20261209", True), ("20201231", False)):
        build("--raw", law, "--out", lo, "--date", date, "--no-lean")
        ls = json.load(open(os.path.join(lo, "summary.json"), encoding="utf-8"))["expiry"]
        assert ls["targets"] == 2 and ls["skipped"]["unread"] == 1, ls   # 별표를 가리키는 기한 문장은 잇지 않고 센다
        for kind in kdocs.KINDS:
            raw, o = os.path.join(td, kind), os.path.join(td, "out-" + kind)
            if kind == "licbyl":
                os.path.lexists(raw) or os.symlink(law, raw)
            else:
                os.makedirs(raw, exist_ok=True)
                open(os.path.join(raw, "1.xml"), "w", encoding="utf-8").write(xdocs[kind])
            build("--raw", raw, "--out", o, "--context", law, "--doc", kind, "--norms-from", lo, "--incremental", "--date", date, "--no-lean")
            pairs = {(c["a"]["art"], c["b"]["art"]) for c in load(os.path.join(o, "conflicts.jsonl"))}
            rs = [(r["b"]["art"], r["a_expires"], r["b_expires"]) for r in load(os.path.join(o, "resolved.jsonl")) if r["why"] == ksemcheck.EXPIRED_WHY]
            recs = [r for n in os.listdir(os.path.join(o, "shards")) for r in load(os.path.join(o, "shards", n))]
            assert not any("expired" in r and not r.get("ext") for r in recs), (kind, date)
            assert not any(f["kind"] == "provisionExpired" for f in load(os.path.join(o, "faults.jsonl"))), kind   # 신호는 법령 빌드가 한 번만 낸다
            assert load(os.path.join(o, "expiry.jsonl")) == [] and "expiry" not in json.load(open(os.path.join(o, "summary.json"), encoding="utf-8")), kind
            if kind == "trty":   # 조약은 법령과 맞대지 않는다
                assert pairs == {("제1조", "제2조")} and rs == [], (date, pairs, rs)
                continue
            assert len(pairs) == (2 if gone else 3) and sum(b == "제3조 제2항" for _a, b in pairs) == (not gone) \
                and sum(a == "제3조 제1항" for a, _b in pairs) == 1, (kind, date, pairs)
            assert rs == ([("제3조 제2항", None, [2020, 12, 31])] if gone else []), (kind, date, rs)
            if kind == "licbyl":   # 별표의 임기 5년은 제6조 제1항(2년)과는 늘, 제2항(3년)과는 기한 전에만 맞댄다
                assert len(load(os.path.join(o, "quantity_conflicts.jsonl"))) == (1 if gone else 2), date
print("test_kdocs ok")

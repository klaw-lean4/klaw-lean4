"""최적화 동치 및 경계 조건 검증 시험.
실행: python3 -I tests/test_perf_equiv.py
"""
import copy
import json
import os
import re
import shutil
import subprocess
import sys
import sysconfig
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "ksem"))

import analysis
import fidelity
import klawc
import knp
import ksem
import ksemcheck


def L(i, name, arts, **kw):
    d = {"id": i, "name": name, "kind": "", "articles": arts}
    d.update(kw)
    return d


def A(code, text, paras=(), **kw):
    d = {"code": code, "text": text, "deleted": False, "paras": list(paras)}
    d.update(kw)
    return d


def P(no, text="", items=(), **kw):
    d = {"no": no, "text": text, "items": list(items), "deleted": False}
    d.update(kw)
    return d


# 1. 빈 입력, 공백, 60어절 초과(tooLong), 삭제 조·항 경계 조건
assert ksem.clean("") == ""
assert ksem.clean("   \t\n  ", article=True) == ""
assert ksem.lex_refs("") == ("", [], [], [], [], [])
assert ksem.lex_refs("   ") == ("", [], [], [], [], [])
assert ksem.lex_pred("") is None
assert ksem.lex_pred("신고하여야 한") is None  # '다' 로 끝나지 않음
assert ksem.analyze_text("") == []
assert ksem.analyze_text("삭제 <개정 2024. 1. 1.>") == []
assert ksem.analyze_item("") == (True, {"rule": "empty", "readings": 1, "ir": []})
assert ksemcheck.quantities("") == {}
assert klawc.articles_from_text("") == []
assert klawc.articles_from_text("\n  \t \n") == []

refs_e, dl_e, j_e = klawc.resolve([L("E", "빈법", [])])
assert (refs_e, dl_e, j_e) == ([], [], [])
assert klawc.check([L("E", "빈법", [])], refs_e, dl_e, j_e) == ([], [])

long_clause = " ".join(["관계행정기관의"] * 62) + " 장은 신고하여야 한다."
res_long = ksem.analyze_text(long_clause)
assert len(res_long) == 1 and not res_long[0]["ok"] and res_long[0]["reason"] == "tooLong"

long_item = " ".join(["건축물의"] * 62) + " 허가"
ok_li, res_li = ksem.analyze_item(long_item)
assert not ok_li and res_li["reason"] == "tooLong"

# 2. C 확장(_ksem_fast) vs 순수 파이썬(earley + evaluate_ex) 완전 동치 검증
_has_c_toolchain = bool(shutil.which("gcc") and os.path.exists(os.path.join(sysconfig.get_path("include") or "", "Python.h")))
if _has_c_toolchain:
    assert ksem._C_FAST is not None, "_ksem_fast C 확장이 적재되어야 함"
test_corpus = [
    line for line in (ROOT / "tests" / "sentences.txt").read_text(encoding="utf-8").splitlines() if line.strip()
] + [
    # 다중 읽기·접속 범위 모호성·관형절 부착 모호성·절단(readings_truncated) 유도 문장
    "갑의 을의 병의 정의 무의 기의 경의 신은 허가를 받아야 한다.",
    "사업자 및 근로자의 대표자와 대리인이나 사용인은 시장에게 서류를 즉시 제출하여야 한다.",
    "제3조제1항에도 불구하고 허가를 받지 아니하고 영업을 한 자는 과태료를 부과한다.",
    # 문법 실패(furthest 위치·품사 태그 일치 확인)
    "사업자는 허가를 은 는 을 를 신고하여야 한다.",
    "이 조항은 알수없는종결어미로 끝남",
]
if ksem._C_FAST is not None:
    c_ext = ksem._C_FAST
    for sent in test_corpus:
        got_c = ksem.analyze_text(sent)
        got_item_c = ksem.analyze_item(sent)
        ksem._C_FAST = None
        try:
            got_py = ksem.analyze_text(sent)
            got_item_py = ksem.analyze_item(sent)
        finally:
            ksem._C_FAST = c_ext
        assert got_c == got_py, f"C vs Python 문장 분석 불일치: {sent}\nC={got_c}\nPy={got_py}"
        assert got_item_c == got_item_py, f"C vs Python 항목 분석 불일치: {sent}\nC={got_item_c}\nPy={got_item_py}"

# 3. knp 템플릿 캐시(⟦R0⟧..⟦R15⟧, 복합명사, 가운뎃점, 디스크 캐시 왕복) 동치 검증
if knp.available():
    knp.analyze.cache_clear()
    knp._TEMPLATE_CACHE.clear()
    r0 = knp.analyze("⟦R0⟧에 따른 자 및 ⟦R1⟧위원회")
    sz_after_first = len(knp._TEMPLATE_CACHE)
    r15 = knp.analyze("⟦R14⟧에 따른 자 및 ⟦R15⟧위원회")
    # 서로 다른 인용 번호라도 같은 템플릿을 공유해 새 Kiwi 호출이 없어야 한다
    assert len(knp._TEMPLATE_CACHE) == sz_after_first
    assert r0["ok"] and r15["ok"]
    assert ["자", "⟦R1⟧위원회"] in r0["heads"]
    assert ["자", "⟦R15⟧위원회"] in r15["heads"]

    # 원래 knp.units + knp.parse 경로와 analyze(템플릿 치환) 결과가 모든 입력에서 완전히 일치하는지 검증
    def _ref_knp_analyze(s):
        us = knp.units(s)
        if us is None:
            return {"ok": False, "why": "morph", "readings": [], "heads": [], "truncated": False}
        trees, trunc = knp.parse(us)
        if not trees:
            return {"ok": False, "why": "grammar", "readings": [], "heads": [], "truncated": False}
        irs = []
        for t in trees:
            x = knp.flat(knp.to_ir(t))
            if x not in irs:
                irs.append(x)
        return {"ok": True, "readings": irs, "heads": [knp.heads(x) for x in irs], "truncated": trunc}

    for np_sample in [
        "",
        "   ",
        "관계 행정기관의 장",
        "⟦R0⟧에 따른 사업자 및 ⟦R1⟧의 대표자",
        "⟦R2⟧와 ⟦R0⟧ 및 ⟦R2⟧위원회",  # 동일 인용 재등장
        "다음 각 호의 어느 하나에 해당하는 자",
        "시장·군수·구청장",
    ]:
        assert knp.analyze(np_sample) == _ref_knp_analyze(np_sample), f"knp 불일치: {np_sample}"

    # 공유 캐시 저장소 왕복 (#244): 저장소에서 읽은 결과가 계산한 결과와 같고, 문법 층만 바뀌면 형태소 층은 그대로 적중한다
    _np_samples = ["관계 행정기관의 장", "⟦R0⟧에 따른 사업자 및 ⟦R1⟧의 대표자", "다음 각 호의 어느 하나에 해당하는 자", "시장·군수·구청장", "그"]
    with tempfile.TemporaryDirectory() as td:
        def _fresh():
            knp.analyze.cache_clear(); knp._TEMPLATE_CACHE.clear()
            for k_ in knp.STATS: knp.STATS[k_] = 0
        _fresh()
        assert knp.open_store(os.path.join(td, "sub", "knp.sqlite"))
        want = {x: copy.deepcopy(_ref_knp_analyze(x)) for x in _np_samples}
        assert all(knp.analyze(x) == want[x] for x in _np_samples)
        assert knp.flush() > 0
        _fresh()
        assert all(knp.analyze(x) == want[x] for x in _np_samples), "저장소에서 읽은 결과가 계산한 결과와 다름"
        assert knp.STATS["kiwi"] == 0 and knp.STATS["gram"] == 0, knp.STATS
        ns_saved = knp._NS
        knp._NS = (ns_saved[0], ns_saved[1] + "-changed")  # 문법 코드가 바뀐 것과 같다
        _fresh()
        assert all(knp.analyze(x) == want[x] for x in _np_samples)
        assert knp.STATS["kiwi"] == 0 and knp.STATS["gram"] > 0, knp.STATS
        knp._NS = ns_saved
        knp.close_store()
        _fresh()

# 4. analysis.mfp 역방향(다이아몬드·순환) 및 ksemcheck.def_flow 동치 검증
cyc_nodes = [0, 1, 2, 3]
cyc_edges = [(0, 1), (1, 2), (2, 1), (2, 3)]
cyc_use = {1: {"A"}, 3: {"B"}}
cyc_def = {2: {"A", "B"}}
live_cyc = analysis.live_names(cyc_nodes, cyc_edges, cyc_use, cyc_def)
assert "A" in live_cyc[0] and "B" not in live_cyc[0] and "B" in live_cyc[2]

# 직선 체인에서 def_flow 가 analysis.live_names / reaching_definitions 와 정확히 일치하는지 대조
fake_res = [
    {"ok": True, "text": "사업자는 신청서를 제출한다.", "ir": [{"mod": "DECL"}]},             # 조기 사용(사업자)
    {"ok": True, "text": '"사업자"란 영업을 하는 자를 말한다.', "ir": [{"mod": "DEF"}]},     # 쓰이는 정의
    {"ok": True, "text": '"미사용자"란 쓰이지 않는 자를 말한다.', "ir": [{"mod": "DEF"}]},   # 미사용 정의
    {"ok": True, "text": "사업자는 장관에게 보고하여야 한다.", "ir": [{"mod": "OBL"}]},      # 정의 뒤 사용
]
assert ksemcheck.def_flow(fake_res) == (1, 1), ksemcheck.def_flow(fake_res)

# 5. check_def_shard 정확 일치 및 유사도 0.9 경계 검증
with tempfile.TemporaryDirectory() as td:
    dp = os.path.join(td, "def-00.jsonl")
    rows = [
        {"fam": "F", "term": "동일어", "scope_key": "", "body": "건축물을건축하는행위", "law_name": "법A", "art": 2000, "text": "t1"},
        {"fam": "F", "term": "동일어", "scope_key": "", "body": "건축물을건축하는행위", "law_name": "법B", "art": 2000, "text": "t2"},
        {"fam": "F", "term": "유사어", "scope_key": "", "body": "가나다라마바사아자차카타파하거너더러머버", "law_name": "법A", "art": 2000, "text": "t3"},
        {"fam": "F", "term": "유사어", "scope_key": "", "body": "가나다라마바사아자차카타파하거너더러머비", "law_name": "법B", "art": 2000, "text": "t4"},
        {"fam": "F", "term": "충돌어", "scope_key": "", "body": "운영위원장을말한다", "law_name": "법A", "art": 2000, "text": "t5"},
        {"fam": "F", "term": "충돌어", "scope_key": "", "body": "이장및반장을말한다", "law_name": "법B", "art": 2000, "text": "t6"},
    ]
    with open(dp, "w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")
    dconf = ksemcheck.check_def_shard(dp)
    assert [x["term"] for x in dconf] == ["충돌어"], dconf

# 6. fidelity.squash 공백·특수문자 제거 동치 검증
assert fidelity.squash(' (갑) ["을"·병], \t\n 정. ') == "갑을·병정"

# 7. 증분(--incremental) 무변경 초고속 경로, 파일 변경·추가·삭제 동치 및 버킷 Lean 생성 검증
with tempfile.TemporaryDirectory() as tmp:
    src = Path(tmp) / "src"
    inc_out = Path(tmp) / "inc"
    clean_out = Path(tmp) / "clean"
    src.mkdir()
    for f in sorted((ROOT / "tests" / "samples" / "sample").glob("*.xml")):
        (src / f.name).write_text(f.read_text(encoding="utf-8"), encoding="utf-8")

    def run_klawc(extra, out_d):
        return subprocess.run(
            [sys.executable, str(ROOT / "ksem" / "klawc.py"), "all", "--raw", str(src), "--out", str(out_d)] + extra,
            check=True, capture_output=True, text=True, cwd=ROOT,
        ).stdout

    run_klawc([], inc_out)
    assert any((inc_out / "lean" / "KLawC" / "Laws").glob("B*.lean"))
    assert any((inc_out / "lean" / "KLawC" / "Refs").glob("R*.lean"))
    # 무변경 증분 실행
    out_unchanged = run_klawc(["--incremental"], inc_out)
    assert "변경 없음" in out_unchanged
    assert json.loads((inc_out / "incremental.json").read_text(encoding="utf-8")) == {"changed": [], "dirty": []}

    # 파일 삭제 후 증분 실행 vs 깨끗한 실행 바이트 동치
    victim = sorted(src.glob("*.xml"))[-1]
    victim.unlink()
    run_klawc(["--incremental", "--no-lean"], inc_out)
    run_klawc(["--no-lean"], clean_out)
    for fn in ("faults.jsonl", "conflicts.jsonl", "quantity_conflicts.jsonl", "fines.jsonl", "resolved.jsonl"):
        assert (inc_out / fn).read_bytes() == (clean_out / fn).read_bytes(), f"파일 삭제 후 증분 불일치: {fn}"

# 8. compiler/build.py 병렬(--jobs 4) vs 단일(--jobs 1) 결과 동치 검증
with tempfile.TemporaryDirectory() as tmp:
    snap = Path(tmp) / "snap"
    (snap / "law" / "body").mkdir(parents=True)
    man_lines = []
    # 18개 파일로 병렬 분기(len >= 16) 발동
    sample_xml = sorted((ROOT / "tests" / "samples" / "sample").glob("*.xml"))[0].read_text(encoding="utf-8")
    for idx in range(18):
        sid = f"9000{idx:02d}"
        xml_txt = re.sub(r"<법령ID>[^<]*</법령ID>", f"<법령ID>{sid}</법령ID>", sample_xml, count=1)
        xml_txt = re.sub(r"<법령명_한글>[^<]*</법령명_한글>", f"<법령명_한글>병렬시험법{idx}</법령명_한글>", xml_txt, count=1)
        (snap / "law" / "body" / f"{sid}.xml").write_text(xml_txt, encoding="utf-8")
        man_lines.append(json.dumps({"serial": sid, "name": f"병렬시험법{idx}"}))
    (snap / "law" / "manifest.jsonl").write_text("\n".join(man_lines) + "\n", encoding="utf-8")

    fe1, fe4 = Path(tmp) / "fe1", Path(tmp) / "fe4"
    subprocess.run([sys.executable, str(ROOT / "compiler" / "build.py"), "--snapshot", str(snap), "--out", str(fe1), "--jobs", "1"],
                   check=True, capture_output=True, text=True, cwd=ROOT)
    subprocess.run([sys.executable, str(ROOT / "compiler" / "build.py"), "--snapshot", str(snap), "--out", str(fe4), "--jobs", "4"],
                   check=True, capture_output=True, text=True, cwd=ROOT)
    for fn in ("laws.json", "units.jsonl", "ir.jsonl", "diagnostics.jsonl"):
        assert (fe1 / fn).read_bytes() == (fe4 / fn).read_bytes(), f"compiler 병렬 불일치: {fn}"

# 9. C 확장 입력 검증(예외 안전성) 및 참조 카운트 누수 부재 검증
def _expect_exc(exc_type, fn):
    try:
        fn()
    except exc_type:
        return
    raise AssertionError(f"{exc_type} 예외가 발생해야 함")

if ksem._C_FAST is not None:
    _expect_exc(TypeError, lambda: ksem._C_FAST.parse_eval((x for x in ()), 0))
    _expect_exc(TypeError, lambda: ksem._C_FAST.parse_eval([["not_tuple"]], 0))
    _expect_exc(ValueError, lambda: ksem._C_FAST.parse_eval([[(-1, "x")]], 0))
    _expect_exc(ValueError, lambda: ksem._C_FAST.parse_eval([[(999, "x")]], 0))
    _expect_exc(ValueError, lambda: ksem._C_FAST.parse_eval([], 999))
    _expect_exc(ValueError, lambda: ksem._C_FAST.parse_eval([()] * 70, 0))

    probe_stem = "참조카운트누수검증고유명사어간"
    probe_lat = [[(ksem._SYM_ID["N"], probe_stem), (ksem._SYM_ID["TOP"], probe_stem)], [(ksem._SYM_ID["N"], probe_stem)]]
    ksem._C_FAST.parse_eval(probe_lat, ksem._SYM_ID["Elems"])
    rc_before = sys.getrefcount(probe_stem)
    for _ in range(300):
        ksem._C_FAST.parse_eval(probe_lat, ksem._SYM_ID["Elems"])
        ksem.analyze_text("갑의 을의 병의 정의 무의 기의 경의 신은 허가를 받아야 한다.")
    rc_after = sys.getrefcount(probe_stem)
    assert rc_before == rc_after, f"참조 카운트 누수 의심: {rc_before} != {rc_after}"

# 10. granularity.py --jobs 1 vs --jobs 4 바이트 단위 결정성 검증
with tempfile.TemporaryDirectory() as tmp:
    g_out = Path(tmp) / "gbuild"
    subprocess.run(
        [sys.executable, str(ROOT / "ksem" / "klawc.py"), "all", "--raw", str(ROOT / "tests" / "samples" / "sample"),
         "--out", str(g_out), "--no-lean"],
        check=True, capture_output=True, text=True, cwd=ROOT,
    )
    g1 = subprocess.run([sys.executable, str(ROOT / "ksem" / "granularity.py"), str(g_out), "--jobs", "1"],
                        check=True, capture_output=True, text=True, cwd=ROOT).stdout
    g4 = subprocess.run([sys.executable, str(ROOT / "ksem" / "granularity.py"), str(g_out), "--jobs", "4"],
                        check=True, capture_output=True, text=True, cwd=ROOT).stdout
    assert g1 == g4, "granularity 병렬 출력 순서/값 불일치"

# 11. knp.analyze Qref/Qrefa/Qrefz/Qref1 접두어 충돌 방지 검증
if knp.available():
    for _qtok in ("Qrefa", "Qrefz", "Qref", "Qref1"):
        _qr = knp.analyze(f"{_qtok}의 장")
        assert _qr["ok"] and ["장"] in _qr["heads"], f"knp Qref 충돌 오류: {_qtok} -> {_qr}"
        assert _qtok in repr(_qr["readings"]), f"원문 토큰 {_qtok} 소실: {_qr}"
    _qmix = knp.analyze("Qrefa 및 ⟦R0⟧의 장")
    assert _qmix["ok"] and "Qrefa" in repr(_qmix["readings"]) and "⟦R0⟧" in repr(_qmix["readings"]), _qmix

# 12. _ksem_fast 16개 초과 품사 태그 무손실 처리 및 _parse_words 64어절 이상 파이썬 폴백 검증
if ksem._C_FAST is not None:
    _c_id, _n_id = ksem._SYM_ID["CONJW"], ksem._SYM_ID["N"]
    _ok17, _vals17, _ = ksem._C_FAST.parse_eval([[(_c_id, "및")] * 16 + [(_n_id, "타겟명사")]], ksem._SYM_ID["ITEM"])
    _ch17, _n17 = ksem.earley([[("CONJW", "및")] * 16 + [("N", "타겟명사")]], "ITEM")
    assert _ok17 is True and ksem.parsed(_ch17, "ITEM", _n17) is True
    assert [v for _, v in _vals17] == [v for _, v in ksem.evaluate_ex(_ch17, "ITEM", _n17)[0]]
    _ok65, _vals65, _ = ksem._parse_words(["즉시"] * 64 + ["장은"], "S")
    assert _ok65 is True and len(_vals65) >= 1

# 13. _ksem_fast.init_grammar 경계 검사(OOB 방지) 및 init_sem 예외 전파(SystemError 방지) 검증
if ksem._C_FAST is not None:
    _rules_int = [(ksem._SYM_ID[l], tuple(ksem._SYM_ID[x] for x in r)) for l, r, _ in ksem.GRAMMAR]
    _ops_tags = [ksem._sem_op_and_tag(s) for _, _, s in ksem.GRAMMAR]
    try:
        _expect_exc(ValueError, lambda: ksem._C_FAST.init_grammar(
            len(ksem._ALL_SYMS), ksem._NONTERM_MASK, ksem._NULLABLE_MASK, _rules_int, ksem._RULE_REQ_MASK, 1000, 0))
        _expect_exc(ValueError, lambda: ksem._C_FAST.init_grammar(
            len(ksem._ALL_SYMS), ksem._NONTERM_MASK, ksem._NULLABLE_MASK, _rules_int, ksem._RULE_REQ_MASK, 0, -5))
        ksem._C_FAST.init_grammar(
            len(ksem._ALL_SYMS), ksem._NONTERM_MASK, ksem._NULLABLE_MASK, _rules_int, ksem._RULE_REQ_MASK,
            ksem._SYM_ID["Elems"], ksem._SYM_ID["Args"])
        _expect_exc(TypeError, lambda: ksem._C_FAST.init_sem(
            ksem.K, ["bad"] * len(ksem.GRAMMAR), [0] * len(ksem.GRAMMAR), [None] * len(ksem.GRAMMAR), ksem._RULE_SEM_FN))
        _expect_exc(ValueError, lambda: ksem._C_FAST.init_sem(
            ksem.K, ksem._RULE_COST_RI, [999] * len(ksem.GRAMMAR), [None] * len(ksem.GRAMMAR), ksem._RULE_SEM_FN))
    finally:
        ksem._C_FAST.init_grammar(
            len(ksem._ALL_SYMS), ksem._NONTERM_MASK, ksem._NULLABLE_MASK, _rules_int, ksem._RULE_REQ_MASK,
            ksem._SYM_ID["Elems"], ksem._SYM_ID["Args"])
        ksem._C_FAST.init_sem(
            ksem.K, ksem._RULE_COST_RI, [op for op, _ in _ops_tags], [tg for _, tg in _ops_tags], ksem._RULE_SEM_FN)

# 14. klawc.py --incremental 인자 변경(--no-lean 제거, --part 전환) 시 누락 없는 재실행 검증
with tempfile.TemporaryDirectory() as tmp:
    src14 = Path(tmp) / "src"
    out14 = Path(tmp) / "out"
    clean_p1 = Path(tmp) / "clean_p1"
    src14.mkdir()
    for f in sorted((ROOT / "tests" / "samples" / "sample").glob("*.xml")):
        (src14 / f.name).write_text(f.read_text(encoding="utf-8"), encoding="utf-8")

    def _run14(extra, out_d=out14):
        subprocess.run(
            [sys.executable, str(ROOT / "ksem" / "klawc.py"), "all", "--raw", str(src14), "--out", str(out_d)] + extra,
            check=True, capture_output=True, text=True, cwd=ROOT,
        )

    _run14(["--no-lean"])
    assert not (out14 / "lean" / "KLawC.lean").exists()
    _run14(["--incremental"])
    assert (out14 / "lean" / "KLawC.lean").exists(), "--no-lean 이후 --incremental 실행 시 Lean 프로젝트가 생성되어야 함"

    out14_part = Path(tmp) / "out_part"
    _run14(["--part", "0/2", "--no-lean"], out14_part)
    _run14(["--part", "1/2", "--no-lean", "--incremental"], out14_part)
    _run14(["--part", "1/2", "--no-lean"], clean_p1)
    assert (json.loads((out14_part / "summary.json").read_text(encoding="utf-8"))["law_articles"]
            == json.loads((clean_p1 / "summary.json").read_text(encoding="utf-8"))["law_articles"])

# 15. 64KB 초과 대용량 자치법규 XML에서 중첩 <지자체기관명> 정상 추출 및 ksemcheck.VERSION 의 _ksem_fast.c 포함 검증
with tempfile.TemporaryDirectory() as tmp:
    big_ord = Path(tmp) / "big_ord.xml"
    filler = "\n".join(
        f"<조문단위><조문번호>{i:04d}00</조문번호><조문내용>제{i}조(목적) " + ("가나다라마바사 " * 60) + "정한다.</조문내용></조문단위>"
        for i in range(1, 160)
    )
    xml_body = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        "<자치법규>\n"
        "  <자치법규기본정보><자치법규ID>990001</자치법규ID><자치법규명>행정기구설치조례</자치법규명>"
        "<소관부서><지자체기관명>서울특별시</지자체기관명></소관부서></자치법규기본정보>\n"
        f"  <조문>{filler}</조문>\n"
        "</자치법규>\n"
    )
    big_ord.write_text(xml_body, encoding="utf-8")
    assert big_ord.stat().st_size >= 70000
    parsed_ord = klawc.parse_law_xml(str(big_ord))
    assert parsed_ord["org"] == "서울특별시", parsed_ord["org"]

# 16. 마무리 회귀 검증: knp 상대경로 캐시 저장, --detc 증분 감지, _ksem_fast 스레드 안전성, run_all.sh PATH
if knp.available():
    with tempfile.TemporaryDirectory() as td16:
        old_cwd = os.getcwd()
        try:
            os.chdir(td16)
            knp.analyze.cache_clear(); knp._TEMPLATE_CACHE.clear()
            assert knp.open_store("knp.sqlite")
            knp.analyze("관계 행정기관의 장")
            assert knp.flush() > 0 and os.path.exists("knp.sqlite"), "상대경로 명사구 캐시 저장 실패"
        finally:
            knp.close_store()
            os.chdir(old_cwd)

with tempfile.TemporaryDirectory() as td16d:
    raw_d = Path(td16d) / "raw"
    detc_d = Path(td16d) / "detc"
    out_d = Path(td16d) / "out"
    raw_d.mkdir(); detc_d.mkdir()
    for f in sorted((ROOT / "tests" / "samples" / "sample").glob("*.xml")):
        (raw_d / f.name).write_bytes(f.read_bytes())
    subprocess.run(
        [sys.executable, str(ROOT / "ksem" / "klawc.py"), "all", "--raw", str(raw_d), "--detc", str(detc_d), "--date", "20261209",
         "--out", str(out_d), "--no-lean", "--no-sem"],
        check=True, capture_output=True, text=True, cwd=ROOT,
    )
    for f in sorted((ROOT / "tests" / "samples" / "sample_detc").glob("*.xml")):
        (detc_d / f.name).write_bytes(f.read_bytes())
    r_detc_1 = subprocess.run(
        [sys.executable, str(ROOT / "ksem" / "klawc.py"), "all", "--raw", str(raw_d), "--detc", str(detc_d), "--date", "20261209",
         "--out", str(out_d), "--no-lean", "--no-sem", "--incremental"],
        check=True, capture_output=True, text=True, cwd=ROOT,
    )
    assert "변경 없음" not in r_detc_1.stdout, "--detc XML 추가 시 --incremental 이 건너뛰면 안 됨"
    r_detc_2 = subprocess.run(
        [sys.executable, str(ROOT / "ksem" / "klawc.py"), "all", "--raw", str(raw_d), "--detc", str(detc_d), "--date", "20261209",
         "--out", str(out_d), "--no-lean", "--no-sem", "--incremental"],
        check=True, capture_output=True, text=True, cwd=ROOT,
    )
    assert "변경 없음" in r_detc_2.stdout, "두 번째 무변경 --detc --incremental 은 건너뛰어야 함"

if ksem._C_FAST is not None:
    from concurrent.futures import ThreadPoolExecutor
    seq_res = [ksem.analyze_text(s) for s in test_corpus]
    with ThreadPoolExecutor(max_workers=4) as ex:
        par_res = list(ex.map(lambda _: [ksem.analyze_text(s) for s in test_corpus], range(4)))
    for tidx, got_t in enumerate(par_res):
        assert got_t == seq_res, f"스레드 {tidx} 결과 불일치"

run_all_txt = (ROOT / "ksem" / "run_all.sh").read_text(encoding="utf-8")
assert ".venv/bin" in run_all_txt and ".elan/bin" in run_all_txt

print("perf_equiv ok")

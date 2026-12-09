"""감사 보고서 [C1]~[C8] 반례 회귀 테스트. 실행: python3 -I tests/test_audit_counterexamples.py"""
from collections import Counter
import json
import os
import sys
import tempfile

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "ksem"))
import analysis
import kfine
import klawc
import ksem
import ksemcheck


def L(i, name, arts):
    return {"id": i, "name": name, "kind": "", "articles": arts}


def A(code, text, paras=(), deleted=False):
    return {"code": code, "text": text, "deleted": deleted, "paras": list(paras)}


def P(no, text="", items=(), deleted=False):
    return {"no": no, "text": text, "items": list(items), "deleted": deleted}


def _analyze_law(law):
    res = []
    for a in law["articles"]:
        if a.get("deleted"):
            continue
        for r in ksem.analyze_text(klawc.HEADING.sub("", a["text"], count=1)):
            res.append({**r, "unit": "article", "art": a["code"], "para": 0, "item": 0})
    return res


def _write_fn(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def _stats():
    return {"group_size": Counter(), "sig_pairs": 0, "capped_pairs": 0}


# [C1] paren_excl / INLINE_EXC_RX("제외하며")가 excs에 들어가 거짓 B등급 충돌이 나지 않는다
def test_c1_no_false_grade_b():
    law = L("1", "제외시험법", [
        A(1000, "제1조 신청인은 서류를 제출하여야 한다."),
        A(2000, "제2조 신청인은 서류(전자문서는 제외한다)를 제출하여서는 아니 된다."),
        A(3000, "제3조 신청인은 긴급한 경우를 제외하며 서류를 제출하여서는 아니 된다."),
    ])
    norms = ksemcheck.law_records(law, _analyze_law(law), {"fam": "제외시험법", "level": 1})[0]
    by_art = {n["art"]: n for n in norms}
    assert by_art[2000]["excs"], "paren_excl이 excs로 전달되어야 한다"
    assert by_art[3000]["excs"], "'제외하며'가 excs로 전달되어야 한다"
    with tempfile.TemporaryDirectory() as d:
        p = os.path.join(d, "norm.jsonl")
        with open(p, "w", encoding="utf-8") as f:
            for n in norms:
                f.write(json.dumps(n, ensure_ascii=False) + "\n")
        conflicts, _, _ = ksemcheck.check_norm_shard(p, _stats())
    assert not any(c["grade"] == "B" for c in conflicts), conflicts


# [C2] conds/qual/excs에 unref()가 적용되어 서로 다른 조문 인용이 같은 원자로 붕괴하지 않는다
def test_c2_unref_prevents_false_consistent():
    law = L("2", "인용원자시험법", [
        A(1000, "제1조 사업자는 제3조에 따른 허가를 받은 경우 서류를 제출하여야 한다."),
        A(2000, "제2조 사업자는 제5조에 따른 허가를 받지 아니한 경우 서류를 제출하여서는 아니 된다."),
    ])
    norms = ksemcheck.law_records(law, _analyze_law(law), {"fam": "인용원자시험법", "level": 1})[0]
    assert norms[0]["conds"] != norms[1]["conds"]
    assert "제3조" in norms[0]["conds"][0][0] and "제5조" in norms[1]["conds"][0][0]
    with tempfile.TemporaryDirectory() as d:
        p = os.path.join(d, "norm.jsonl")
        with open(p, "w", encoding="utf-8") as f:
            for n in norms:
                f.write(json.dumps(n, ensure_ascii=False) + "\n")
        _, _, certs = ksemcheck.check_norm_shard(p, _stats())
    assert certs == [], f"서로 다른 조문 인용이 거짓 무모순 인증서를 만들면 안 된다: {certs}"


# [C3] conds와 excs가 같은 원자 공간을 공유해 조건 X와 예외 X가 거짓 충돌을 내지 않는다
def test_c3_cond_exc_shared_atom_space():
    law = L("3", "예외원자공유법", [
        A(1000, "제1조 의사는 야간인 경우에는 약품을 처방할 수 있다."),
        A(2000, "제2조 의사는 주간인 경우에는 약품을 처방하여서는 아니 된다. 다만, 야간인 경우에는 그러하지 아니하다."),
    ])
    norms = ksemcheck.law_records(law, _analyze_law(law), {"fam": "예외원자공유법", "level": 1})[0]
    assert ksemcheck.compatible_sig(
        (norms[0]["mod"], tuple(tuple(c) for c in norms[0]["conds"]), tuple(norms[0]["excs"])),
        (norms[1]["mod"], tuple(tuple(c) for c in norms[1]["conds"]), tuple(norms[1]["excs"])),
    ) is False
    with tempfile.TemporaryDirectory() as d:
        p = os.path.join(d, "norm.jsonl")
        with open(p, "w", encoding="utf-8") as f:
            for n in norms:
                f.write(json.dumps(n, ensure_ascii=False) + "\n")
        conflicts, _, certs = ksemcheck.check_norm_shard(p, _stats())
        assert conflicts == [], f"양립 가능한 조건·예외에서 충돌이 나면 안 된다: {conflicts}"
        assert len(certs) == 1
        ksemcheck.emit_checks(conflicts, certs, [], [], d, _write_fn)
        syms = json.load(open(os.path.join(d, "check_symbols.json"), encoding="utf-8"))
        assert not any(v.startswith("EXC:") for v in syms["atoms"].values()), syms
        k0 = open(os.path.join(d, "lean", "KLawC", "Checks", "K0000.lean"), encoding="utf-8").read()
        assert "clash_false_of_cond_exc" in k0, k0


# [C5] item=0일 때 mok!=0 무시 방지 + 삭제된 항의 호·목을 para=0으로 우회하지 못함
def test_c5_refs_mok_and_deleted_para():
    law_mok = L("4", "목검사법", [
        A(1000, "제1조", [P(1, "① 제1항", [{"no": 1000, "text": "1. 제1호", "subs": []}])]),
        A(2000, "제2조 제1조 가목에 따른다."),
        A(3000, "제3조 제1조 제1항 가목에 따른다."),
    ])
    refs, dl, j = klawc.resolve([law_mok])
    faults, _ = klawc.check([law_mok], refs, dl, j)
    dm = [f for f in faults if f["kind"] == "danglingMok"]
    assert len(dm) == 2, faults
    with tempfile.TemporaryDirectory() as d:
        law_mok = {**law_mok, "effective": "20260101", "sha256": "0" * 64}
        klawc.emit([law_mok], refs, faults, d)
        refs_txt = "\n".join(
            open(os.path.join(d, "lean", "KLawC", "Refs", fn), encoding="utf-8").read()
            for fn in sorted(os.listdir(os.path.join(d, "lean", "KLawC", "Refs")))
            if fn.endswith(".lean")
        )
        assert "hasItem" not in refs_txt or "0 = true" not in refs_txt, refs_txt
        assert "L4.live 1000 = true ∧ L4.hasMokAny 1000 0 1 = false" in refs_txt, refs_txt
        assert "L4.livePara 1000 1 = true ∧ L4.hasMok 1000 1 0 1 = false" in refs_txt, refs_txt

    law_del = L("5", "삭제항법", [
        A(1000, "제1조", [P(1, "① 삭제", [{"no": 2000, "text": "2. 제2호", "subs": []}], deleted=True)]),
        A(2000, "제2조 제1조 제2호에 따른다."),
    ])
    refs2, dl2, j2 = klawc.resolve([law_del])
    faults2, ok2 = klawc.check([law_del], refs2, dl2, j2)
    assert not ok2 and any(f["kind"] == "danglingItem" for f in faults2), (faults2, ok2)


# [C7] 유리수 엄격 부등호 이산화 방지 + qtys['conds'] 부정 극성 보존
def test_c7_quantities_open_endpoints_and_cond_polarity():
    assert ksemcheck.quantities_ex("임기는 1.5일 이상으로 한다")["day"] == (ksemcheck.Fraction(3, 2), None, False, False)
    assert ksemcheck.quantities_ex("임기는 2일 미만으로 한다")["day"] == (ksemcheck.Fraction(0), ksemcheck.Fraction(2), False, True)
    with tempfile.TemporaryDirectory() as d:
        qpath = os.path.join(d, "qty.jsonl")
        base = {"fam": "수치법", "subj": "위원의임기", "act": "위원의임기|", "law": "1", "law_name": "수치법",
                "para": 1, "defin": True, "readings": 1, "qqual": [], "conds": [], "mod": "OBL", "kind": "day"}
        with open(qpath, "w", encoding="utf-8") as f:
            # 1.5일 이상 vs 2일 미만 -> [1.5, 2) 겹침 -> 모순 아님
            f.write(json.dumps({**base, "art": 1000, "lo": [3, 2], "hi": None, "lo_open": False, "hi_open": False, "text": "임기는 1.5일 이상으로 한다"}, ensure_ascii=False) + "\n")
            f.write(json.dumps({**base, "art": 2000, "lo": [0, 1], "hi": [2, 1], "lo_open": False, "hi_open": True, "text": "임기는 2일 미만으로 한다"}, ensure_ascii=False) + "\n")
        assert ksemcheck.check_qty_shard(qpath) == []
        with open(qpath, "w", encoding="utf-8") as f:
            # 2일 이상 vs 2일 미만 -> [2, ∞) ∩ [0, 2) = ∅ -> 모순
            f.write(json.dumps({**base, "art": 1000, "lo": [2, 1], "hi": None, "lo_open": False, "hi_open": False, "text": "임기는 2일 이상으로 한다"}, ensure_ascii=False) + "\n")
            f.write(json.dumps({**base, "art": 2000, "lo": [0, 1], "hi": [2, 1], "lo_open": False, "hi_open": True, "text": "임기는 2일 미만으로 한다"}, ensure_ascii=False) + "\n")
        assert len(ksemcheck.check_qty_shard(qpath)) == 1

    law_pol = L("6", "극성법", [
        A(1000, "제1조 시장은 청구인이 요청하는 경우 수수료를 1만원 이하로 정하여야 한다."),
        A(2000, "제2조 시장은 청구인이 요청하지 아니한 경우 수수료를 2만원 이하로 정하여야 한다."),
    ])
    qtys = ksemcheck.law_records(law_pol, _analyze_law(law_pol), {"fam": "극성법", "level": 1})[1]
    assert len(qtys) == 2 and qtys[0]["conds"] != qtys[1]["conds"], qtys


# [C8] fourier_motzkin len(a)>nvars, datalog 선행 부정, 자기루프 음의 순환, kfine.won 정밀도
def test_c8_fm_datalog_selfloop_kfine():
    assert analysis.fourier_motzkin([([0, 0, 1], -1)], nvars=2) is None
    db = analysis.datalog({"node": {(1,), (2,)}, "touched": {(1,)}}, [
        (("isolated", ("X",)), [("not", "touched", ("X",)), ("node", ("X",))]),
    ])
    assert db["isolated"] == {(2,)}
    with tempfile.TemporaryDirectory() as d:
        dl_path = os.path.join(d, "dl.jsonl")
        with open(dl_path, "w", encoding="utf-8") as f:
            f.write(json.dumps({"fam": "기한법", "law": "1", "law_name": "기한법", "art": 1000, "para": 0, "item": 0,
                                "e_from": "신고", "e_to": "신고", "w": -10, "text": "신고일 10일 전까지 신고하여야 한다"}, ensure_ascii=False) + "\n")
        assert len(ksemcheck.check_dl_shard(dl_path)) == 1
    assert kfine.won("1억 2천 5백만") == 125_000_000
    assert kfine.won("1천500만") == 15_000_000
    assert kfine.won("9007199254740993") == 9007199254740993

    # 동시 준용 치환: 연쇄("갑→을→병")와 복합명사("보고서→신고서") 손상 방지
    with tempfile.TemporaryDirectory() as d:
        os.makedirs(os.path.join(d, "sem"), exist_ok=True)
        os.makedirs(os.path.join(d, "shards"), exist_ok=True)
        dst_law = L("10", "원법", [A(1000, "제1조 갑은 보고서를 보고하여야 한다.")])
        src_law = L("11", "준용법", [A(2000, "제2조 제1조를 준용한다.")])
        with open(os.path.join(d, "sem", "10.jsonl"), "w", encoding="utf-8") as f:
            f.write(json.dumps({"id": "10"}) + "\n")
            for r in _analyze_law(dst_law):
                f.write(json.dumps(r, ensure_ascii=False) + "\n")
        jun = [{"src": "11", "src_art": 2000, "src_para": 0, "dst": "10", "dst_art": 1000, "dst_para": 0,
                "subs": [["갑", "을"], ["을", "병"], ["보고", "신고"]]}]
        n_moved = ksemcheck.propagate_junyong([dst_law, src_law], jun, d, {})
        assert n_moved >= 1
        shard_recs = [json.loads(line) for fn in os.listdir(os.path.join(d, "shards"))
                      for line in open(os.path.join(d, "shards", fn), encoding="utf-8")]
        assert any("을은 보고서를 신고하여야 한다" in r["text"] for r in shard_recs), shard_recs


if __name__ == "__main__":
    test_c1_no_false_grade_b()
    test_c2_unref_prevents_false_consistent()
    test_c3_cond_exc_shared_atom_space()
    test_c5_refs_mok_and_deleted_para()
    test_c7_quantities_open_endpoints_and_cond_polarity()
    test_c8_fm_datalog_selfloop_kfine()
    print("audit counterexamples ok")

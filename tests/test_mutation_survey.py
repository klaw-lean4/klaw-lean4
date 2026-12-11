import importlib.util
import os
import random
import sys
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("mutation_survey", ROOT / "scripts" / "mutation_survey.py")
assert SPEC is not None and SPEC.loader is not None
SURVEY = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = SURVEY
SPEC.loader.exec_module(SURVEY)
SAMPLE = ROOT / "tests" / "samples" / "sample_ext" / "law_E.xml"


def test_replace_once_changes_one_exact_location_and_keeps_xml_parseable():
    raw = SAMPLE.read_text(encoding="utf-8")
    changed = SURVEY.replace_once(raw, "제2조제2호다목", "제999조제2호다목")
    assert changed.count("제999조제2호다목") == 1
    assert changed.count("제2조제2호다목") == 0
    assert sum(a != b for a, b in zip(raw, changed)) > 0
    ET.fromstring(changed)


def test_delete_article_removes_only_selected_article_and_keeps_xml_parseable():
    raw = SAMPLE.read_text(encoding="utf-8")
    changed, removed = SURVEY.delete_article(raw, 4, 0)
    assert "<조문번호>4</조문번호>" in removed
    assert "제4조(통지)" not in changed
    assert changed.count("<조문단위>") == raw.count("<조문단위>") - 1
    ET.fromstring(changed)


def test_delete_candidate_keeps_the_citing_article():
    self_reference = {"src": "1", "src_art": 4000, "dst": "1", "dst_art": 4000}
    other_article = {"src": "1", "src_art": 5000, "dst": "1", "dst_art": 4000}
    external = {"src": "2", "src_art": 4000, "dst": "1", "dst_art": 4000}
    assert not SURVEY.deletion_keeps_source(self_reference)
    assert SURVEY.deletion_keeps_source(other_article)
    assert SURVEY.deletion_keeps_source(external)


def test_seeded_sample_is_stable_and_does_not_modify_input():
    rows = [{"key": str(i)} for i in range(20)]
    before = list(rows)
    a = SURVEY.seeded_sample(rows, 7, random.Random(20261211))
    b = SURVEY.seeded_sample(rows, 7, random.Random(20261211))
    assert [x["key"] for x in a] == [x["key"] for x in b]
    assert len({x["key"] for x in a}) == 7
    assert rows == before


def test_cap_mutation_changes_delegated_value_not_earlier_threshold():
    text = "규모가 1,000억원 이상인 경우: 30억원"
    changed = SURVEY._rate_or_money_outside("won", text, [10_000_000_000, 1], False)
    assert changed == "규모가 1,000억원 이상인 경우: 0원"


def test_relative_deadline_mutations_stay_inside_each_cdata_boundary():
    raw = """<법령><조문><조문단위><조문번호>1</조문번호>
<조문내용><![CDATA[제1조 사업자는 접수한 날부터 10일 이내에 통지하여야 한다.]]></조문내용>
<항><항내용><![CDATA[시행일 20일 전까지 공고하여야 한다.]]></항내용></항>
</조문단위></조문></법령>"""
    edits = SURVEY.relative_deadline_edits(raw)
    assert len(edits) == 2
    assert {edit["source_kind"] for edit in edits} == {"within", "before"}
    assert all("]]><![CDATA[" not in edit["before"] for edit in edits)
    assert all("]]><![CDATA[" not in edit["after"] for edit in edits)
    assert all(edit["before"] in raw for edit in edits)
    assert all(edit["before"] != edit["after"] for edit in edits)
    by_kind = {edit["source_kind"]: edit for edit in edits}
    assert "접수" not in by_kind["before"]["after"]
    assert "시행" not in by_kind["within"]["after"]


def test_relative_deadline_mutation_adds_opposite_stricter_constraint():
    raw = """<법령><조문><조문단위><조문번호>1</조문번호>
<조문내용><![CDATA[제1조 사업자는 접수한 날부터 10일 이내에 통지하여야 한다.]]></조문내용>
</조문단위></조문></법령>"""
    [edit] = SURVEY.relative_deadline_edits(raw)
    assert edit["before"] == "접수한 날부터 10일 이내에 통지하여야 한다"
    assert "통지일 11일 전까지 접수하여야" in edit["after"]
    assert edit["number_before"] == 10
    assert edit["number_after"] == 11
    ET.fromstring(SURVEY.replace_once(raw, edit["before"], edit["after"]))


def test_miss_classification_uses_mutation_evidence_not_unrelated_output_rows():
    reason, evidence = SURVEY.classify_miss(
        extracted=False,
        paired=None,
        expected_delta_count=0,
        matching_baseline_count=0,
        matching_mutant_count=0,
        mutant_output_count=1,
    )
    assert reason == "추출 실패"
    assert evidence == {
        "expected_delta_count": 0,
        "matching_baseline_count": 0,
        "matching_mutant_count": 0,
        "mutant_output_count": 1,
        "extracted": False,
        "paired": None,
    }


def test_miss_classification_distinguishes_pairing_from_rule_absence():
    pairing_reason, _ = SURVEY.classify_miss(
        extracted=True, paired=False, expected_delta_count=0,
        matching_baseline_count=0, matching_mutant_count=0, mutant_output_count=3,
    )
    rule_reason, _ = SURVEY.classify_miss(
        extracted=True, paired=True, expected_delta_count=0,
        matching_baseline_count=0, matching_mutant_count=1, mutant_output_count=3,
    )
    assert pairing_reason == "짝짓기 실패"
    assert rule_reason == "검사 규칙 부재"


def test_deadline_delta_match_uses_embedded_mutated_source_text():
    candidate = SURVEY.Candidate(
        kind="reversed_dates", law_id="1", law_name="시험법", file="x.xml", article="제1조",
        before="접수한 날부터 10일 이내에 통지하여야 한다",
        after="접수한 날부터 10일 이내에 통지하여야 한다. 통지일 11일 전까지 접수하여야 한다",
    )
    rows = [{"constraints": [{
        "law": "시험법", "art": "제1조 제1항",
        "text": "사업자는 접수한 날부터 10일 이내에 통지하여야 한다. 통지일 11일 전까지 접수하여야 한다.",
    }]}]
    assert SURVEY._matching_rows(candidate, rows) == rows


def test_row_delta_preserves_new_duplicate_diagnostics():
    baseline = SURVEY.collections.Counter({"same-row": 1})
    mutant = SURVEY.collections.Counter({"same-row": 2})
    assert SURVEY._row_delta(baseline, mutant) == ["same-row"]


def test_false_new_counts_nonmatching_delta_inside_expected_file():
    expected = {"kind": "기한 모순", "constraints": [{"text": "변이 문구"}]}
    unrelated = {"kind": "기한 모순", "constraints": [{"text": "다른 문구"}]}
    other_file_row = {"kind": "별도 진단"}
    deltas = {
        "farkas_conflicts.jsonl": [SURVEY._stable_json(expected), SURVEY._stable_json(unrelated)],
        "faults.jsonl": [SURVEY._stable_json(other_file_row)],
    }
    assert SURVEY._false_new_count(
        deltas,
        "farkas_conflicts.jsonl",
        [expected],
    ) == 2


def test_fine_match_requires_mutated_source_location_not_only_same_amount():
    location = {"annex": 1000, "table": 1, "row": 4, "cell": 2}
    candidate = SURVEY.Candidate(
        kind="annex_fine", law_id="1", law_name="시험령", file="x.xml", article="제3조",
        before="50만원", after="200만원",
        meta={"cap": 1_000_000, "baseline": {"row": "가. 위반 50만원"},
              "fine_location": location},
    )
    unrelated = {"law": "1", "art": 3000, "amount": 2_000_000, "cap": 1_000_000,
                 "annex": 1000, "table": 1, "row_pos": 5, "cell": 2}
    mutated = {"law": "1", "art": 3000, "amount": 2_000_000, "cap": 1_000_000,
               "annex": 1000, "table": 1, "row_pos": 4, "cell": 2}
    assert SURVEY._matching_rows(candidate, [unrelated, mutated]) == [mutated]


def test_money_mutation_preserves_source_notation():
    assert SURVEY._money_above_like("50만원", 1_000_000) == "200만원"
    assert SURVEY._money_above_like("1,000,000원", 1_000_000) == "2,000,000원"
    assert SURVEY._money_above_like("50", 1_000_000, table_unit=10_000) == "200"


def test_reference_mutation_uses_nearby_missing_number_and_keeps_branch_shape():
    assert SURVEY._missing_article_label("제40조", {39_000, 40_000}) == "제41조"
    assert SURVEY._missing_article_label("제40조의2", {40_000, 40_002}) == "제41조의2"


def test_reference_mutation_rejects_article_digit_boundary_candidates():
    cases = [
        ("제9조", {9_000}),
        ("제9조의2", {9_000, 9_002}),
        ("제67조", {99_000}),
        ("제67조의2", {99_000, 99_002}),
    ]
    for token, article_codes in cases:
        try:
            SURVEY._missing_article_label(token, article_codes)
        except ValueError as exc:
            assert str(exc) == "missing-reference-number"
        else:
            raise AssertionError(f"자릿수 경계 후보를 허용함: {token}")


def test_rate_mutation_preserves_source_notation():
    cases = {
        "100분의 25": "100분의 999999",
        "1천분의 7": "1천분의 999999",
        "1,000분의 7": "1,000분의 999999",
        "25퍼센트": "999999퍼센트",
    }
    for before, expected in cases.items():
        assert SURVEY._rate_outside_like(before, upper=True) == expected


def _fine_law(annex_text):
    return {
        "id": "1", "name": "시험령", "kind": "대통령령", "articles": [],
        "annexes": [{"kind": 1, "code": 1000, "title": "과태료 기준", "text": annex_text}],
    }


def test_fine_location_mutation_changes_annex_not_same_amount_in_revision_reason():
    table = "┌──┬──┐\n│ 위반 │ 50만원 │\n└──┴──┘"
    raw = (f"<법령><제개정이유>50만원</제개정이유><별표><별표단위>"
           f"<별표내용><![CDATA[{table}]]></별표내용></별표단위></별표></법령>")
    [location] = SURVEY._fine_source_locations(_fine_law(table), raw)
    changed = SURVEY._replace_at_location(raw, location, "200만원")
    assert "<제개정이유>50만원</제개정이유>" in changed
    assert "│ 위반 │ 200만원 │" in changed
    assert changed.count("200만원") == 1


def test_fine_delta_ignores_display_row_changes_for_unchanged_sibling_amounts():
    original = "┌──┬──┬──┬──┐\n│ 위반 │ 10만원 │ 20만원 │ 30만원 │\n└──┴──┴──┴──┘"
    mutant = original.replace("20만원", "200만원")
    baseline_law, mutant_law = _fine_law(original), _fine_law(mutant)
    baseline_row = SURVEY.kfine.row_text(original, original.index("10만원"))[:150]
    mutant_row = SURVEY.kfine.row_text(mutant, mutant.index("10만원"))[:150]
    common = {"law": "1", "art": 3000, "cap": 1_000_000, "src": "annex-cited"}
    baseline_rows = [{**common, "amount": amount, "row": baseline_row}
                     for amount in (100_000, 200_000, 300_000)]
    mutant_rows = [{**common, "amount": amount, "row": mutant_row}
                   for amount in (100_000, 2_000_000, 300_000)]
    baseline = SURVEY.collections.Counter(SURVEY._fine_fingerprint_rows(baseline_rows, [baseline_law]))
    changed = SURVEY.collections.Counter(SURVEY._fine_fingerprint_rows(mutant_rows, [mutant_law]))
    delta = SURVEY._row_delta(baseline, changed)
    expected = [row for row in map(SURVEY.json.loads, delta) if row["amount"] == 2_000_000]
    assert len(delta) == 1
    assert SURVEY._false_new_count({"fines.jsonl": delta}, "fines.jsonl", expected) == 0


def _tax_rows(first, last):
    table = f"""세율표
┌────────┬────────────────────────┐
│과세표준│세율│
├────────┼────────────────────────┤
│1천만원 이하│과세표준의 100분의 {first}│
├────────┼────────────────────────┤
│1천만원 초과│50만원 + (1천만원을 초과하는 금액의 100분의 {last})│
└────────┴────────────────────────┘"""
    law = {"id": "1", "name": "시험법", "articles": [
        {"code": 1000, "text": "제1조", "paras": [{"no": 1, "text": table, "items": []}]}
    ]}
    [scanned] = SURVEY.ktax.scan([law])
    assert not scanned["failed"]
    return scanned["rows"]


def test_progressive_flip_requires_strict_reversal_of_original_direction():
    decreasing = _tax_rows(20, 10)
    increasing = _tax_rows(10, 20)
    large_last = _tax_rows(10, 999999)
    assert SURVEY._progressive_flip_valid(decreasing, large_last, 1)
    assert not SURVEY._progressive_flip_valid(increasing, large_last, 1)


def test_all_mutation_kinds_share_ordered_stage_classification():
    cases = [
        ("delegation_cap", {"extract": []}, {"extract": []}, 0, 0, "기준선 미추출"),
        ("annex_fine", {"extract": ["fine"], "pair": ["fine"]}, {"extract": [], "pair": []}, 0, 0, "추출 실패"),
        ("rewrite_reference_number", {"extract": ["ref"], "pair": ["ref"]}, {"extract": ["ref"], "pair": []}, 0, 0, "짝짓기 실패"),
        ("progressive_table", {"extract": ["table"], "pair": ["table"]}, {"extract": ["table"], "pair": ["table"]}, 0, 0, "검사 규칙 부재"),
        ("reversed_dates", {"extract": ["deadline"], "pair": ["deadline"]}, {"extract": ["deadline"], "pair": ["deadline"]}, 1, 0, "다른 진단으로 탐지"),
        ("delete_referenced_article", {"extract": ["range"], "pair": ["range"]}, {"extract": ["range"], "pair": ["range"]}, 0, 0, "검사 규칙 부재"),
    ]
    for kind, baseline, mutant, delta, expected, reason in cases:
        actual, evidence = SURVEY.classify_stage_comparison(
            kind=kind,
            baseline=baseline,
            mutant=mutant,
            fault_delta_count=delta,
            expected_fault_delta_count=expected,
            subtype="범위 인용 내부 조문 삭제" if kind == "delete_referenced_article" else "",
        )
        assert actual == reason
        assert evidence["baseline"] == baseline
        assert evidence["mutant"] == mutant
        if kind == "delete_referenced_article":
            assert evidence["subtype"] == "범위 인용 내부 조문 삭제"


def test_009264_range_identity_survives_deleting_internal_article():
    snapshot_body = os.environ.get("KLAW_SNAPSHOT_BODY")
    if not snapshot_body:
        print("건너뜀: KLAW_SNAPSHOT_BODY가 없어 실데이터 범위 인용 시험을 생략합니다.")
        return
    source = Path(snapshot_body) / "292107.xml"
    if not source.exists():
        print(f"건너뜀: {source.name}이 없어 실데이터 범위 인용 시험을 생략합니다.")
        return
    raw = source.read_text(encoding="utf-8")
    changed, _ = SURVEY.delete_article(raw, 43)
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        original = tmp_path / "original.xml"
        mutant = tmp_path / "mutant.xml"
        original.write_text(raw, encoding="utf-8")
        mutant.write_text(changed, encoding="utf-8")
        identity = {
            "src": "009264", "src_art": 55006, "src_para": 0, "src_item": 0,
            "target": "009264", "range": True, "range_start": 30000, "range_end": 44000,
        }
        baseline = SURVEY.reference_stage_snapshot([original], identity)
        mutated = SURVEY.reference_stage_snapshot([mutant], identity)
        assert baseline["extract"] == [identity]
        assert mutated["extract"] == [identity]
        assert baseline["pair"] == [identity]
        assert mutated["pair"] == [identity]


if __name__ == "__main__":
    tests = [value for name, value in sorted(globals().items())
             if name.startswith("test_") and callable(value)]
    for test in tests:
        test()
    print("ok")

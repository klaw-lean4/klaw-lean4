"""개정문 위치 파서와 국세→지방세 개정 영향 회귀 시험 (pytest 없음)."""
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "ksem"))

import klawc
import kamend
import kamend_impact


def main():
    text = (
        '제12조제2호마목 전단 중 "600만원"을 "3천만원"으로 하고, '
        '같은 조 제3호마목 중 "400만원"을 "500만원"으로 한다.'
    )
    parsed = kamend.parse_amendments_detailed(text)
    assert [(x["kind"], x["position"], x.get("old"), x.get("new")) for x in parsed["ops"]] == [
        ("replace", (12000, 0, 2000, 5, "전단"), "600만원", "3천만원"),
        ("replace", (12000, 0, 3000, 5, ""), "400만원", "500만원"),
    ], parsed
    assert parsed["unparsed"] == [], parsed

    inherited = kamend.parse_amendments_detailed(
        '제9조제2항제4호가목 중 "1만원"을 "2만원"으로 하고, '
        '같은 항 제5호나목 후단 중 "3만원"을 "4만원"으로 하며, '
        '같은 호 다목을 삭제한다.'
    )
    assert [x["position"] for x in inherited["ops"]] == [
        (9000, 2, 4000, 1, ""), (9000, 2, 5000, 2, "후단"), (9000, 2, 5000, 3, "")
    ], inherited
    assert [x["kind"] for x in inherited["ops"]] == ["replace", "replace", "delete"]

    reset_lower = kamend.parse_amendments_detailed(
        '제9조제2항제4호가목 중 "1만원"을 "2만원"으로 하고, '
        '같은 조 제3호 중 "3만원"을 "4만원"으로 하며, '
        '같은 항 중 "5만원"을 "6만원"으로 하고, '
        '같은 항 제7호나목 중 "7만원"을 "8만원"으로 하며, '
        '같은 호 중 "9만원"을 "10만원"으로 한다.'
    )
    assert [x["position"] for x in reset_lower["ops"]] == [
        (9000, 2, 4000, 1, ""),
        (9000, 0, 3000, 0, ""),
        (9000, 0, 0, 0, ""),
        (9000, 0, 7000, 2, ""),
        (9000, 0, 7000, 0, ""),
    ], reset_lower

    negative = kamend.parse_amendments_detailed(
        '위 표 중 "10만원"을 "20만원"으로 한다. '
        '제4조 중 "갑"을 "을"로 한다.'
    )
    assert [u["reason"] for u in negative["unparsed"]] == ["missing_location"], negative
    assert kamend.numeric_replacements(negative) == [], negative

    # 목 구분은 가~하 14자만이다. '각목'·'항목'처럼 그 사이 다른 음절이 목 앞에 오면
    # 위치로 읽지 않고(ValueError 없이) unparsed에 남긴다.
    for word in ("각목", "항목"):
        odd = kamend.parse_amendments_detailed(f'제12조제2호{word} 중 "1천만원"을 "2천만원"으로 한다.')
        assert odd["ops"] == [] and len(odd["unparsed"]) == 1, odd
    for k, ch in enumerate(kamend._MOK, 1):
        one = kamend.parse_amendments_detailed(f'제1조제1호{ch}목 중 "1원"을 "2원"으로 한다.')
        assert [x["position"] for x in one["ops"]] == [(1000, 0, 1000, k, "")], one

    sample = os.path.join(ROOT, "tests", "samples", "amend")
    laws = [klawc.parse_law_xml(os.path.join(sample, name)) for name in sorted(os.listdir(sample)) if name.endswith(".xml")]
    items, stats = kamend_impact.scan(laws)
    assert [x["status"] for x in items] == ["follows", "stale", "no_pair"], items
    assert dict(stats["classifications"]) == {"follows": 1, "stale": 1, "no_pair": 1}, stats
    assert items[0]["national_position"] == [12000, 2, 2000, 5, "전단"], items[0]
    assert items[1]["local_value"] == [400000, 1], items[1]
    print("kamend impact ok")


if __name__ == "__main__":
    main()

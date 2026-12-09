import re
from typing import Iterable

_SQUASH_TRANS = str.maketrans("", "", '()[]“”"\'., \t\r\n')
_WS_RX = re.compile(r"\s+")
_PAREN_RX = re.compile(r"\([^()]*\)")
_ACT_TAG_RX = re.compile(r"@\d+\.\d+")
_RREF_RX = re.compile(r"⟦R\d+⟧")
_DIGIT_RX = re.compile(r"\d+")


def squash(s: str) -> str:
    """공백과 특수문자를 제거하여 비교용 문자열을 반환한다."""
    s2 = s.translate(_SQUASH_TRANS)
    return "".join(s2.split()) if any(c.isspace() for c in s2) else s2


MOD_MARKS: dict[str, tuple[str, ...]] = {
    "OBL": ("하여야한다", "야한다", "야본다", "해야한다"),
    "PROH": ("아니된다", "못한다"),
    "PERM": ("수있다",),
    "NOPOWER": ("수없다",),
}

NEG_MARKS: tuple[str, ...] = (
    "아니한", "않은", "없는", "아닌", "않는", "아니하는", "아니하고", "않고",
)


def fidelity_issues(rec: dict) -> list[str]:
    """추출된 규범 레코드가 원문 조문과 충실한지 검사하고 이슈 코드를 반환한다."""
    issues: set[str] = set()
    sq_text = squash(rec["text"])

    # 모듈리티 검사: mod에 해당하는 종결 어미가 원문에 포함되는지 확인
    marks = MOD_MARKS.get(rec["mod"], ())
    if marks and not any(m in sq_text for m in marks):
        issues.add("modality")
    elif not marks:
        issues.add("modality")

    # 극성 검사: 부정 조건이 있는데 원문에 부정 표지가 없는지 확인
    if any(neg for _, neg in rec["conds"]):
        if not any(nm in sq_text for nm in NEG_MARKS):
            issues.add("polarity")

    # 주체 검사: 주어가 원문에 포함되는지 확인
    subj_raw = rec["subj"]
    if "⟨" in subj_raw:
        subj_raw = subj_raw[:subj_raw.index("⟨")]
    sq_subj = squash(subj_raw)
    if sq_subj and not sq_subj.startswith("?") and "⟦" not in sq_subj:
        # 괄호 속 풀이(예: (이하 "법"이라 한다))는 IR 에 들어가지 않으므로 괄호를 걷어낸 본문과도 견준다
        sq_plain = squash(_PAREN_RX.sub("", rec["text"]))
        if sq_subj not in sq_text and sq_subj not in sq_plain:
            issues.add("subject")

    # 숫자 검사: 구조화 필드에서 추출한 숫자가 원문과 일치하는지 확인
    # 인용 자리표시 ⟦Rn⟧ 의 번호와 다음 각 호의 묶음 표지 @조.항 은 원문의 수치가 아니다
    combined = sq_subj + squash(_ACT_TAG_RX.sub("", rec["act"]))
    for atom, _ in rec["conds"]:
        combined += squash(atom)
    for q in rec["qual"]:
        combined += squash(q)
    if "⟦R" in combined:
        combined = _RREF_RX.sub("", combined)
    field_digits = set(_DIGIT_RX.findall(combined))
    text_digits = set(_DIGIT_RX.findall(sq_text))
    if field_digits - text_digits:
        issues.add("number")

    return sorted(issues)


def ir_fidelity_ok(rec: dict) -> bool:
    """레코드의 충실 여부를 반환한다."""
    return len(fidelity_issues(rec)) == 0


def fidelity_rate(recs: Iterable[dict]) -> float:
    """전체 레코드 중 충실한 레코드의 비율을 반환한다."""
    recs = list(recs)
    if not recs:
        return 1.0
    return sum(1 for r in recs if ir_fidelity_ok(r)) / len(recs)


if __name__ == "__main__":
    # 충실한 PROH 레코드 테스트
    ok_rec = {
        "mod": "PROH", "subj": "시장", "act": "회의록|공개",
        "conds": [], "excs": [], "qual": [],
        "text": "시장은 회의록을 공개하여서는 아니 된다",
    }
    assert ir_fidelity_ok(ok_rec), "충실한 PROH 레코드가 ok여야 한다"

    # mod를 OBL로 바꾸면 modality 이슈가 발생해야 한다
    bad_mod = dict(ok_rec, mod="OBL")
    assert "modality" in fidelity_issues(bad_mod), "OBL mod 시 modality 이슈 발생"

    # 부정 조건이 있는 OBL 레코드 테스트
    neg_rec = {
        "mod": "OBL", "subj": "청구인", "act": "신청|제출",
        "conds": [["청구인이요청하지", True]], "excs": [], "qual": [],
        "text": "청구인이 요청하지 아니한 경우에는 하여야 한다",
    }
    assert ir_fidelity_ok(neg_rec), "부정 조건 포함 OBL 레코드가 ok여야 한다"

    # 원문에 부정 표지가 없으면 polarity 이슈가 발생해야 한다
    no_neg = dict(neg_rec, text="청구인이 요청한 경우에는 하여야 한다")
    assert "polarity" in fidelity_issues(no_neg), "부정 표지 없으면 polarity 이슈"

    # 숫자 불일치 테스트: act에 30일이지만 원문은 20일
    num_rec = {
        "mod": "OBL", "subj": "관청", "act": "30일|통보",
        "conds": [], "excs": [], "qual": [],
        "text": "관청은 20일 이내에 통보하여야 한다",
    }
    assert "number" in fidelity_issues(num_rec), "숫자 불일치 시 number 이슈"

    # fidelity_rate 테스트: ok 1개, bad 1개 -> 0.5
    assert fidelity_rate([ok_rec, bad_mod]) == 0.5, "fidelity_rate가 0.5여야 한다"

    print("ok")

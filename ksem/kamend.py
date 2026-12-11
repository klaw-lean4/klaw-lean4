import re
from fractions import Fraction


def artnum(n: str, branch: str | None) -> int:
    """법 번호와 부 번호를 받아 조 번호를 반환한다."""
    return int(n) * 1000 + int(branch or 0)


_MOK = "가나다라마바사아자차카타파하"
_PART = r"(?:전단|후단|본문|단서)"
_MOK_LOC = rf"[{_MOK}]목"
_ABS_LOC = rf"제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?(?:\s*{_MOK_LOC})?"
_REL_LOC = (
    rf"같은\s*조(?:\s*같은\s*항)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?(?:\s*{_MOK_LOC})?|"
    rf"같은\s*항(?:\s*제\d+호(?:의\d+)?)?(?:\s*{_MOK_LOC})?|"
    rf"같은\s*호(?:\s*{_MOK_LOC})?"
)
_LOC = rf"(?P<loc>{_ABS_LOC}|{_REL_LOC})(?:\s*(?P<part>{_PART}))?"
_OP = re.compile(
    _LOC + r"\s*(?:중\s*)?(?:"
    r'["“](?P<old>[^"”]+)["”](?:을|를)\s*["“](?P<new>[^"”]+)["”](?:으로|로)\s*(?P<replace_end>하고|하며|한다)|'
    r"(?:을|를)\s*(?P<delete>삭제)(?:하고|하며|한다)|"
    r"(?:을|를)\s*다음과\s*같이\s*(?P<insert>신설)(?:하고|하며|한다)"
    r")"
)
_QUOTED_REPLACE = re.compile(
    r'["“](?P<old>[^"”]+)["”](?:을|를)\s*["“](?P<new>[^"”]+)["”](?:으로|로)\s*(?:하고|하며|한다)'
)


def _location(loc: str, part: str, previous: tuple | None) -> tuple | None:
    """절대·상대 위치를 (조, 항, 호, 목, 문장부분)으로 만든다."""
    if loc.startswith("제"):
        m = re.match(r"제(\d+)조(?:의(\d+))?", loc)
        if not m:
            return None
        art, para, item, mok = artnum(m.group(1), m.group(2)), 0, 0, 0
    elif previous:
        prev_art, prev_para, prev_item, _, _ = previous
        if re.match(r"같은\s*조", loc):
            art, para, item, mok = prev_art, 0, 0, 0
            if re.search(r"같은\s*항", loc):
                para = prev_para
        elif re.match(r"같은\s*항", loc):
            art, para, item, mok = prev_art, prev_para, 0, 0
        elif re.match(r"같은\s*호", loc):
            art, para, item, mok = prev_art, prev_para, prev_item, 0
        else:
            return None
    else:
        return None
    p = re.search(r"제(\d+)항", loc)
    i = re.search(r"제(\d+)호(?:의(\d+))?", loc)
    mk = re.search(rf"([{_MOK}])목", loc)
    if p:
        para = int(p.group(1))
        item = mok = 0
    if i:
        item = artnum(i.group(1), i.group(2))
        mok = 0
    if mk:
        mok = _MOK.index(mk.group(1)) + 1
    return art, para, item, mok, part or ""


def parse_amendments_detailed(text: str) -> dict:
    """위치 보존 개정 지시와 못 읽은 지시를 반환한다.

    위치는 ``(조, 항, 호, 목, 전단/후단/본문/단서)``이다. 상대 위치는 바로 앞에서
    읽은 지시만 이어받으며, 위치를 정할 수 없는 지시는 버리지 않고 ``unparsed``에 둔다.
    """
    ops, unparsed, spans = [], [], []
    previous = None
    for m in _OP.finditer(text):
        position = _location(m.group("loc"), m.group("part") or "", previous)
        if position is None:
            unparsed.append({"reason": "missing_context", "text": m.group(0), "start": m.start()})
            continue
        previous = position
        row = {"position": position, "text": m.group(0), "start": m.start()}
        if m.group("old") is not None:
            row.update(kind="replace", old=m.group("old"), new=m.group("new"))
        elif m.group("delete"):
            row.update(kind="delete")
        else:
            row.update(kind="insert")
        ops.append(row)
        spans.append(m.span())
    for m in _QUOTED_REPLACE.finditer(text):
        if not any(a <= m.start() and m.end() <= b for a, b in spans):
            prefix = text[max(0, text.rfind(".", 0, m.start()) + 1):m.start()]
            reason = "unsupported_location_syntax" if re.search(r"제\d+조|같은\s*(?:조|항|호)", prefix) else "missing_location"
            unparsed.append({"reason": reason, "text": m.group(0), "start": m.start()})
    ops.sort(key=lambda x: x["start"])
    unparsed.sort(key=lambda x: x["start"])
    return {"ops": ops, "unparsed": unparsed}


def _number(text: str):
    """문자열 전체가 나타내는 금액·비율 하나. 아니면 None."""
    import ktax
    s = text.strip()
    m = ktax.MONEY.fullmatch(s)
    if m:
        try:
            return "won", Fraction(ktax.krw(m.group(1)))
        except ValueError:
            return None
    m = ktax.RATE.fullmatch(s)
    if m:
        v = ktax.rate(m)
        return ("rate", Fraction(*v)) if v else None
    return None


def numeric_replacements(parsed) -> list[dict]:
    """양쪽에 숫자가 있는 치환을 반환하고, 단일 값이면 값 IR도 붙인다."""
    detail = parse_amendments_detailed(parsed) if isinstance(parsed, str) else parsed
    out = []
    for op in detail["ops"]:
        if op["kind"] != "replace":
            continue
        old, new = _number(op["old"]), _number(op["new"])
        if old and new and old[0] == new[0]:
            out.append({**op, "unit": old[0], "old_value": old[1], "new_value": new[1]})
        elif re.search(r"\d", op["old"]) and re.search(r"\d", op["new"]):
            out.append({**op, "unit": None, "old_value": None, "new_value": None,
                        "numeric_reason": "numeric_value_not_scalar"})
    return out


def parse_amendments(text: str) -> list[tuple]:
    """법률 개정 지시문을 파싱하여 기존 튜플 목록을 반환한다."""
    ops: list[tuple[int, tuple]] = []
    pat_replace = re.compile(
        r'제(\d+)조(?:의(\d+))?(?:제(\d+)항)?\s*중\s*'
        r'["\u201c]([^"\u201d]+)["\u201d](을|를)\s*'
        r'["\u201c]([^"\u201d]+)["\u201d](으로|로)\s*한다'
    )
    for m in pat_replace.finditer(text):
        art = artnum(m.group(1), m.group(2))
        para = int(m.group(3)) if m.group(3) else 0
        ops.append((m.start(), ('replace', art, para, m.group(4), m.group(6))))
    pat_delete = re.compile(r'제(\d+)조(?:의(\d+))?(?:제(\d+)항)?\s*(을|를)\s*삭제한다')
    for m in pat_delete.finditer(text):
        art = artnum(m.group(1), m.group(2))
        para = int(m.group(3)) if m.group(3) else 0
        ops.append((m.start(), ('delete', art, para)))
    pat_insert = re.compile(r'제(\d+)조(?:의(\d+))?제(\d+)항을\s*다음과\s*같이\s*신설한다\.\s*(.*)')
    for m in pat_insert.finditer(text):
        art = artnum(m.group(1), m.group(2))
        para = int(m.group(3))
        ops.append((m.start(), ('insert', art, para, m.group(4).strip())))
    return [op for _, op in sorted(ops, key=lambda x: x[0])]


def apply_amendments(law: dict, ops: list) -> dict:
    """개정 지시를 법률에 적용하고 새로운 사본을 반환한다."""
    result = dict(law)
    for op in ops:
        kind = op[0]
        if kind == 'replace':
            _, art, para, old_text, new_text = op
            key = (art, para)
            if key not in result:
                raise KeyError(key)
            current = result[key]
            if old_text not in current:
                raise ValueError(f"'{old_text}' not found in text for {key}")
            result[key] = current.replace(old_text, new_text)
        elif kind == 'delete':
            _, art, para = op
            key = (art, para)
            if key not in result:
                raise KeyError(key)
            del result[key]
            if para == 0:
                # 조 전체 삭제 시 해당 조의 모든 항도 제거
                keys_to_remove = [k for k in result if k[0] == art]
                for k in keys_to_remove:
                    del result[k]
        elif kind == 'insert':
            _, art, para, new_text = op
            key = (art, para)
            if key in result:
                raise ValueError(f"Key {key} already exists")
            result[key] = new_text
    return result


def verify_consolidated(old: dict, ops: list, new: dict) -> list[tuple]:
    """개정 적용 결과와 통합 법률을 비교하여 차이를 반환한다."""
    result = apply_amendments(old, ops)
    diffs: list[tuple] = []
    all_keys = set(result.keys()) | set(new.keys())
    for key in all_keys:
        text_result = result.get(key)
        text_new = new.get(key)
        # 공백 제거 후 비교
        norm_result = re.sub(r'\s+', '', text_result) if text_result is not None else None
        norm_new = re.sub(r'\s+', '', text_new) if text_new is not None else None
        if norm_result != norm_new:
            diffs.append((key, norm_result, norm_new))
    return sorted(diffs)


if __name__ == "__main__":
    # 테스트 (i): 파싱 테스트
    amend_text = (
        '제5조 중 "재판"을 "법원"으로 한다.\n'
        '제7조를 삭제한다.\n'
        '제5조제2항을 다음과 같이 신설한다. 법원은 공개한다.'
    )
    parsed = parse_amendments(amend_text)
    assert ('replace', 5000, 0, '재판', '법원') in parsed
    assert ('delete', 7000, 0) in parsed
    assert ('insert', 5000, 2, '법원은 공개한다.') in parsed

    # 테스트 (ii): 적용 테스트 및 원본 불변성 확인
    original_law = {
        (5000, 0): '재판은 공개한다.',
        (5000, 1): '제1항 내용',
        (7000, 0): '제7조 내용',
    }
    law_copy = dict(original_law)
    result = apply_amendments(original_law, parsed)
    assert original_law == law_copy, "입력이 변경되면 안 됨"
    assert result[(5000, 0)] == '법원은 공개한다.'
    assert (7000, 0) not in result
    assert result[(5000, 2)] == '법원은 공개한다.'

    # 테스트 (iii): verify_consolidated 테스트
    consolidated = dict(result)
    assert verify_consolidated(original_law, parsed, consolidated) == []
    # 다른 법률과 비교
    wrong_consolidated = dict(consolidated)
    wrong_consolidated[(5000, 0)] = '틀린 내용'
    diffs = verify_consolidated(original_law, parsed, wrong_consolidated)
    assert len(diffs) == 1

    # 테스트 (iv): KeyError 발생 테스트
    try:
        apply_amendments({(9999, 0): '내용'}, [('replace', 1000, 0, 'A', 'B')])
        assert False, "KeyError가 발생해야 함"
    except KeyError:
        pass

    print("ok")

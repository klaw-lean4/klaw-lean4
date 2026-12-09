import re


def artnum(n: str, branch: str | None) -> int:
    """법 번호와 부 번호를 받아 조 번호를 반환한다."""
    return int(n) * 1000 + int(branch or 0)


def parse_amendments(text: str) -> list[tuple]:
    """법률 개정 지시문을 파싱하여 튜플 목록을 반환한다."""
    ops: list[tuple[int, tuple]] = []
    # 치환: 제N조(의M)?(제K항)? 중 "A"(을|를) "B"(으로|로) 한다
    pat_replace = re.compile(
        r'제(\d+)조(?:의(\d+))?(?:제(\d+)항)?\s*중\s*'
        r'["\u201c]([^"\u201d]+)["\u201d](을|를)\s*'
        r'["\u201c]([^"\u201d]+)["\u201d](으로|로)\s*한다'
    )
    for m in pat_replace.finditer(text):
        art = artnum(m.group(1), m.group(2))
        para = int(m.group(3)) if m.group(3) else 0
        ops.append((m.start(), ('replace', art, para, m.group(4), m.group(6))))
    # 삭제: 제N조(의M)?(제K항)?(을|를) 삭제한다
    pat_delete = re.compile(
        r'제(\d+)조(?:의(\d+))?(?:제(\d+)항)?\s*(을|를)\s*삭제한다'
    )
    for m in pat_delete.finditer(text):
        art = artnum(m.group(1), m.group(2))
        para = int(m.group(3)) if m.group(3) else 0
        ops.append((m.start(), ('delete', art, para)))
    # 삽입: 제N조(의M)?제K항을 다음과 같이 신설한다.
    pat_insert = re.compile(
        r'제(\d+)조(?:의(\d+))?제(\d+)항을\s*다음과\s*같이\s*신설한다\.\s*(.*)'
    )
    for m in pat_insert.finditer(text):
        art = artnum(m.group(1), m.group(2))
        para = int(m.group(3))
        new_text = m.group(4).strip()
        ops.append((m.start(), ('insert', art, para, new_text)))
    # 본문에 나온 순서대로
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

#!/usr/bin/env python3
"""표기 바로잡기 규칙 표 (#273). 문장층이 **읽지 못한 문장에만** 적용해 한 번 더 읽는다.

규칙은 ksem/norm_rules.json 의 데이터이고 두 가지다. 둘 다 출처(src)를 남긴다.
  rules: find(찾을 글) → to(바꿀 글). 띄어쓰기와 마침표·따옴표만 바로잡는다.
  nouns: 명사로도 읽을 어절('역할', '상호'). 원래 품사('-할' 관형형, 부사)는 그대로 두고 명사를 더한다. 읽기가 갈리면 모두 남는다.
규칙을 제안하는 일은 사람이나 LLM 이 할 수 있지만(scripts/propose_norm_rules.py), 빌드는 이 표만 읽는다. 런타임에 LLM 없음.

뜻을 바꾸지 못하게 하는 조건(why_not): 띄어쓰기·마침표·따옴표를 빼고 전각·반각을 맞춘 글자열이 앞뒤가 같아야 한다.
낱말을 바꾸는 규칙('없다'→'있다'), 숫자·괄호·쉼표를 건드리는 규칙은 여기서 떨어진다.
"""
import json, os, re, unicodedata

HERE = os.path.dirname(os.path.abspath(__file__))
PATH = os.path.join(HERE, "norm_rules.json")
_FREE_RX = re.compile(r"[\s.\"']")  # 있고 없고가 낱말을 바꾸지 않는 것. 쉼표·가운뎃점·괄호는 나열과 범위를 정하므로 넣지 않는다
_HAN_RX = re.compile(r"[가-힣]")


def fold(s):
    return _FREE_RX.sub("", unicodedata.normalize("NFKC", s))


def why_not(find, to):
    """규칙을 받을 수 없는 까닭. 받을 수 있으면 None."""
    if not isinstance(find, str) or not isinstance(to, str) or not find or find == to:
        return "빈 규칙이거나 앞뒤가 같음"
    if len(find) > 40 or "\n" in find + to or "⟦" in find + to:
        return "너무 길거나 줄바꿈·자리표시가 있음"
    if fold(find) != fold(to):
        return "글자가 바뀜"
    if re.search(r"\d", unicodedata.normalize("NFKC", find)):
        return "숫자를 건드림"        # '1. 5' 와 '1.5', '10 000' 과 '10000'
    if len(find) == 1:
        # 글자 하나 규칙은 전각·호환 글자를 보통 글자로 바꾸는 것만. 마침표는 뒤를 띄워야 문장이 나뉜다: '없다．다만' → '없다. 다만'
        plain = unicodedata.normalize("NFKC", find)
        return None if to == (". " if plain == "." else plain) else "글자 하나 규칙은 전각·호환 글자만(마침표는 '. ')"
    if len(_HAN_RX.findall(find)) < 2 or find != find.strip() or to != to.strip():
        return "한글 두 자 이상이고 앞뒤 공백이 없어야 함"  # ' .' → '' 같은 규칙은 문장을 이어 붙인다
    if len(_CUT_VERB_RX.findall(to)) > len(_CUT_VERB_RX.findall(find)):
        return "동사나 접미사를 쪼갬"
    return None


# '정정 하며', '투자자 들을', '신고 하여야': 어간·어근에서 하다·되다·들을 떼면 술어가 '하다' 로 바뀐다. '하여야 한다' 의 '한' 은 보조용언이라 띄는 것이 맞다
_CUT_VERB_RX = re.compile(r"(?<=[가-힣])(?<![야지게도면고록]) (?:하|한|할|함|해|했|되|된|될|됨|돼|들[은을의이에])")
# 이미 조사가 붙은 어절('기관에서의' 의 '기관에서'). 명사로 읽으면 조사의 뜻이 사라진다
_WITH_JOSA_RX = re.compile(r"(?:에|에게|에서|부터|까지|으로|로서|로써|마다|에도|[아어]서)$")


def why_not_noun(w):
    """명사 목록에 넣을 수 없는 까닭. 넣을 수 있으면 None. 실제로 명사로 쓰이는지는 게이트가 말뭉치로 본다."""
    if not isinstance(w, str) or not re.fullmatch(r"[가-힣]{2,10}", w):
        return "한글 2~10자 어절이 아님"
    if re.search(r"(?:하는|되는|있는|없는|않는|받는|아니한|않은|하여|되어|하면|되면|경우|때)$", w):
        return "활용형이나 조건 꼴"
    if _WITH_JOSA_RX.search(w):
        return "조사가 이미 붙음"
    return None


def load(path=PATH):
    """규칙 목록. 조건을 어긴 규칙이 있으면 빌드를 멈춘다(손으로 고친 표도 같은 조건)."""
    with open(path, encoding="utf-8") as f:
        d = json.load(f)
    rules, nouns = d["rules"], d["nouns"]
    for x in nouns:
        why = why_not_noun(x["noun"])
        if why:
            raise ValueError(f"norm_rules.json 명사 {x['noun']!r}: {why}")
    for r in rules:
        why = why_not(r["find"], r["to"])
        if why:
            raise ValueError(f"norm_rules.json 규칙 {r['find']!r} → {r['to']!r}: {why}")
    if len({r["find"] for r in rules}) != len(rules):
        raise ValueError("norm_rules.json 에 같은 find 가 둘 이상")
    return rules, nouns


class Table:
    def __init__(self, rules, nouns=()):
        self.nouns = frozenset(x["noun"] for x in nouns)
        self.to = {r["find"]: r["to"] for r in rules}
        # 긴 것 먼저. 한글로 끝나는 규칙은 뒤에 한글이 이어지면 쓰지 않는다: '하 여' 가 '하 여러' 를 깨지 않게
        # 글자 하나 규칙은 한글 바로 뒤에서만: '3．5' 의 소수점은 그대로 둔다
        pats = [(r"(?<=[가-힣])" if len(f) == 1 else "") + re.escape(f) + (r"(?![가-힣])" if _HAN_RX.match(f[-1]) else "") for f in sorted(self.to, key=lambda x: (-len(x), x))]
        self.rx = re.compile("|".join(pats)) if pats else None

    def apply(self, s):
        """(바꾼 글, 쓴 규칙의 find 목록). 걸리는 것이 없으면 (s, [])."""
        used = []
        if self.rx is None:
            return s, used

        def sub(m):
            used.append(m.group())
            return self.to[m.group()]
        t = self.rx.sub(sub, s)
        return (" ".join(t.split()), sorted(set(used))) if used else (s, used)


TABLE = Table(*load())

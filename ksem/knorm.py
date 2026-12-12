#!/usr/bin/env python3
"""표기 바로잡기 규칙 표 (#273). 문장층이 **읽지 못한 문장에만** 적용해 한 번 더 읽는다.

규칙은 ksem/norm_rules.json 의 데이터이고 두 가지다. 둘 다 출처(src)를 남긴다.
  rules: find(찾을 글) → to(바꿀 글). 띄어쓰기와 마침표·따옴표만 바로잡는다.
  nouns: 명사로도 읽을 어절('역할', '상호'). 원래 품사('-할' 관형형, 부사)는 그대로 두고 명사를 더한다. 읽기가 갈리면 모두 남는다.
규칙을 제안하는 일은 사람이나 LLM 이 할 수 있지만(scripts/propose_norm_rules.py), 빌드는 이 표만 읽는다. 런타임에 LLM 없음.

뜻을 바꾸지 못하게 하는 조건(why_not): 띄어쓰기·마침표·따옴표를 빼고 전각·반각을 맞춘 글자열이 앞뒤가 같아야 한다.
낱말을 바꾸는 규칙('없다'→'있다'), 숫자·괄호·쉼표를 건드리는 규칙은 여기서 떨어진다.

띄어쓰기를 고치는 규칙은 어문 규범의 어느 조항을 따르는지 코드가 정한다(basis). 설명할 조항이 없거나 조항에 어긋나면 떨어진다.
  맞춤법: 「한글 맞춤법」(문화체육관광부 고시 제2017-12호) 제2항, 제41~50항, 부록 문장 부호. 국립국어원 한국어 어문 규범 누리집
  정비기준: 법제처 「알기 쉬운 법령 정비기준」 제10판 수정·증보판 제2장 7. 어문 규정 '법령문의 띄어쓰기'
'지'·'데'·'바'·'대로'·'만큼'·'뿐'·'간' 처럼 같은 꼴이 의존명사이기도 하고 어미·조사·접미사이기도 한 것은 문맥 없이 가를 수 없어 규칙으로 받지 않는다.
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
    # 마침표는 문장을 나눈다. '…한다 기술료는' 처럼 '다' 와 다음 말 사이에 더하는 것만 받고, 지우는 것은 받지 않는다(부록 문장 부호 1)
    if find.count(".") != to.count(".") and re.sub(r"(?<=다)\.(?= [가-힣])", "", to) != find:
        return "마침표를 지우거나 문장 끝이 아닌 곳에 더함"
    return None if basis(find, to) else "띄어쓰기 규범으로 설명되지 않음"


_JOSA = r"(?:에서|에게|에|으로|로|까지|부터)?(?:을|를|은|는|이|가|의|와|과|도|만)?"
# 띄면 서술어가 바뀌는 자리: '해지 하면'·'투자자 들을'(접미사를 뗌), '경정 청구하여야'(경정청구하다 → 청구하다)
_VERB_RX = re.compile(r"(?:하|한|할|함|해|했|되|된|될|됨|돼|받|시키|시킨|시킬)|들(?:은|을|의|이|에)|[가-힣]{2,}(?:하|해|했|되|돼|됐|한다|된다|할$|될$|된$|받|시키|시킨)")
_ONLY_JOSA_RX = re.compile(r"(?:을|를|은|는|의|에|에서|에게|에는|으로|로|와|과|까지|부터)$")      # 홀로 서는 낱말이 아닌 조사
_ADN_RX = re.compile(r"(?:는|된|할|될|받은|받을|않은|않을|있을|없을|(?<=[가-힣]{2})한)$")            # 관형사형. '권한·제한' 은 빼려고 '한' 앞은 두 자 이상
_DEP_RX = re.compile(r"(?:것|수|때|경우|자)" + _JOSA + r"$")
_LIST_RX = re.compile(r"(?:및|또는|겸|내지|등" + _JOSA + r")$")
_POS_RX = re.compile(r"(?:중|내|외|밖|전후|전|후|이상|이하|미만|이내|이외|이전|이후)(?:에|의|에는|에도|에서|까지|부터)?$")  # '개인전을' 처럼 다른 명사일 수 있는 조사는 뺌
_AMBIG_RX = re.compile(r"(?:안|지|데|바|대로|만큼|뿐|간|시|듯|차|판|별|당|상|하|들|보다|등|것|수|때|경우|자|중|내|외|전|후)" + _JOSA + r"$")  # 의존명사·어미·조사·접미사·약칭이 같은 꼴


def edits(find, to):
    """띄어쓰기가 달라진 곳: ('띔'|'붙임', 왼쪽 어절, 오른쪽 어절)."""
    out, a, b = [], find.split(" "), to.split(" ")
    cuts = lambda ws: {len(fold("".join(ws[:i]))): (ws[i - 1], ws[i]) for i in range(1, len(ws))}
    ca, cb = cuts(a), cuts(b)
    return [("띔", *cb[k]) for k in sorted(cb.keys() - ca.keys())] + [("붙임", *ca[k]) for k in sorted(ca.keys() - cb.keys())]


def _article(kind, x, y):
    """(조항, 말뭉치에서 낱말로 쓰이는지 확인할 말들). 설명할 조항이 없으면 None."""
    if kind == "띔":
        if re.search(r"야$", x) and re.match(r"[하한할함]", y):
            return "맞춤법 제47항", ()                                  # 하여야 한다
        if x.endswith("지") and re.match(r"아니[하한할]|않|못", y):
            return "맞춤법 제47항", ()                                  # 하지 아니하다
        if x in ("아니", "안") and re.match(r"[되된될됨]", y):
            return "정비기준 아니 된다", ()
        if _ADN_RX.search(x) and _DEP_RX.match(y):
            return "맞춤법 제42항", (x,)                                # 할 수, 신청한 자
        if x == "수" and re.match(r"[있없]", y):
            return "맞춤법 제2항", ()
        if _LIST_RX.match(y):
            # '소유자등' 의 '등' 은 약칭일 수 있다. 정비기준이 약칭의 '등' 은 붙여 쓰게 하므로 떼면 정의된 용어가 다른 말이 된다
            return None if y.startswith("등") else ("맞춤법 제45항", (x,))
        if _POS_RX.match(y):
            # '국내', '제외' 는 한 낱말이고 '시행 전후' 는 '시행전 후' 가 아니다. '안' 은 '개정안' 의 案일 수 있어 위에서 뺐다
            return None if len(x) < 2 or x.endswith("전") or x.endswith("이") and y.startswith("외") else ("정비기준 중·내·외·전·후", (x,))
        if _AMBIG_RX.match(y) or _ONLY_JOSA_RX.match(y) or _VERB_RX.match(y):
            return None
        return "맞춤법 제2항", (x, y)                                   # 낱말은 띄어 쓴다
    if len(x) > 1 and _ONLY_JOSA_RX.match(y):
        return "맞춤법 제41항", (x,)
    if x == "아니" and re.match(r"[하한할함]", y):
        return "정비기준 아니하다", ()
    if _DEP_RX.match(y) or _LIST_RX.match(y) or _POS_RX.match(y) or _AMBIG_RX.match(y):
        return None                                                     # 띄어 써야 하는 말을 붙임
    return "맞춤법 제2항 한 낱말", (x + y,)


def _words(find, to):
    return [_article(*e) for e in edits(find, to)]


def basis(find, to):
    """규칙이 따르는 조항들. 하나라도 설명되지 않으면 빈 목록."""
    got = _words(find, to)
    if not all(got):
        return []
    return sorted({g[0] for g in got}) or ["맞춤법 부록 문장 부호"]


def need_words(find, to):
    """말뭉치에서 낱말로 흔히 쓰이는지 게이트가 확인할 말."""
    return sorted({w for g in _words(find, to) if g for w in g[1]})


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
        if len(r["find"]) > 1 and r.get("basis") != basis(r["find"], r["to"]):
            raise ValueError(f"norm_rules.json 규칙 {r['find']!r}: 근거 조항이 코드가 정한 것과 다름")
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

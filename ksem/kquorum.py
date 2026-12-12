"""특칙과 원칙의 결의·보유 비율 요건 대조 (결정적, LLM 없음).

"제N조에도 불구하고 재적위원 3분의 2 이상의 찬성으로 의결한다", "「상법」 제527조의2제1항에도 불구하고 … 의결권 있는
주식의 100분의 80 이상을 보유하는 경우" 처럼 특칙이 원칙 조문을 인용하면서 다른 비율 요건을 두는 경우를 짝짓고,
두 요건을 정수 변수에 대한 선형 부등식으로 읽어 포함 관계를 Lean 커널로 확인한다(`KLawC.Quorum`).

관계 (특칙 S, 원칙 G, 변수 사이의 기본 관계 W 아래에서)
  - same:   G → S 이고 S → G. 두 수치 요건이 같다.
  - wider:  G → S 이고 S ↛ G. 특칙이 원칙보다 넓다 (원칙을 채우면 특칙도 채운다).
  - narrower: S → G 이고 G ↛ S.
  - apart:  어느 쪽도 함의하지 않는다. 증인 둘.
함의는 Fourier–Motzkin 이 찾은 Farkas 승수로, 함의하지 않음은 구체적 배정(증인)으로 커널이 확인한다.
견주는 것은 수치 요건뿐이다. 조문의 다른 요건(사항, 경우, 기간)은 견주지 않는다.

변수 (번호는 Lean 의 x i)
  0 M  재적·총수(구성원 수 또는 의결권 총수)   1 A  출석      2 Y  찬성(결의에 든 수)    3 R  요구·연서한 수
  4 T  발행주식총수   5 V  의결권 있는 주식 총수   6 H  보유 주식   7 HV 보유 주식 가운데 의결권 있는 것
  8 N  발행하는 신주   9 Z  이전하는 자기주식   10 C  동의한 주주   11 S  총주주
W: 0 ≤ Y ≤ A ≤ M, 1 ≤ M, 0 ≤ R ≤ M, A ≤ V ≤ T, 1 ≤ V, 0 ≤ HV ≤ H, HV ≤ V, H - HV ≤ T - V, 0 ≤ N, 0 ≤ Z,
   0 ≤ C ≤ S, 1 ≤ S. (출석은 구성원 수와 의결권 있는 주식 수를 모두 넘지 않는다. 한 짝에서는 둘 중 하나만 쓴다.)

읽지 못하면 버리지 않고 이유별로 센다.
"""
import json
import os
import re
import sys
from collections import Counter
from fractions import Fraction

_here = os.path.dirname(os.path.abspath(__file__))
if _here not in sys.path:
    sys.path.insert(0, _here)
from analysis import fourier_motzkin, farkas_ok  # noqa: E402

NV = 12
M, A, Y, R, T, V, H, HV, N, Z, C, S = range(NV)
VAR_NAMES = ["재적", "출석", "찬성", "요구", "발행주식총수", "의결권주식총수", "보유", "보유의결권주식", "신주", "자기주식", "동의주주", "총주주"]


def _lin(coef, b):
    a = [0] * NV
    for i, c in coef.items():
        a[i] += c
    return (a, b)


# 기본 관계 W (a·x ≤ b)
W = [_lin({Y: -1}, 0), _lin({Y: 1, A: -1}, 0), _lin({A: 1, M: -1}, 0), _lin({M: -1}, -1),
     _lin({R: -1}, 0), _lin({R: 1, M: -1}, 0),
     _lin({A: 1, V: -1}, 0), _lin({V: 1, T: -1}, 0), _lin({V: -1}, -1),
     _lin({HV: -1}, 0), _lin({HV: 1, H: -1}, 0), _lin({HV: 1, V: -1}, 0), _lin({H: 1, HV: -1, T: -1, V: 1}, 0),
     _lin({N: -1}, 0), _lin({Z: -1}, 0), _lin({C: -1}, 0), _lin({C: 1, S: -1}, 0), _lin({S: -1}, -1)]

FRAC = re.compile(r"과반수|(\d[\d,]*)\s*분\s*의\s*(\d+(?:\.\d+)?)")
# 비율 뒤의 비교어. (정규식, 방향) 방향: ge 이상, gt 초과, le 이하, lt 미만
CMPS = [
    (r"\s*이상", "ge"), (r"\s*을\s*초과하지\s*아니하", "le"), (r"\s*를\s*초과하지\s*아니하", "le"),
    (r"\s*을\s*넘지\s*아니하", "le"), (r"\s*을\s*초과", "gt"), (r"\s*를\s*초과", "gt"), (r"\s*초과", "gt"),
    (r"\s*이하", "le"), (r"\s*이내", "le"), (r"\s*의\s*범위", "le"), (r"\s*미만", "lt"), (r"\s*에\s*미달", "lt"),
]
# 구성원 머리말 (재적 M 의 이름). 짝의 두 쪽이 같은 머리말을 써야 M 을 같은 변수로 본다.
HEADS = ["대의원", "위원", "의원", "이사", "조합원", "사원", "회원", "구성원", "주주", "수익자", "사채권자"]
MEMBER = re.compile(r"(재적|총|전체)?\s*(" + "|".join(HEADS) + r")\s*(정수|총수|전원)?\s*(?:의)?\s*$")
VOTE_TOTAL = re.compile(r"(?<!출석한)(?<!출석)\s*의결권\s*의?\s*$")
PRESENT = re.compile(r"출석")
SHARE_V = re.compile(r"의결권\s*있는\s*(?:발행)?\s*주식|의결권\s*없는\s*주식을\s*제외한\s*발행주식|중\s*의결권\s*있는\s*주식")
SHARE_T = re.compile(r"발행주식\s*(?:의\s*)?총수")
ACT_PRESENT = re.compile(r"^\s*(?:의|가|이)?\s*출석|^\s*에\s*해당하는\s*[가-힣]+(?:가|이)\s*출석")
ACT_REQUEST = re.compile(r"^\s*(?:의|에\s*해당하는\s*[가-힣]+의)?\s*(?:요구|연서|청구)")
ACT_VOTE = re.compile(r"^\s*(?:의|에\s*해당하는)?\s*(?:찬성|결의|동의|의결|수로|다수로|로써|으로써|로\s|으로\s)")
ACT_HOLD = re.compile(r"^[^.]{0,30}?(?:보유|소유|가진|가지는|가지고|가질)")
ALL_OF = re.compile(r"(" + "|".join(HEADS) + r")\s*전원\s*의\s*(출석|찬성|동의)")
NEW_SH = re.compile(r"신주\s*(?:및\s*이전하는\s*자기주식)?\s*의\s*총수\s*가\s*[^.]{0,30}$")


UNANIMOUS = re.compile(r"총주주의\s*동의가\s*있거나")


class Unread(Exception):
    pass


def clean(t):
    t = re.sub(r"<[^<>]*>", " ", t)  # <개정 …>
    t = re.sub(r"발행주식\s*총수\s*\(\s*의결권\s*없는\s*주식[^()]*제외[^()]*\)", "의결권 있는 발행주식총수", t)
    return t


def strip_paren(t):
    out, d = [], 0
    for ch in t:
        if ch == "(":
            d += 1
        elif ch == ")":
            d = max(0, d - 1)
        elif d == 0:
            out.append(ch)
    return "".join(out)


def atoms(text):
    """단위 본문 → (갈래 목록, M 머리말 집합). 갈래 = [(계수 dict, b)] 논리곱. 읽지 못하면 Unread(이유)."""
    t = clean(text)
    if re.search(r"\([^()]*(과반수|분\s*의\s*\d)[^()]*\)", t):
        raise Unread("paren")
    t = strip_paren(t)
    fr = list(FRAC.finditer(t))
    if not fr:
        raise Unread("noRatio")
    sents = [s for s in re.split(r"(?<=다)\.\s|(?<=다)\.$", t) if FRAC.search(s)]
    if len(sents) > 1:
        raise Unread("multiSentence")
    # 총주주 동의 갈래는 따로 읽으므로 그 구절만 지운 문장에서 남은 요건의 '또는|거나'를 찾는다 (#237).
    # 구간은 지운 문장 위치로 다시 잡는다. 원래 위치로 자르면 '있거나' 일부가 구간에 걸린다.
    unanimous = UNANIMOUS.search(t) is not None
    t_or = UNANIMOUS.sub(" ", t)
    fr_or = list(FRAC.finditer(t_or))
    span = t_or[max(0, fr_or[0].start() - 20):fr_or[-1].end() + 30] if fr_or else ""
    if re.search(r"또는|거나", span):
        raise Unread("or")
    branches = [[]]
    heads = set()
    if unanimous:
        branches = [[_atom(C, S, 1, 1, "ge")], []]
    conj = branches[-1]
    # 비율 없이 '전원의 출석', '전원의 찬성·동의' (재적 전원)
    for m in ALL_OF.finditer(t):
        conj.append(_atom(A if m.group(2) == "출석" else Y, M, 1, 1, "ge"))
        heads = heads | {m.group(1)}
    prev = 0
    for m in fr:
        left = t[prev:m.start()]
        prev = m.end()
        q = Fraction(1, 2) if m.group(0) == "과반수" else Fraction(m.group(2)) / int(m.group(1).replace(",", ""))
        num, den = q.numerator, q.denominator
        rest = t[m.end():]
        cmp, clen = None, 0
        for rx, c in CMPS:
            mm = re.match(rx, rest)
            if mm:
                cmp, clen = c, mm.end()
                break
        if m.group(0) == "과반수":
            cmp = "gt"
            mm = re.match(r"\s*이상", rest)
            clen = mm.end() if mm else 0
        if cmp is None:
            raise Unread("noCmp")
        right = rest[clen:]
        # 기준(분모 쪽)은 비율 바로 앞 명사구: 앞 요건과 잇는 말(과·와·및·하고 …) 뒤
        lt = re.split(r"(?:과|와|및|하고|하며|이며|이고|고,|,|에서|불구하고)\s", re.sub(r"\s+", " ", left[-60:]) + " ")[-1]
        if PRESENT.search(lt):
            base = A
        elif SHARE_V.search(lt):
            base = V
        elif SHARE_T.search(lt):
            base = T
        elif VOTE_TOTAL.search(lt):
            base, heads = M, heads | {"의결권"}
        else:
            mm = MEMBER.search(lt)
            if not mm:
                raise Unread("base")
            base = M
            heads = heads | {mm.group(2)}
        # 재는 것(분자 쪽)
        if base == A:
            if ACT_PRESENT.match(right):
                raise Unread("act")
            act = Y
        elif base in (T, V):
            if ACT_HOLD.match(right):
                act = HV if base == V else H
            elif NEW_SH.search(left):
                act = N
            elif ACT_VOTE.match(right):
                act = Y
            else:
                raise Unread("act")
        else:
            if ACT_PRESENT.match(right):
                act = A
            elif ACT_REQUEST.match(right):
                act = R
            elif ACT_VOTE.match(right):
                act = Y
            else:
                raise Unread("act")
        if act == N and "자기주식" in left:
            conj.append(_atom({N: 1, Z: 1}, base, num, den, cmp))
        else:
            conj.append(_atom(act, base, num, den, cmp))
    # 출석·찬성이 모두 어떤 요건에 들어갔는지 (비율 없는 요건이 빠지면 대조가 틀린다)
    n_att = len(re.findall(r"출석", t))
    used_att = sum(1 for b in branches for a, _ in b if a[A] != 0)
    if n_att > used_att or len(re.findall(r"찬성|동의", t)) > sum(1 for b in branches for a, _ in b if a[Y] != 0 or a[C] != 0):
        raise Unread("unaccounted")
    return branches, heads


def _atom(act, base, num, den, cmp):
    """act/den cmp num/den·base → a·x ≤ b. act 는 변수 번호 또는 {번호: 계수}."""
    act = act if isinstance(act, dict) else {act: 1}
    lhs = {i: den * c for i, c in act.items()}  # den·act
    if cmp in ("ge", "gt"):  # den·act ≥ num·base  ⇔ num·base − den·act ≤ 0 (gt: ≤ −1)
        coef = {base: num}
        for i, c in lhs.items():
            coef[i] = coef.get(i, 0) - c
        return _lin(coef, 0 if cmp == "ge" else -1)
    coef = dict(lhs)  # den·act − num·base ≤ 0 (lt: ≤ −1)
    coef[base] = coef.get(base, 0) - num
    return _lin(coef, 0 if cmp == "le" else -1)


def neg(c):
    a, b = c
    return ([-x for x in a], -b - 1)


# ---------------------------------------------------------------- 함의와 증인
def _feasible_point(cons):
    """a·x ≤ b (b ∈ {0, −1}) 들을 함께 만족하는 정수 점 또는 None. 유리수 Fourier–Motzkin 으로 역대입하고
    분모를 곱해 정수로 만든다. 제약의 b 가 0 이나 −1 이라 해 집합은 1 이상 배수로 닫혀 있다."""
    n = NV
    rows = [([Fraction(x) for x in a], Fraction(b)) for a, b in cons]
    stages = []
    for v in range(n):
        stages.append(rows)
        pos = [r for r in rows if r[0][v] > 0]
        neg_ = [r for r in rows if r[0][v] < 0]
        rest = [r for r in rows if r[0][v] == 0]
        for ap, bp in pos:
            for an, bn in neg_:
                cp, cn = -an[v], ap[v]
                rest.append(([cp * x + cn * y for x, y in zip(ap, an)], cp * bp + cn * bn))
        rows = rest
    if any(all(x == 0 for x in a) and b < 0 for a, b in rows):
        return None
    x = [Fraction(0)] * n
    for v in reversed(range(n)):
        lo, hi = None, None
        for a, b in stages[v]:
            if a[v] == 0:
                continue
            r = (b - sum(a[j] * x[j] for j in range(v + 1, n))) / a[v]
            if a[v] > 0:
                hi = r if hi is None else min(hi, r)
            else:
                lo = r if lo is None else max(lo, r)
        # 역대입: 구간 안에서 0 에 가장 가까운 값 (작은 증인)
        c = Fraction(0)
        if lo is not None and c < lo:
            c = lo
        if hi is not None and c > hi:
            c = hi
        x[v] = c
    from math import lcm
    # b 가 0 또는 −1 이라 유리수 해에 분모의 최소공배수 k(≥1)를 곱해도 해다 (k·a·x ≤ k·b ≤ b).
    k = lcm(*[q.denominator for q in x])
    xi = [int(q * k) for q in x]
    assert all(sum(c * v for c, v in zip(a, xi)) <= b for a, b in cons)
    return xi


def entail(g, a):
    """W ∧ g → a 의 Farkas 승수 또는 None."""
    cons = W + g + [neg(a)]
    lam = fourier_motzkin(cons, NV)
    if lam is not None:
        assert farkas_ok(cons, lam)
    return lam


def implies(G, S_):
    """G → S 의 인증서 [(S 갈래 번호, [승수…])] (G 갈래마다) 또는 (None, 증인 x: W ∧ G ∧ ¬S)."""
    steps = []
    for g in G:
        found = None
        for j, s in enumerate(S_):
            ks = [entail(g, a) for a in s]
            if all(k is not None for k in ks):
                found = (j, ks)
                break
        if found is None:
            # 증인: g 를 채우고 S 의 모든 갈래에서 부등식 하나씩 어기는 배정
            import itertools
            for pick in itertools.product(*[range(len(s)) for s in S_]):
                x = _feasible_point(W + g + [neg(s[i]) for s, i in zip(S_, pick)])
                if x is not None:
                    return None, x
            return None, None  # 갈래를 나눠야 함의된다: 보류
        steps.append(found)
    return steps, None


def holds(x, c):
    return all(sum(p * q for p, q in zip(a, x)) <= b for a, b in c)


def relation(G, S_):
    """→ (관계, 인증서·증인 dict) 또는 (None, 이유)."""
    gs, wg = implies(G, S_)
    sg, ws = implies(S_, G)
    if (gs is None and wg is None) or (sg is None and ws is None):
        return None, "split"
    rel = {(True, True): "same", (True, False): "wider", (False, True): "narrower", (False, False): "apart"}[
        (gs is not None, sg is not None)]
    for x in (wg, ws):
        if x is not None:
            assert holds(x, W)
    if wg is not None:
        assert any(holds(wg, g) for g in G) and not any(holds(wg, s) for s in S_)
    if ws is not None:
        assert any(holds(ws, s) for s in S_) and not any(holds(ws, g) for g in G)
    return rel, {"g_to_s": gs, "s_to_g": sg, "wit_g_not_s": wg, "wit_s_not_g": ws}


# ---------------------------------------------------------------- 짝짓기
BUL = re.compile(r"(?:「([^」]+)」\s*)?(?:제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?|(?<![조의\d\s])\s*제(?P<p2>\d+)항)(?:\s*제(\d+)호)?"
                 r"(?P<tail>[^「」.]{0,30}?)(?:에도|의\s*규정에|규정에도)\s*불구하고")


QVOC = re.compile(r"출석|찬성|의결|결의|동의|요구|연서|발행주식|주식을|보유|소유")


def scan(laws):
    """법령들 → (짝 목록, 이유 집계)."""
    import klawc
    by = {l["name"]: l for l in laws}
    U = {}

    def units(name):
        if name not in U:
            U[name] = list(klawc.units(by[name]))
        return U[name]

    pairs, why = [], Counter()
    for l in laws:
        if l.get("context"):
            continue
        for art, para, item, text in units(l["name"]):
            if "불구하고" not in text or not FRAC.search(text):
                continue
            if not QVOC.search(text):
                why["outOfScope"] += 1  # 세율·금액·면적 비율 등 결의·보유 요건이 아닌 비율
                continue
            ms = list(BUL.finditer(text))
            if len(ms) != 1:
                why["bulCount" if ms else "bulShape"] += 1
                continue
            m = ms[0]
            if re.search(r"부터|까지|각\s*호|및|ㆍ|,", m.group("tail")):
                why["bulRange"] += 1
                continue
            if not m.group(2) and m.group(1):
                why["bulShape"] += 1
                continue
            ln = m.group(1) or l["name"]
            if ln not in by:
                why["noLaw"] += 1
                continue
            # 조 없이 '제N항에도 불구하고' 는 같은 조의 항
            ta = int(m.group(2)) * 1000 + int(m.group(3) or 0) if m.group(2) else art
            tp, ti = int(m.group(4) or m.group("p2") or 0), int(m.group(6) or 0) * 1000
            tgt = [u for u in units(ln) if u[0] == ta and (not tp or u[1] == tp) and (not ti or u[2] == ti)
                   and FRAC.search(u[3])]
            # 항·조 단위는 그 아래 호를 겹쳐 담지 않는다: 가장 큰 단위 하나만
            if not tgt:
                why["targetNoRatio"] += 1
                continue
            if not ti:  # 조·항을 인용하면 그 아래 호가 아니라 조·항 본문의 요건을 본다
                tgt = [u for u in tgt if u[2] == 0] or tgt
            if len(tgt) != 1:
                why["targetMany"] += 1
                continue
            try:
                Sb, hs = atoms(text)
            except Unread as e:
                why["special:" + str(e)] += 1
                continue
            try:
                Gb, hg = atoms(tgt[0][3])
            except Unread as e:
                why["general:" + str(e)] += 1
                continue
            if hs != hg and hs and hg:
                why["headDiffers"] += 1
                continue
            rel, cert = relation(Gb, Sb)
            if rel is None:
                why[cert] += 1
                continue
            pairs.append({"law": l["id"], "law_name": l["name"], "art": art, "para": para, "item": item,
                          "gen_law": by[ln]["id"], "gen_name": ln, "gen_art": tgt[0][0], "gen_para": tgt[0][1],
                          "gen_item": tgt[0][2], "special": Sb, "general": Gb, "relation": rel, **cert,
                          "special_text": re.sub(r"\s+", " ", text)[:300],
                          "general_text": re.sub(r"\s+", " ", tgt[0][3])[:300]})
    return pairs, why


# ---------------------------------------------------------------- Lean
def _lin_lean(c):
    a, b = c
    while a and a[-1] == 0:
        a = a[:-1]
    return "⟨[" + ", ".join(map(str, a)) + f"], {b}⟩"


def _cond(c):
    return "[" + ", ".join(_lin_lean(x) for x in c) + "]"


def _req(r):
    return "[" + ", ".join(_cond(c) for c in r) + "]"


def _steps(st):
    return "[" + ", ".join(f"({j}, [" + ", ".join("[" + ", ".join(map(str, k)) + "]" for k in ks) + "])"
                           for j, ks in st) + "]"


def locstr(a, p, i):
    s = f"제{a // 1000}조" + (f"의{a % 1000}" if a % 1000 else "")
    return s + (f"제{p}항" if p else "") + (f"제{i // 1000}호" if i else "")


def lean_pair(k, p):
    import klawc
    out = [f"/-- [{p['relation']}] {klawc.lean_doc(p['law_name'])} {locstr(p['art'], p['para'], p['item'])} (특칙) ↔ "
           f"{klawc.lean_doc(p['gen_name'])} {locstr(p['gen_art'], p['gen_para'], p['gen_item'])} (원칙) -/",
           f"def s{k} : Req := {_req(p['special'])}", f"def g{k} : Req := {_req(p['general'])}"]
    if p["g_to_s"] is not None:
        out.append(f"/-- 원칙을 채우면 특칙도 채운다. -/\ntheorem p{k}_g_to_s : ∀ x, holds x W → holdsR x g{k} → holdsR x s{k} :=\n"
                   f"  covers_sound W s{k} g{k} {_steps(p['g_to_s'])} (by decide +kernel)")
    if p["s_to_g"] is not None:
        out.append(f"/-- 특칙을 채우면 원칙도 채운다. -/\ntheorem p{k}_s_to_g : ∀ x, holds x W → holdsR x s{k} → holdsR x g{k} :=\n"
                   f"  covers_sound W g{k} s{k} {_steps(p['s_to_g'])} (by decide +kernel)")
    for key, a, b, what in (("wit_g_not_s", "g", "s", "원칙은 채우고 특칙은 채우지 않는"),
                            ("wit_s_not_g", "s", "g", "특칙은 채우고 원칙은 채우지 않는")):
        if p[key] is not None:
            x = "[" + ", ".join(map(str, p[key])) + "]"
            out.append(f"/-- {what} 배정 -/\ntheorem p{k}_{a}_not_{b} : holds (env {x}) W ∧ holdsR (env {x}) {a}{k} ∧ "
                       f"¬ holdsR (env {x}) {b}{k} := by decide +kernel")
    return "\n".join(out) + "\n"


def emit(pairs, out, write_if_changed):
    """KLawC/Quorums.lean 하나: 짝마다 두 요건과 함의 정리·증인 정리."""
    if not pairs:
        return []
    body = ["import KLawC.Core", "",
            "/-! 특칙(…에도 불구하고)과 인용한 원칙의 결의·보유 비율 요건 대조. 생성됨: 손으로 고치지 말 것.",
            "변수: " + ", ".join(f"{i} {n}" for i, n in enumerate(VAR_NAMES)) + " -/",
            "namespace KLawC.Quorums", "open KLawC.Quorum KLawC.Farkas", "",
            "/-- 변수 사이의 기본 관계 -/", "def W : Cond := " + _cond(W), ""]
    for k, p in enumerate(pairs):
        body.append(lean_pair(k, p))
    body.append("end KLawC.Quorums\n")
    write_if_changed(os.path.join(out, "lean", "KLawC", "Quorums.lean"), "\n".join(body))
    return ["KLawC.Quorums"]


def run(laws, out, write_if_changed=None):
    pairs, why = scan(laws)
    with open(os.path.join(out, "quorum.jsonl"), "w", encoding="utf-8") as fo:
        for p in pairs:
            fo.write(json.dumps(p, ensure_ascii=False) + "\n")
    mods = emit(pairs, out, write_if_changed) if write_if_changed else []
    return pairs, why, mods

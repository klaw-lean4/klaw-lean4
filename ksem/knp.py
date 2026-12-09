"""명사구 층: 형태소 단위 명사구 문법.

문장 층(ksem.py)이 주체·대상으로 내놓은 명사구 문자열을 형태소로 나누고(Kiwi, 버전 고정),
작은 문맥자유문법으로 구조를 세운다. 범위가 갈리는 곳("A 및 B의 대표자")은 모든 파스를
읽기로 남긴다. 결과는 핵심 명사(head), 관형절, '의' 수식, 접속 구조를 가진 트리다.

문법 (머리 끝 언어라 수식어가 앞에 온다):
    NP  → N | DET NP | RC NP | NP 의 NP | NP CJ NP
    RC  → VETM | ARGS VETM            (관형절: "건축허가를 받은", "대통령령으로 정하는")
    ARGS→ ARG | ARGS ARG
    ARG → NP CASE | ADV | ARGS CV      (CV: 연결형 용언 "따라", "아니하고". 논항 없는 CV 는 받지 않는다)
단말은 형태소를 묶은 단위다: N(명사 연속), 의, CJ(및·또는·과·나·쉼표), CASE(격조사), VETM(용언+관형형 어미),
ADV(부사, 연결형 용언), DET(관형사). 이진화한 규칙 위에서 CYK로 모든 파스를 센다.

실행 중에 LLM을 쓰지 않는다. Kiwi는 사전·규칙 기반 분석기이고 버전이 같으면 결과가 같다.
"""
import re
from functools import lru_cache

KIWI_VERSION = "0.25.1"
MAX_READINGS = 8

_kiwi = None
def kiwi():
    global _kiwi
    if _kiwi is None:
        import kiwipiepy
        from kiwipiepy import Kiwi
        if kiwipiepy.__version__ != KIWI_VERSION:
            raise RuntimeError(f"kiwipiepy {KIWI_VERSION} 이 필요합니다 (지금 {kiwipiepy.__version__})")
        _kiwi = Kiwi(num_workers=0)
    return _kiwi


NOUN = {"NNG", "NNP", "NNB", "NR", "NP", "SN", "SL", "SH", "XPN", "XSN", "XR", "W_SERIAL"}
CASE = {"JKS", "JKC", "JKO", "JKB", "JKV", "JKQ", "JX"}
VERB = {"VV", "VA", "VX", "VCP", "VCN", "XSV", "XSA", "EP"}
CONJ_WORDS = {"및", "또는", "혹은", "내지"}
REF_RX = re.compile(r"⟦R\d+⟧|다음\s*각\s*(?:호|목)|각\s*(?:호|목)")  # 인용 자리표시와 열거 지시어는 명사 하나


CONTEXT = "에 관한 규정"


def units(text):
    """형태소 → 문법 단말 단위 목록 [(종류, 표기)]. 읽을 수 없는 형태소가 있으면 None."""
    refs = REF_RX.findall(text)
    # 인용 자리표시 ⟦Rn⟧ 은 문맥을 지키도록 라틴 낱말 하나로 바꿔 한 번에 분석하고, 명사 하나로 되돌린다
    tag_of = lambda n: "Qref" + "".join(chr(97 + int(d)) for d in str(n))
    body = REF_RX.sub(lambda m: f" {tag_of(refs.index(m.group(0)))} ", text.strip())
    # 짧은 조각은 문맥이 없어 품사를 잘못 고르므로("그 사실" → 감탄사·부사) 뒤에 문맥을 붙여 분석하고 그 부분은 버린다
    raw = [(t.form, t.tag.split("-")[0]) for t in kiwi().tokenize(body + CONTEXT) if t.start < len(body)]
    toks, k = [], 0
    while k < len(raw):
        form, tag = raw[k]
        if tag == "SL" and form.startswith("Qref"):
            toks.append((refs[int("".join(str(ord(c) - 97) for c in form[4:]))], "NNP")); k += 1; continue
        if form == "그" and tag == "MM" and k + 2 < len(raw) and raw[k + 1][0] == "밖" and raw[k + 2][1] in ("JKG", "JKB"):
            toks.append(("그 밖의", "CJ") if raw[k + 2][1] == "JKG" else ("그 밖에", "MAG")); k += 3; continue
        if tag == "IC" and form in ("자", "것", "곳", "때"):
            tag = "NNB"   # "따른 자" 의 '자' 를 감탄사로 읽는 경우를 바로잡는다
        toks.append((form, tag)); k += 1
    out = []
    for i, (form, tag) in enumerate(toks):
        prev = out[-1] if out else None
        if tag in NOUN:
            if prev and prev[0] == "N":
                out[-1] = ("N", prev[1] + form)    # 복합명사: "건축" "허가" → "건축허가"
            else:
                out.append(("N", form))
        elif form in ("·", "ㆍ") and prev and prev[0] == "N" and i + 1 < len(toks) and toks[i + 1][1] in NOUN:
            out[-1] = ("N", prev[1] + form)
        elif tag == "JKG":
            out.append(("GEN", form))
        elif tag in ("JC", "CJ") or (tag == "MAG" and form in CONJ_WORDS) or (tag == "SP" and form == ","):
            out.append(("CJ", form))
        elif tag in ("XSV", "XSA", "VCP") and prev and prev[0] == "N":
            out[-1] = ("V", prev[1] + form)       # 명사 + 하다/이다: "신고한", "실질적인"
        elif tag == "VX" and prev and prev[0] == "CV":
            out[-1] = ("V", prev[1] + form)       # 보조 용언: "받지 아니하", "하여야 하"
        elif tag in VERB:
            if prev and prev[0] == "V":
                out[-1] = ("V", prev[1] + form)
            else:
                out.append(("V", form))
        elif tag in ("ETM", "EC", "ETN") and prev and prev[0] == "V":
            out[-1] = ({"ETM": "VETM", "EC": "CV", "ETN": "N"}[tag], prev[1])
        elif tag in CASE:
            out.append(("CASE", form))
        elif tag in ("MAG", "MAJ"):
            out.append(("ADV", form))
        elif tag == "MM":
            out.append(("DET", form))
        elif tag[:2] in ("SS", "SP", "SO", "SE", "SF", "SW"):
            continue                               # 괄호·문장부호
        else:
            return None
    if any(u[0] == "V" for u in out):
        return None  # 관형형이나 연결형으로 끝나지 않은 용언: 명사구가 아니다
    return out


# 이진화한 규칙: (왼쪽, 오른쪽) → 결과
BIN = [
    ("DET", "NP", "NP", "det"),
    ("RC", "NP", "NP", "rel"),
    ("G", "NP", "NP", "gen"),       # G = NP 의
    ("NP", "GEN", "G", "g"),
    ("C", "NP", "NP", "conj"),      # C = NP CJ
    ("NP", "CJ", "C", "c"),
    ("ARGS", "VETM", "RC", "rc"),
    ("NP", "CASE", "ARG", "arg"),
    ("ARGS", "ARG", "ARGS", "args"),
    ("ARGS", "CV", "ARG", "advcl"),    # 연결형 절: "⟦R0⟧에 따라", "허가를 받지 아니하고"
]
UNARY = {"N": [("NP", "n")], "VETM": [("RC", "rc0")], "ADV": [("ARG", "adv")], "ARG": [("ARGS", "a1")]}


def _close(cell):
    changed = True
    while changed:
        changed = False
        for sym in list(cell):
            for res, tag in UNARY.get(sym, ()):
                for t in cell[sym]:
                    nt = (tag, t)
                    lst = cell.setdefault(res, [])
                    if nt not in lst and len(lst) < MAX_READINGS:
                        lst.append(nt); changed = True


def parse(us):
    """CYK. 반환: 전체를 덮는 NP 트리 목록(최대 MAX_READINGS)과 잘렸는지 여부."""
    n = len(us)
    if n == 0:
        return [], False
    ch = {}
    for i, (k, s) in enumerate(us):
        cell = {k: [("leaf", s)]}
        _close(cell)
        ch[(i, i + 1)] = cell
    truncated = False
    for span in range(2, n + 1):
        for i in range(0, n - span + 1):
            j = i + span
            cell = {}
            for m in range(i + 1, j):
                L, R = ch[(i, m)], ch[(m, j)]
                for a, b, res, tag in BIN:
                    if a in L and b in R:
                        lst = cell.setdefault(res, [])
                        for x in L[a]:
                            for y in R[b]:
                                if len(lst) >= MAX_READINGS:
                                    truncated = True; break
                                t = (tag, x, y)
                                if t not in lst:
                                    lst.append(t)
            _close(cell)
            ch[(i, j)] = cell
    return ch[(0, n)].get("NP", []), truncated


def to_ir(t):
    """파스 트리 → 명사구 IR {head, conj, gen, rel, det}."""
    tag = t[0]
    if tag == "leaf":
        return t[1]
    if tag == "n":
        return {"head": to_ir(t[1])}
    if tag in ("det", "rel", "gen"):
        mod, np = t[1], t[2]
        ir = dict(to_ir(np))
        key = {"det": "det", "rel": "rel", "gen": "gen"}[tag]
        val = to_ir(mod) if tag != "gen" else to_ir(mod[1])  # G = (g, NP, 의)
        ir[key] = ir.get(key, []) + [val]
        return ir
    if tag == "conj":
        left = to_ir(t[1][1])  # C = (c, NP, CJ)
        op = t[1][2][1]
        right = to_ir(t[2])
        return {"conj": op, "items": [left, right]}
    if tag in ("rc", "rc0"):
        if tag == "rc0":
            return {"verb": to_ir(t[1]), "args": []}
        return {"verb": to_ir(t[2]), "args": to_ir(t[1])}
    if tag in ("args",):
        return to_ir(t[1]) + [to_ir(t[2])]
    if tag == "a1":
        return [to_ir(t[1])]
    if tag == "arg":
        return {"np": to_ir(t[1]), "case": t[2][1]}
    if tag == "advcl":
        return {"adv": to_ir(t[2]), "args": to_ir(t[1])}
    if tag == "adv":
        return {"adv": to_ir(t[1])}
    if tag in ("g", "c"):
        return to_ir(t[1])
    raise ValueError(tag)


def flat(ir):
    """접속 구조를 평평하게: (A, B) 또는 C 와 A, (B 또는 C) 는 같은 IR. 접속어가 섞이면 마지막 접속어를 쓴다
    (한국어 법령의 "A, B 또는 C" 관행). 수식어가 어디에 걸리는지의 차이는 그대로 남는다."""
    if isinstance(ir, list):
        return [flat(x) for x in ir]
    if not isinstance(ir, dict):
        return ir
    ir = {k: flat(v) for k, v in ir.items()}
    if "conj" in ir:
        items, ops = [], []
        for x in ir["items"]:
            if isinstance(x, dict) and "conj" in x and not (set(x) - {"conj", "items"}):
                items.extend(x["items"]); ops.append(x["conj"])
            else:
                items.append(x)
        ops.append(ir["conj"])
        real = [o for o in ops if o != ","]
        ir = {"conj": real[-1] if real else ",", "items": items}
    return ir


def heads(ir):
    """핵심 명사 목록. 접속 구조면 각 항목의 핵심을 모은다."""
    if isinstance(ir, dict) and "conj" in ir:
        return [h for x in ir["items"] for h in heads(x)]
    return [ir["head"]] if isinstance(ir, dict) and "head" in ir else []


@lru_cache(maxsize=200000)
def analyze(text):
    """명사구 문자열 → {'ok', 'readings': [IR], 'heads': [[...]], 'truncated'}"""
    us = units(text)
    if us is None:
        return {"ok": False, "why": "morph", "readings": [], "heads": [], "truncated": False}
    trees, trunc = parse(us)
    if not trees:
        return {"ok": False, "why": "grammar", "readings": [], "heads": [], "truncated": False}
    irs = []
    for t in trees:
        x = flat(to_ir(t))
        if x not in irs:
            irs.append(x)
    return {"ok": True, "readings": irs, "heads": [heads(x) for x in irs], "truncated": trunc}

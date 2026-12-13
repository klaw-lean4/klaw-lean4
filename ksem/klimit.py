"""공소시효 표와 법정형 (결정적, LLM 없음, #210).

1. 공소시효 표: "공소시효는 다음 (각 호의) 기간…" 항의 각 호 "…에 해당하는 범죄에는 N년" / "…에 해당하는 범죄: N년" 을
   묶음(수식 "장기 N년 이상의/미만의" + 형 종류 나열)으로 읽는다. 한 호라도 못 읽으면 그 표는 형식화 실패다.
2. 형의 종류와 상한: "형의 종류는 다음과 같다" 각 호(형법 제41조), "유기는 1개월 이상 30년 이하"(제42조),
   "…정지는 1년 이상 15년 이하"(제44조)를 읽는다. 종류 순서가 커널 어휘(Core/Limitation.lean Kind.rank)와 다르면
   kernelOrderDrift 로 남긴다.
3. 법정형: 법률의 "…에 처한다" 문장(항·호 단위)에서 형의 나열을 읽는다. "제1항의 형에 처한다"는 같은 조 그 항의 법정형이다.
   못 읽은 문장은 사유별로 센다.

판정(겹침, 가장 좁은 호, 표끼리 같은지, 법정형의 기간)은 생성 KLawC/Limitation.lean 의 정리가 한다.
여기의 파이썬 계산은 정리에 넣을 증인과 기대값을 고르는 데만 쓴다.
"""
import json
import os
import re
from collections import Counter

# Core/Limitation.lean Kind 와 같은 이름
KIND_WORD = {"사형": "death", "무기징역": "lifeImp", "무기금고": "lifeConf", "징역": "imp", "금고": "conf",
             "자격상실": "qualLoss", "자격정지": "qualSusp", "벌금": "fine", "구류": "detention", "과료": "petty", "몰수": "confisc"}
KINDS = ["death", "lifeImp", "lifeConf", "imp", "conf", "qualLoss", "qualSusp", "fine", "detention", "petty", "confisc"]
HAS_TERM = {"imp", "conf", "qualSusp", "detention"}
RANK = {"death": 0, "lifeImp": 1, "lifeConf": 2, "imp": 3, "conf": 3, "qualLoss": 4, "qualSusp": 5, "fine": 6,
        "detention": 7, "petty": 8, "confisc": 9}
# 커널 Kind.rank 가 기대는 형법 제41조 각 호의 순서
KERNEL_ORDER = ["사형", "징역", "금고", "자격상실", "자격정지", "벌금", "구류", "과료", "몰수"]

NUM = r"\d[\d,]*"
YR = rf"(?:{NUM}\s*년(?:\s*{NUM}\s*개월)?|{NUM}\s*개월)"


def months(s):
    s = s.replace(",", "").replace(" ", "")
    m = re.fullmatch(r"(?:(\d+)년)?(?:(\d+)개월)?", s)
    if not m or not (m.group(1) or m.group(2)):
        raise ValueError(s)
    return int(m.group(1) or 0) * 12 + int(m.group(2) or 0)


def strip_paren(t):
    prev = None
    while prev != t:
        prev, t = t, re.sub(r"\([^()]*\)", "", t)
    return t


# ---------------------------------------------------------------- 1. 공소시효 표

TABLE_LEAD = re.compile(r"공소시효는\s*다음\s*(?:각\s*호의\s*)?기간")
ROW_RX = re.compile(r"^\s*\d+\.\s*(?P<desc>.+?)\s*에\s*해당하는\s*범죄\s*(?:에는|:)\s*(?P<y>\d+)\s*년\s*$")
BOUND_RX = re.compile(rf"^장기\s*(?P<n>{YR})\s*(?P<op>이상|미만)의\s*(?P<rest>.+)$")
KIND_SPLIT = re.compile(r"\s*(?:또는|이나|및|,|ㆍ|·)\s*")


def parse_kinds(s):
    out = []
    for w in KIND_SPLIT.split(s.strip()):
        w = w.replace(" ", "")
        if w not in KIND_WORD:
            return None
        out.append(KIND_WORD[w])
    return out


def parse_row_desc(desc):
    """'장기 5년 미만의 징역 또는 금고, 장기10년 이상의 자격정지 또는 벌금' → 묶음 목록 [(bound, kinds)].
    쉼표로 나눈 조각이 '장기 …의' 로 시작하면 새 묶음이고, 아니면 앞 묶음의 나열에 붙는다."""
    groups = []
    for seg in re.split(r"\s*,\s*", strip_paren(desc).strip()):
        m = BOUND_RX.match(seg)
        if m:
            ks = parse_kinds(m.group("rest"))
            if ks is None:
                return None
            groups.append([("ge" if m.group("op") == "이상" else "lt", months(m.group("n"))), ks])
        else:
            ks = parse_kinds(seg)
            if ks is None:
                return None
            if groups and groups[-1][0] is not None:
                groups[-1][1] += ks
            else:
                groups.append([None, ks])
    return [(b, ks) for b, ks in groups]


def find_tables(laws):
    """공소시효 표를 찾아 읽는다. 돌려줌: [{law, law_name, art, para, rows: [{groups, years, item}] | None, failed}]"""
    out = []
    for l in laws:
        if l.get("context"):
            continue
        for a in l["articles"]:
            if a.get("deleted"):
                continue
            for p in a["paras"]:
                if p.get("deleted") or not TABLE_LEAD.search(p["text"]) or not p["items"]:
                    continue
                rows, failed = [], []
                for it in p["items"]:
                    m = ROW_RX.match(re.sub(r"<[^>]*>", "", it["text"]))
                    gs = parse_row_desc(m.group("desc")) if m else None
                    if not gs:
                        failed.append(it["text"].strip())
                        continue
                    rows.append({"item": it["no"], "groups": gs, "years": int(m.group("y"))})
                out.append({"law": l["id"], "law_name": l["name"], "art": a["code"], "para": p["no"],
                            "rows": None if failed else rows, "failed": failed})
    return out


# Core/Limitation.lean 과 같은 정의 (증인과 기대값 계산용)

def g_fits(dist, g, k, hi):
    b, ks = g
    if k not in ks:
        return False
    if b is None:
        return True
    if k in HAS_TERM:
        return hi >= b[1] if b[0] == "ge" else hi < b[1]
    return not dist


def row_hit(dist, r, k, hi):
    for g in r["groups"]:
        if g_fits(dist, g, k, hi):
            return g
    return None


def periods(dist, rows, k, hi):
    return [r["years"] for r in rows if row_hit(dist, r, k, hi) is not None]


def table_bound(rows):
    return max([g[0][1] for r in rows for g in r["groups"] if g[0]] + [0])


def incl(dist, M, k, g, h):
    return all((not g_fits(dist, g, k, hi)) or g_fits(dist, h, k, hi) for hi in range(M + 1))


def incl_rel(dist, rows, M):
    """(k, g, h): 같은 종류 k 를 가진 서로 다른 두 묶음 사이의 포함. 커널이 InclRel.sound 로 확인한다."""
    gs = []
    for r in rows:
        for g in r["groups"]:
            if g not in gs:
                gs.append(g)
    rel = []
    for k in KINDS:
        for g in gs:
            for h in gs:
                if g != h and k in g[1] and k in h[1] and incl(dist, M, k, g, h):
                    rel.append((k, g, h))
    return rel


def spec(rel, dist, rows, k, hi):
    ms = [(row_hit(dist, r, k, hi), r["years"]) for r in rows]
    ms = [x for x in ms if x[0] is not None]
    le = lambda g, h: g == h or (k, g, h) in rel
    for g, y in ms:
        if all(le(g, h) for h, _ in ms):
            return y
    return None


def heavier_eq(a, b):
    if RANK[a[0]] != RANK[b[0]]:
        return RANK[a[0]] < RANK[b[0]]
    if a[0] in HAS_TERM:
        return b[1] < a[1] or (a[1] == b[1] and (a[0] == "imp" or b[0] != "imp"))
    return True


def heaviest(ps):
    if not ps:
        return None
    a = ps[0]
    for b in ps[1:]:
        a = a if heavier_eq(a, b) else b
    return a


# ---------------------------------------------------------------- 2. 형의 종류와 상한

LIFE_RX = re.compile(r"유기는\s*(\d+)\s*개월\s*이상\s*(\d+)\s*년\s*이하")
QS_RX = re.compile(r"정지는\s*(\d+)\s*년\s*이상\s*(\d+)\s*년\s*이하")


def penal_frame(laws):
    """형의 종류 순서와 유기징역·자격정지 상한(개월). 못 찾은 값은 None."""
    order = imp_max = qs_max = None
    src = {}
    for l in laws:
        for a in l["articles"]:
            if a.get("deleted"):
                continue
            texts = [a["text"]] + [p["text"] for p in a["paras"]]
            whole = " ".join(texts)
            if order is None and re.search(r"형의\s*종류는\s*다음과\s*같다", whole):
                items = [it["text"] for p in a["paras"] for it in p["items"]]
                order = [re.sub(r"^\s*\d+\.\s*", "", strip_paren(t)).strip() for t in items]
                src["order"] = (l["name"], a["code"])
            m = LIFE_RX.search(whole)
            if imp_max is None and m and "징역" in whole:
                imp_max = int(m.group(2)) * 12
                src["imp_max"] = (l["name"], a["code"])
            m = QS_RX.search(whole)
            if qs_max is None and m and "자격" in whole:
                qs_max = int(m.group(2)) * 12
                src["qs_max"] = (l["name"], a["code"])
    return {"order": order, "imp_max": imp_max, "qs_max": qs_max, "src": src}


# ---------------------------------------------------------------- 3. 법정형

AMT = r"(?:\d[\d,]*\s*(?:조|억|천만|백만|십만|만|천|백)?\s*)+원"
TERM_KIND = r"(?:유기\s*)?(?:징역|금고)(?:\s*(?:이나|또는|ㆍ|·)\s*(?:징역|금고))?"
ATOMS = [
    ("death", re.compile(r"사형")),
    ("lifeAny", re.compile(r"무기\s*(?P<k>징역|금고)?")),
    ("impRange", re.compile(rf"(?P<lo>{YR})\s*이상\s*(?P<hi>{YR})\s*이하의\s*(?P<k>{TERM_KIND})")),
    ("impHi", re.compile(rf"(?P<hi>{YR})\s*이하의\s*(?P<k>{TERM_KIND})")),
    ("impLo", re.compile(rf"(?P<lo>{YR})\s*이상의\s*(?P<k>{TERM_KIND})")),
    ("impBare", re.compile(rf"(?P<k>{TERM_KIND})")),
    ("qsHi", re.compile(rf"(?P<hi>{YR})\s*이하의\s*자격정지")),
    ("qsLo", re.compile(rf"(?P<lo>{YR})\s*이상의\s*자격정지")),
    ("qsBare", re.compile(r"자격정지")),
    ("ql", re.compile(r"자격상실")),
    ("fine", re.compile(rf"(?:(?:{AMT})\s*이상\s*)?(?:{AMT}|(?:(?!자는|사람은|경우에는|때에는)[^,])"
                        r"{1,60}?(?:배|금액|액수|상당액|가액))\s*(?:이하|이상|이내)?\s*(?:의|에\s*상당하는)\s*벌금")),
    ("fineBare", re.compile(r"벌금")),
    ("detention", re.compile(r"구류")),
    ("petty", re.compile(r"과료")),
]
SEP = re.compile(r"\s*(?:,|ㆍ|·|또는|이나|나|와|과|및)\s*")
PEN_END = re.compile(r"(?:의\s*형)?에\s*처(?:한다|하고|하며|할\s*수|하여야|하되)")
# '제1항의 형에 처한다'(PEN_END 가 '의 형'을 먹는다), '제1항과 같은 형', '제1항에 규정하는 형(刑)', '전항의 형'
REF_PEN = re.compile(r"(?<![조의])(?:제(\d+)항|전항)(?:에\s*규정하는\s*형|에\s*규정된\s*형|에서\s*정한\s*형|(?:의\s*형)?과\s*같은\s*형|의\s*형)?$")
NOT_PEN = re.compile(r"과태료|감치|과징금|약식명령")
CORP_PEN = re.compile(r"(?:해당\s*조문|각\s*해당\s*조)의\s*벌금형$")


def _kinds_of(k):
    return [KIND_WORD[w] for w in re.findall(r"징역|금고", k)]


def parse_phrase(ph, frame):
    """법정형 구절 → (형 목록 [(kind, hi)] 두 읽기, 공유 장기가 있었나) 또는 (None, 사유).
    읽기 A: 'N년 이하의 징역이나 금고' 의 장기가 금고에도 걸린다. 읽기 B: 앞 종류에만 걸리고 뒤 종류는 형법의 상한이다.
    두 읽기가 다른 것은 장기 수식 뒤에 종류가 둘 이상 나열될 때뿐이다."""
    ph = strip_paren(ph).strip()
    pos, atoms = 0, []
    while True:
        for name, rx in ATOMS:
            m = rx.match(ph, pos)
            if m:
                break
        else:
            return None, "atom"
        atoms.append((name, m))
        pos = m.end()
        if pos >= len(ph.rstrip()):
            break
        s = SEP.match(ph, pos)
        if not s:
            return None, "atom"
        pos = s.end()
    imp_max, qs_max = frame["imp_max"], frame["qs_max"]
    A, B, shared = [], [], False
    for i, (name, m) in enumerate(atoms):
        if name == "death":
            A.append(("death", 0)); B.append(("death", 0))
        elif name == "lifeAny":
            if m.group("k"):
                ks = _kinds_of(m.group("k"))
            else:  # '무기 또는 5년 이상의 징역이나 금고': 무기는 뒤에 오는 징역·금고의 무기
                nxt = next((mm for nn, mm in atoms[i + 1:] if nn.startswith("imp")), None)
                ks = _kinds_of(nxt.group("k")) if nxt else ["imp"]
            for k in ks:
                lk = "lifeImp" if k == "imp" else "lifeConf"
                A.append((lk, 0)); B.append((lk, 0))
        elif name.startswith("imp"):
            ks = _kinds_of(m.group("k"))
            if name in ("impRange", "impHi"):
                hi = months(m.group("hi"))
            else:
                if imp_max is None:
                    return None, "noImpMax"
                hi = imp_max
            for j, k in enumerate(ks):
                A.append((k, hi))
                if j > 0 and name in ("impRange", "impHi"):
                    shared = True
                    if imp_max is None:
                        return None, "noImpMax"
                    B.append((k, imp_max))
                else:
                    B.append((k, hi))
        elif name.startswith("qs"):
            if name == "qsHi":
                hi = months(m.group("hi"))
            else:
                if qs_max is None:
                    return None, "noQsMax"
                hi = qs_max
            A.append(("qualSusp", hi)); B.append(("qualSusp", hi))
        elif name == "ql":
            A.append(("qualLoss", 0)); B.append(("qualLoss", 0))
        elif name.startswith("fine"):
            A.append(("fine", 0)); B.append(("fine", 0))
        elif name == "detention":
            A.append(("detention", 0)); B.append(("detention", 0))
        elif name == "petty":
            A.append(("petty", 0)); B.append(("petty", 0))
    return (A, B, shared), None


def _phrase_candidates(t):
    """'…자는 3년 이하의 징역 또는 3천만원 이하의 벌금에 처한다' → 법정형 구절 후보(뒤에서부터 늘린 꼬리)."""
    toks = [m.start() for m in re.finditer(r"(?:^|(?<=\s))\S", t)]
    return [t[s:] for s in toks]


def penalty_units(l):
    """(art, para, item, text) — 법정형을 찾을 단위. 항 본문과 호를 따로 본다."""
    for a in l["articles"]:
        if a.get("deleted"):
            continue
        if not a["paras"]:
            yield a["code"], 0, 0, re.sub(r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?\s*", "", a["text"])
        for p in a["paras"]:
            if p.get("deleted"):
                continue
            yield a["code"], p["no"], 0, p["text"]
            for it in p["items"]:
                yield a["code"], p["no"], it["no"], it["text"]


def scan_penalties(laws, frame):
    """법률의 법정형 문장. 돌려줌: (crimes, fails Counter, 실패 예)."""
    crimes, fails, fail_ex = [], Counter(), []
    for l in laws:
        if l.get("context") or l.get("kind") not in ("법률", ""):
            continue
        by_para = {}
        refs = []
        for art, pno, ino, text in penalty_units(l):
            text = re.sub(r"<[^>]*>", "", text or "")
            for m in PEN_END.finditer(text):
                head = text[:m.start()]
                # 문장 경계: 마지막 '다.' 뒤부터
                cut = max(head.rfind("다. "), head.rfind("다."))
                sent = head[cut + 2:] if cut >= 0 else head
                sent = re.sub(r"^\s*(?:[①-⑳]|\d+\.)\s*", "", sent).strip()
                loc = {"law": l["id"], "law_name": l["name"], "art": art, "para": pno, "item": ino}
                if NOT_PEN.search(sent[-40:]):
                    continue
                if CORP_PEN.search(strip_paren(sent)):
                    fails["corporate"] += 1  # 양벌규정: 법인·개인의 벌금형은 행위자 조문을 따른다(따로 세기만 한다)
                    continue
                rm = REF_PEN.search(strip_paren(sent).rstrip())
                if rm:
                    refs.append((loc, int(rm.group(1)) if rm.group(1) else pno - 1, sent))
                    continue
                res = None
                for cand in _phrase_candidates(sent):
                    r, why = parse_phrase(cand, frame)
                    if r:
                        res = (cand, r)
                        break
                if not res:
                    reason = "refOther" if re.search(r"(?:정한|규정된|같은)\s*형$|형과\s*같다", sent) else "atom"
                    fails[reason] += 1
                    if len(fail_ex) < 200:
                        fail_ex.append({**loc, "reason": reason, "text": sent[-120:]})
                    continue
                cand, (A, B, shared) = res
                row = {**loc, "phrase": cand, "pens": A, "pensB": B, "shared_term": shared}
                crimes.append(row)
                by_para.setdefault((art, pno), row)
        for loc, tp, sent in refs:
            src = by_para.get((loc["art"], tp))
            if not src:
                fails["refMissing"] += 1
                if len(fail_ex) < 200:
                    fail_ex.append({**loc, "reason": "refMissing", "text": sent[-120:]})
                continue
            crimes.append({**loc, "phrase": sent[-60:], "pens": src["pens"], "pensB": src["pensB"],
                           "shared_term": src["shared_term"], "ref_para": tp})
    return crimes, fails, fail_ex


# ---------------------------------------------------------------- 4. 공소시효 특례

# '…의 죄에 대한 공소시효의 기간은 「형사소송법」 제249조제1항에도 불구하고 10년으로 한다',
# '이 법에 규정한 죄의 공소시효는 해당 선거일 후 6개월(…)을 경과함으로써 완성한다', '제4조에 따른 법인에 대한 공소시효는 7년이 지나면 완성된다'
OVR_RX = re.compile(r"(?P<tgt>[^.]{0,120}?)(?:에\s*대한|의)\s*공소시효(?:의\s*기간)?(?:은|는)\s*"
                    r"(?P<mid>[^.]{0,80}?)(?P<n>\d+)\s*(?P<u>년|개월)\s*(?:\([^)]*\))?\s*"
                    r"(?:으로\s*한다|로\s*한다|이\s*지나면\s*완성|이\s*지남으로써\s*완성|을\s*경과함으로써\s*완성)")
EXT_RX = re.compile(r"공소시효가\s*(\d+)\s*년\s*연장된다")
ART_LIST = re.compile(r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?")
PARA_LIST = re.compile(r"제(\d+)항")


def _targets(tgt, l, art, pno, crimes_by_law):
    """특례의 대상 죄 → (대상 종류, 법정형 행 목록)."""
    cs = crimes_by_law.get(l["id"], [])
    tgt = strip_paren(tgt)
    if re.search(r"법인|개인에\s*대한", tgt):
        return "corporate", []
    if re.search(r"이\s*법에\s*규정(?:한|된)\s*죄", tgt):
        return "law", cs
    if re.search(r"(?:^|\s)그\s*죄$", tgt):
        return "same", [c for c in cs if c["art"] == art and c["para"] == pno]
    unit = r"제\d+조(?:의\d+)?(?:제\d+항)?|제\d+항"
    m = re.search(rf"((?:{unit})(?:(?:\s*(?:부터|까지|와|과|및|또는|,|ㆍ)\s*)+(?:{unit}))*)\s*(?:까지)?\s*"
                  r"(?:에\s*규정된|에\s*따른|의\s*규정에\s*따른|의)\s*(?:죄|범칙행위)$", tgt)
    if not m:
        return "unknown", []
    seg = m.group(1)
    if "조" not in seg:  # 같은 조의 항
        nos = [int(x) for x in PARA_LIST.findall(seg)]
        if "부터" in tgt and len(nos) == 2:
            nos = list(range(nos[0], nos[1] + 1))
        return "paras", [c for c in cs if c["art"] == art and c["para"] in nos]
    arts = [(int(a) * 1000 + int(b or 0), int(p or 0)) for a, b, p in ART_LIST.findall(seg)]
    if "부터" in seg and len(arts) >= 2:
        lo, hi = arts[0][0], arts[1][0]
        rng = [(c["art"], 0) for c in cs if lo <= c["art"] <= hi]
        arts = rng + arts[2:]
    out = [c for c in cs if any(c["art"] == a and (p == 0 or c["para"] == p) for a, p in arts)]
    return "arts", out


def scan_overrides(laws, crimes, general):
    """공소시효 특례 문장과 대상 죄의 일반 기간(general: 법정형 행 → 기간). 판단 없이 나란히 적는다."""
    by_law = {}
    for c in crimes:
        by_law.setdefault(c["law"], []).append(c)
    out = []
    for l in laws:
        if l.get("context") or l.get("kind") not in ("법률", ""):
            continue
        for art, pno, ino, text in penalty_units(l):
            text = re.sub(r"<[^>]*>", "", text or "")
            for sent in re.split(r"(?<=다)\.\s*", text):
                m = OVR_RX.search(sent)
                e = EXT_RX.search(sent)
                if not m and not e:
                    continue
                if m:
                    mon = int(m.group("n")) * (12 if m.group("u") == "년" else 1)
                    tgt = re.sub(r"^\s*(?:[①-⑳]|\d+\.)\s*", "", m.group("tgt"))
                    tgt = re.sub(r"^.*?(?:처하고|하고|이며|이고),\s*", "", tgt)
                    mid = m.group("mid")
                    base = "선거일" if "선거일" in mid else ("귀국일" if "들어온 날" in mid else "")
                    kind = "period"
                else:
                    mon, tgt, mid, base, kind = int(e.group(1)) * 12, sent[:e.start()], "", "", "extension"
                tk, ts = _targets(tgt, l, art, pno, by_law)
                gens = Counter(general(c) for c in ts)
                out.append({"law": l["id"], "law_name": l["name"], "art": art, "para": pno, "item": ino, "kind": kind,
                            "months": mon, "base": base, "target": tgt.strip()[-80:], "target_kind": tk, "targets": len(ts),
                            "general_R1A": {str(k): v for k, v in sorted(gens.items(), key=lambda kv: (kv[0] is None, kv[0] or 0))},
                            "text": sent.strip()[:200]})
    return out


# ---------------------------------------------------------------- Lean 생성

def lean_bound(b):
    if b is None:
        return ".none"
    return f".{b[0]} {b[1]}"


def lean_group(g):
    return "⟨" + lean_bound(g[0]) + ", [" + ", ".join("." + k for k in g[1]) + "]⟩"


def lean_pen(p):
    return f"⟨.{p[0]}, {p[1]}⟩"


def lean_opt(v):
    return "none" if v is None else f"some {v}"


def table_name(t):
    import klawc
    return f"t_{t['law']}_{t['art']}_{t['para']}"


def emit(tables, frame, crimes, out, write_if_changed):
    import klawc
    good = [t for t in tables if t["rows"]]
    if not good:
        return []
    L = ["import KLawC.Core", "set_option maxRecDepth 100000", "",
         "/-! 공소시효 표와 법정형 (#210). 생성됨: 손으로 고치지 말 것. -/", "namespace KLawC.Limitations",
         "open KLawC.Limitation", ""]
    info = []
    for t in good:
        n = table_name(t)
        rows, M = t["rows"], table_bound(t["rows"])
        L.append(f"/-- {klawc.lean_doc(t['law_name'])} {klawc.artlabel(t['art'])}제{t['para']}항 -/")
        L.append(f"def {n} : Table := [" + ", ".join(
            "⟨[" + ", ".join(lean_group(g) for g in r["groups"]) + f"], {r['years']}⟩" for r in rows) + "]")
        L.append(f"theorem {n}_bounded : {n}.bounded {M} = true := by decide")
        ti = {"name": n, "M": M, "readings": {}}
        for dist in (False, True):
            d = "true" if dist else "false"
            tag = "R2" if dist else "R1"
            rel = incl_rel(dist, rows, M)
            L.append(f"/-- 읽기 {tag}: 종류마다 묶음 포함 관계 (InclRel.sound 로 확인) -/")
            L.append(f"def {n}_L{tag} : InclRel := [" + ", ".join(f"(.{k}, {lean_group(g)}, {lean_group(h)})" for k, g, h in rel) + "]")
            L.append(f"theorem {n}_L{tag}_ok : {n}_L{tag}.all (fun q => decide (q.2.1.bound.lim ≤ {M}) && "
                     f"decide (q.2.2.bound.lim ≤ {M}) && incl {d} {M} q.1 q.2.1 q.2.2) = true := by decide +kernel")
            undef = [(k, hi) for k in KINDS for hi in range(M + 1)
                     if periods(dist, rows, k, hi) and spec(rel, dist, rows, k, hi) is None]
            r = {"undefined": len(undef)}
            if not undef:
                L.append(f"/-- 읽기 {tag}: 맞는 호가 있는 모든 형에서 가장 좁은 호가 정해진다 -/")
                L.append(f"theorem {n}_spec{tag} : ∀ p, specDefined {n}_L{tag} {d} {n} p = true :=\n"
                         f"  specDefined_all {n}_L{tag} {d} {M} {n} {n}_bounded (by decide +kernel)")
            else:
                k, hi = undef[0]
                L.append(f"/-- 읽기 {tag}: 맞는 호가 있는데 가장 좁은 호가 없는 형 -/")
                L.append(f"theorem {n}_nospec{tag} : (periods {d} {n} {lean_pen((k, hi))}).isEmpty = false ∧ "
                         f"spec {n}_L{tag} {d} {n} {lean_pen((k, hi))} = none := by decide")
            unc = [k for k in KINDS if all(not periods(dist, rows, k, hi) for hi in range(M + 1))]
            r["uncovered_kinds"] = unc
            for k in unc:
                L.append(f"/-- 읽기 {tag}: 표가 {k} 를 어느 호에도 두지 않는다 -/")
                L.append(f"theorem {n}_uncov{tag}_{k} : ∀ hi, uncovered {d} {n} ⟨.{k}, hi⟩ = true :=\n"
                         f"  uncovered_kind {d} {M} {n} {n}_bounded .{k} (by decide +kernel)")
            ov = {}
            for k in KINDS:
                # 증인은 0개월보다 '장기 3년'처럼 읽기 쉬운 값을 먼저 고른다(정리의 내용은 같다)
                for hi in sorted(range(M + 1), key=lambda h: (h == 0 or h % 12 != 0, h)):
                    ps = periods(dist, rows, k, hi)
                    if len(ps) > 1 and tuple(ps) not in ov:
                        ov[tuple(ps)] = (k, hi, spec(rel, dist, rows, k, hi))
            r["overlaps"] = [{"periods": list(ps), "witness": [k, hi], "spec": s} for ps, (k, hi, s) in ov.items()]
            for j, (ps, (k, hi, s)) in enumerate(ov.items()):
                L.append(f"/-- 읽기 {tag}: 호가 겹친다. {k} 장기 {hi}개월에 맞는 호의 기간 {list(ps)}, 가장 좁은 호 {s} -/")
                L.append(f"theorem {n}_overlap{tag}_{j} : periods {d} {n} {lean_pen((k, hi))} = [{', '.join(map(str, ps))}] ∧ "
                         f"spec {n}_L{tag} {d} {n} {lean_pen((k, hi))} = {lean_opt(s)} := by decide")
            r["rel"] = rel
            ti["readings"][tag] = r
        info.append((t, ti))
        L.append("")
    # 표끼리: 모든 형에서 같은가
    eqs = []
    for i in range(len(info)):
        for j in range(i + 1, len(info)):
            (ta, ia), (tb, ib) = info[i], info[j]
            M = max(ia["M"], ib["M"])
            e = {"a": [ta["law_name"], ta["art"]], "b": [tb["law_name"], tb["art"]]}
            for dist in (False, True):
                d, tag = ("true" if dist else "false"), ("R2" if dist else "R1")
                ra, rb = ia["readings"][tag]["rel"], ib["readings"][tag]["rel"]
                # 반례는 가장 좁은 호의 기간이 다른 형을 먼저 고르고, 없으면 문자 그대로의 기간 목록이 다른 형
                cands = [(k, hi) for k in KINDS for hi in range(M + 1)]
                cex = next((p for p in cands if spec(ra, dist, ta["rows"], *p) != spec(rb, dist, tb["rows"], *p)), None) or \
                    next((p for p in cands if periods(dist, ta["rows"], *p) != periods(dist, tb["rows"], *p)), None)
                na, nb = ia["name"], ib["name"]
                if cex is None:
                    L.append(f"/-- 읽기 {tag}: {klawc.lean_doc(ta['law_name'])} {klawc.artlabel(ta['art'])} 와 "
                             f"{klawc.lean_doc(tb['law_name'])} {klawc.artlabel(tb['art'])} 의 표는 모든 형에서 같은 값을 준다 -/")
                    L.append(f"theorem same_{na}_{nb}_{tag} : ∀ p, sameAs {na}_L{tag} {nb}_L{tag} {d} {na} {nb} p = true :=\n"
                             f"  sameAs_all {na}_L{tag} {nb}_L{tag} {d} {M} {na} {nb} (by decide) (by decide) (by decide +kernel)")
                    e[tag] = "same"
                else:
                    L.append(f"/-- 읽기 {tag}: 두 표가 다른 값을 주는 형 (반례) -/")
                    L.append(f"theorem diff_{na}_{nb}_{tag} : sameAs {na}_L{tag} {nb}_L{tag} {d} {na} {nb} {lean_pen(cex)} = false := by decide")
                    e[tag] = {"counterexample": list(cex),
                              "a": [periods(dist, ta["rows"], *cex), spec(ra, dist, ta["rows"], *cex)],
                              "b": [periods(dist, tb["rows"], *cex), spec(rb, dist, tb["rows"], *cex)]}
            eqs.append(e)
    # 법정형 서명마다 기간: 첫 표 기준
    t0, i0 = info[0]
    n0 = i0["name"]
    sigs = {}
    for c in crimes:
        for key in ("pens", "pensB"):
            sig = tuple(map(tuple, c[key]))
            if sig not in sigs:
                h = heaviest(list(sig))
                sigs[sig] = {tag: (spec(i0["readings"][tag]["rel"], tag == "R2", t0["rows"], *h) if h else None)
                             for tag in ("R1", "R2")}
    L.append(f"/-- 법률 벌칙의 법정형 서명({len(sigs)}개)과 {klawc.lean_doc(t0['law_name'])} {klawc.artlabel(t0['art'])} 의 기간"
             " (가장 무거운 형의 가장 좁은 호, 읽기 R1·R2) -/")
    L.append("def sigs : List (List Pen × Option Nat × Option Nat) := [\n  " + ",\n  ".join(
        "([" + ", ".join(lean_pen(p) for p in s) + f"], {lean_opt(v['R1'])}, {lean_opt(v['R2'])})" for s, v in sigs.items()) + "]")
    L.append(f"theorem sigs_ok : sigs.all (fun s => crime {n0}_LR1 false {n0} s.1 == s.2.1 && "
             f"crime {n0}_LR2 true {n0} s.1 == s.2.2) = true := by decide +kernel")
    L.append("\nend KLawC.Limitations\n")
    write_if_changed(os.path.join(out, "lean", "KLawC", "Limitations.lean"), "\n".join(L))
    for t, ti in info:
        t["readings"] = {tag: {k: v for k, v in r.items() if k != "rel"} for tag, r in ti["readings"].items()}
        t["lean"] = ti["name"]
    return ["KLawC.Limitations"], eqs, sigs


def run(laws, out, write_if_changed=None):
    tables = find_tables(laws)
    frame = penal_frame(laws)
    faults = []
    if frame["order"] is not None and frame["order"] != KERNEL_ORDER:
        faults.append({"kind": "kernelOrderDrift", "grade": "M", "found": frame["order"], "kernel": KERNEL_ORDER,
                       "src": frame["src"].get("order")})
    crimes, fails, fail_ex = scan_penalties(laws, frame) if tables else ([], Counter(), [])
    mods, eqs, sigs = [], [], {}
    if write_if_changed and any(t["rows"] for t in tables):
        mods, eqs, sigs = emit(tables, frame, crimes, out, write_if_changed)
    good = [t for t in tables if t["rows"]]
    # 기간 집계: 첫 표, 두 읽기 × 법정형 읽기 A·B
    agg = Counter()
    if good:
        t0 = good[0]
        M = table_bound(t0["rows"])
        rels = {tag: incl_rel(tag == "R2", t0["rows"], M) for tag in ("R1", "R2")}
        for c in crimes:
            res = {}
            for tag in ("R1", "R2"):
                for key, ptag in (("pens", "A"), ("pensB", "B")):
                    h = heaviest(c[key])
                    res[f"{tag}{ptag}"] = spec(rels[tag], tag == "R2", t0["rows"], *h) if h else None
                    res[f"{tag}{ptag}_literal"] = periods(tag == "R2", t0["rows"], *h) if h else []
            c["limit"] = res
            agg["crimes"] += 1
            agg["overlap"] += len(res["R1A_literal"]) > 1
            agg["readings_differ"] += len({res["R1A"], res["R2A"]}) > 1
            agg["undetermined_R2"] += res["R2A"] is None
            agg["shared_term_differ"] += res["R1A"] != res["R1B"]
    overrides = []
    if good:
        gen = lambda c: (lambda h: spec(rels["R1"], False, t0["rows"], *h) if h else None)(heaviest(c["pens"]))
        overrides = scan_overrides(laws, crimes, gen)
        for o in overrides:
            if o["kind"] == "period" and o["targets"]:
                g = [int(k) for k in o["general_R1A"] if k != "None"]
                o["vs_general"] = ("longer" if all(o["months"] > 12 * x for x in g) else
                                   "shorter" if all(o["months"] < 12 * x for x in g) else
                                   "equal" if all(o["months"] == 12 * x for x in g) else "mixed") if g else "none"
                agg["override_" + o["vs_general"]] += 1
            agg["overrides"] += 1
    with open(os.path.join(out, "limitation.jsonl"), "w", encoding="utf-8") as fo:
        for o in overrides:
            fo.write(json.dumps({"kind": "override", **{k: v for k, v in o.items() if k != "kind"}, "override": o["kind"]}, ensure_ascii=False) + "\n")
        for t in tables:
            fo.write(json.dumps({"kind": "table", **t}, ensure_ascii=False) + "\n")
        for e in eqs:
            fo.write(json.dumps({"kind": "tableEquiv", **e}, ensure_ascii=False) + "\n")
        for f in faults:
            fo.write(json.dumps(f, ensure_ascii=False) + "\n")
        for c in crimes:
            fo.write(json.dumps({"kind": "crime", **c}, ensure_ascii=False) + "\n")
        for x in fail_ex:
            fo.write(json.dumps({"kind": "penaltyFail", **x}, ensure_ascii=False) + "\n")
    st = {"tables": len(tables), "tables_read": len(good), "equiv": eqs, "faults": faults, "frame": {k: v for k, v in frame.items() if k != "src"},
          "crimes": len(crimes), "fails": dict(fails), "sigs": len(sigs), **{k: v for k, v in agg.items() if k != "crimes"}}
    return st, mods


def summary(lst):
    eqs = ", ".join(f"{e['a'][0]}·{e['b'][0]} " + "/".join(f"{t} {'같음' if e[t] == 'same' else '반례'}" for t in ("R1", "R2"))
                    for e in lst["equiv"])
    return (f"[4f limit] 공소시효 표 {lst['tables']}개 중 {lst['tables_read']}개 형식화" + (f" (표끼리 {eqs})" if eqs else "")
            + f", 법정형 {lst['crimes']}개 (못 읽음 " + ", ".join(f"{k} {v}" for k, v in sorted(lst["fails"].items())) + ")"
            + f", 호가 겹침 {lst.get('overlap', 0)}, 수식 읽기에 따라 다름 {lst.get('readings_differ', 0)}"
            + (f", 공소시효 특례 {lst['overrides']} (일반 기간보다 김 {lst.get('override_longer', 0)}, 짧음 {lst.get('override_shorter', 0)},"
               f" 섞임 {lst.get('override_mixed', 0)})" if lst.get("overrides") else "")
            + (f", 커널 순서 어긋남 {len(lst['faults'])}" if lst["faults"] else ""))


if __name__ == "__main__":
    import sys
    if len(sys.argv) > 1 and sys.argv[1] == "run":
        import argparse
        ap = argparse.ArgumentParser()
        ap.add_argument("cmd")
        ap.add_argument("--laws", required=True)
        ap.add_argument("--out", required=True)
        ap.add_argument("--no-lean", action="store_true")
        a = ap.parse_args()
        with open(a.laws, encoding="utf-8") as fh:
            laws = [json.loads(ln) for ln in fh if ln.strip()]
        def _wif(path, text):
            os.makedirs(os.path.dirname(path), exist_ok=True)
            if os.path.exists(path) and open(path, encoding="utf-8").read() == text:
                return False
            with open(path, "w", encoding="utf-8", newline="\n") as fo:
                fo.write(text)
            return True
        st, mods = run(laws, a.out, None if a.no_lean else _wif)
        print(json.dumps({"mods": mods, "line": summary(st)}, ensure_ascii=False))
        sys.exit(0)
    assert months("1년 6개월") == 18 and months("10년") == 120 and months("6개월") == 6
    gs = parse_row_desc("장기 5년 미만의 징역 또는 금고, 장기10년 이상의 자격정지 또는 벌금")
    assert gs == [(("lt", 60), ["imp", "conf"]), (("ge", 120), ["qualSusp", "fine"])], gs
    assert parse_row_desc("장기 5년 미만의 자격정지, 구류, 과료 또는 몰수") == [(("lt", 60), ["qualSusp", "detention", "petty", "confisc"])]
    assert parse_row_desc("무기징역 또는 무기금고") == [(None, ["lifeImp", "lifeConf"])]
    assert parse_row_desc("장기 10년 이상의 징역 또는 사람") is None
    fr = {"imp_max": 360, "qs_max": 180}
    (A, B, sh), _ = parse_phrase("사형, 무기 또는 5년 이상의 징역", fr)
    assert A == [("death", 0), ("lifeImp", 0), ("imp", 360)] and not sh
    (A, B, sh), _ = parse_phrase("3년 이하의 징역이나 금고 또는 3천만원 이하의 벌금", fr)
    assert A == [("imp", 36), ("conf", 36), ("fine", 0)] and B == [("imp", 36), ("conf", 360), ("fine", 0)] and sh
    (A, B, sh), _ = parse_phrase("1년 이상 10년 이하의 징역 또는 1천500만원 이하의 벌금", fr)
    assert A == [("imp", 120), ("fine", 0)]
    (A, B, sh), _ = parse_phrase("20만원 이하의 벌금이나 구류 또는 과료(科料)", fr)
    assert A == [("fine", 0), ("detention", 0), ("petty", 0)]
    (A, B, sh), _ = parse_phrase("10년 이하의 징역 또는 10년 이하의 자격정지", fr)
    assert A == [("imp", 120), ("qualSusp", 120)]
    (A, B, sh), _ = parse_phrase("그 이익의 3배 이상 5배 이하에 상당하는 벌금", fr)
    assert A == [("fine", 0)]
    assert parse_phrase("1천만원 이하의 과태료", fr) == (None, "atom")
    assert heaviest([("imp", 24), ("conf", 36)]) == ("conf", 36) and heaviest([("imp", 36), ("conf", 36)]) == ("imp", 36)
    print("klimit ok")

"""근로시간 상한과 연장 허용 검사 (결정적, LLM 없음). #213

근로시간 규정은 단위기간당 양으로 적힌다: "1일에 7시간, 1주에 35시간을 초과하지 못한다"(금지),
"1주 간에 12시간을 한도로 제50조의 근로시간을 연장할 수 있다"(허용). 문장층 수치 검사는 이런 비율 표현을
범위 조건이 아니라며 지우므로(`ksemcheck.RATE_RX`), 여기서 따로 읽는다.

1. 읽기: 아래 `RULES`의 문형만 읽는다. 문형마다 이름이 있고, 레코드에 그 이름이 남는다(출처).
   근로시간 단위(1일·1주·1년 + N시간 + 근로·근무·실습·작업)인데 어느 문형에도 맞지 않으면 형식화 실패로 센다.
2. 합성: 연장(ext)은 연장 대상 조항(금지 상한 또는 앞선 허용)에 더해 허용(Allow)이 된다. 연장 문장이 정하지 않은
   단위기간은 위로 열린 연장으로 둔다(제53조제1항은 1주 한도만 정하고 1일 한도는 정하지 않는다).
   적용 제외("제1항과 제2항은 15세 이상 18세 미만의 근로자 … 적용하지 아니한다")는 대상 조항 허용의 범위에서 뺀다.
3. 짝: 같은 체계(같은 법령, 시행령·시행규칙과 모법, 근로시간 단위나 정의 조항이 「」로 인용한 법령)에서
   허용 A와 금지 C가 같은 행위(근로시간·실습시간 …)·단위기간·양(전체·시간외)을 다루고 A가 C의 연장 대상 사슬에
   없으면 짝짓는다. 판정:
     - disj      : 대상 범위가 서로소 (Lean `no_clash_of_disj`)
     - le        : 허용 최대 ≤ 금지 한도 (Lean `no_clash_of_le`)
     - specialis : 같은 위계, 금지 쪽 대상 ⊆ 허용 쪽 대상. 모든 금지 대상에게 충돌하므로(`sub_clash_all`) 특별 규정
                   우선이 필요하고, 그 읽기에서 해소된다 (Specialis 와 같은 전제)
     - inherit   : 허용의 연장 대상 사슬 가운데 한 허용이 specialis 로 양보한다. 그 양보를 이어받는다고 읽으면(R1)
                   해소, 따로 읽으면(R2) 증인에서 충돌 → C(읽기에 따라)
     - superior  : 금지가 더 높은 위계 → 상위법 우선으로 해소
     - delegated : 금지가 더 낮은 위계이고, 그 단위가 허용 쪽 법령의 위임 문구를 "법 제N조에서 …"로 인용
     - open      : 그 밖. 증인(사람, 양)에서 충돌 → C
   증인은 Lean 에서 `clashAt A C w h = true`를 decide 로 닫는다.
4. 효력 기한(#214): 부칙의 "제X조제Y항 … 의 개정규정은 날짜까지 효력을 가진다"가 같은 법령 조항을 가리키고
   그 날짜가 스냅샷 날짜보다 이르면, 그 항의 레코드는 짝에서 빼고 expired 로 센다.

시간 단위는 분이다.
"""
import json
import os
import re
import xml.etree.ElementTree as ET
from collections import Counter

PERIODS = ("day", "week", "year")
LEAN_PER = {"day": ".day", "week": ".week", "year": ".year"}

# 단위기간 + 시간. "1일에 7시간", "1주 간에 12시간", "1주간 40시간", "1주일에 15시간", "1년에 150시간"
RATE = re.compile(r"(1\s*일|1\s*주\s*간|1\s*주일|1\s*주|1\s*년|하루)\s*(?:에는|에|간에|동안)?\s*(?:총\s*)?(\d+)\s*시간")
PER_OF = {"1일": "day", "하루": "day", "1주간": "week", "1주": "week", "1주일": "week", "1년": "year"}
# 근로시간 단위를 고르는 체(분모): 단위기간 + N시간 이 있고, 근로·근무·실습·작업 시간을 다룬다
HOURS_UNIT = re.compile(r"(?:1\s*일|1\s*주(?:\s*간|일)?|1\s*개월|1\s*년|연간)\s*(?:에|간에|동안|당)?\s*(?:총\s*)?\d+\s*시간")
HOURS_TOPIC = re.compile(r"근로|근무|실습|작업|당직|훈련")
TAGS = re.compile(r"<(?:개정|신설|전문개정|본조신설|제목개정)[^>]*>")
HANJA_PAREN = re.compile(r"\([^()가-힣]*\)")
LEAD = re.compile(r"^\s*(?:제\d+조(?:의\d+)?(?:\([^)]*\))?\s*)?(?:[①-⑳]\s*)?(?:\d+\.\s*)?")


def clean(t):
    t = TAGS.sub(" ", t)
    t = HANJA_PAREN.sub("", t)
    return re.sub(r"\s+", " ", LEAD.sub("", t)).strip()


def rates(s):
    """'1일에 7시간, 1주에 35시간' → {'day': 420, 'week': 2100}. 같은 기간이 두 번이면 None (목록이 아님)."""
    out = {}
    for m in RATE.finditer(s):
        p = PER_OF[re.sub(r"\s+", "", m.group(1))]
        if p in out:
            return None
        out[p] = int(m.group(2)) * 60
    return out or None


# ---------------------------------------------------------------- 적용 대상
# 대상 원자: (문형, 원자 이름). 원자는 이름으로 같고, 이름이 다르면 서로 다른 독립 조건으로 본다.
ATOM_RULES = [
    (re.compile(r"산후\s*1년이\s*지나지\s*아니한\s*여성"), "산후 1년 미경과 여성"),
    (re.compile(r"임신\s*중(?:인|의)\s*여성"), "임신 중인 여성"),
    (re.compile(r"유해하거나\s*위험한\s*작업"), "유해·위험 작업(산업안전보건법 제139조제1항)"),
    (re.compile(r"상시\s*(\d+)\s*명\s*미만의\s*근로자를\s*사용하는"), "상시 {0}명 미만 사업장"),
    (re.compile(r"항해당직근무를\s*하는\s*선원"), "항해당직 선원"),
    (re.compile(r"단시간근로자"), "단시간근로자"),
    (re.compile(r"직업교육훈련생"), "직업교육훈련생"),
    (re.compile(r"수형자"), "수형자"),
]
AGE2 = re.compile(r"(\d+)\s*세\s*이상\s*(\d+)\s*세\s*미만")
AGE_LT = re.compile(r"(\d+)\s*세\s*미만")
AGE_GE = re.compile(r"(\d+)\s*세\s*이상")


def scope_of(s):
    """대상 구절 → {'age': [lo, hi|None], 'atoms': [...], 'exAges': [], 'exAtoms': []}. 읽은 것만 넣는다."""
    lo, hi = 0, None
    m = AGE2.search(s)
    if m:
        lo, hi = int(m.group(1)), int(m.group(2))
    else:
        m = AGE_LT.search(s)
        if m:
            hi = int(m.group(1))
        else:
            m = AGE_GE.search(s)
            if m:
                lo = int(m.group(1))
    if re.search(r"미성년자", s) and hi is None:
        hi = 19  # 민법 제4조: 19세로 성년
    atoms = []
    for rx, name in ATOM_RULES:
        m = rx.search(s)
        if m:
            atoms.append(name.format(*m.groups()))
    return {"age": [lo, hi], "atoms": sorted(set(atoms)), "exAges": [], "exAtoms": []}


def _age_key(iv):
    return (iv[0], float("inf") if iv[1] is None else iv[1])


def meet(a, b):
    lo = max(a["age"][0], b["age"][0])
    his = [h for h in (a["age"][1], b["age"][1]) if h is not None]
    return {"age": [lo, min(his) if his else None], "atoms": sorted(set(a["atoms"]) | set(b["atoms"])),
            "exAges": sorted({tuple(e) for e in a["exAges"] + b["exAges"]}, key=_age_key),
            "exAtoms": sorted(set(a["exAtoms"]) | set(b["exAtoms"]))}


def _age_mem(iv, x):
    return iv[0] <= x and (iv[1] is None or x < iv[1])


def scope_mem(s, p):
    return (_age_mem(s["age"], p["age"]) and all(x in p["atoms"] for x in s["atoms"])
            and not any(_age_mem(e, p["age"]) for e in s["exAges"]) and not any(x in p["atoms"] for x in s["exAtoms"]))


def _iv_sub(i, j):
    return j[0] <= i[0] and (j[1] is None or (i[1] is not None and i[1] <= j[1]))


def _iv_disj(i, j):
    return (i[1] is not None and i[1] <= j[0]) or (j[1] is not None and j[1] <= i[0])


def scope_sub(s, g):
    """Lean `Scope.sub` 와 같은 판정."""
    return (_iv_sub(s["age"], g["age"]) and all(x in s["atoms"] for x in g["atoms"])
            and all(list(e) in [list(x) for x in s["exAges"]] or _iv_disj(s["age"], e) for e in g["exAges"])
            and all(x in s["exAtoms"] for x in g["exAtoms"]))


def scope_psub(s, g):
    """Lean `Scope.psub`: 적극 요건(나이 구간, 요구 원자)의 포함. g 의 제외는 보지 않는다."""
    return _iv_sub(s["age"], g["age"]) and all(x in s["atoms"] for x in g["atoms"])


def scope_disj(a, b):
    """Lean `Scope.disj` 와 같은 판정."""
    return (_iv_disj(a["age"], b["age"]) or any(_iv_sub(a["age"], e) for e in b["exAges"])
            or any(_iv_sub(b["age"], e) for e in a["exAges"])
            or any(x in a["atoms"] for x in b["exAtoms"]) or any(x in b["atoms"] for x in a["exAtoms"]))


def witness(a, b):
    """두 범위에 함께 드는 사람 하나 (나이는 겹치는 구간의 가장 어린 나이부터, 원자는 두 쪽 요구의 합). 없으면 None."""
    atoms = sorted(set(a["atoms"]) | set(b["atoms"]))
    lo = max(a["age"][0], b["age"][0])
    his = [h for h in (a["age"][1], b["age"][1]) if h is not None]
    top = min(his) if his else lo + 120
    # 15세(근로기준법 제64조제1항의 최저 연령)부터 찾고, 구간이 그 아래에만 있으면 아래에서 찾는다. 증인을 읽기 쉽게 하려는 것뿐이다.
    for age in [x for x in range(lo, top) if x >= 15] + [x for x in range(lo, top) if x < 15]:
        p = {"age": age, "atoms": atoms}
        if scope_mem(a, p) and scope_mem(b, p):
            return p
    return None


# ---------------------------------------------------------------- 문형
REF = re.compile(r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?|제(\d+)항")
CAP_TAIL = (r"(?:[을를]\s*)?(?:초과하지\s*못한다|초과할\s*수\s*없다|초과하여\s*근로하게\s*해서는\s*아니\s*된다|"
            r"초과하여\s*근로하게\s*할\s*수\s*없다|초과하지\s*아니할\s*것|이내로\s*한다|(?:으로|로)\s*한다)")
ACTS = [("현장실습 시간", r"현장실습\s*시간"), ("실습시간", r"실습\s*시간"), ("작업시간", r"작업\s*시간"), ("근로시간", r"근로\s*시간")]


def act_of(s):
    for name, rx in ACTS:
        if re.search(rx, s):
            return name
    return "근로시간"


def refs_in(s, art):
    """'제51조 및 제51조의2' → [(51000, 0), (51002, 0)], '제1항과 제2항' → [(art, 1), (art, 2)]."""
    out = []
    for m in REF.finditer(s):
        if m.group(4):
            out.append((art, int(m.group(4))))
        else:
            out.append((int(m.group(1)) * 1000 + int(m.group(2) or 0), int(m.group(3) or 0)))
    return out


_REF_UNIT = r"제\d+(?:조(?:의\d+)?(?:제\d+항)?|항)"
_ART_UNIT = r"제\d+조(?:의\d+)?(?:제\d+항)?"
_RATE_UNIT_DW = r"1\s*(?:일|주\s*간|주일|주)\s*(?:(?:에|간에)\s*)?\d+\s*시간"
_RATE_UNIT_DWY = r"1\s*(?:일|주\s*간|주일|주|년)\s*(?:(?:에|간에)\s*)?\d+\s*시간"
_RATE_UNIT_CAP = r"1\s*(?:일|주\s*간|주일|주|년)\s*(?:(?:에|간에)\s*)?(?:총\s*)?\d+\s*시간(?:\s*[을를])?"
_RATE_UNIT_PROV = r"1\s*(?:일|주\s*간|주일|주)\s*(?:(?:에|간에)\s*)?(?:총\s*)?\d+\s*시간(?:\s*이내)?"
_SEP_RATE = r"(?:,\s*|\s+)"

OVERRIDE = re.compile(
    rf"({_REF_UNIT}(?:(?:\s*(?:ㆍ|및|과|와)\s*|\s+){_REF_UNIT})*)\s*"
    r"(?:에도\s*불구하고|의\s*근로시간을\s*초과하여|의\s*근로시간을,)"
)


def rule_records(text, art, para):
    """단위 하나 → 레코드 목록. 문형 이름이 rule 에 남는다. 허용·연장에는 넘는다고 적은 조항(overrides)을 단다."""
    out = _rule_records(text, art, para)
    t = clean(text)
    ov = sorted({r for m in OVERRIDE.finditer(t) for r in refs_in(m.group(1), art)})
    for r in out:
        if r["kind"] in ("allow", "ext") and ov:
            r["overrides"] = ov
    return out


def _rule_records(text, art, para):
    t = clean(text)
    out = []
    main, _, prov = t.partition("다만,")
    # R-excl: "제1항과 제2항은 15세 이상 18세 미만의 근로자 … 에 대하여는 적용하지 아니한다"
    m = re.match(r"(.+?)(?:은|는)\s*(.+?)에\s*대(?:하여|해서)는\s*적용하지\s*아니한다", main)
    if m and REF.search(m.group(1)) and "근로시간" not in m.group(1):
        sc = scope_of(m.group(2))
        parts = re.split(r"\s*(?:와|과)\s+(?=\d+세|임신|산후)", m.group(2))
        exAges, exAtoms = [], []
        for ptxt in parts:
            s1 = scope_of(ptxt)
            if s1["age"] != [0, None]:
                exAges.append(s1["age"])
            exAtoms += s1["atoms"]
        if exAges or exAtoms:
            rng = re.match(r"제(\d+)항부터\s*제(\d+)항까지", m.group(1))
            tg = [(art, k) for k in range(int(rng.group(1)), int(rng.group(2)) + 1)] if rng else refs_in(m.group(1), art)
            out.append({"rule": "R-excl", "kind": "excl", "targets": tg, "exAges": exAges, "exAtoms": sorted(set(exAtoms))})
        del sc
        return out
    # R-inline-excl: "대상 근로자의 범위(15세 이상 18세 미만의 근로자는 제외한다)" (호 안)
    m = re.search(r"대상\s*근로자의\s*범위\s*\(([^()]*?)는\s*제외한다\)", text)
    if m:
        s1 = scope_of(m.group(1))
        out.append({"rule": "R-inline-excl", "kind": "excl", "targets": [(art, para)],
                    "exAges": [s1["age"]] if s1["age"] != [0, None] else [], "exAtoms": s1["atoms"]})
        return out
    # R-ot-zero: "임신 중의 여성 근로자에게 시간외근로를 하게 하여서는 아니 되며"
    m = re.search(r"([^.,]*?)에게\s*시간외근로를\s*하게\s*하여서는\s*아니\s*되", main)
    if m:
        out.append({"rule": "R-ot-zero", "kind": "cap", "qty": "over", "act": "근로시간", "scope": scope_of(m.group(1)),
                    "per": {"day": 0, "week": 0}})
        return out
    # R-single: "1주 간의 근로시간은 휴게시간을 제외하고 40시간을 초과할 수 없다" (제50조)
    m = re.match(r"(1\s*주\s*간|1\s*일)의\s*근로시간은\s*휴게시간을\s*제외하고\s*(\d+)\s*시간을\s*초과할\s*수\s*없다", main)
    if m:
        out.append({"rule": "R-single", "kind": "cap", "qty": "total", "act": "근로시간", "scope": scope_of(""),
                    "per": {PER_OF[re.sub(r"\s+", "", m.group(1))]: int(m.group(2)) * 60}})
        return out
    # R-regime: 탄력적 근로시간제 "다만, 특정한 주의 근로시간은 52시간을, 특정한 날의 근로시간은 12시간을 초과할 수 없다"
    m = re.search(r"특정한\s*주의\s*근로시간은\s*(\d+)\s*시간을(?:,\s*특정한\s*날의\s*근로시간은\s*(\d+)\s*시간을)?\s*초과할\s*수\s*없다", prov)
    if m and "초과하여 근로하게 할 수 있다" in main:
        per = {"week": int(m.group(1)) * 60}
        if m.group(2):
            per["day"] = int(m.group(2)) * 60
        else:
            per["day"] = None  # 1일 한도를 두지 않는다
        out.append({"rule": "R-regime", "kind": "allow", "qty": "total", "act": "근로시간", "scope": scope_of(""), "per": per})
        return out
    # R-regime-avg: 선택적 근로시간제 "정산기간을 평균하여 … 1주 간에 제50조제1항의 근로시간을, 1일에 … 초과하여 근로하게 할 수 있다"
    if re.search(r"정산기간을\s*평균하여", main) and re.search(r"1\s*주\s*간에\s*제50조제1항의\s*근로시간을.*초과하여\s*근로하게\s*할\s*수\s*있다", main):
        out.append({"rule": "R-regime-avg", "kind": "allow", "qty": "total", "act": "근로시간", "scope": scope_of(""),
                    "per": {"week": None, "day": None}})
        return out
    # R-59: "…에 해당하는 사업에 대하여 … 제53조제1항에 따른 주 12시간을 초과하여 연장근로를 하게 하거나"
    m = re.search(r"(제\d+조(?:의\d+)?제\d+항)에\s*따른\s*주\s*\d+\s*시간을\s*초과하여\s*연장근로를\s*하게\s*(?:하|할)", main)
    if m:
        sc = scope_of("")
        if re.search(r"다음\s*각\s*호의\s*어느\s*하나에\s*해당하는\s*사업", main):
            sc["atoms"] = [f"제{art // 1000}조제{para}항 각 호 사업"]
        out.append({"rule": "R-59", "kind": "ext", "qty": "total", "act": "근로시간", "scope": sc,
                    "per": {"week": None, "day": None}, "targets": refs_in(m.group(1), art)})
        return out
    # R-add: "제1항 또는 제2항에 따라 연장된 근로시간에 더하여 1주 간에 8시간을 초과하지 아니하는 범위에서 근로시간을 연장할 수 있다"
    m = re.search(r"(제\d+항(?:(?:\s*(?:또는|및|과|와)\s*|\s+)제\d+항)*)\s*에\s*따라\s*연장된\s*근로시간에\s*더하여\s*(.+?)[을를]\s*초과하지\s*아니하는\s*범위에서\s*근로시간을\s*연장할\s*수\s*있다", main)
    if m and rates(m.group(2)):
        subj = re.match(r"(.*?)(?:는|은)\s", main)
        out.append({"rule": "R-add", "kind": "ext", "qty": "total", "act": "근로시간", "scope": scope_of(subj.group(1) if subj else ""),
                    "per": rates(m.group(2)), "targets": refs_in(m.group(1), art)})
        return out
    # R-ext-target: "1주 간에 12시간을 한도로 제50조의 근로시간을 연장할 수 있다" (문장 안 여러 번)
    found = False
    for m in re.finditer(
        rf"({_RATE_UNIT_DW}(?:{_SEP_RATE}{_RATE_UNIT_DW})*)\s*[을를]\s*(?:한도로|초과하지\s*아니하는\s*범위에서)\s*"
        rf"({_ART_UNIT}(?:(?:\s*(?:및|과|와|또는)\s*|\s+){_ART_UNIT})*)\s*의\s*근로시간을\s*연장할\s*수\s*있",
        main,
    ):
        r = rates(m.group(1))
        if r:
            for p in PERIODS[:2]:
                r.setdefault(p, None)
            out.append({"rule": "R-ext-target", "kind": "ext", "qty": "total", "act": "근로시간", "scope": scope_of(""),
                        "per": r, "targets": refs_in(m.group(2), art)})
            found = True
    if found:
        return out
    # R-ext-open: "특별한 사정이 있으면 … 제1항과 제2항의 근로시간을 연장할 수 있다" (한도 없음)
    m = re.search(rf"({_REF_UNIT}(?:(?:\s*(?:및|과|와|또는)\s*|\s+){_REF_UNIT})*)\s*의\s*근로시간을\s*연장할\s*수\s*있다", main)
    if m and not RATE.search(main):
        out.append({"rule": "R-ext-open", "kind": "ext", "qty": "total", "act": "근로시간", "scope": scope_of(""),
                    "per": {"week": None, "day": None}, "targets": refs_in(m.group(1), art)})
        return out
    # R-ot-split (선원법 제60조제2항): "A 선원에게 1주간에 16시간의 범위에서, 그 밖의 선원에게는 1주간에 4시간의 범위에서 시간외근로를 명할 수 있다"
    m = re.search(r"(제\d+항)에도\s*불구하고\s*(.+?)에게\s*(.+?)의\s*범위에서,\s*그\s*밖의\s*선원에게는\s*(.+?)의\s*범위에서\s*시간외근로를\s*명할\s*수\s*있다", main)
    if m and rates(m.group(3)) and rates(m.group(4)):
        s1 = scope_of(m.group(2))
        s2 = scope_of("")
        s2["exAtoms"] = list(s1["atoms"])
        for sc, rr in ((s1, rates(m.group(3))), (s2, rates(m.group(4)))):
            for p in PERIODS[:2]:
                rr.setdefault(p, None)
            out.append({"rule": "R-ot-split", "kind": "ext", "qty": "total", "act": "근로시간", "scope": sc, "per": rr,
                        "targets": refs_in(m.group(1), art), "replace": True})
        return out
    # R-cap (+ R-ext-self 단서): "(대상)의 근로시간은 1일에 7시간, 1주에 35시간을 초과하지 못한다. 다만, … 1일에 1시간, 1주에 5시간을 한도로 연장할 수 있다"
    #       "(대상)에게는 1일 6시간, 1주 34시간을 초과하여 근로하게 해서는 아니 된다", "근로시간은 1일 8시간, 1주간 40시간으로 한다"
    #       "(대상)에 대하여는 … 1일에 2시간, 1주에 6시간, 1년에 150시간을 초과하는 시간외근로를 시키지 못한다"
    m = re.search(rf"({_RATE_UNIT_CAP}(?:{_SEP_RATE}{_RATE_UNIT_CAP})*)\s*" + CAP_TAIL, main)
    ot = re.search(rf"({_RATE_UNIT_DWY}(?:{_SEP_RATE}{_RATE_UNIT_DWY})*)\s*[을를]\s*초과하는\s*시간외근로를\s*시키지\s*못한다", main)
    if ot or m:
        mm = ot or m
        r = rates(mm.group(1))
        pre = main[:mm.start()]
        # 행위가 근로·실습·작업 시간이라고 문장에 적혀 있어야 한다 ("휴식시간의 완화를 적용하는 기간은 1주간에 48시간을 …" 은 아니다)
        if r and not (ot or re.search(r"(?:근로|실습|작업)\s*시간은", pre) or "근로하게" in mm.group(0)):
            r = None
        if r:
            sm = re.search(r"(.*?)(?:의\s*(?:근로|실습|현장실습\s*|작업)?시간은|에게는|에\s*대하여는)\s", pre)
            subj = sm.group(1) if sm else pre
            subj = re.sub(r"^\s*(?:사용자|사업주|선박소유자)는\s*", "", subj)
            # 소정근로시간 초과분 한도(기간제법 제6조제1항)는 법정 기준 초과분(시간외근로)과 다른 양이다
            qty = "over_contract" if re.search(r"소정근로시간을\s*초과하여", t) else ("over" if ot else "total")
            # "미성년자 또는 재학 중인 직업교육훈련생": 대상이 둘. 나눈 조각이 같은 범위면 하나로 둔다
            subjs = [subj]
            if " 또는 " in subj:
                parts = re.split(r"\s+또는\s+", subj)
                if len({json.dumps(scope_of(x), sort_keys=True) for x in parts}) == len(parts):
                    subjs = parts
            for s0 in subjs:
                out.append({"rule": "R-ot-cap" if ot else "R-cap", "kind": "cap", "qty": qty, "act": act_of(pre + mm.group(0)),
                            "scope": scope_of(s0), "per": r})
            # 단서의 자기 연장
            pm = re.search(rf"({_RATE_UNIT_PROV}(?:{_SEP_RATE}{_RATE_UNIT_PROV})*)(?:\s*에서)?\s*(?:[을를]\s*한도로|이내에서)\s*(?:근로시간을\s*)?연장", prov)
            pm = pm or re.search(rf"({_RATE_UNIT_PROV}(?:{_SEP_RATE}{_RATE_UNIT_PROV})*)\s*[을를]\s*한도로\s*근로시간을\s*연장", prov)
            if pm:
                rr = {}
                for x in RATE.finditer(pm.group(1)):
                    rr[PER_OF[re.sub(r"\s+", "", x.group(1))]] = int(x.group(2)) * 60
                if rr:
                    for p in PERIODS[:2]:
                        rr.setdefault(p, None)
                    for s0 in subjs:
                        out.append({"rule": "R-ext-self", "kind": "ext", "qty": "total", "act": act_of(pre + mm.group(0)),
                                    "scope": scope_of(s0), "per": rr, "targets": [(art, para)], "cond": "합의"})
            # 본문 안 "다만, 선박소유자와 선원 간에 합의하여 1주간 16시간을 한도로 근로시간을 연장 … 할 수 있다"
            return out
    return out


# ---------------------------------------------------------------- 효력 기한 (#214)
EXPIRY = re.compile(rf"({_ART_UNIT}(?:\s*(?:및|ㆍ|,)\s*{_REF_UNIT})*)의?\s*개정규정은\s*"
                    r"(\d{4})년\s*(\d{1,2})월\s*(\d{1,2})일까지\s*(?:효력을\s*가진다|유효하다)")
AMEND_DATE = re.compile(r"<(?:개정|신설|전문개정)\s*([^>]*)>")


def expiries(law, paths=None):
    """같은 법령 항 (조코드, 항) → (기한 YYYYMMDD, 부칙 공포일). 「」로 다른 법령을 가리키는 부칙 조는 보지 않는다.
    부칙 전체는 파싱된 법령에 남지 않으므로 원문 XML 을 다시 읽는다 (paths: 파일 이름 → 경로)."""
    out = {}
    try:
        root = ET.parse((paths or {}).get(law["file"], law["file"])).getroot()
    except (OSError, ET.ParseError, KeyError):
        return out
    for b in root.iter("부칙단위"):
        prom = re.sub(r"\D", "", (b.findtext("부칙공포일") or "").strip())
        txt = re.sub(r"\s+", " ", " ".join(x.text for x in b.iter() if x.text))
        for m in EXPIRY.finditer(txt):
            if "」" in txt[max(0, m.start() - 40):m.start()]:
                continue
            date = f"{m.group(2)}{int(m.group(3)):02d}{int(m.group(4)):02d}"
            cur_art = None
            for r in re.finditer(r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?|(?<=및 )제(\d+)항", m.group(1)):
                if r.group(1):
                    cur_art = int(r.group(1)) * 1000 + int(r.group(2) or 0)
                    out[(cur_art, int(r.group(3) or 0))] = (date, prom)
                elif cur_art is not None:
                    out[(cur_art, int(r.group(4)))] = (date, prom)
    return out


def _para_text(law, code, para):
    for a in law["articles"]:
        if a["code"] == code:
            if para == 0:
                return a["text"]
            for p in a["paras"]:
                if p["no"] == para:
                    return p["text"]
    return ""


def _reamended_after(text, prom):
    """항의 개정 표지 날짜 가운데 부칙 공포일보다 늦은 것이 있는가 (다시 개정되어 기한이 풀렸을 수 있다)."""
    dates = []
    for m in AMEND_DATE.finditer(text):
        for d in re.findall(r"(\d{4})\s*\.\s*(\d{1,2})\s*\.\s*(\d{1,2})", m.group(1)):
            dates.append(f"{d[0]}{int(d[1]):02d}{int(d[2]):02d}")
    return any(d > prom for d in dates) if prom else False


# ---------------------------------------------------------------- 스캔
PREFILTER = re.compile(r"시간|적용하지\s*아니한다|제외한다")


def scan(laws, date="", paths=None):
    """법령들 → (레코드, 단위 통계). 문맥 전용 법령은 건너뛴다. 적용 제외(excl)만 있는 법령의 레코드는 버린다."""
    import klawc
    recs, units, fails = [], 0, []
    for l in laws:
        if l.get("context"):
            continue
        mine = []
        for art, para, item, text in klawc.units(l):
            if not PREFILTER.search(text):
                continue
            if not item and para == 0 and any(p for a in l["articles"] if a["code"] == art for p in a["paras"]):
                continue  # 항이 있는 조의 조문 머리(항 본문은 항 단위에서 본다)
            body = clean(text)
            is_unit = bool(HOURS_UNIT.search(body) and HOURS_TOPIC.search(body))
            rs = rule_records(text, art, para)
            if is_unit:
                units += 1
                if not rs:
                    fails.append({"law": l["id"], "law_name": l["name"], "art": art, "para": para, "item": item, "text": body[:200]})
            mine += [(art, para, item, k, r) for k, r in enumerate(rs)]
        if not any(r["kind"] != "excl" for *_, r in mine):
            continue
        exp = expiries(l, paths)
        for art, para, item, k, r in mine:
            ex = None if r["kind"] == "excl" else (exp.get((art, para)) or exp.get((art, 0)))
            expired = bool(ex and date and ex[0] < date and not _reamended_after(_para_text(l, art, para), ex[1]))
            recs.append(dict(r, law=l["id"], law_name=l["name"], kind_law=l.get("kind", ""), art=art, para=para,
                             item=item, expired=ex[0] if expired else None, seq=k))
    for i, r in enumerate(recs):
        r["id"] = i
    return recs, {"units": units, "fails": fails}


def families(laws, recs):
    """체계: 같은 법령, 시행령·시행규칙과 모법, 근로시간 레코드가 있는 단위나 제2조(정의)가 「」로 인용한 법령."""
    import klawc
    by_name = {klawc.norm(l["name"]): l["id"] for l in laws}
    parent = {l["id"]: l["id"] for l in laws}

    def find(x):
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    def union(a, b):
        parent[find(a)] = find(b)

    has = {r["law"] for r in recs}
    for l in laws:
        for pn in klawc.parent_names(l["name"]).values():
            if pn in by_name:
                union(l["id"], by_name[pn])
        if l["id"] not in has:
            continue
        units = [(a, p, t) for a, p, i, t in klawc.units(l) if a == 2000 or any(r["law"] == l["id"] and r["art"] == a for r in recs)]
        for a, p, t in units:
            for nm in re.findall(r"「([^」]+)」", t):
                n = klawc.norm(nm)
                if n in by_name and by_name[n] in has:
                    union(l["id"], by_name[n])
    return {l["id"]: find(l["id"]) for l in laws}


def compose(recs, levels):
    """연장을 대상에 더해 허용을 만든다. 돌려주는 값: 허용 목록, 금지 목록. 각 허용은 chain(레코드 id 목록)을 갖는다."""
    caps = [r for r in recs if r["kind"] == "cap"]
    excl = [r for r in recs if r["kind"] == "excl"]
    allows = []

    def at(law, code, para):
        return [r for r in recs if r["law"] == law and r["art"] == code and (para == 0 or r["para"] == para)]

    def excluded_scope(rec, scope):
        s = json.loads(json.dumps(scope))
        for x in excl:
            if x["law"] == rec["law"] and any(c == rec["art"] and (p == 0 or p == rec["para"]) for c, p in x["targets"]):
                s["exAges"] = sorted({tuple(e) for e in [tuple(y) for y in s["exAges"]] + [tuple(e) for e in x["exAges"]]}, key=_age_key)
                s["exAtoms"] = sorted(set(s["exAtoms"]) | set(x["exAtoms"]))
        s["exAges"] = [list(e) for e in s["exAges"]]
        return s

    # 1) 제도 허용 (R-regime*)
    for r in recs:
        if r["kind"] == "allow":
            for per, v in r["per"].items():
                allows.append({"src": r["id"], "chain": [r["id"]], "law": r["law"], "level": levels[r["law"]], "act": r["act"],
                               "period": per, "qty": "total", "base": v if v is not None else 0,
                               "exts": [] if v is not None else [None], "scope": excluded_scope(r, r["scope"])})
    # 2) 연장: 대상이 금지 상한이면 기본 시간 + 연장, 대상이 허용이면 그 허용 + 연장. 사슬 순서대로 (최대 4단계).
    ext = [r for r in recs if r["kind"] == "ext"]
    done = set()
    for _ in range(4):
        new = []
        for e in ext:
            for code, para in e["targets"]:
                for t in at(e["law"], code, para):
                    if t["id"] == e["id"] or t.get("rule") == "R-ext-self" and e.get("rule") != "R-ext-self" and False:
                        continue
                    bases = []
                    if t["kind"] == "cap" and t["qty"] == "total":
                        for per, v in t["per"].items():
                            bases.append({"chain": [t["id"]], "period": per, "base": v, "exts": [], "scope": t["scope"], "act": t["act"]})
                    elif t["kind"] in ("allow", "ext"):
                        bases += [a for a in allows if a["src"] == t["id"]]
                    for b in bases:
                        if b["period"] not in e["per"]:
                            continue
                        key = (e["id"], tuple(b["chain"]), b["period"])
                        if key in done:
                            continue
                        done.add(key)
                        v = e["per"][b["period"]]
                        scope = excluded_scope(e, meet(b["scope"], e["scope"]))
                        scope = meet(scope, {"age": [0, None], "atoms": [], "exAges": b["scope"]["exAges"], "exAtoms": b["scope"]["exAtoms"]})
                        scope["exAges"] = [list(x) for x in scope["exAges"]]
                        exts = list(b["exts"]) + [v]
                        new.append({"src": e["id"], "chain": b["chain"] + [e["id"]], "law": e["law"], "level": levels[e["law"]],
                                    "act": b["act"], "period": b["period"], "qty": "total", "base": b["base"], "exts": exts,
                                    "scope": scope})
        if not new:
            break
        allows += new
    # 시간외 양: 기본 상한에서 시작한 허용의 연장 부분
    for a in list(allows):
        if recs[a["chain"][0]]["kind"] == "cap" and len(a["chain"]) > 1:
            allows.append(dict(a, qty="over", base=0))
    for i, a in enumerate(allows):
        a["aid"] = i
    return allows, caps


def limit(a):
    if any(x is None for x in a["exts"]):
        return None
    return a["base"] + sum(a["exts"])


def classify(recs, allows, caps, fam, levels, laws_by_id):
    pairs = []
    for c in caps:
        if c.get("expired"):
            continue
        for per, cl in c["per"].items():
            for a in allows:
                if any(recs[x].get("expired") for x in a["chain"]):
                    continue
                if fam[a["law"]] != fam[c["law"]] or a["act"] != c["act"] or a["period"] != per or a["qty"] != c["qty"]:
                    continue
                if c["id"] in a["chain"]:
                    continue
                if any(recs[x]["law"] == c["law"] and recs[x]["art"] == c["art"] and recs[x]["para"] == c["para"] for x in a["chain"]):
                    continue  # 같은 항의 본문과 단서: 단서가 본문의 예외다
                if any((c["art"], c["para"]) in [tuple(o) for o in recs[x].get("overrides", [])] or
                       (c["art"], 0) in [tuple(o) for o in recs[x].get("overrides", [])] for x in a["chain"]):
                    continue  # 허용 쪽이 "제N조의 근로시간을 초과하여 … 할 수 있다", "제N항에도 불구하고"로 그 금지를 넘는다고 적었다
                L = limit(a)
                base = {"cap": c["id"], "aid": a["aid"], "period": per, "cap_limit": cl, "allow_limit": L}
                if scope_disj(a["scope"], c["scope"]):
                    pairs.append(dict(base, verdict="disj"))
                    continue
                if L is not None and L <= cl:
                    pairs.append(dict(base, verdict="le"))
                    continue
                w = witness(a["scope"], c["scope"])
                if w is None:
                    pairs.append(dict(base, verdict="nowit"))
                    continue
                la, lc = a["level"], levels[c["law"]]
                if lc < la:
                    v = "superior"
                elif lc > la:
                    v = "delegated" if delegates(recs[c["id"]], laws_by_id, a["law"]) else "open"
                elif scope_psub(c["scope"], a["scope"]):
                    v = "specialis"
                else:
                    anc = [x for x in allows if x["aid"] != a["aid"] and x["period"] == per and x["qty"] == a["qty"]
                           and x["chain"] == a["chain"][:len(x["chain"])] and len(x["chain"]) < len(a["chain"])
                           and scope_psub(c["scope"], x["scope"]) and (limit(x) is None or limit(x) > cl)]
                    v = "inherit" if anc else "open"
                pairs.append(dict(base, verdict=v, witness=w, hours=cl + 1))
    return pairs


def delegates(cap_rec, laws_by_id, allow_law):
    """하위 규정의 단위가 '법 제N조에서 "…으로 정하는 …"'로 허용 쪽 법령의 위임 문구를 인용하는가."""
    l = laws_by_id[cap_rec["law"]]
    t = _para_text(l, cap_rec["art"], cap_rec["para"]) or next((a["text"] for a in l["articles"] if a["code"] == cap_rec["art"]), "")
    m = re.search(r"법\s*제(\d+)조(?:의(\d+))?에서\s*[\"“]([^\"”]*(?:으로|로)\s*정하는[^\"”]*)[\"”]", t)
    if not m:
        return False
    up = laws_by_id.get(allow_law)
    if up is None:
        return False
    code = int(m.group(1)) * 1000 + int(m.group(2) or 0)
    src = next((a for a in up["articles"] if a["code"] == code), None)
    if src is None:
        return False
    whole = src["text"] + " ".join(p["text"] for p in src["paras"])
    key = re.sub(r"\s+", "", m.group(3))
    return key in re.sub(r"\s+", "", whole)


# ---------------------------------------------------------------- Lean
def _scope_lean(s, atom_id):
    hi = f"some {s['age'][1]}" if s["age"][1] is not None else "none"
    ex = ", ".join(f"⟨{e[0]}, {'some ' + str(e[1]) if e[1] is not None else 'none'}⟩" for e in s["exAges"])
    return (f"⟨⟨{s['age'][0]}, {hi}⟩, [{', '.join(str(atom_id[x]) for x in s['atoms'])}], [{ex}], "
            f"[{', '.join(str(atom_id[x]) for x in s['exAtoms'])}]⟩")


def emit(recs, allows, caps, pairs, out, write_if_changed):
    """KLawC/HoursChecks.lean 하나: 짝에 쓰인 허용·금지 정의와 짝마다 정리."""
    import klawc
    if not pairs:
        return []
    atoms = sorted({x for a in allows for x in a["scope"]["atoms"] + a["scope"]["exAtoms"]} |
                   {x for c in caps for x in c["scope"]["atoms"] + c["scope"]["exAtoms"]} |
                   {x for p in pairs if p.get("witness") for x in p["witness"]["atoms"]})
    atom_id = {x: i for i, x in enumerate(atoms)}

    def where(r):
        return f"{klawc.lean_doc(r['law_name'])} {klawc.artlabel(r['art'])}" + (f" 제{r['para']}항" if r["para"] else "")

    L = ["import KLawC.Core", "", "/-! 근로시간 상한과 연장 허용의 짝 (#213). 생성됨: 손으로 고치지 말 것.", ""]
    for x, i in atom_id.items():
        L.append(f"원자 {i}: {klawc.lean_doc(x)}")
    L += ["-/", "namespace KLawC.HoursChecks", "open KLawC.Hours", ""]
    used_a = sorted({p["aid"] for p in pairs})
    used_c = sorted({(p["cap"], p["period"]) for p in pairs})
    ab = {a["aid"]: a for a in allows}
    for k in used_a:
        a = ab[k]
        exts = ", ".join("none" if x is None else f"some {x}" for x in a["exts"])
        L.append(f"/-- 허용: " + " → ".join(where(recs[x]) for x in a["chain"]) + " -/")
        L.append(f"def a{k} : Allow := ⟨{_scope_lean(a['scope'], atom_id)}, {LEAN_PER[a['period']]}, .{a['qty']}, {a['base']}, [{exts}]⟩")
    for cid, per in used_c:
        c = recs[cid]
        L.append(f"/-- 금지: {where(c)} -/")
        L.append(f"def c{cid}_{per} : Cap := ⟨{_scope_lean(c['scope'], atom_id)}, {LEAN_PER[per]}, .{c['qty']}, {c['per'][per]}⟩")
    L.append("")
    for k, p in enumerate(pairs):
        a, c = f"a{p['aid']}", f"c{p['cap']}_{p['period']}"
        v = p["verdict"]
        L.append(f"/-- [{v}] {klawc.lean_doc(where(recs[p['cap']]))} ↔ 허용 a{p['aid']} ({p['period']}) -/")
        if v == "disj":
            L.append(f"theorem p{k}_disj : Scope.disj {a}.scope {c}.scope = true := by decide")
            L.append(f"theorem p{k}_free : ∀ q n, clashAt {a} {c} q n = false := no_clash_of_disj _ _ p{k}_disj\n")
        elif v == "le":
            L.append(f"theorem p{k}_le : {a}.limit = some {p['allow_limit']} ∧ {p['allow_limit']} ≤ {c}.limit := by decide")
            L.append(f"theorem p{k}_free : ∀ q n, clashAt {a} {c} q n = false := no_clash_of_le _ _ _ p{k}_le.1 p{k}_le.2\n")
        elif p.get("witness"):
            w = p["witness"]
            wl = f"⟨{w['age']}, [{', '.join(str(atom_id[x]) for x in w['atoms'])}]⟩"
            L.append(f"theorem p{k}_clash : clashAt {a} {c} {wl} {p['hours']} = true := by decide")
            if v == "specialis":
                L.append(f"theorem p{k}_psub : Scope.psub {c}.scope {a}.scope = true := by decide")
            L.append("")
    L.append("end KLawC.HoursChecks\n")
    write_if_changed(os.path.join(out, "lean", "KLawC", "HoursChecks.lean"), "\n".join(L))
    return ["KLawC.HoursChecks"]


GRADE = {"open": "C", "inherit": "C"}


def run(laws, out, write_if_changed=None, date="", files=()):
    import ksemcheck
    paths = {os.path.basename(f): f for f in files}
    recs, st = scan(laws, date, paths)
    levels = {l["id"]: ksemcheck.level_of(l.get("kind", ""), l["name"]) for l in laws}
    fam = families(laws, recs)
    allows, caps = compose(recs, levels)
    by_id = {l["id"]: l for l in laws}
    pairs = classify(recs, allows, caps, fam, levels, by_id)
    for p in pairs:
        if p["verdict"] in GRADE:
            p["grade"] = GRADE[p["verdict"]]
    with open(os.path.join(out, "hours.jsonl"), "w", encoding="utf-8") as fo:
        for r in recs:
            fo.write(json.dumps({"rec": r}, ensure_ascii=False, sort_keys=True) + "\n")
        for a in allows:
            fo.write(json.dumps({"allow": a}, ensure_ascii=False, sort_keys=True) + "\n")
        for p in pairs:
            fo.write(json.dumps({"pair": p}, ensure_ascii=False, sort_keys=True) + "\n")
        for f in st["fails"]:
            fo.write(json.dumps({"fail": f}, ensure_ascii=False, sort_keys=True) + "\n")
    mods = emit(recs, allows, caps, pairs, out, write_if_changed) if write_if_changed else []
    summary = {"units": st["units"], "unread": len(st["fails"]), "records": len(recs),
               "expired": sum(1 for r in recs if r.get("expired")), "allows": len(allows),
               "pairs": dict(sorted(Counter(p["verdict"] for p in pairs).items()))}
    return recs, pairs, mods, summary


def summary_line(hst):
    return (f"[4f hours] 근로시간 단위 {hst['units']}개 중 못 읽음 {hst['unread']}, 레코드 {hst['records']}"
            f" (부칙 효력 기한 지남 {hst['expired']}), 허용 {hst['allows']}, 짝 "
            + ", ".join(f"{k} {v}" for k, v in hst["pairs"].items()))


def _cli_run(argv):
    import argparse
    import sys
    _here = os.path.dirname(os.path.abspath(__file__))
    if _here not in sys.path:
        sys.path.insert(0, _here)
    import klawc
    ap = argparse.ArgumentParser()
    ap.add_argument("--laws", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--date", default="")
    ap.add_argument("--files-list", default="")
    ap.add_argument("--no-lean", action="store_true")
    a = ap.parse_args(argv)
    with open(a.laws, encoding="utf-8") as fh:
        laws = [json.loads(x) for x in fh if x.strip()]
    files = ()
    if a.files_list and os.path.exists(a.files_list):
        with open(a.files_list, encoding="utf-8") as fh:
            files = [ln.rstrip("\n") for ln in fh if ln.strip()]
    wif = None if a.no_lean else klawc.write_if_changed
    _, _, mods, hst = run(laws, a.out, wif, a.date, files)
    print(json.dumps({"mods": mods, "line": summary_line(hst)}, ensure_ascii=False))


if __name__ == "__main__":
    import sys
    if len(sys.argv) > 1 and sys.argv[1] == "run":
        _cli_run(sys.argv[2:])
        sys.exit(0)
    assert rates("1일에 7시간, 1주에 35시간") == {"day": 420, "week": 2100}
    assert rates("1주 간에 12시간") == {"week": 720}
    assert rates("1일 6시간, 1주 34시간") == {"day": 360, "week": 2040}
    assert scope_of("15세 이상 18세 미만인 사람")["age"] == [15, 18]
    assert scope_of("산후 1년이 지나지 아니한 여성")["atoms"] == ["산후 1년 미경과 여성"]
    g = scope_of("")
    y = scope_of("15세 이상 18세 미만인 사람")
    assert scope_sub(y, g) and not scope_sub(g, y)
    g2 = dict(g, exAges=[[15, 18]])
    assert scope_disj(y, g2) and witness(y, g2) is None
    assert witness(y, scope_of("산후 1년이 지나지 아니한 여성")) == {"age": 15, "atoms": ["산후 1년 미경과 여성"]}
    r = rule_records("제69조(근로시간) 15세 이상 18세 미만인 사람의 근로시간은 1일에 7시간, 1주에 35시간을 초과하지 못한다. "
                     "다만, 당사자 사이의 합의에 따라 1일에 1시간, 1주에 5시간을 한도로 연장할 수 있다. <개정 2018.3.20>", 69000, 0)
    assert [(x["rule"], x["per"]) for x in r] == [("R-cap", {"day": 420, "week": 2100}), ("R-ext-self", {"day": 60, "week": 300})], r
    r = rule_records("① 당사자 간에 합의하면 1주 간에 12시간을 한도로 제50조의 근로시간을 연장할 수 있다.", 53000, 1)
    assert r[0]["rule"] == "R-ext-target" and r[0]["targets"] == [(50000, 0)] and r[0]["per"] == {"week": 720, "day": None}, r
    r = rule_records("⑥ 제3항은 15세 이상 18세 미만의 근로자에 대하여는 적용하지 아니한다.", 53000, 6)
    assert r == [{"rule": "R-excl", "kind": "excl", "targets": [(53000, 3)], "exAges": [[15, 18]], "exAtoms": []}], r
    r = rule_records("① 1주 간의 근로시간은 휴게시간을 제외하고 40시간을 초과할 수 없다.", 50000, 1)
    assert r[0]["rule"] == "R-single" and r[0]["per"] == {"week": 2400}, r
    r = rule_records("사용자는 산후 1년이 지나지 아니한 여성에 대하여는 단체협약이 있는 경우라도 1일에 2시간, 1주에 6시간, "
                     "1년에 150시간을 초과하는 시간외근로를 시키지 못한다.", 71000, 0)
    assert r[0]["rule"] == "R-ot-cap" and r[0]["qty"] == "over" and r[0]["scope"]["atoms"] == ["산후 1년 미경과 여성"], r
    print("khours ok")

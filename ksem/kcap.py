"""위임 한도 검사 (결정적, LLM 없음).

법률이 "100분의 30의 범위에서 대통령령으로 정하는 비율", "50억원 이하의 범위에서 대통령령으로 정하는 금액"처럼
한도를 정해 위임하고, 시행령이 `법 제X조제Y항에서 "대통령령으로 정하는 비율"이란 100분의 10을 말한다`처럼
값으로 채운 경우를 짝짓는다. 시행령 값이 법률의 한도 안에 있는지를 Lean 커널로 확인한다.

짝짓기 조건 (모두 만족해야 검사):
  - 시행령에 `"대통령령으로(이) 정하는 W"이란/은 V을 말한다 / V로 한다` 가 있고, 그 앞에 가장 가까운 법률 위치
    (`법 제X조[제Y항][제Z호]` 또는 앞 정의에 이은 `같은 조·항·호`) 가 있다
  - 법률 그 위치에 `한도 + 한도 문구 + … 대통령령으로 정하는 W` 가 정확히 한 번 있다. 한도 문구에는
    `X부터 Y까지의 범위에서`(두 끝 포함, Y 는 'X의 N퍼센트에 해당하는 금액'일 수 있음)도 있다. 법률이
    `다음 각 호의 어느 하나에서 정한 범위에서` 로 범위를 호에 두면, 시행령의 호와 수·머리말이 같을 때 호끼리 짝짓는다
  - V 가 값이다: 값 하나, '기준액의 비율'(법률 한도 앞 기준액과 같을 때), '다음 각 호의 구분에 따른 W'(호마다 값 하나,
    호 값이 '다음 각 목의 구분에 따른 W' 이면 목마다), 또는 'V을 말하되 … 다음 각 호의 … 비율'(V 와 호 값 모두).
    호 값은 첫 콜론 뒤에서 '다만' 앞까지이고, 단서 안의 값은 짝짓지 않고 proviso 로 센다
  - 한도와 V 가 같은 종류(비율끼리, 금액끼리)다
시행령의 따옴표 정의 "대통령령으로 정하는 …" 는 하나도 버리지 않는다. 짝짓지 못하면 reason 별로 센다.
"""
import json
import os
import re
from fractions import Fraction

from ktax import krw, NUMK

RATE = r"\d[\d,]*\s*[천만]?\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*(?:퍼센트|%|％)"
VAL = f"(?:{RATE}|{NUMK}원)"
IN = r"\s*(?:에서|안에서|내에서)"
# (문구, 상한인가, 엄격한가). 순서대로 처음 맞는 것.
PHRASES = [
    (r"미만의\s*범위" + IN, True, True),
    (r"이상의\s*범위" + IN, False, False),
    (r"이상으로서", False, False),
    (r"[을를]?\s*초과하는\s*범위" + IN, False, True),
    (r"이하의\s*범위" + IN, True, False),
    (r"이내(?:의\s*범위)?\s*에서", True, False),
    (r"[을를]\s*(?:넘지|초과하지)\s*(?:아니하는|않는)\s*범위" + IN, True, False),
    (r"의\s*범위" + IN, True, False),
]
PHRASE = "|".join(p for p, _, _ in PHRASES)
DELEG = r"대통령령(?:으로|이)\s*정하는"
QUOTE = re.compile(r"[\"“]\s*" + DELEG + r"\s*([^\"”]+?)\s*[\"”]")
TAIL = re.compile(r"\s*(?:이란|란|은|는)\s*([^\"“]*?)\s*(?:[을를]\s*말(?:한다|하며|하고)|(?:으로|로)\s*한다)")
LAWREF = re.compile(r"(?<![가-힣」])법\s*(제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호)?)((?:\s*(?:및|,)\s*제\d+항)*)")
SAME = re.compile(r"같은\s*(조|항|호)(?:\s*제(\d+)항)?(?:\s*제(\d+)호)?")
OTHER = re.compile(r"「|(?<![가-힣])영\s*제\d+조")
# 'X부터 Y까지의 범위에서': 두 끝을 모두 포함한다. Y 는 값이거나 '기준액의 N퍼센트에 해당하는 금액' (부가가치세법 제61조제1항)
UPTO = rf"(?:({NUMK})원\s*의\s*({RATE})\s*에\s*(?:해당|상당)하는\s*금액|({VAL}))"
# 법률이 범위를 각 호에 둔 꼴 (지방세법 제110조제1항): '다음 각 호의 어느 하나에서 정한 범위에서 대통령령으로 정하는 W'
EACH_CAP = r"다음\s*각\s*호의\s*어느\s*하나에서\s*정한\s*범위" + IN + r"\s*" + DELEG + r"\s*"
ITEM_RANGE = re.compile(rf"(?:(.+?)\s*의\s*)?({VAL})\s*(?:부터|에서)\s*({VAL})\s*까지\s*\.?")
LOC = re.compile(r"제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?(?:\s*제(\d+)호)?")


def value(s):
    """'100분의 10' → ('rate', 1/10), '24퍼센트'·'24%' → ('rate', 6/25), '30억원' → ('won', 3000000000). 값 하나가 아니면 None."""
    s = s.strip()
    m = re.fullmatch(r"(\d[\d,]*\s*[천만]?)\s*분\s*의\s*(\d+(?:\.\d+)?)", s)
    if m:
        d = krw(m.group(1))
        return ("rate", Fraction(m.group(2)) / d) if d else None  # '0분의 1' 은 수가 아니다
    m = re.fullmatch(r"(\d+(?:\.\d+)?)\s*(?:퍼센트|%|％)", s)
    if m:
        return "rate", Fraction(m.group(1)) / 100
    m = re.fullmatch(f"({NUMK})원", s)
    if m:
        try:
            return "won", Fraction(krw(m.group(1)))
        except ValueError:
            return None
    return None


def caps_for(text, what):
    """법률 단위 본문에서 '… 대통령령으로 정하는 {what}' 앞의 한도들.
    → [(kind, [(상한?, 엄격?, 값)], 원문, 앞말)]. 'X 이상 Y 이하의 범위에서' 는 한 한도에 두 경계."""
    w = r"\s*".join(map(re.escape, re.sub(r"\s+", "", what)))
    rx = re.compile(f"({VAL})\\s*({PHRASE})[^.]{{0,40}}?{DELEG}\\s*{w}(?=[을를이가은는의과와으로에도및\\s,.)」]|$)")
    out = []
    rr = re.compile(f"({VAL})\\s*(?:부터|에서)\\s*{UPTO}\\s*까지의\\s*범위{IN}[^.]{{0,40}}?{DELEG}\\s*{w}(?=[을를이가은는의과와로에도및\\s,.)」]|$)")
    for m in rr.finditer(text):
        g = m.group(0)
        if "대통령령" in g[: g.rfind("대통령령")]:
            continue
        lo = value(m.group(1))
        if m.group(4):
            hi = value(m.group(4))
        else:
            r = value(m.group(3))
            hi = ("won", krw(m.group(2)) * r[1]) if r and r[0] == "rate" else None
        if not lo or not hi or lo[0] != hi[0]:
            continue
        pre = re.sub(r"\s+", "", text[max(0, m.start() - 40):m.start()])
        out.append((lo[0], [(False, False, lo[1]), (True, False, hi[1])], re.sub(r"\s+", " ", g), pre))
    for m in rx.finditer(text):
        g = m.group(0)
        # 한도와 이 W 사이에 다른 '대통령령으로 정하는' 이 끼면 그 한도는 이 W 의 것이 아니다
        if "대통령령" in g[m.end(2) - m.start():g.rfind("대통령령")]:
            continue
        v = value(m.group(1))
        if not v:
            continue
        upper, strict = next((u, s) for p, u, s in PHRASES if re.fullmatch(p, m.group(2)))
        bounds = [(upper, strict, v[1])]
        start = m.start()
        lo = re.search(f"({VAL})\\s*(이상|초과)\\s*$", text[max(0, start - 40):start])
        if lo and upper:
            lv = value(lo.group(1))
            if lv and lv[0] == v[0]:
                bounds.insert(0, (False, lo.group(2) == "초과", lv[1]))
                start = max(0, start - 40) + lo.start()
        pre = re.sub(r"\s+", "", text[max(0, start - 40):start])
        out.append((v[0], bounds, re.sub(r"\s+", " ", text[start:m.end()]), pre))
    return out


def item_value(t):
    """호 하나 'N. 머리말: 값[. 다만, …]' → (머리말, 값 문구, 단서가 있는가) 또는 None.
    값은 첫 콜론 뒤에서 '다만' 앞까지다. 단서 안의 목 값('가. …: 100분의 43')은 본문 값이 아니다."""
    t = re.sub(r"<[^>]*>", "", re.sub(r"\s+", " ", t)).strip()
    if ":" not in t:
        return None
    head, body = t.split(":", 1)
    head = re.sub(r"^\d+(?:의\d+)?\.\s*", "", head).strip()
    pm = re.search(r"[.,]?\s*다만\s*,", body)
    if pm:
        body = body[:pm.start()]
    return head, body.strip().rstrip("."), bool(pm)
def _noparen(s):
    """괄호 안 덧말을 뗀다: '개인부담금(… 제외한다)합계액' → '개인부담금합계액'."""
    while re.search(r"\([^()]*\)", s):
        s = re.sub(r"\([^()]*\)", "", s)
    return s


FINAL = re.compile(f"({VAL})\\s*({PHRASE})([^.]{{0,60}}?)대통령령(?:으로|이)\\s*정한다")
OBJ = re.compile(f"({VAL})\\s*({PHRASE})([^.]{{0,60}}?)대통령령(?:으로|이)\\s*정하는\\s*바에\\s*따라\\s*"
                 r"([^.]{0,40}?)\s*(?:을|를)\s*(?:부과|징수|받|지급|납부)")
SUBJ = re.compile(r"^\s*(?:[①-⑳]|\d+\.|[가-하]\.)?\s*(.+?)(?:은|는)\s")


def subject_at(text, pos):
    """pos 가 든 문장의 주어(첫 '은/는' 앞, 괄호 뗌, 공백 없음). 없으면 None."""
    st = max(text.rfind(". ", 0, pos), text.rfind(".\n", 0, pos)) + 1
    st = 0 if st <= 0 else st
    m = SUBJ.match(re.sub(r"^제\d+조(?:의\d+)?\([^)]*\)\s*", "", text[st:pos]))
    return re.sub(r"\s+", "", _noparen(m.group(1))) if m else None


def caps_named(text, name):
    """법률 단위 본문에서 시행령이 '법 …에 따른 {name}은 V로 한다' 로 채울 수 있는 한도들.
    두 꼴: (가) '{name}은 V의 범위에서 … 대통령령으로 정한다', (나) '{주어}은 … V 범위에서 대통령령으로 정하는 W' 이고
    name 이 주어+'의'+W 이거나 W 와 같다. 돌려주는 꼴은 caps_for 와 같다."""
    key = re.sub(r"\s+", "", name)
    out = []
    for m in FINAL.finditer(text):
        if "대통령령" in m.group(3) or subject_at(text, m.start()) != key:
            continue
        v = value(m.group(1))
        if not v:
            continue
        upper, strict = next((u, s) for p, u, s in PHRASES if re.fullmatch(p, m.group(2)))
        bounds, start = [(upper, strict, v[1])], m.start()
        lo = re.search(f"({VAL})\\s*(이상|초과)\\s*$", text[max(0, start - 40):start])
        if lo and upper:
            lv = value(lo.group(1))
            if lv and lv[0] == v[0]:
                bounds.insert(0, (False, lo.group(2) == "초과", lv[1]))
                start = max(0, start - 40) + lo.start()
        pre = re.sub(r"\s+", "", text[max(0, start - 40):start])
        out.append((v[0], bounds, re.sub(r"\s+", " ", text[start:m.end()]), pre))
    # (다) '… V의 범위에서 대통령령으로 정하는 바에 따라 X를 징수한다/받을 수 있다': name 이 X 로 끝나거나
    #      X 를 담고 '요율·비율·금액' 으로 끝난다 ('추가보증료의 요율').
    for m in OBJ.finditer(text):
        if "대통령령" in m.group(3):
            continue
        x = re.sub(r"\s+", "", _noparen(m.group(4)))
        if not x or not (key.endswith(x) or (x in key and re.search(r"(?:요율|비율|금액)$", key))):
            continue
        v = value(m.group(1))
        if not v:
            continue
        upper, strict = next((u, s) for p, u, s in PHRASES if re.fullmatch(p, m.group(2)))
        pre = re.sub(r"\s+", "", text[max(0, m.start() - 40):m.start()])
        out.append((v[0], [(upper, strict, v[1])], re.sub(r"\s+", " ", m.group(0)), pre))
    parts = re.split(r"의\s*", name)
    for k in range(len(parts)):
        what = "의 ".join(parts[k:])
        for c in caps_for(text, what):
            subj = subject_at(text, text.find(c[2].split(" ")[0]))
            if k == 0 or subj == re.sub(r"\s+", "", "의".join(parts[:k])):
                out.append(c)
    return out


ASSIGN = re.compile(r"(?<![가-힣」])법\s*(제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호)?)(?:\s*(?:본문|전단))?\s*에\s*따른\s*"
                    r"([^\"“”.,:]{1,80}?)\s*(?<!같)(?:은|는)\s+((?:각각\s*)?[^.]{1,120}?)\s*(?:으로|로)\s*한다")
SAME_PART = re.compile(r"\s*및\s*같은\s*조\s*(제\d+항)\s*에\s*따른\s*")


def assignments(text):
    """시행령 단위 본문의 '법 제X조제Y항에 따른 W은 V로 한다' → [(W, (조, 항, 호), V)].
    '법 제73조제1항에 따른 A 및 같은 조 제3항에 따른 B는 각각 V로 한다' 는 (A, 제73조제1항)·(B, 제73조제3항) 둘."""
    out = []
    for m in ASSIGN.finditer(text):
        a, p, i = loc(m.group(1))
        names = SAME_PART.split(m.group(2))
        out.append((names[0].strip(), (a, p, i), m.group(3)))
        for k in range(1, len(names) - 1, 2):
            out.append((names[k + 1].strip(), (a, int(names[k][1:-1]), 0), m.group(3)))
    return out


RATE_OF = re.compile(r"(.+?)의\s*(" + RATE + r")(?:\s*(?:에\s*(?:해당|상당)하는|인)\s*[가-힣]+(?:\s*수)?)?")
EACH = re.compile(r"다음\s*각\s*호의\s*구분에\s*따른\s*[가-힣 ]+")


def values(s, law_pre, kids, notes=None):
    """시행령 값 문구 → [(kind, 값, 원문)] 또는 (None, 이유).
    받는 꼴: 값 하나('연', '각각' 머리말 허용), '기준액의 100분의 N[에 해당하는 금액]'(법률 한도 바로 앞도
    같은 기준액일 때만), '다음 각 호의 구분에 따른 W'(모든 호가 '…: 값' 으로 끝날 때만, 호마다 한 값)."""
    s = re.sub(r"\s+", " ", s).strip()
    core = re.sub(r"^(?:연\s*이율|연|각각)\s*", "", s)
    v = value(core)
    if v:
        return [(v[0], v[1], s)]
    m = RATE_OF.fullmatch(core)
    if m:
        base = re.sub(r"\s+", "", _noparen(m.group(1)))
        if not law_pre.endswith(base + "의") and not law_pre.endswith(base):
            return None, "baseMismatch"
        v = value(m.group(2))
        return [(v[0], v[1], s)]
    # 'V을 말하되, 2019년부터 2021년까지 … 다음 각 호의 연도별 비율' (종합부동산세법 시행령 제2조의4): V 와 호 값 모두
    m = re.fullmatch(r"(.+?)\s*[을를]\s*말하되\s*,?.*?다음\s*각\s*호의\s*[가-힣 ]+", s)
    if m:
        head = values(m.group(1), law_pre, [])
        if head[0] is None or len(head) != 1:
            return None, "notSingleValue"
        if not kids:
            return None, "noItems"
        rest = values("다음 각 호의 구분에 따른 값", law_pre, kids, notes)
        return rest if rest[0] is None else head + rest
    if EACH.fullmatch(s):
        if not kids:
            return None, "noItems"
        out = []
        for t in kids:
            iv = item_value(t)
            if iv is None:
                return None, "itemNotValue"
            # 호 값이 '다음 각 목의 구분에 따른 W 가. …: 값 나. …: 값' 이면 목마다 값 하나
            mk = re.match(r"다음\s*각\s*목의\s*구분에\s*따른\s*[가-힣 ]+?\s+(?=[가-하]\.\s)", iv[1])
            segs = [g for g in re.split(r"\s(?=[가-하]\.\s)", " " + iv[1][mk.end():]) if g.strip()] if mk else [None]
            tt = re.sub(r"<[^>]*>", "", re.sub(r"\s+", " ", t)).strip()
            for g in segs:
                if g is not None:
                    if ":" not in g:
                        return None, "itemNotValue"
                    g = g.split(":", 1)[1].strip().rstrip(".")
                r = values(iv[1] if g is None else g, law_pre, [])
                if r[0] is None or len(r) != 1:
                    return None, "itemNotValue"
                out.append((r[0][0], r[0][1], tt))
            if iv[2] and notes is not None:
                notes.append("proviso")
        return out
    return None, "notSingleValue"


def loc(s):
    m = LOC.fullmatch(re.sub(r"\s+", "", s))
    art = int(m.group(1)) * 1000 + int(m.group(2) or 0)
    return art, int(m.group(3) or 0), int(m.group(4) or 0) * 1000


def locstr(a, p, i):
    s = f"제{a // 1000}조" + (f"의{a % 1000}" if a % 1000 else "")
    return s + (f"제{p}항" if p else "") + (f"제{i // 1000}호" if i else "")


def definitions(text):
    """시행령 단위 본문의 따옴표 정의들 → [(W, 법률 위치 (조, 항, 호) 또는 None, 값 문구 또는 None, 이유 또는 None)].
    법률 위치는 정의 바로 앞(앞 정의 뒤부터)에서 가장 가까운 '법 제X조…' 또는 앞 위치에 이은 '같은 조·항·호'."""
    out, seg, prev = [], 0, None
    for q in QUOTE.finditer(text):
        what = q.group(1)
        t = TAIL.match(text, q.end())
        before = text[seg:q.start()]
        refs = [(r.end(), "law", r) for r in LAWREF.finditer(before)] + [(r.end(), "same", r) for r in SAME.finditer(before)]
        other = [r.end() for r in OTHER.finditer(before)]
        where, why, more = None, None, []
        if not refs:
            why = "noLawRef"
        else:
            end, k, r = max(refs, key=lambda x: x[0])
            if other and max(other) > end:
                why = "otherRef"
            elif len(before) - end > 60:
                why = "farRef"
            elif k == "law":
                where = loc(r.group(1))
                # '법 제13조제1항 및 제2항에서': 뒤의 항도 같은 정의의 위치다
                more = [(where[0], int(n), 0) for n in re.findall(r"제(\d+)항", r.group(2) or "")] if where[1] else []
            elif prev is None:
                why = "noLawRef"
            else:
                a, p, i = prev
                if r.group(1) == "조":
                    where = (a, int(r.group(2)) if r.group(2) else p, int(r.group(3) or 0) * 1000)
                elif r.group(1) == "항":
                    where = (a, p, int(r.group(3)) * 1000 if r.group(3) else 0)
                else:
                    where = (a, p, i)
        if where is not None:
            prev = where
        if t is None:
            out.append((what, where, None, why or "defShape"))
            seg = q.end()
        else:
            out.append((what, where, t.group(1), why))
            if why is None:
                out.extend((what, w2, t.group(1), None) for w2 in more)
            seg = t.end()
    return out


def item_caps(head_text, items, what):
    """법률 단위가 '다음 각 호의 어느 하나에서 정한 범위에서 대통령령으로 정하는 W' 이면 호마다
    (호 번호, 머리말, kind, [두 경계], 원문, 기준액 앞말). 꼴이 아니면 None, 호를 못 읽으면 (None, 이유)."""
    w = r"\s*".join(map(re.escape, re.sub(r"\s+", "", what)))
    if not re.search(EACH_CAP + w + r"(?=[을를이가은는의과와로에도및\s,.)」]|$)", head_text):
        return None
    out = []
    for code, t in items:
        iv = item_value(t)
        m = ITEM_RANGE.fullmatch(iv[1]) if iv else None
        lo, hi = (value(m.group(2)), value(m.group(3))) if m else (None, None)
        if not lo or not hi or lo[0] != hi[0]:
            return None, "itemCapShape"
        base = re.sub(r"\s+", "", m.group(1) or "")
        out.append((code, iv[0], lo[0], [(False, False, lo[1]), (True, False, hi[1])], iv[1], base + "의" if base else ""))
    return out or (None, "itemCapShape")


def scan(laws):
    """법령들 → (짝지은 한도 목록, 실패 사유 집계)."""
    import klawc
    from collections import Counter
    by_name = {l["name"]: l for l in laws}
    pairs, why = [], Counter()
    for dec in laws:
        if dec.get("context") or not dec["name"].endswith("시행령"):
            continue
        parent = by_name.get(dec["name"][: -len("시행령")].strip())
        if not parent:
            continue
        punits = list(klawc.units(parent))
        dunits = list(klawc.units(dec))
        def pair(art, para, item, what, where, vtext, capf, form):
            def bad(r):
                why[("assign:" if form else "") + r] += 1
            la, lp, li = where
            scope = [u for u in punits if u[0] == la and (not lp or u[1] == lp) and (not li or u[2] == li)]
            cs = [c for u in scope for c in capf(u[3], what)]
            if not cs:
                bad("noCap")
                return
            if len(cs) > 1:
                bad("ambiguousCap")
                return
            kind, bounds, ctext, pre = cs[0]
            # 정의가 항(호 아님)에 있고 '다음 각 호' 를 쓰면 그 항의 호들이 값이다. 목까지 내려간 호는 값이 아니다.
            kids = [u[3] for u in dunits if u[0] == art and u[1] == para and u[2] and u[2] % 1000 == 0] if item == 0 else []
            if any(u[0] == art and u[1] == para and u[2] % 1000 for u in dunits) and item == 0:
                kids = []
            vs = values(vtext, pre, kids)
            if vs[0] is None:
                bad(vs[1])
                return
            if any(v[0] != kind for v in vs):
                bad("kindMismatch")
                return
            for j, (_, v, vt) in enumerate(vs):
                for upper, strict, cap in bounds:
                    ok = (v < cap if strict else v <= cap) if upper else (v > cap if strict else v >= cap)
                    pairs.append({"law": parent["id"], "law_name": parent["name"], "law_loc": locstr(la, lp, li),
                                  "dec": dec["id"], "dec_name": dec["name"], "art": art, "para": para, "item": item,
                                  "sub": j + 1 if len(vs) > 1 else 0,
                                  "what": what, "kind": kind, "upper": upper, "strict": strict,
                                  "cap": [cap.numerator, cap.denominator], "val": [v.numerator, v.denominator],
                                  "cap_text": ctext, "val_text": vt, "ok": ok, **({"form": form} if form else {})})

        for art, para, item, text in dunits:
            for what, where, vtext, bad in definitions(text):
                if bad:
                    why[bad] += 1
                    continue
                la, lp, li = where
                scope = [u for u in punits if u[0] == la and (not lp or u[1] == lp) and (not li or u[2] == li)]
                cs = [c for u in scope for c in caps_for(u[3], what)]
                if not cs:
                    ic = [r for u in scope if not u[2] for r in [item_caps(u[3], [(v[2], v[3]) for v in punits if v[0] == u[0] and v[1] == u[1] and v[2] and v[2] % 1000 == 0], what)] if r is not None]
                    if len(ic) == 1:
                        _pair_items(ic[0], dec, parent, art, para, item, what, vtext, dunits, la, lp, pairs, why)
                        continue
                    why["noCap" if not ic else "ambiguousCap"] += 1
                    continue
                if len(cs) > 1:
                    why["ambiguousCap"] += 1
                    continue
                kind, bounds, ctext, pre = cs[0]
                # 정의가 항(호 아님)에 있고 '다음 각 호' 를 쓰면 그 항의 호들이 값이다. 목까지 내려간 호는 값이 아니다.
                kids = [u[3] for u in dunits if u[0] == art and u[1] == para and u[2] and u[2] % 1000 == 0] if item == 0 else []
                if any(u[0] == art and u[1] == para and u[2] % 1000 for u in dunits) and item == 0:
                    kids = []
                notes = []
                vs = values(vtext, pre, kids, notes)
                why.update(notes)
                if vs[0] is None:
                    why[vs[1]] += 1
                    continue
                if any(v[0] != kind for v in vs):
                    why["kindMismatch"] += 1
                    continue
                for j, (_, v, vt) in enumerate(vs):
                    _add(pairs, parent, dec, locstr(la, lp, li), art, para, item, j + 1 if len(vs) > 1 else 0, what, kind, bounds, ctext, v, vt)
                pair(art, para, item, what, where, vtext, caps_for, None)
            # 따옴표 없이 '법 제X조제Y항에 따른 W은 V로 한다' 로 채운 꼴. 사유는 assign: 을 붙여 따로 센다.
            for what, where, vtext in assignments(text):
                pair(art, para, item, what, where, vtext, caps_named, "assign")
    return pairs, why


def _add(pairs, parent, dec, law_loc, art, para, item, sub, what, kind, bounds, ctext, v, vt):
    for upper, strict, cap in bounds:
        ok = (v < cap if strict else v <= cap) if upper else (v > cap if strict else v >= cap)
        pairs.append({"law": parent["id"], "law_name": parent["name"], "law_loc": law_loc,
                      "dec": dec["id"], "dec_name": dec["name"], "art": art, "para": para, "item": item,
                      "sub": sub, "what": what, "kind": kind, "upper": upper, "strict": strict,
                      "cap": [cap.numerator, cap.denominator], "val": [v.numerator, v.denominator],
                      "cap_text": ctext, "val_text": vt, "ok": ok})


def _pair_items(ic, dec, parent, art, para, item, what, vtext, dunits, la, lp, pairs, why):
    """법률 호마다의 범위 ↔ 시행령 '다음 각 호의 구분에 따른 W' 의 호 값. 호 수와 머리말이 모두 같아야 짝짓는다."""
    if ic[0] is None:
        why[ic[1]] += 1
        return
    if item or not EACH.fullmatch(re.sub(r"\s+", " ", vtext).strip()):
        why["itemMismatch"] += 1
        return
    kids = [u for u in dunits if u[0] == art and u[1] == para and u[2] and u[2] % 1000 == 0]
    ivs = [item_value(u[3]) for u in kids]
    key = lambda h: re.sub(r"\s+", "", h)
    if len(kids) != len(ic) or any(iv is None or key(iv[0]) != key(c[1]) for iv, c in zip(ivs, ic)):
        why["itemMismatch"] += 1
        return
    for (code, _, kind, bounds, ctext, pre), iv, u in zip(ic, ivs, kids):
        vs = values(iv[1], pre, [])
        if vs[0] is None or len(vs) != 1 or vs[0][0] != kind:
            why["itemNotValue" if vs[0] is None else "kindMismatch"] += 1
            continue
        if iv[2]:
            why["proviso"] += 1
        _add(pairs, parent, dec, locstr(la, lp, code), art, para, u[2], 0, what, kind, bounds, ctext, vs[0][1],
             re.sub(r"<[^>]*>", "", re.sub(r"\s+", " ", u[3])).strip())


def fmt(kind, q):
    if kind == "won":
        return f"{int(q):,}원"
    return f"{float(q * 100):g}%"


def lean_item(p):
    b = lambda x: "true" if x else "false"
    return f"⟨{p['val'][0]}, {p['val'][1]}, {p['cap'][0]}, {p['cap'][1]}, {b(p['upper'])}, {b(p['strict'])}⟩"


def emit(pairs, out, write_if_changed):
    """KLawC/Caps.lean 하나: 짝마다 Item 정의 + 지킨 짝 전부에 대한 정리 하나 + 어긴 짝마다 반례."""
    import klawc
    if not pairs:
        return []
    L = ["import KLawC.Core", "", "/-! 법률이 한도를 정해 위임한 값을 시행령이 채운 짝. 생성됨: 손으로 고치지 말 것. -/",
         "namespace KLawC.Caps", "open KLawC.Cap", ""]
    for k, p in enumerate(pairs):
        lhs = (f"법 {p['law_loc']}에 따른 {p['what']}" if p.get("form") == "assign" else f"대통령령으로 정하는 {p['what']}")
        L.append(f"/-- {klawc.lean_doc(p['dec_name'])} {klawc.artlabel(p['art'])}: \"{klawc.lean_doc(lhs)}\""
                 f" = {klawc.lean_doc(p['val_text'][:60])} → {klawc.lean_doc(p['law_name'])} {p['law_loc']}"
                 f" {klawc.lean_doc(p['cap_text'][:60])} -/")
        L.append(f"def c{k} : Item := {lean_item(p)}")
    good = [k for k, p in enumerate(pairs) if p["ok"]]
    L.append("\ndef kept : List Item := [" + ", ".join(f"c{k}" for k in good) + "]")
    L.append("/-- 짝지은 위임 가운데 시행령이 법률의 한도를 지킨 것 전부. -/")
    L.append("theorem kept_ok : kept.all Item.ok = true := by decide +kernel\n")
    for k, p in enumerate(pairs):
        if p["ok"]:
            continue
        rel = ("<" if p["strict"] else "≤") if p["upper"] else (">" if p["strict"] else "≥")
        L.append(f"/-- [delegationCapExceeded] {klawc.lean_doc(p['dec_name'])} {klawc.artlabel(p['art'])}: "
                 f"\"{klawc.lean_doc(p['what'] if p.get('form') == 'assign' else '대통령령으로 정하는 ' + p['what'])}\" = {fmt(p['kind'], Fraction(*p['val']))}, "
                 f"법률 {p['law_loc']} 한도 {rel} {fmt(p['kind'], Fraction(*p['cap']))} -/")
        L.append(f"theorem over_{k} : c{k}.wf = true ∧ c{k}.ok = false := by decide +kernel\n")
    L.append("end KLawC.Caps\n")
    write_if_changed(os.path.join(out, "lean", "KLawC", "Caps.lean"), "\n".join(L))
    return ["KLawC.Caps"]


def run(laws, out, write_if_changed=None):
    pairs, why = scan(laws)
    with open(os.path.join(out, "caps.jsonl"), "w", encoding="utf-8") as fo:
        for p in pairs:
            fo.write(json.dumps(p, ensure_ascii=False) + "\n")
    mods = emit(pairs, out, write_if_changed) if write_if_changed else []
    return pairs, why, mods


if __name__ == "__main__":
    assert value("100분의 10") == ("rate", Fraction(1, 10))
    assert value("1,000분의 1.5") == ("rate", Fraction(3, 2000))
    assert value("50퍼센트") == ("rate", Fraction(1, 2))
    assert value("50%") == ("rate", Fraction(1, 2))
    assert value("30억원") == ("won", 3 * 10**9)
    assert value("다음 각 호의 구분에 따른 비율") is None
    assert value("0분의 10") is None
    t = "자산의 100분의 30의 범위에서 대통령령으로 정하는 비율 이상을 보유하여야 한다."
    assert caps_for(t, "비율") == [("rate", [(True, False, Fraction(3, 10))], "100분의 30의 범위에서 대통령령으로 정하는 비율", "자산의")]
    assert caps_for("100분의 5 이상의 범위에서 대통령령으로 정하는 비율", "비율")[0][1] == [(False, False, Fraction(1, 20))]
    assert caps_for("100분의 50을 초과하는 범위에서 대통령령으로 정하는 비율", "비율")[0][1] == [(False, True, Fraction(1, 2))]
    assert caps_for("1천만원 이상 5천만원 이하의 범위에서 대통령령으로 정하는 금액", "금액")[0][1] == \
        [(False, False, 10**7), (True, False, 5 * 10**7)]
    assert caps_for("100분의 10 이상으로서 대통령령이 정하는 비율", "비율")[0][1] == [(False, False, Fraction(1, 10))]
    assert caps_for("100분의 30의 범위에서 대통령령으로 정하는 기준과 대통령령으로 정하는 비율", "비율") == []
    assert caps_for("100분의 30의 범위에서 대통령령으로 정하는 비율등", "비율") == []
    assert values("연 100분의 20", "", []) == [("rate", Fraction(1, 5), "연 100분의 20")]
    assert values("자기자본의 100분의 25", "은행의자기자본의", [])[0][1] == Fraction(1, 4)
    assert values("자기자본의 100분의 25", "총자산의", []) == (None, "baseMismatch")
    assert [v[1] for v in values("다음 각 호의 구분에 따른 비율", "", ["1. 국가산업단지: 100분의 50 ", "2. 농공단지: 100분의 60"])] == [Fraction(1, 2), Fraction(3, 5)]
    assert values("다음 각 호의 구분에 따른 비율", "", ["1. 가: 100분의 50", "2. 나: 조례로 정하는 비율"]) == (None, "itemNotValue")
    d = definitions('① 법 제5조제4항에서 "대통령령으로 정하는 금액"이란 1억원을 말하며, 같은 조 제5항에서 "대통령령으로 정하는 비율"이란 1천분의 1을 말한다.')
    assert [(w, l, v) for w, l, v, _ in d] == [("금액", (5000, 4, 0), "1억원"), ("비율", (5000, 5, 0), "1천분의 1")]
    d = definitions('법 제12조제1항에 따른 "대통령령으로 정하는 비율"은 100분의 31로 한다.')
    assert [(w, l, v) for w, l, v, _ in d] == [("비율", (12000, 1, 0), "100분의 31")]
    d = definitions('「보상준용법」 제32조에서 "대통령령으로 정하는 금액"이란 1억원을 말한다.')
    assert d[0][3] == "noLawRef"
    d = definitions('법 제3조에서 "대통령령으로 정하는 기관"이란 다음 각 호의 기관을 말한다.')
    assert d[0][1] == (3000, 0, 0) and d[0][2] == "다음 각 호의 기관"
    assert loc("제12조의2제4항제1호") == (12002, 4, 1000)
    assert caps_for("100분의 60부터 100분의 100까지의 범위에서 대통령령으로 정하는 공정시장가액비율을 곱한다", "공정시장가액비율")[0][1] == \
        [(False, False, Fraction(3, 5)), (True, False, Fraction(1))]
    assert caps_for("8천만원부터 8천만원의 130퍼센트에 해당하는 금액까지의 범위에서 대통령령으로 정하는 금액에 미달하는", "금액")[0][1] == \
        [(False, False, 8 * 10**7), (True, False, 104 * 10**6)]
    assert caps_for("100분의 5부터 1억원까지의 범위에서 대통령령으로 정하는 율", "율") == []  # 두 끝의 종류가 다르면 한도가 아니다
    d = definitions('① 법 제13조제1항 및 제2항에서 "대통령령으로 정하는 비율"이란 100분의 100을 말한다.')
    assert [l for _, l, _, _ in d] == [(13000, 1, 0), (13000, 2, 0)]
    assert item_value("2. 주택: 시가표준액의 100분의 60. 다만, 1주택은 다음 각 목에 따른다. 가. 3억원 이하: 100분의 43") == ("주택", "시가표준액의 100분의 60", True)
    assert [v[1] for v in values("100분의 60을 말하되, 2019년부터 2020년까지는 다음 각 호의 연도별 비율", "", ["1. 2019년: 100분의 85", "2. 2020년: 100분의 90"])] == \
        [Fraction(3, 5), Fraction(17, 20), Fraction(9, 10)]
    assert item_caps("다음 각 호의 어느 하나에서 정한 범위에서 대통령령으로 정하는 비율을 곱한다", [(1000, "1. 토지: 시가표준액의 100분의 50부터 100분의 90까지")], "비율")[0][3] == \
        [(False, False, Fraction(1, 2)), (True, False, Fraction(9, 10))]
    print("kcap ok")
